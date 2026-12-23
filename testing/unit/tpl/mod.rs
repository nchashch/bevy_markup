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
        ("a {# open", "unclosed `{#`"),
        ("a {% open", "unclosed `{%`"),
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

fn parse_with(
    src: &str,
    limits: parser::ParseLimits,
) -> Result<parser::CompiledTemplate, TemplateError> {
    parser::parse("t", src, limits)
}

fn parse_error(src: &str) -> String {
    parser::parse("t", src, parser::ParseLimits::default())
        .err()
        .map(|e| e.message)
        .unwrap_or_default()
}

/// Every compile-time bound, at its edge: the AST node count (statement
/// and expression nodes), block nesting on each construct's bodies,
/// expression depth on each path, source bytes and tokens (the token
/// budget spans all tags).
#[test]
fn parse_limits_hold_on_every_path() {
    let default = parser::ParseLimits::default();
    let nodes = parser::ParseLimits {
        max_ast_nodes: 20,
        ..default
    };
    assert!(parse_with("x{{ a }}", nodes).is_ok());
    assert!(
        parse_with(&"x{{ a }}".repeat(30), nodes).is_err(),
        "statement nodes"
    );
    let sum = format!("{{{{ {} }}}}", vec!["1"; 30].join(" + "));
    let wide = parser::ParseLimits {
        max_ast_nodes: 20,
        max_expr_depth: 100,
        ..default
    };
    assert!(parse_with(&sum, wide).is_err(), "expression nodes");
    // Fifteen expressions fit in 20 nodes; with their statements they don't.
    assert!(
        parse_with(&"x{{ a }}".repeat(15), nodes).is_err(),
        "statements count as well as their expressions"
    );

    let depth = parser::ParseLimits {
        max_block_depth: 3,
        ..default
    };
    for (open, close) in [
        ("{% if a %}", "{% endif %}"),
        ("{% if a %}{% elif b %}", "{% endif %}"),
        ("{% if a %}{% else %}", "{% endif %}"),
        ("{% for x in xs %}", "{% endfor %}"),
        ("{% for x in xs %}{% else %}", "{% endfor %}"),
    ] {
        let nest = |n: usize| format!("{}x{}", open.repeat(n), close.repeat(n));
        assert!(parse_with(&nest(3), depth).is_ok(), "{open}: 3 levels");
        assert!(parse_with(&nest(4), depth).is_err(), "{open}: 4 levels");
    }

    let expr = parser::ParseLimits {
        max_expr_depth: 4,
        ..default
    };
    for (within, past) in [
        ("- - - - 1", "- - - - - 1"),
        ("not not not not x", "not not not not not x"),
        ("1 + - - - 1", "1 + - - - - 1"),
        ("a.b.c.d.e", "a.b.c.d.e.f"),
        ("a[0][0][0][0]", "a[0][0][0][0][0]"),
        // An index is an expression one level down.
        ("a[- - - 1]", "a[- - - - 1]"),
        (
            "a | length | length | length | length",
            "a | length | length | length | length | length",
        ),
        (
            "a | default(1) | default(1) | default(1) | default(1)",
            "a | default(1) | default(1) | default(1) | default(1) | default(1)",
        ),
        ("a | default(- - - 1)", "a | default(- - - - 1)"),
        ("len(- - - 1)", "len(- - - - 1)"),
    ] {
        assert!(
            parse_with(&format!("{{{{ {within} }}}}"), expr).is_ok(),
            "{within}"
        );
        assert!(
            parse_with(&format!("{{{{ {past} }}}}"), expr).is_err(),
            "{past}"
        );
    }

    let src = "{{ a }}{{ b }}";
    let bytes = parser::ParseLimits {
        max_source_bytes: src.len(),
        ..default
    };
    assert!(parse_with(src, bytes).is_ok());
    let bytes = parser::ParseLimits {
        max_source_bytes: src.len() - 1,
        ..default
    };
    assert!(parse_with(src, bytes).is_err());
    let tokens = parser::ParseLimits {
        max_tokens: 10,
        ..default
    };
    assert!(parse_with(&"{{ a }}".repeat(10), tokens).is_ok());
    assert!(parse_with(&"{{ a }}".repeat(11), tokens).is_err());

    assert!(parse_with("{% for x in [[[1]]] %}{% endfor %}", default).is_ok());
    assert!(parse_with("{% for x in [[[[1]]]] %}{% endfor %}", default).is_err());
}

/// `{% t %}` takes its arguments separated by spaces or commas (a
/// trailing comma too); `range()` follows any loop target.
#[test]
fn t_arguments_and_range_targets_parse() {
    let default = parser::ParseLimits::default();
    for src in [
        "{% t \"k\" a=1 b=2 %}x{% endt %}",
        "{% t \"k\" a=1, b=2 %}x{% endt %}",
        "{% t \"k\" a=1, %}x{% endt %}",
        "{% for a, b in range(2) %}{% endfor %}",
        "{% for a, b in range(1, 3) %}{% endfor %}",
    ] {
        assert!(parse_with(src, default).is_ok(), "{src}");
    }
}

/// Tag syntax errors name what's wrong.
#[test]
fn malformed_tags_are_errors() {
    for src in [
        "{% if a %}{% else x %}{% endif %}",
        "{% import \"m\" with m %}",
        "{% from \"m\" import %}",
        "{% from \"m\" export a %}",
        "{% from \"m\" import a b %}",
        "{{ 1 2 }}",
        "{{ a }",
        "{{ a",
        "x {{",
    ] {
        assert!(!parse_error(src).is_empty(), "{src}");
    }
    assert!(parse_error("{{ a ~ b }}").contains("string concatenation"));
    assert!(parse_error("{{ !a }}").contains("use `not`"));
    assert!(
        parse_error("{{ a != }}").contains("t:"),
        "{}",
        parse_error("{{ a != }}")
    );
    assert!(parse_error("{{ @ }}").contains("unexpected character `@`"));
    // Braces and colons lex, so a map literal gets its own explanation.
    assert!(
        parse_error("{{ {\"a\": 1} }}").contains("list/map literals"),
        "{}",
        parse_error("{{ {\"a\": 1} }}")
    );
    assert!(parse_error("{{ x | default({}) }}").contains("list/map literals"));
    assert!(parse_error("{{ a @ }}").contains("unexpected character `@`"));
}

fn render_with(
    src: &str,
    v: serde_json::Value,
    limits: RenderLimits,
) -> Result<String, TemplateError> {
    let mut set = TemplateSet::new();
    set.add("t.txt", src)?;
    set.render("t.txt", &ctx(v), None, limits, false)
}

/// Operators and forms no other test reaches: `<=`/`>=`, `and`
/// short-circuiting, `false`, map literals, `length` on strings (chars)
/// and maps, negative indexes, map loops with one or two variables,
/// comments and whitespace control on both sides.
#[test]
fn remaining_operators_and_forms() {
    let data = serde_json::json!({
        "xs": [1, 2, 3],
        "m": {"a": 1, "b": 2},
        "_x": 5,
        "objs": [{"a": 1}],
    });
    for (src, expected) in [
        (
            "{{ 1 <= 2 }},{{ 2 <= 1 }},{{ 2 >= 2 }},{{ 1 >= 2 }},{{ 1 < 2 }},{{ 1 > 2 }}",
            "true,false,true,false,true,false",
        ),
        (
            "{{ 0 and 1 }},{{ 1 and 2 }},{{ 0 or 3 }},{{ true and false }}",
            "0,2,3,false",
        ),
        (
            "{{ false }},{% if false %}x{% else %}y{% endif %}",
            "false,y",
        ),
        (
            "{{ \"héllo\" | length }},{{ m | length }},{{ len(xs) }}",
            "5,2,3",
        ),
        ("{{ xs[-1] }}{{ xs[0] }}{{ xs[1] }}", "312"),
        (
            "{% for k, v in m %}{{ k }}={{ v }},{% endfor %}",
            "a=1,b=2,",
        ),
        ("{% for k in m %}{{ k }}{% endfor %}", "ab"),
        ("{{ _x }}", "5"),
        ("a{# c #}b", "ab"),
        ("a {#-#} b", "a b"),
        ("a  {{- 1 }}", "a1"),
        ("a  {%- if true %}b{% endif %}", "ab"),
        ("{% for a, b in [[1, 2]] %}{{ a }}{{ b }}{% endfor %}", "12"),
    ] {
        assert_eq!(
            render_with(src, data.clone(), RenderLimits::default()).as_deref(),
            Ok(expected),
            "{src}"
        );
    }
    let error =
        render_with("{{ objs[0].missing.more }}", data, RenderLimits::default()).unwrap_err();
    assert!(
        error.message.contains("objs[...].missing"),
        "{}",
        error.message
    );
    // A non-finite float from the context prints nothing.
    let mut set = TemplateSet::new();
    set.add("t.txt", "[{{ f }}]").unwrap();
    let context = BTreeMap::from([("f".to_owned(), TemplateValue::Float(f64::INFINITY))]);
    assert_eq!(
        set.render("t.txt", &context, None, RenderLimits::default(), false)
            .unwrap(),
        "[]"
    );
}

/// Render limits at their edges: output bytes (exactly the limit fits),
/// steps (a loop runs on fuel; `range()`'s early check is no stricter
/// than the fuel), inheritance depth, and include/macro depth (which
/// comes back down after each).
#[test]
fn render_limits_hold_at_their_edges() {
    let with = |bytes: usize| RenderLimits {
        max_output_bytes: bytes,
        ..RenderLimits::default()
    };
    let data = serde_json::json!({});
    assert!(render_with("abcde", data.clone(), with(5)).is_ok());
    assert!(render_with("abcdef", data.clone(), with(5)).is_err());
    assert!(render_with("{{ 0 }}", data.clone(), with(1)).is_ok());
    assert!(render_with("x{{ 0 }}", data.clone(), with(1)).is_err());

    let steps = |n: u64| RenderLimits {
        max_steps: n,
        ..RenderLimits::default()
    };
    let many = serde_json::json!({"xs": vec![0; 200]});
    assert!(render_with("{% for x in xs %}{% endfor %}", many.clone(), steps(100)).is_err());
    assert!(render_with("{% for x in xs %}{% endfor %}", many, steps(1000)).is_ok());
    assert!(
        render_with(
            "{% for i in range(500, 1000) %}{% endfor %}",
            data.clone(),
            steps(1000)
        )
        .is_ok()
    );
    // `range()` costs what the same loop over a context list costs.
    let ten = serde_json::json!({"xs": vec![0; 10]});
    for budget in 0..30 {
        assert_eq!(
            render_with(
                "{% for i in range(10) %}{% endfor %}",
                data.clone(),
                steps(budget)
            )
            .is_ok(),
            render_with("{% for i in xs %}{% endfor %}", ten.clone(), steps(budget)).is_ok(),
            "max_steps {budget}"
        );
    }

    let depth = RenderLimits {
        max_depth: 2,
        ..RenderLimits::default()
    };
    let chain = |levels: usize| {
        let mut set = TemplateSet::new();
        set.add("t0", "{% block b %}root{% endblock %}").unwrap();
        for level in 1..=levels {
            set.add(
                format!("t{level}"),
                &format!("{{% extends \"t{}\" %}}", level - 1),
            )
            .unwrap();
        }
        set.render(&format!("t{levels}"), &BTreeMap::new(), None, depth, false)
    };
    assert_eq!(chain(2).as_deref(), Ok("root"));
    assert!(chain(3).is_err());

    let mut set = TemplateSet::new();
    set.add("p", "p").unwrap();
    set.add("t", &"{% include \"p\" %}".repeat(5)).unwrap();
    set.add(
        "m",
        &format!(
            "{{% macro m() %}}x{{% endmacro %}}{}",
            "{{ m() }}".repeat(5)
        ),
    )
    .unwrap();
    assert_eq!(
        set.render("t", &BTreeMap::new(), None, depth, false)
            .as_deref(),
        Ok("ppppp")
    );
    assert_eq!(
        set.render("m", &BTreeMap::new(), None, depth, false)
            .as_deref(),
        Ok("xxxxx")
    );
}

/// `uses_fluent` finds a Fluent call in every body that can hold one.
#[test]
fn uses_fluent_looks_in_every_body() {
    let uses = |src: &str| {
        let mut set = TemplateSet::new();
        set.add("t.html", src).unwrap();
        set.uses_fluent()
    };
    assert!(!uses(
        "{% if a %}x{% elif b %}y{% else %}z{% endif %}{% for x in xs %}{% endfor %}"
    ));
    for src in [
        "{{ t(\"k\") }}",
        "{% if a %}{{ t(\"k\") }}{% endif %}",
        "{% if a %}x{% elif b %}{{ t(\"k\") }}{% endif %}",
        "{% if a %}x{% else %}{{ t(\"k\") }}{% endif %}",
        "{% for x in xs %}{{ t(\"k\") }}{% endfor %}",
        "{% for x in xs %}{% else %}{{ t(\"k\") }}{% endfor %}",
        "{% macro m() %}{{ caller() }}{% endmacro %}{% call m() %}{{ t(\"k\") }}{% endcall %}",
        "{% block b %}{{ t(\"k\") }}{% endblock %}",
        "{% macro m() %}{{ t(\"k\") }}{% endmacro %}",
    ] {
        assert!(uses(src), "{src}");
    }
}

#[test]
fn template_value_conversions() {
    assert!(TemplateValue::Null.is_null());
    assert!(!TemplateValue::Int(0).is_null());
    assert_eq!(TemplateValue::from(3i32), TemplateValue::Int(3));
    assert_eq!(TemplateValue::from(1.5f32), TemplateValue::Float(1.5));
}

/// bug_0280: a block nested in a block of its own name rendered itself until
/// the stack overflowed (cargo-fuzz `md`, Nightly 50267837377). A name
/// defined twice in one template is a syntax error, nested or not; a parent
/// and its child still define the same names (overrides).
#[test]
fn a_block_name_defined_twice_is_a_syntax_error() {
    for src in [
        "{% block a %}x{% block a %}y{% endblock %}{% endblock %}",
        "{% block a %}x{% endblock %}{% block a %}y{% endblock %}",
        "{% block a %}{% block b %}{% block a %}{% endblock %}{% endblock %}{% endblock %}",
    ] {
        let mut set = TemplateSet::new();
        assert_eq!(
            set.add("t.html", src).unwrap_err().kind,
            TemplateErrorKind::Syntax,
            "{src}"
        );
    }
    let mut set = TemplateSet::new();
    set.add(
        "base.html",
        "{% block a %}<{% block b %}B{% endblock %}>{% endblock %}",
    )
    .unwrap();
    set.add(
        "child.html",
        "{% extends \"base.html\" %}{% block b %}[{% block c %}C{% endblock %}]{% endblock %}",
    )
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
        "<[C]>"
    );
}

/// Block nesting counts against `max_depth`, like includes and calls.
#[test]
fn block_nesting_counts_toward_max_depth() {
    let mut set = TemplateSet::new();
    set.add(
        "t.html",
        "{% block a %}{% block b %}{% block c %}deep{% endblock %}{% endblock %}{% endblock %}",
    )
    .unwrap();
    let render = |max_depth| {
        set.render(
            "t.html",
            &BTreeMap::new(),
            None,
            RenderLimits {
                max_depth,
                ..RenderLimits::default()
            },
            true,
        )
    };
    assert_eq!(render(3).unwrap(), "deep");
    assert_eq!(
        render(2).unwrap_err().kind,
        TemplateErrorKind::LimitExceeded
    );
}
