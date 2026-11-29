//! Small, bounded, streaming template engine with first-class Fluent support
//! (ADR 0053).
//!
//! Designed for untrusted UI templates (ADR 0044):
//! - Read-only [`TemplateValue`] trees supplied by Rust: templates cannot
//!   construct collections, repeat strings/lists with `*`, concatenate strings
//!   with `~`, or mutate variables in loops, eliminating DAG-amplification
//!   attacks (`bug_0253`, `bug_0258`, `bug_0265`) by construction.
//! - Compile-time caps on source size, nesting depth, and AST node count keep
//!   parsing safe on 2 MB worker threads.
//! - Render-time evaluation streams directly into a byte-capped buffer under
//!   explicit step, depth, and output-byte budgets ([`RenderLimits`]).
//! - First-class Fluent (`{{ t("key", a=x) }}` and `{% t "key" a=x %}fallback{% endt %}`)
//!   passes typed [`TemplateValue`] arguments directly into Fluent without a
//!   JSON round-trip.

pub mod eval;
pub mod lexer;
pub mod parser;
pub mod value;

use std::collections::HashMap;
use std::fmt;

pub use eval::{FluentArg, FluentLookup, RenderLimits, render_set};
pub use parser::{CompiledTemplate, ParseLimits};
pub use value::{TemplateValue, to_template_value};

/// Compile-time and render-time template error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateError {
    pub kind: TemplateErrorKind,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplateErrorKind {
    Syntax,
    LimitExceeded,
    Undefined,
    InvalidOperation,
    MissingTemplate,
}

impl TemplateError {
    pub fn syntax(msg: impl Into<String>) -> Self {
        Self {
            kind: TemplateErrorKind::Syntax,
            message: msg.into(),
        }
    }

    pub fn limit(msg: impl Into<String>) -> Self {
        Self {
            kind: TemplateErrorKind::LimitExceeded,
            message: msg.into(),
        }
    }

    pub fn undefined(msg: impl Into<String>) -> Self {
        Self {
            kind: TemplateErrorKind::Undefined,
            message: msg.into(),
        }
    }

    pub fn invalid(msg: impl Into<String>) -> Self {
        Self {
            kind: TemplateErrorKind::InvalidOperation,
            message: msg.into(),
        }
    }

    pub fn missing(msg: impl Into<String>) -> Self {
        Self {
            kind: TemplateErrorKind::MissingTemplate,
            message: msg.into(),
        }
    }
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TemplateError {}

/// A compiled set of templates (an entry template plus its resolved
/// `include`, `extends`, and `import` dependencies).
#[derive(Clone, Debug, Default)]
pub struct TemplateSet {
    pub(crate) templates: HashMap<String, CompiledTemplate>,
}

impl TemplateSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses and adds `source` under `name`, enforcing compile-time bounds.
    pub fn add(&mut self, name: impl Into<String>, source: &str) -> Result<(), TemplateError> {
        let name = name.into();
        let compiled = parser::parse(&name, source, ParseLimits::default())?;
        self.templates.insert(name, compiled);
        Ok(())
    }

    /// Whether any template in this set contains a first-class Fluent call
    /// (`{{ t(...) }}` or `{% t ... %}`).
    pub fn uses_fluent(&self) -> bool {
        fn has_fluent(nodes: &[parser::Node]) -> bool {
            for node in nodes {
                match node {
                    parser::Node::Fluent { .. } => return true,
                    parser::Node::If {
                        branches,
                        else_body,
                    } => {
                        if branches.iter().any(|(_, body)| has_fluent(body))
                            || has_fluent(else_body)
                        {
                            return true;
                        }
                    }
                    parser::Node::For {
                        body, else_body, ..
                    } => {
                        if has_fluent(body) || has_fluent(else_body) {
                            return true;
                        }
                    }
                    parser::Node::Block { body, .. } | parser::Node::Call { body, .. } => {
                        if has_fluent(body) {
                            return true;
                        }
                    }
                    _ => {}
                }
            }
            false
        }
        self.templates.values().any(|tpl| {
            has_fluent(&tpl.body) || tpl.macros.values().any(|m| has_fluent(&m.body))
        })
    }

    /// Renders entry template `name` with `context`, optional Fluent resolver,
    /// and `limits`.
    pub fn render(
        &self,
        name: &str,
        context: &std::collections::BTreeMap<String, TemplateValue>,
        fluent: Option<&dyn FluentLookup>,
        limits: RenderLimits,
        autoescape_html: bool,
    ) -> Result<String, TemplateError> {
        eval::render_set(self, name, context, fluent, limits, autoescape_html)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn ctx(v: serde_json::Value) -> BTreeMap<String, TemplateValue> {
        match to_template_value(&v) {
            TemplateValue::Map(m) => m,
            _ => BTreeMap::new(),
        }
    }

    fn render_one(src: &str, v: serde_json::Value) -> Result<String, TemplateError> {
        let mut set = TemplateSet::new();
        set.add("t.html", src)?;
        set.render("t.html", &ctx(v), None, RenderLimits::default(), true)
    }

    #[test]
    fn expressions_loops_and_whitespace_control() {
        let out = render_one(
            "{%- for item in items -%}{{ loop.index }}:{{ item.name }}({% if loop.first %}F{% endif %}{% if loop.last %}L{% endif %}/{{ loop.length }}){% if not loop.last %},{% endif %}{%- else -%}empty{%- endfor -%}",
            serde_json::json!({"items": [{"name": "a"}, {"name": "b"}]}),
        )
        .unwrap();
        assert_eq!(out, "1:a(F/2),2:b(L/2)");

        let empty = render_one(
            "{% for x in items %}{{ x }}{% else %}none{% endfor %}",
            serde_json::json!({"items": []}),
        )
        .unwrap();
        assert_eq!(empty, "none");

        // Break, continue, tuple unpacking over static literal list
        let out = render_one(
            "{% for k, v in [[\"a\", 1], [\"b\", 2], [\"c\", 3]] %}{% if k == \"b\" %}{% continue %}{% endif %}{{ k }}={{ v }};{% endfor %}",
            serde_json::json!({}),
        )
        .unwrap();
        assert_eq!(out, "a=1;c=3;");

        // Range, arithmetic, default, defined, len
        let out = render_one(
            "{% for i in range(1, 5) %}{% if i == 4 %}{% break %}{% endif %}{{ i * 2 + 1 }},{% endfor %}|{{ missing | default(\"ok\") }}|{{ missing is not defined }}|{{ len(items) }}|{{ items | length }}",
            serde_json::json!({"items": [10, 20, 30]}),
        )
        .unwrap();
        assert_eq!(out, "3,5,7,|ok|true|3|3");
    }

    #[test]
    fn semistrict_undefined_semantics() {
        // Testing undefined in `if` or `is defined` is false, not an error.
        assert_eq!(
            render_one(
                "{% if nope %}yes{% else %}no{% endif %}:{% if nope.deep %}y{% else %}n{% endif %}",
                serde_json::json!({}),
            )
            .unwrap(),
            "no:n"
        );
        // Printing or iterating undefined is an error.
        assert_eq!(
            render_one("{{ nope }}", serde_json::json!({}))
                .unwrap_err()
                .kind,
            TemplateErrorKind::Undefined
        );
        assert_eq!(
            render_one("{% for x in nope %}{{ x }}{% endfor %}", serde_json::json!({}))
                .unwrap_err()
                .kind,
            TemplateErrorKind::Undefined
        );
    }

    #[test]
    fn extends_blocks_includes_and_macros() {
        let mut set = TemplateSet::new();
        set.add(
            "base.html",
            "<main>{% block head %}DEFAULT{% endblock %}|{% block body %}{% endblock %}</main>",
        )
        .unwrap();
        set.add(
            "ui.html",
            "{% macro btn(label, kind=\"primary\") %}<button class=\"{{ kind }}\">{{ label }}</button>{% endmacro %}\
             {% macro panel(title) %}<section><h2>{{ title }}</h2>{{ caller() }}</section>{% endmacro %}",
        )
        .unwrap();
        set.add("part.html", "<span>{{ who }}</span>").unwrap();
        set.add(
            "page.html",
            "{% extends \"base.html\" %}\
             {% import \"ui.html\" as ui %}\
             {% from \"ui.html\" import panel %}\
             {% block head %}CUSTOM{% endblock %}\
             {% block body %}{% call panel(title=\"Box\") %}{{ ui.btn(label=\"Go\") }}{% include \"part.html\" %}{% endcall %}{% endblock %}",
        )
        .unwrap();
        let out = set
            .render(
                "page.html",
                &ctx(serde_json::json!({"who": "<Ada>"})),
                None,
                RenderLimits::default(),
                true,
            )
            .unwrap();
        assert_eq!(
            out,
            "<main>CUSTOM|<section><h2>Box</h2><button class=\"primary\">Go</button><span>&lt;Ada&gt;</span></section></main>"
        );
    }

    #[test]
    fn recursive_macro_hits_depth_limit_safely() {
        let mut set = TemplateSet::new();
        set.add("r.html", "{% macro m(n) %}{{ m(n + 1) }}{% endmacro %}{{ m(0) }}")
            .unwrap();
        let err = set
            .render("r.html", &BTreeMap::new(), None, RenderLimits::default(), true)
            .unwrap_err();
        assert_eq!(err.kind, TemplateErrorKind::LimitExceeded);
    }

    #[test]
    fn first_class_fluent_lookup_and_fallback() {
        struct MockFluent;
        impl FluentLookup for MockFluent {
            fn format(&self, id: &str, args: &[(&str, FluentArg<'_>)]) -> Option<String> {
                if id == "hp" {
                    let hp = match args.iter().find(|(k, _)| *k == "hp")?.1 {
                        FluentArg::Int(n) => n,
                        _ => return None,
                    };
                    let who = match args.iter().find(|(k, _)| *k == "who")?.1 {
                        FluentArg::Str(s) => s,
                        _ => return None,
                    };
                    return Some(format!("<b>{who}</b>: {hp} HP"));
                }
                None
            }
        }
        let mut set = TemplateSet::new();
        set.add(
            "t.html",
            "<p>{{ t(\"hp\", hp=hp, who=who) }}</p>\
             <p>{% t \"missing\" hp=hp %}Fallback {{ hp }}{% endt %}</p>\
             <p>{{ t(\"missing\") }}</p>",
        )
        .unwrap();
        assert!(set.uses_fluent());
        let data = ctx(serde_json::json!({"hp": 7, "who": "Ada"}));
        let out = set
            .render("t.html", &data, Some(&MockFluent), RenderLimits::default(), true)
            .unwrap();
        assert_eq!(
            out,
            "<p><b>Ada</b>: 7 HP</p><p>Fallback 7</p><p>missing</p>"
        );
        // Without a locale, `{% t %}` renders its fallback.
        let out_no_locale = set
            .render("t.html", &data, None, RenderLimits::default(), true)
            .unwrap();
        assert_eq!(
            out_no_locale,
            "<p>hp</p><p>Fallback 7</p><p>missing</p>"
        );
    }

    #[test]
    fn from_import_in_standalone_template_and_errors() {
        let mut set = TemplateSet::new();
        set.add(
            "ui.html",
            "{% macro tag(t) %}<b>{{ t }}</b>{% endmacro %}\
             {% macro wrap(k) %}<div class=\"{{ k }}\">{{ caller() }}</div>{% endmacro %}",
        )
        .unwrap();
        set.add(
            "ok.html",
            "{% from \"ui.html\" import tag, wrap as box %}\
             {% call box(k=\"c\") %}{{ tag(t=\"hi\") }}{% endcall %}",
        )
        .unwrap();
        let out = set
            .render("ok.html", &BTreeMap::new(), None, RenderLimits::default(), true)
            .unwrap();
        assert_eq!(out, "<div class=\"c\"><b>hi</b></div>");

        // Missing imported template and missing macro errors.
        set.add("bad_tpl.html", "{% from \"nope.html\" import tag %}")
            .unwrap();
        assert_eq!(
            set.render("bad_tpl.html", &BTreeMap::new(), None, RenderLimits::default(), true)
                .unwrap_err()
                .kind,
            TemplateErrorKind::MissingTemplate
        );
        set.add("bad_macro.html", "{% from \"ui.html\" import nope %}")
            .unwrap();
        assert_eq!(
            set.render("bad_macro.html", &BTreeMap::new(), None, RenderLimits::default(), true)
                .unwrap_err()
                .kind,
            TemplateErrorKind::MissingTemplate
        );
        set.add("bad_import.html", "{% import \"nope.html\" as n %}")
            .unwrap();
        assert_eq!(
            set.render("bad_import.html", &BTreeMap::new(), None, RenderLimits::default(), true)
                .unwrap_err()
                .kind,
            TemplateErrorKind::MissingTemplate
        );

        // Default block body (not overridden) and include depth limit.
        set.add("base.html", "{% block b %}DEF{% endblock %}")
            .unwrap();
        set.add("child.html", "{% extends \"base.html\" %}")
            .unwrap();
        assert_eq!(
            set.render("child.html", &BTreeMap::new(), None, RenderLimits::default(), true)
                .unwrap(),
            "DEF"
        );
        set.add("inc.html", "{% include \"inc.html\" %}").unwrap();
        assert_eq!(
            set.render(
                "inc.html",
                &BTreeMap::new(),
                None,
                RenderLimits {
                    max_depth: 4,
                    ..RenderLimits::default()
                },
                true,
            )
            .unwrap_err()
            .kind,
            TemplateErrorKind::LimitExceeded
        );
    }

    #[test]
    fn value_comparisons_truthiness_and_fluent_arg_types() {
        let out = render_one(
            "{{ null == null }},{{ true == true }},{{ 1 == 1.0 }},{{ 1.5 == 1.5 }},\
             {{ list == list2 }},{{ a == b }},{{ \"a\" < \"b\" }},\
             {% if zero %}Y{% else %}N{% endif %},\
             {% if fzero %}Y{% else %}N{% endif %},\
             {% if list %}Y{% else %}N{% endif %},\
             {% if a %}Y{% else %}N{% endif %}",
            serde_json::json!({
                "zero": 0,
                "fzero": 0.0,
                "list": [1, 2],
                "list2": [1, 2],
                "a": {"k": 1},
                "b": {"k": 1}
            }),
        )
        .unwrap();
        assert_eq!(out, "true,true,true,true,true,true,true,N,N,Y,Y");

        struct EchoFluent;
        impl FluentLookup for EchoFluent {
            fn format(&self, _id: &str, args: &[(&str, FluentArg<'_>)]) -> Option<String> {
                let mut parts = Vec::new();
                for (k, v) in args {
                    match v {
                        FluentArg::Float(f) => parts.push(format!("{k}=f:{f}")),
                        FluentArg::Bool(b) => parts.push(format!("{k}=b:{b}")),
                        FluentArg::Int(n) => parts.push(format!("{k}=i:{n}")),
                        FluentArg::Str(s) => parts.push(format!("{k}=s:{s}")),
                    }
                }
                Some(parts.join(","))
            }
        }
        let mut set = TemplateSet::new();
        set.add("f.html", "{{ t(\"m\", f=1.5, b=true, skipped=arr) }}")
            .unwrap();
        let data = ctx(serde_json::json!({"arr": [1, 2]}));
        let rendered = set
            .render("f.html", &data, Some(&EchoFluent), RenderLimits::default(), true)
            .unwrap();
        assert_eq!(rendered, "f=f:1.5,b=b:true");
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(128))]

        /// Arbitrary template strings never panic or overflow a 2 MB stack.
        #[test]
        fn arbitrary_templates_never_panic_on_small_stack(src in "[\\{\\}%#\"'a-zA-Z0-9_\\.\\(\\)\\[\\],:=\\+\\-\\*/| <>]{0,256}") {
            let mut set = TemplateSet::new();
            if set.add("fuzz.html", &src).is_ok() {
                let limits = RenderLimits {
                    max_steps: 2_000,
                    max_output_bytes: 8_192,
                    max_depth: 16,
                };
                let _ = set.render("fuzz.html", &BTreeMap::new(), None, limits, true);
            }
        }
    }
}
