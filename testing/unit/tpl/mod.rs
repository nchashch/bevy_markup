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
        render_one(
            "{% for x in nope %}{{ x }}{% endfor %}",
            serde_json::json!({})
        )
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
    set.add(
        "r.html",
        "{% macro m(n) %}{{ m(n + 1) }}{% endmacro %}{{ m(0) }}",
    )
    .unwrap();
    let err = set
        .render(
            "r.html",
            &BTreeMap::new(),
            None,
            RenderLimits::default(),
            true,
        )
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
        .render(
            "t.html",
            &data,
            Some(&MockFluent),
            RenderLimits::default(),
            true,
        )
        .unwrap();
    assert_eq!(
        out,
        "<p><b>Ada</b>: 7 HP</p><p>Fallback 7</p><p>missing</p>"
    );
    // Without a locale, `{% t %}` renders its fallback.
    let out_no_locale = set
        .render("t.html", &data, None, RenderLimits::default(), true)
        .unwrap();
    assert_eq!(out_no_locale, "<p>hp</p><p>Fallback 7</p><p>missing</p>");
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
        .render(
            "ok.html",
            &BTreeMap::new(),
            None,
            RenderLimits::default(),
            true,
        )
        .unwrap();
    assert_eq!(out, "<div class=\"c\"><b>hi</b></div>");

    // Missing imported template and missing macro errors.
    set.add("bad_tpl.html", "{% from \"nope.html\" import tag %}")
        .unwrap();
    assert_eq!(
        set.render(
            "bad_tpl.html",
            &BTreeMap::new(),
            None,
            RenderLimits::default(),
            true
        )
        .unwrap_err()
        .kind,
        TemplateErrorKind::MissingTemplate
    );
    set.add("bad_macro.html", "{% from \"ui.html\" import nope %}")
        .unwrap();
    assert_eq!(
        set.render(
            "bad_macro.html",
            &BTreeMap::new(),
            None,
            RenderLimits::default(),
            true
        )
        .unwrap_err()
        .kind,
        TemplateErrorKind::MissingTemplate
    );
    set.add("bad_import.html", "{% import \"nope.html\" as n %}")
        .unwrap();
    assert_eq!(
        set.render(
            "bad_import.html",
            &BTreeMap::new(),
            None,
            RenderLimits::default(),
            true
        )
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
        set.render(
            "child.html",
            &BTreeMap::new(),
            None,
            RenderLimits::default(),
            true
        )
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
        .render(
            "f.html",
            &data,
            Some(&EchoFluent),
            RenderLimits::default(),
            true,
        )
        .unwrap();
    assert_eq!(rendered, "f=f:1.5,b=b:true");
}

fn render_plain(src: &str, v: serde_json::Value) -> Result<String, TemplateError> {
    let mut set = TemplateSet::new();
    set.add("t.txt", src)?;
    set.render("t.txt", &ctx(v), None, RenderLimits::default(), false)
}

/// Integer and float arithmetic, precedence and associativity, saturation at
/// the `i64` ends, and the errors (division and remainder by zero, a
/// non-finite result, a non-number operand).
#[test]
fn arithmetic_follows_number_types_and_precedence() {
    let out = render_plain(
        "{{ 2 + 3 }},{{ 2 - 5 }},{{ 4 * 3 }},{{ 7 / 2 }},{{ 8 / 2 }},{{ 7 % 3 }},\
         {{ 1.5 + 1 }},{{ 3 - 0.5 }},{{ 2 * 0.25 }},{{ 1 / 4.0 }},{{ 7.5 % 2 }},\
         {{ -3 }},{{ -n }},{{ -x }},{{ 1 + 2 * 3 }},{{ (1 + 2) * 3 }},{{ 10 - 4 - 3 }},\
         {{ 2 * 3 % 4 }},{{ 12 / 2 / 3 }},{{ n * n - n }}",
        serde_json::json!({"n": 4, "x": 1.25}),
    )
    .unwrap();
    assert_eq!(
        out,
        "5,-3,12,3.5,4,1,2.5,2.5,0.5,0.25,1.5,-3,-4,-1.25,7,9,3,2,2,12"
    );

    let out = render_plain(
        "{{ max + 1 }},{{ max * 2 }},{{ min - 1 }},{{ min }},{{ 0 }},{{ 10 }},{{ -10 }},{{ 1234567890 }},{{ min % -1 }}",
        serde_json::json!({"max": i64::MAX, "min": i64::MIN}),
    )
    .unwrap();
    assert_eq!(
        out,
        "9223372036854775807,9223372036854775807,-9223372036854775808,\
         -9223372036854775808,0,10,-10,1234567890,0"
    );

    for (src, needle) in [
        ("{{ 1 / 0 }}", "division by zero"),
        ("{{ 1 % 0 }}", "remainder by zero"),
        ("{{ 1.0 / 0.0 }}", "division by zero"),
        ("{{ 1.5 % 0.0 }}", "remainder by zero"),
        ("{{ big * big }}", "non-finite"),
        ("{{ \"a\" + 1 }}", "numbers only"),
        ("{{ 1 - s }}", "numbers only"),
        ("{{ flag * 2 }}", "numbers only"),
    ] {
        let err = render_plain(
            src,
            serde_json::json!({"big": 1e300, "s": "x", "flag": true}),
        )
        .expect_err(src)
        .to_string();
        assert!(err.contains(needle), "{src}: {err}");
    }
}

/// Number and string literals: escapes, both quote kinds, an unknown escape
/// kept as written, and the literal errors.
#[test]
fn literals_lex_numbers_and_escapes() {
    let out = render_plain(
        r#"{{ 1.25 }}|{{ 007 }}|{{ "a\nb\tc\rd" }}|{{ 'it\'s' }}|{{ "q\"q" }}|{{ "b\\s" }}|{{ "\q" }}|{{ "é\é" }}|{{ "nul\0" }}"#,
        serde_json::json!({}),
    )
    .unwrap();
    assert_eq!(out, "1.25|7|a\nb\tc\rd|it's|q\"q|b\\s|\\q|é\\é|nul\0");
    // Operators right after a number, without spaces.
    assert_eq!(
        render_plain("{{1-2}},{{3*4}},{{1.5-1}}", serde_json::json!({})).unwrap(),
        "-1,12,0.5"
    );

    for (src, needle) in [
        ("{{ 99999999999999999999 }}", "invalid integer literal"),
        // A `.` after an integer is a field access, not a fraction.
        ("{{ 1.x }}", "undefined variable `<expression>.x`"),
        // The tag scanner skips quoted text, so an unterminated string
        // leaves the tag open.
        ("{{ \"open }}", "unclosed `{{`"),
        ("{{ \"esc\\\" }}", "unclosed `{{`"),
    ] {
        let err = render_plain(src, serde_json::json!({}))
            .expect_err(src)
            .to_string();
        assert!(err.contains(needle), "{src}: {err}");
    }
}

/// `| json` writes compact JSON with every escape JSON needs; under HTML
/// autoescaping it also escapes the markup characters, so the result is
/// safe inside a quoted attribute.
#[test]
fn json_output_escapes_for_json_and_for_html() {
    let data = serde_json::json!({"v": {
        "a": [1, -2, 2.5, true, false, null],
        "s": "q\"b\\n\nr\rt\tb\u{8}f\u{c}c\u{1}\u{1f} </&'>",
    }});
    let plain = render_plain("{{ v | json }}", data.clone()).unwrap();
    assert_eq!(
        plain,
        r#"{"a":[1,-2,2.5,true,false,null],"s":"q\"b\\n\nr\rt\tb\bf\fc\u0001\u001f </&'>"}"#
    );
    let html = render_one("{{ v | json }}", data).unwrap();
    assert_eq!(
        html,
        "{&quot;a&quot;:[1,-2,2.5,true,false,null],&quot;s&quot;:&quot;q\\&quot;b\\\\n\\nr\\rt\\tb\\bf\\fc\\u0001\\u001f \
         &lt;&#x2f;&amp;&#x27;&gt;&quot;}"
    );
    // A non-finite float (only an app's `TemplateValue` can hold one) is
    // JSON's `null`.
    let mut set = TemplateSet::new();
    set.add("t.txt", "{{ n | json }},{{ i | json }}").unwrap();
    let vars = BTreeMap::from([
        ("n".to_string(), TemplateValue::from(f64::NAN)),
        ("i".to_string(), TemplateValue::from(f64::INFINITY)),
    ]);
    assert_eq!(
        set.render("t.txt", &vars, None, RenderLimits::default(), false)
            .unwrap(),
        "null,null"
    );
    // Plain text output escapes the same characters, the JSON escapes aside.
    assert_eq!(
        render_one(
            "{{ s }}",
            serde_json::json!({"s": "<a href=\"/x\">'&'</a>"})
        )
        .unwrap(),
        "&lt;a href=&quot;&#x2f;x&quot;&gt;&#x27;&amp;&#x27;&lt;&#x2f;a&gt;"
    );
}

/// A `for` over a literal list: every literal kind, negative numbers,
/// and a nested list; anything else in it is a syntax error.
#[test]
fn literal_lists_take_every_literal_kind() {
    let out = render_plain(
        "{% for x in [1, -2, 2.5, -1.5, true, false, none, null, \"s\"] %}{{ x | json }},{% endfor %}\
         {% for row in [[1, -2], [\"a\"]] %}{{ row | json }};{% endfor %}",
        serde_json::json!({}),
    )
    .unwrap();
    assert_eq!(
        out,
        "1,-2,2.5,-1.5,true,false,null,null,\"s\",[1,-2];[\"a\"];"
    );
    for src in [
        "{% for x in [-a] %}{% endfor %}",
        "{% for x in [-\"s\"] %}{% endfor %}",
        "{% for x in [nothing] %}{% endfor %}",
    ] {
        assert!(render_plain(src, serde_json::json!({})).is_err(), "{src}");
    }
}

/// Equality across types (ints and floats compare by value, nothing else
/// converts) and truthiness of every value kind.
#[test]
fn equality_and_truthiness_by_type() {
    let out = render_plain(
        "{{ 1 == 2.0 }},{{ 2.0 == 2 }},{{ 2 == 2.5 }},{{ 1 == \"1\" }},{{ true == 1 }},\
         {{ null == false }},{{ \"a\" == \"b\" }},{{ l == m }},{{ a == b }},{{ 1 != 2 }},\
         {{ e == e }},{{ true == false }},{{ 1.5 == 2.5 }}",
        serde_json::json!({"l": [1], "m": [2], "a": {"k": 1}, "b": {"k": 2}, "e": null}),
    )
    .unwrap();
    assert_eq!(
        out,
        "false,true,false,false,false,false,false,false,false,true,true,false,false"
    );

    let truth = render_plain(
        "{% for v in vals %}{% if v %}T{% else %}F{% endif %}{% endfor %}",
        serde_json::json!({"vals": [0, 1, -1, 0.0, 0.5, "", "x", [], [0], {}, {"k": 0}, null, true, false]}),
    )
    .unwrap();
    assert_eq!(truth, "FTTFTFTFTFTFTF");
}

/// `{% raw %}` keeps template syntax verbatim up to the first `endraw` tag
/// (any spacing), and its trim markers trim around it.
#[test]
fn raw_blocks_end_at_the_first_endraw_tag() {
    let cases = [
        ("{% raw %}{{ x }}{% if %}{% endraw %}", "{{ x }}{% if %}"),
        ("{% raw %}a{%endraw%}b", "ab"),
        ("{% raw %}a{%   endraw   %}b", "ab"),
        ("[{% raw %} {{ x }} {%- endraw -%}  ]", "[ {{ x }}]"),
        ("{% raw %}{% endrawx %}{% endraw %}", "{% endrawx %}"),
        ("{% raw %}{% {% endraw %}!", "{% !"),
        ("{% raw %}a{% endraw %}{% raw %}b{% endraw %}", "ab"),
        // A tag with nothing inside (`{%%}`, and `{%-%}`, whose `-` is the
        // left trim marker, not a right one) is raw text.
        ("{% raw %}a{%%}b{% endraw %}", "a{%%}b"),
        ("{% raw %}a{%-%}b{% endraw %}", "a{%-%}b"),
    ];
    for (src, expected) in cases {
        assert_eq!(
            render_plain(src, serde_json::json!({})).as_deref(),
            Ok(expected),
            "{src}"
        );
    }
    assert!(render_plain("{% raw %}{{ x }}", serde_json::json!({})).is_err());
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
