use super::normalize_self_closing as norm;
use super::*;

/// ADR 0053: all historical DAG-amplification and unbounded-filter attack
/// payloads (`bug_0253`, `bug_0256`, `bug_0258`, `bug_0265`) are rejected
/// at compile time — zero runtime allocation, zero fuel tricks needed.
#[test]
fn amplification_payloads_rejected_at_compile_time() {
    let hostile = [
        // bug_0253: lazy sequence repetition
        "{{ [1] * 100000000 }}",
        "{{ [[1] * 100000000] * 100000000 }}",
        "{{ {'a': [1] * 6000000} }}",
        // bug_0256: tojson(5E13) indent amplification
        "{{ [1] | tojson(5E13) }}",
        "{{ {'a': 1} | tojson(indent=50000000000000) }}",
        // bug_0258: container-of-strings serialization + format + join
        "{% set s = 'x' * 50000 %}{{ ([s] * 600) | json | length }}",
        "{% set s = 'x' * 50000 %}{{ ([s] * 600) | pprint | length }}",
        "{{ ('%(a)65535d' * 500) | format(a=1) | length }}",
        "{{ ['a', 'b'] | join('-') }}",
        // bug_0265: exponential tuple / string doubling via set + ~
        "{% set a = 'x' %}{% set a = a ~ a %}{{ a }}",
        "{% set a = (1, 2) %}{% set a = (a, a, a, a) %}{{ a }}",
        "{% set ns = namespace(s='x') %}{% for i in range(50) %}{% set ns.s = ns.s ~ ns.s %}{% endfor %}",
    ];
    for source in hostile {
        let mut set = TemplateSet::new();
        let err = set.add("t.html", source).expect_err(source);
        assert_eq!(
            err.kind,
            crate::tpl::TemplateErrorKind::Syntax,
            "{source}: {err}"
        );
    }
}

/// ADR 0053: deep expressions and deeply nested blocks fail at compile time
/// without overflowing a 2 MB worker thread (bug_0182).
#[test]
fn deep_templates_rejected_safely_on_small_stack() {
    let handle = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(|| {
            let deep = [
                format!("{{{{ n{} }}}}", " - n".repeat(500)),
                format!("{{{{ n{} }}}}", ".x".repeat(500)),
                format!("{{{{ n{} }}}}", "[0]".repeat(500)),
                format!("{{{{ {}n{} }}}}", "(".repeat(200), ")".repeat(200)),
                format!(
                    "{}hi{}",
                    "{% if a %}".repeat(100),
                    "{% endif %}".repeat(100)
                ),
            ];
            for source in deep {
                let mut set = TemplateSet::new();
                let err = set.add("t.html", &source).expect_err("must reject");
                assert_eq!(
                    err.kind,
                    crate::tpl::TemplateErrorKind::LimitExceeded,
                    "{err}"
                );
            }
        })
        .unwrap();
    handle.join().unwrap();
}

/// bug_0185: what `tl` misreads gets a space; nothing else changes.
#[test]
fn self_closing_tags_get_the_space_tl_needs() {
    for (html, expected) in [
        ("<p>A<br/>B</p>", "<p>A<br />B</p>"),
        (
            "<svg><rect/><g><path/></g></svg>",
            "<svg><rect /><g><path /></g></svg>",
        ),
        ("<input disabled/>", "<input disabled />"),
        (
            "<input type=\"text\" disabled/>",
            "<input type=\"text\" disabled />",
        ),
        // Already parsed right, or not a tag name / attribute name.
        ("<br />", "<br />"),
        ("<rect width=\"1\"/>", "<rect width=\"1\"/>"),
        ("<a href=/x/>link</a>", "<a href=/x/>link</a>"),
        ("<a title=\"a/>b\">x</a>", "<a title=\"a/>b\">x</a>"),
        ("<!-- <b/> -->text a/> b", "<!-- <b/> -->text a/> b"),
        ("1 </> 2 < b/>", "1 </> 2 < b/>"),
        // A quoted value may hold `>` (either quote); spaces around `=`.
        ("<a t=\"x>y\" b/>", "<a t=\"x>y\" b />"),
        ("<a t='x>y' b/>", "<a t='x>y' b />"),
        ("<a t = \"x>y\" b/>", "<a t = \"x>y\" b />"),
        ("<a t=\"a b/>\" c/>", "<a t=\"a b/>\" c />"),
        ("<a h=x b/>", "<a h=x b />"),
        // A comment anywhere is skipped whole.
        ("a<!-- <b/> --><br/>", "a<!-- <b/> --><br />"),
        ("aaaaaaaaaa<!--x--><br/>", "aaaaaaaaaa<!--x--><br />"),
        // Cut off: left as is.
        ("<b", "<b"),
        ("<a h=x", "<a h=x"),
        ("<a t=\"x", "<a t=\"x"),
        ("<!-- <b/>", "<!-- <b/>"),
    ] {
        assert_eq!(norm(html), expected, "{html}");
    }
    assert!(matches!(
        norm("<p>plain</p>"),
        std::borrow::Cow::Borrowed(_)
    ));
}

/// Every tag `tl` closes after normalizing: the second paragraph is a
/// sibling, not nested in a `br/`.
#[test]
fn a_self_closing_tag_no_longer_swallows_the_document() {
    for html in [
        "<p>A<br/>B</p><p>C</p>",
        "<p>A <b/> B</p><p>C</p>",
        "<svg><rect/></svg><p>C</p>",
    ] {
        let document = super::HtmlDocument::parse(html.to_owned()).unwrap();
        let dom = document.dom();
        let tops: Vec<String> = dom
            .children()
            .iter()
            .filter_map(|handle| handle.get(dom.parser())?.as_tag())
            .map(|tag| tag.name().as_utf8_str().into_owned())
            .collect();
        assert_eq!(tops.len(), 2, "{html}: top-level tags {tops:?}");
        assert!(
            !tops.iter().any(|name| name.contains('/')),
            "{html}: {tops:?}"
        );
    }
}

/// The scanners are linear (review_0003 G14: they used to re-find each
/// stop needle, or re-scan the line, per statement — a 320 KB template
/// cost seconds to load). Asserted as *scaling*, not wall time (review_0004
/// H09: a 2 s bound passed a quadratic rewrite at 1.25 s): 4× the input
/// may cost at most 8× the time — linear is ~4×, quadratic ~16× — best of
/// three runs each, so machine speed and load cancel out.
/// review_0005 I04: each `&#` scanned to the next `;` (or the end of the
/// text) before checking the digit bound, so a text of `&#` references
/// without terminators decoded in O(n²) — on every render. Kept for the
/// dependency that decodes now (ADR 0036). Scaling, not wall time: 4×
/// the input may cost at most 8× (best of three).
#[test]
fn entity_decoding_stays_linear_without_terminators() {
    use std::time::{Duration, Instant};
    let best = |text: &str| {
        (0..3)
            .map(|_| {
                let start = Instant::now();
                std::hint::black_box(decode_text(text));
                start.elapsed()
            })
            .min()
            .unwrap()
    };
    for (shape, unit) in [("numeric", "&#1"), ("hex", "&#x1"), ("named", "&am")] {
        let (small, large) = (best(&unit.repeat(10_000)), best(&unit.repeat(40_000)));
        assert!(
            large < small * 8 + Duration::from_millis(5),
            "decode_text scales superlinearly on {shape}: 10k {small:?}, 40k {large:?}"
        );
    }
}

#[test]
fn scanners_stay_linear_on_pathological_input() {
    use std::time::{Duration, Instant};
    let path = AssetPath::from("p.md");
    let best = |text: &str, run: &dyn Fn(&str)| -> Duration {
        (0..3)
            .map(|_| {
                let start = Instant::now();
                run(text);
                start.elapsed()
            })
            .min()
            .unwrap()
    };
    let resolve = |text: &str| drop(resolve_references(&path, text, false));
    let separate = |text: &str| drop(md::separate_statements(text));
    // Deeply nested, indented blocks: the dedent re-reads each body per
    // level (review_0004 H11), bounded by its depth cap.
    let nested = |count: usize| {
        let open: String = (0..count)
            .map(|depth| format!("{}{{% if a %}}\n", " ".repeat(depth % 40)))
            .collect();
        let close: String = (0..count)
            .rev()
            .map(|depth| format!("{}{{% endif %}}\n", " ".repeat(depth % 40)))
            .collect();
        format!("{open}text\n{close}")
    };
    for (shape, small, large) in [
        (
            "expressions",
            "{{ x }}\n".repeat(10_000),
            "{{ x }}\n".repeat(40_000),
        ),
        ("code spans", "`c`\n".repeat(10_000), "`c`\n".repeat(40_000)),
        (
            "own-line statements",
            "{% if a %}x{% endif %}\n".repeat(10_000),
            "{% if a %}x{% endif %}\n".repeat(40_000),
        ),
        (
            "one line of inline statements",
            "{% if a %}x{% endif %} ".repeat(10_000),
            "{% if a %}x{% endif %} ".repeat(40_000),
        ),
        (
            "deeply nested indented blocks",
            nested(1_000),
            nested(4_000),
        ),
        (
            "raw blocks without an end",
            "{% raw %}{{ ".repeat(10_000),
            "{% raw %}{{ ".repeat(40_000),
        ),
        (
            "an unclosed tag",
            format!("{{{{ {}", "\"a\" ".repeat(10_000)),
            format!("{{{{ {}", "\"a\" ".repeat(40_000)),
        ),
    ] {
        for (scanner, run) in [
            ("resolve_references", &resolve as &dyn Fn(&str)),
            ("separate_statements", &separate),
        ] {
            let (small_time, large_time) = (best(&small, run), best(&large, run));
            assert!(
                large_time < small_time * 8 + Duration::from_millis(20),
                "{scanner} scales superlinearly on {shape}: 10k {small_time:?}, 40k {large_time:?}"
            );
        }
    }
}

use proptest::prelude::*;

/// Text dense in markup characters and entity look-alikes (`&lt;`
/// typed as text), plus arbitrary characters.
const MARKUP_TEXT: &str = "(?s)(&lt;|&gt;|&amp;|&quot;|&#39;|[<>&\"';# a-z]|.){0,24}";

/// An unclosed `{{` or `{%` past the start is copied as written and
/// the scan goes on after it.
#[test]
fn unclosed_openers_are_copied_as_written() {
    let path = AssetPath::parse("ui/main.html").clone_owned();
    for source in ["ab {{ x", "abc {% x", "abcd {{ {% include \"a.html\" %}"] {
        let (out, _) = resolve_references(&path, source, false).unwrap();
        assert_eq!(
            out,
            source.replace("\"a.html\"", "\"ui/a.html\""),
            "{source:?}"
        );
    }
}

/// References resolve like URLs from the template's directory and are
/// rewritten to the resolved path; other tags and text stay as written.
#[test]
fn references_resolve_relative_to_the_template() {
    let path = AssetPath::parse("ui/pages/main.html").clone_owned();
    let source = r#"{% extends "base.html" %}{%- include '../lib/ui.html' -%}
{% include "/shared/foot.html" %}{% if include %}{{ "include" }}{% endif %}{% block x %}{% endblock %}"#;
    let (out, references) = resolve_references(&path, source, false).unwrap();
    assert_eq!(
        references
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["ui/pages/base.html", "ui/lib/ui.html", "shared/foot.html"]
    );
    assert_eq!(
        out,
        r#"{% extends "ui/pages/base.html" %}{%- include 'ui/lib/ui.html' -%}
{% include "shared/foot.html" %}{% if include %}{{ "include" }}{% endif %}{% block x %}{% endblock %}"#
    );
    let embedded = AssetPath::parse("embedded://app/ui/main.html").clone_owned();
    let (_, references) =
        resolve_references(&embedded, r#"{% include "part.html" %}"#, false).unwrap();
    assert_eq!(references[0].to_string(), "embedded://app/ui/part.html");
}

/// The scanner's edge cases: an unmatched backtick run is text (it
/// used to skip to EOF, dropping later includes), a fence at the
/// file's start closes (it never did), and a `"{#"` inside a Tera
/// string — in a tag or an expression — is not a comment (it
/// swallowed everything to the next `#}` or to EOF).
#[test]
fn scanner_edge_cases_keep_later_references() {
    let markdown = AssetPath::parse("main.md").clone_owned();
    let (_, references) =
        resolve_references(&markdown, "It`s here\n{% include \"a.md\" %}\n", false).unwrap();
    assert_eq!(references.len(), 1);

    let (_, references) = resolve_references(
        &markdown,
        "```rust\nx\n```\n{% include \"a.md\" %}\n",
        false,
    )
    .unwrap();
    assert_eq!(references.len(), 1);

    let html = AssetPath::parse("main.html").clone_owned();
    let (out, references) = resolve_references(
        &html,
        "{% set x = \"{#\" %}\n{% include \"a.html\" %}\n",
        false,
    )
    .unwrap();
    assert_eq!(references.len(), 1);
    assert!(out.contains("x = \"{#\""), "the tag is verbatim: {out}");

    let (out, references) = resolve_references(
        &html,
        "{% include \"a.html\" %}{{ \"{#\" }}{% include \"b.html\" %}\n",
        false,
    )
    .unwrap();
    assert_eq!(references.len(), 2, "{references:?}");
    assert!(out.contains("{{ \"{#\" }}"), "{out}");
}

/// Each of the five references Tera's autoescaping emits decodes to its
/// character. Catches a dropped or misspelled entry (e.g. `&#x27;`
/// instead of `&#39;`), which would show raw entities in the UI.
#[test]
fn decodes_the_five_escapes() {
    assert_eq!(
        decode_text("&lt;b&gt; &quot;x&quot; &#39;y&#39; &amp;"),
        "<b> \"x\" 'y' &"
    );
}

/// Decoding undoes exactly one level of escaping: an escaped entity
/// (`&amp;lt;`, what Tera emits for a literal `&lt;`) becomes the entity
/// text, not the character. Catches decoding `&amp;` before the others
/// (or decoding repeatedly), which turns authored `&lt;` into `<`.
#[test]
fn decodes_one_level_only() {
    for decode in [decode_text, decode_attribute] {
        assert_eq!(decode("&amp;lt;"), "&lt;");
        assert_eq!(decode("&amp;amp;"), "&amp;");
        assert_eq!(decode("&amp;quot;&amp;#39;"), "&quot;&#39;");
    }
}

/// Known references decode; unknown ones stay verbatim; the spec's
/// legacy forms decode without `;` in text but not where an attribute
/// value continues with an alphanumeric or `=` (ADR 0036; Chrome agrees,
/// the `text_props` vector). The one-level rule keeps a partial decode
/// from re-decoding (`&amp;nbsp;` reads `&nbsp;`, not the space).
#[test]
fn references_decode_as_the_spec_says() {
    // (input, as text, as an attribute value)
    for (input, text, attribute) in [
        ("&nbsp;", "\u{a0}", "\u{a0}"),
        ("&#169;", "©", "©"),
        ("&#x3C;", "<", "<"),
        ("&NotEqualTilde;", "\u{2242}\u{338}", "\u{2242}\u{338}"), // two code points
        ("a & b", "a & b", "a & b"),
        ("&unknown;", "&unknown;", "&unknown;"),
        ("&;", "&;", "&;"),
        // Legacy names without `;`: decoded, except in an attribute
        // where an alphanumeric or `=` follows.
        ("&lt", "<", "<"),
        ("&copy2", "©2", "&copy2"),
        ("?a=1&copy=2", "?a=1©=2", "?a=1&copy=2"),
        ("&notit;", "¬it;", "&notit;"),
        // Numeric references without `;` decode in both.
        ("&#39", "'", "'"),
        // Invalid code points read U+FFFD (0, surrogates, past the top).
        ("&#0;", "\u{FFFD}", "\u{FFFD}"),
        ("&#xD800;", "\u{FFFD}", "\u{FFFD}"),
        ("&#x110000;", "\u{FFFD}", "\u{FFFD}"),
        // The C1 controls read their Windows-1252 replacements.
        ("&#151;", "\u{2014}", "\u{2014}"),
        // Digits only: a sign is no reference.
        ("&#+65;", "&#+65;", "&#+65;"),
        ("&#x41;&#66;", "AB", "AB"),
    ] {
        assert_eq!(decode_text(input), text, "text {input:?}");
        assert_eq!(decode_attribute(input), attribute, "attribute {input:?}");
    }
}

/// Nothing to decode borrows: most values (class names, ids, text)
/// have no `&`.
#[test]
fn decoding_borrows_without_references() {
    assert!(matches!(decode_text("plain text"), Cow::Borrowed(_)));
    assert!(matches!(decode_attribute("card wide"), Cow::Borrowed(_)));
}

/// Output past `max_output_bytes` fails the render, at the write that
/// crosses it (bug_0220). Step limits and call-depth limits bound work too.
#[test]
fn rendered_output_is_bounded() {
    let template = |source: &str, limits: RenderLimits| {
        let mut set = TemplateSet::new();
        set.add("t.html", source).unwrap();
        HtmlTemplate {
            set,
            name: "t.html".to_owned(),
            limits,
            autoescape: true,
        }
    };
    let high_steps = RenderLimits {
        max_steps: 50_000_000,
        max_output_bytes: MAX_RENDERED_BYTES,
        max_depth: 32,
    };
    let loops = |n: usize| {
        template(
            &format!(
                "{{% for i in range({n}) %}}{{% for j in range({n}) %}}xxxx{{% endfor %}}{{% endfor %}}"
            ),
            high_steps,
        )
    };
    // 4 × 2 100² = 17.6 MB.
    let err = loops(2100)
        .render_source(&TemplateContext::new())
        .expect_err("over the limit");
    assert_eq!(err.kind, crate::tpl::TemplateErrorKind::LimitExceeded);
    assert!(err.to_string().contains("max_output_bytes"), "{err}");
    // 4 × 2 000² = 16 MB, just under 16 MiB.
    let ok = loops(2000).render_source(&TemplateContext::new()).unwrap();
    assert_eq!(ok.len(), 16_000_000);
    // Step limit stops a tight loop quickly.
    let err = template(
        "{% for i in range(1000000) %}x{% endfor %}",
        RenderLimits {
            max_steps: 500,
            ..RenderLimits::default()
        },
    )
    .render_source(&TemplateContext::new())
    .expect_err("over step limit");
    assert_eq!(err.kind, crate::tpl::TemplateErrorKind::LimitExceeded);
    // Other errors stay what they were.
    let err = template("{{ missing }}", RenderLimits::default())
        .render_source(&TemplateContext::new())
        .expect_err("undefined");
    assert_eq!(err.kind, crate::tpl::TemplateErrorKind::Undefined);
}

/// Concatenated text of every raw node in `document`, decoded.
fn decoded_text(document: &HtmlDocument) -> String {
    let dom = document.dom();
    dom.nodes()
        .iter()
        .filter_map(|node| match node {
            tl::Node::Raw(text) => Some(decode_text(text.as_utf8_str()).into_owned()),
            _ => None,
        })
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// Any string from a template variable (`.html` name → autoescaping)
    /// reads back verbatim after `tl` parsing and `decode_text`.
    #[test]
    fn rendered_variables_round_trip(s in MARKUP_TEXT) {
        let mut set = TemplateSet::new();
        set.add("t.html", "<p>{{ s }}</p>").unwrap();
        let template = HtmlTemplate {
            set,
            name: "t.html".to_owned(),
            limits: RenderLimits::default(),
            autoescape: true,
        };
        let context = TemplateContext::new().with("s", &s);
        let document = template.render(&context).unwrap();
        prop_assert_eq!(document.dom().query_selector("p").unwrap().count(), 1);
        prop_assert_eq!(decoded_text(&document), s);
    }

    /// Arbitrary strings passed through `json(v=s)` and `obj | json`
    /// survive HTML escaping + `decode_text` + `serde_json::from_str`.
    #[test]
    fn json_output_round_trips_proptest(s in MARKUP_TEXT) {
        let mut set = TemplateSet::new();
        set.add("t.html", "{{ json(v=s) }}").unwrap();
        let template = HtmlTemplate {
            set,
            name: "t.html".to_owned(),
            limits: RenderLimits::default(),
            autoescape: true,
        };
        let context = TemplateContext::new().with("s", &s);
        let html = template.render_source(&context).unwrap();
        let decoded = decode_text(&html);
        let parsed = parse_attribute_json(&decoded).unwrap();
        prop_assert_eq!(parsed["v"].as_str(), Some(s.as_str()));
    }
}

/// The DOM outline indents each level by two spaces, skips blank text
/// (formatting whitespace between tags), quotes text, and shows a
/// translated element's translation (or error) instead of its children.
#[test]
fn outline_size_is_bounded() {
    let limit = MAX_OUTLINE_BYTES + OUTLINE_TRUNCATED.len();
    // Deep (2 × 20 000² / 2 = 400 MB of indent unbounded, bug_0244),
    // wide, and one long line cut inside a multi-byte character.
    for source in [
        "<b>".repeat(20_000),
        "<i></i>".repeat(600_000),
        format!("<p>x{}</p>", "é".repeat(MAX_OUTLINE_BYTES)),
    ] {
        let outline = HtmlDocument::parse(source)
            .unwrap()
            .outline(&LocalizedText::default());
        assert!(outline.len() <= limit, "{} bytes", outline.len());
        assert!(outline.ends_with(OUTLINE_TRUNCATED));
    }
    // An outline that fits has no note.
    let outline = HtmlDocument::parse("<p>short</p>".to_owned())
        .unwrap()
        .outline(&LocalizedText::default());
    assert_eq!(outline, "p\n  \"short\"\n");
}

#[test]
fn outline_indents_levels_and_shows_translations() {
    let document = HtmlDocument::parse(
        "<div class=\"a\">\n  <p>Hi <b>there</b></p>\n  <p data-l10n-id=\"t\">x</p>\n  <p data-l10n-id=\"e\">y</p>\n</div>".to_owned(),
    )
    .unwrap();
    let paragraphs: Vec<tl::NodeHandle> = document.dom().query_selector("p").unwrap().collect();
    let mut localized = LocalizedText::default();
    localized
        .0
        .insert(paragraphs[1], Ok("Translated".to_owned()));
    localized.0.insert(paragraphs[2], Err("missing".to_owned()));
    let expected = "\
div class=\"a\"
  p
    \"Hi\"
    b
      \"there\"
  p data-l10n-id=\"t\"
    l10n \"Translated\"
  p data-l10n-id=\"e\"
    l10n error: missing
";
    assert_eq!(document.outline(&localized), expected);
}

/// `aria-*` (and every other) attribute shows verbatim in the outline:
/// the debug view surfaces accessibility attributes without the
/// pipeline interpreting them. (Attribute order in `tl` is a map
/// iteration, so assert per attribute, not on the whole line.)
#[test]
fn outline_shows_aria_attributes() {
    let document = HtmlDocument::parse(
        "<button aria-label=\"Close\" aria-disabled=\"true\" data-on-click=\"close\">X</button>"
            .to_owned(),
    )
    .unwrap();
    let outline = document.outline(&LocalizedText::default());
    let line = outline.lines().next().unwrap();
    assert!(line.starts_with("button"), "{line}");
    assert!(line.contains("aria-label=\"Close\""), "{line}");
    assert!(line.contains("aria-disabled=\"true\""), "{line}");
    assert!(line.contains("data-on-click=\"close\""), "{line}");
    assert_eq!(outline.lines().nth(1).unwrap(), "  \"X\"");
}

/// Error messages include every `source()` in the chain (Tera puts the
/// useful detail — the missing variable — in a source).
#[test]
fn error_chain_includes_all_sources() {
    #[derive(Debug)]
    struct Layer(&'static str, Option<Box<Layer>>);
    impl std::fmt::Display for Layer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.0)
        }
    }
    impl std::error::Error for Layer {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.1.as_deref().map(|layer| layer as _)
        }
    }
    let error = Layer(
        "render failed",
        Some(Box::new(Layer(
            "in t.html",
            Some(Box::new(Layer("unknown variable `x`", None))),
        ))),
    );
    assert_eq!(
        error_chain(&error),
        "render failed: in t.html: unknown variable `x`"
    );
}

/// Comments, raw blocks and — in Markdown — fenced code blocks and
/// inline code spans protect their content: an include inside them is
/// copied verbatim and not resolved (a commented-out include of a
/// deleted file must not fail the load; bug_0067). In an `.html` file
/// backticks are text: an include between them is still a reference.
#[test]
fn comments_raw_and_code_are_not_references() {
    let markdown = AssetPath::parse("page.md").clone_owned();
    for source in [
        r#"{# {%- include "gone.html" -%} #}"#,
        r#"{% raw %}{% include "gone.html" %}{% endraw %}"#,
        "```html\n{% include \"gone.html\" %}\n```",
        r#"`{% include "gone.html" %}`"#,
    ] {
        let (out, references) = resolve_references(&markdown, source, false).unwrap();
        assert!(references.is_empty(), "{source:?}: {references:?}");
        assert_eq!(out, source, "{source:?}: rewritten");
    }
    let html = AssetPath::parse("page.html").clone_owned();
    let (_, references) =
        resolve_references(&html, r#"`{% include "part.html" %}`"#, false).unwrap();
    assert_eq!(references.len(), 1, "{references:?}");
}

/// Regression (found by the `md` fuzz target): an unclosed `{%` inside an
/// unclosed `{% raw %}` (including trailing multi-byte UTF-8 or `{%}`) used
/// to slice `source[at + 2..source.len() - 2]` and panic on an inverted
/// range or mid-character boundary.
#[test]
fn unclosed_raw_tag_does_not_panic() {
    let md = AssetPath::parse("page.md").clone_owned();
    for source in [
        "{% raw %}{%",
        "{% raw %}{%\n",
        "{% raw %}{% \u{FFFD}",
        "{% raw %}{%}",
        "{% raw %}{% foo \u{1F600}",
        "{#}",
    ] {
        let (out, references) = resolve_references(&md, source, false).unwrap();
        assert!(references.is_empty(), "{source:?}: {references:?}");
        assert_eq!(out, source, "{source:?}: rewritten");
    }
    // `{% {% endraw %}` still closes the raw block so later includes resolve.
    let src = r#"{% raw %}{% {% endraw %}{% include "part.md" %}"#;
    let (_, refs) = resolve_references(&md, src, false).unwrap();
    assert_eq!(refs.len(), 1, "{refs:?}");
}

/// bug_0087: an include escaping the asset root is refused unless the
/// app's `AssetPlugin::unapproved_path_mode` is `Allow`.
#[test]
fn includes_outside_the_root_follow_the_unapproved_mode() {
    let path = AssetPath::from("pages/page.html");
    let source = r#"{% include "../../outside.html" %}"#;
    assert!(resolve_references(&path, source, false).is_err());
    let (out, references) = resolve_references(&path, source, true).unwrap();
    assert_eq!(references.len(), 1, "{references:?}");
    assert!(references[0].is_unapproved(), "{out}");
}

/// Includes naming a network source fail the load (review_0003 G19:
/// with Bevy's `http`/`https` features a template reached the network);
/// other sources stay usable.
#[test]
fn remote_includes_are_refused() {
    let path = AssetPath::from("page.html");
    for remote in ["https://evil.example/x.html", "HTTP://evil.example/x.html"] {
        let source = format!(r#"{{% include "{remote}" %}}"#);
        assert!(
            resolve_references(&path, &source, false).is_err(),
            "{remote}"
        );
    }
    let (_, references) = resolve_references(
        &path,
        r#"{% include "embedded://crate/part.html" %}"#,
        false,
    )
    .unwrap();
    assert_eq!(references[0].to_string(), "embedded://crate/part.html");
}

/// `json(k=v)` and `| json` print JSON that survives autoescaping and the
/// attribute's entity decoding unchanged, whatever the string holds
/// (bug_0128: emoji sequences, combining accents, control characters).
#[test]
fn json_filter_round_trips_any_string() {
    let render = |template: &str, value: &str| {
        let html = test_render(
            "t.html",
            template,
            serde_json::json!({ "s": value, "obj": { "v": value, "n": 2 } }),
        )
        .unwrap();
        decode_text(&html).into_owned()
    };
    for value in [
        "Ada \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}",
        "Jose\u{301}",
        "bell\u{7} nul\u{0}",
        "quotes \" ' and <tags> & \\u{41}",
        "",
    ] {
        for template in [r#"{{ json(v=s, n=2) }}"#, r#"{{ obj | json }}"#] {
            let json = render(template, value);
            let parsed =
                parse_attribute_json(&json).unwrap_or_else(|err| panic!("{json:?}: {err}"));
            assert_eq!(parsed["v"], value, "{template}: {json:?}");
            assert_eq!(parsed["n"], 2, "numbers stay numbers (plural selectors)");
        }
    }
}

/// The scanner's code protection is pulldown's: the shapes the
/// hand-written fence/indent/backtick rules got wrong (review_0003 G17,
/// review_0004 H04) — a dropped real include fails the render ("Unknown
/// template"), a code sample taken for a reference fails the load
/// (NotFound). Each case states what CommonMark makes of the include.
#[test]
fn scanner_code_is_commonmark_code() {
    let path = AssetPath::from("page.md");
    let resolve = |source: &str| {
        resolve_references(&path, source, false)
            .map(|(_, refs)| refs.iter().map(|r| r.to_string()).collect::<Vec<_>>())
            .unwrap()
    };
    let real = vec!["real.md".to_owned()];
    let none = Vec::<String>::new();
    for (shape, source, expected) in [
        (
            "lazy continuation",
            "Intro\n    {% include \"real.md\" %}\n",
            &real,
        ),
        (
            "list item paragraph",
            "- item\n\n    {% include \"real.md\" %}\n",
            &real,
        ),
        (
            "tab-indented code",
            "Intro\n\n\t{% include \"gone.md\" %}\n",
            &none,
        ),
        (
            "escaped backticks",
            "\\`{% include \"real.md\" %}\\`\n",
            &real,
        ),
        (
            "longer fence closer",
            "```\ncode\n````\n\n{% include \"real.md\" %}\n",
            &real,
        ),
        (
            "shorter fence closer",
            "````\n```\n{% include \"gone.md\" %}\n````\n",
            &none,
        ),
        (
            "fence in a quote",
            "> ```\n> {% include \"gone.md\" %}\n> ```\n",
            &none,
        ),
        (
            "fence in a list",
            "- item\n\n  ```\n  {% include \"gone.md\" %}\n  ```\n",
            &none,
        ),
        (
            "double-backtick span",
            "``a ` {% include \"gone.md\" %} ``\n",
            &none,
        ),
        (
            "unclosed span",
            "a ` b\n\n{% include \"real.md\" %}\n",
            &real,
        ),
        // Indentation inside a Tera block isn't Markdown (review_0004
        // H11): this body line is a paragraph, so the include runs.
        (
            "indented block body",
            "{% if a %}\n    see {% include \"real.md\" %}\n{% endif %}\n",
            &real,
        ),
    ] {
        assert_eq!(&resolve(source), expected, "{shape}");
    }
}

/// Malformed attribute JSON is an error, not a crash (a backslash before
/// a non-ASCII character once panicked the removed escape rewrite).
#[test]
fn malformed_attribute_json_is_an_error() {
    assert!(parse_attribute_json("{\"a\": \"\\u{41}\\é\"}").is_err());
    assert!(parse_attribute_json("{\"a\": ").is_err());
}

/// The scanner's code protection agrees with pulldown on the shapes G13
/// found: a fence after prose, indented code, whitespace-control raw
/// variants, code spans across blank lines (their content is scanned),
/// and raw blocks holding quotes (the endraw scan is plain). Fails when
/// the scanner's protection is reverted.
#[test]
fn scanner_protects_code_like_pulldown() {
    let path = AssetPath::from("page.md");
    let resolve = |source: &str| {
        resolve_references(&path, source, false)
            .map(|(_, refs)| refs.iter().map(|r| r.to_string()).collect::<Vec<_>>())
    };
    // Protected content: the include inside is not a reference.
    assert_eq!(
        resolve("Intro\n\n~~~\n{% include \"gone.md\" %}\n~~~").unwrap(),
        Vec::<String>::new(),
        "a fence after prose protects"
    );
    assert_eq!(
        resolve("Intro\n\n    {% include \"gone.md\" %}\n").unwrap(),
        Vec::<String>::new(),
        "indented code protects"
    );
    assert_eq!(
        resolve("{%raw-%}\n{% include \"gone.md\" %}\n{% endraw -%}").unwrap(),
        Vec::<String>::new(),
        "the whitespace-control raw variant protects"
    );
    assert_eq!(
        resolve("{% raw %}{% it's %}{% endraw %}{% include \"real.html\" %}").unwrap(),
        vec!["real.html".to_owned()],
        "a quote inside a raw block doesn't swallow the endraw"
    );
    // Unprotected: the span's content is scanned.
    assert_eq!(
        resolve("a `\n\n b {% include \"gone.md\" %} c ` d").unwrap(),
        vec!["gone.md".to_owned()],
        "a code span can't span a blank line"
    );
}

/// The scanner copies comments and unclosed tags past their openers
/// wherever they start, and a Markdown code span ending right at a tag
/// leaves the tag live.
#[test]
fn references_after_comments_and_code() {
    let html = AssetPath::parse("main.html").clone_owned();
    let pad = "a".repeat(20);
    let refs = |path: &AssetPath<'static>, source: &str| {
        let (_, references) = resolve_references(path, source, false).unwrap();
        references
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        refs(&html, &format!("{pad}{{#x#}}{{% include \"y.html\" %}}")),
        ["y.html"]
    );
    assert_eq!(
        refs(
            &html,
            &format!("{pad}{{% include \"y.html\" %}}{{% include \"z.html\" %}}")
        ),
        ["y.html", "z.html"]
    );
    assert_eq!(
        refs(&html, &format!("{pad}{{{{ x {{% include \"y.html\" %}}")),
        ["y.html"]
    );
    let markdown = AssetPath::parse("main.md").clone_owned();
    assert_eq!(refs(&markdown, "`x`{% include \"a.md\" %}"), ["a.md"]);
}

/// A reference cycle is reported from the node it re-enters, and found
/// through nodes already finished.
#[test]
fn reference_cycles_name_their_members() {
    let edges = |pairs: &[(&str, &str)]| {
        let mut map: HashMap<String, Vec<String>> = HashMap::new();
        for (from, to) in pairs {
            map.entry((*from).to_owned())
                .or_default()
                .push((*to).to_owned());
        }
        map
    };
    assert_eq!(
        reference_cycle("a", &edges(&[("a", "b"), ("b", "c"), ("c", "b")])).as_deref(),
        Some("b → c → b")
    );
    assert_eq!(
        reference_cycle("a", &edges(&[("a", "b"), ("b", "a")])).as_deref(),
        Some("a → b → a")
    );
    assert_eq!(
        reference_cycle("a", &edges(&[("a", "b"), ("a", "c"), ("c", "b")])),
        None
    );
}

/// Only markup files autoescape; a template without a Fluent call says
/// so; the limits reach the loaders' shared copy at startup and on change.
#[test]
fn template_settings() {
    for (name, markup) in [
        ("a.html", true),
        ("a.htm", true),
        ("a.md", true),
        ("a.markdown", true),
        ("a.txt", false),
        ("a.css", false),
    ] {
        assert_eq!(is_markup_extension(name), markup, "{name}");
    }
    let mut set = TemplateSet::new();
    set.add("t.html", "{{ x }}").unwrap();
    let template = HtmlTemplate {
        set,
        name: "t.html".to_owned(),
        limits: RenderLimits::default(),
        autoescape: true,
    };
    assert!(!template.uses_fluent());

    let mut app = App::new();
    let limits = HtmlTemplateLimits {
        max_steps: 7,
        max_output_bytes: 8,
        max_depth: 9,
    };
    app.insert_resource(limits);
    let shared = SharedTemplateLimits::default();
    app.insert_resource(shared.clone());
    sync_template_limits_now(app.world());
    assert_eq!(shared.get().max_steps, 7);
    assert_eq!(shared.get().max_output_bytes, 8);
    assert_eq!(shared.get().max_depth, 9);
    app.add_systems(Update, sync_template_limits);
    app.world_mut()
        .resource_mut::<HtmlTemplateLimits>()
        .max_steps = 70;
    app.update();
    assert_eq!(shared.get().max_steps, 70);
}
