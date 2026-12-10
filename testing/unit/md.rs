use super::*;

/// A fenced block with an info string closes again: the closing
/// check sat behind `fence.is_none()`, so everything after a
/// ```` ```rust ```` fence stayed verbatim and own-line statements
/// merged into one paragraph (the a=false render left an empty
/// paragraph behind). A bare fence opens too, so its statements stay
/// *inside* the code instead of executing.
#[test]
fn fences_close_and_statements_after_them_separate() {
    let render = |source: &str, json: &str| -> String {
        let html = to_html_template(source);
        let value: serde_json::Value = serde_json::from_str(json).unwrap();
        crate::template::test_render("md", &html, value).unwrap()
    };

    // After the closed fence, the statement is separated: `Shown`
    // keeps its own paragraph (no merged `<p>{% if %}…{% endif %}</p>`,
    // which renders an empty paragraph when `a` is false).
    let source = "```rust\nx\n```\n\n{% if a %}\nShown\n{% endif %}\n";
    let html = render(source, r#"{"a":true}"#);
    assert!(html.contains("<p class=\"markdown\">Shown</p>"), "{html}");
    let html = render(source, r#"{"a":false}"#);
    assert!(
        !html.contains("<p class=\"markdown\"></p>"),
        "the merged paragraph renders empty: {html}"
    );

    // A fence after prose, before the statement: the scanner jumps
    // to the first statement, so the fence line must be found on the
    // way (it used to be skipped, and the statements separated
    // inside the code). Rendered: the statements stay code (Tera
    // doesn't execute them), so "Shown" never becomes a paragraph.
    let source = "Intro\n\n```html\n{% if a %}\nShown\n{% endif %}\n```\n";
    let html = to_html_template(source);
    let code_at = html.find("<pre").expect("the fenced block: {html}");
    assert!(
        html[code_at..].contains("% if a %"),
        "the statements left the code: {html}"
    );
    let value: serde_json::Value = serde_json::from_str(r#"{"a":true}"#).unwrap();
    let rendered = crate::template::test_render("md", &html, value).unwrap();
    assert!(
        !rendered.contains("<p class=\"markdown\">Shown</p>"),
        "the statements executed outside the code: {rendered}"
    );

    // A bare fence opens too (Markdown semantics): its statements are
    // code, not executed — and no blank lines were inserted around
    // them (the old behavior split them, adding empty lines to the
    // code).
    let source = "```\ncode\n{% if a %}\nShown\n{% endif %}\n```\n";
    let html = render(source, r#"{"a":true}"#);
    assert!(!html.contains("<p class=\"markdown\">Shown</p>"), "{html}");
    let code_at = html.find("<code").expect("the code block: {html}");
    assert!(html[code_at..].contains("Shown"), "{html}");
    assert!(
        !html[code_at..].contains("code\n\n"),
        "blank lines were inserted into the code: {html}"
    );
}

/// A `{# … #}` comment with no backtick after it used to spin
/// forever: the code-span branch consumed nothing. Every shape
/// terminates, and the comment/text survive verbatim.
#[test]
fn a_comment_without_a_backtick_terminates() {
    let out = separate_statements("{# note #}\nHello\n");
    assert!(out.contains("{# note #}\n"), "{out}");
    assert!(out.contains("Hello"), "{out}");

    let out = separate_statements("Hi {# c #} there");
    assert!(out.contains("Hi {# c #} there"), "{out}");

    let out = separate_statements("{##}");
    assert!(out.contains("{##}"), "{out}");
}

/// A statement inside a code span still stays verbatim, whether or
/// not the span closes after it (an unterminated span runs to the
/// statement's end so the rest is processed normally).
#[test]
fn a_statement_between_backticks_stays_verbatim() {
    let out = separate_statements("use `{# c #}` here");
    assert!(out.contains("use `{# c #}` here"), "{out}");

    let out = separate_statements("use `{# c #} tail");
    assert!(out.contains("use `{# c #}"), "{out}");
    assert!(out.contains("tail"), "{out}");
}

/// CommonMark basics: headings, emphasis, lists; code blocks; images.
/// Every constructed element carries [`MARKDOWN_CLASS`].
#[test]
fn converts_the_document_basics() {
    let html = to_html("# Title\n\nplain *slanted* and **strong** text\n");
    assert!(html.contains("<h1 class=\"markdown\">Title</h1>"), "{html}");
    assert!(
        html.contains(
            "<p class=\"markdown\">plain <em class=\"markdown\">slanted</em> \
             and <strong class=\"markdown\">strong</strong> text</p>"
        ),
        "{html}"
    );
    let html = to_html("- one\n- two\n");
    assert!(html.contains("<li class=\"markdown\">one</li>"), "{html}");
    let html = to_html("```\ncode\n```\n");
    assert!(
        html.contains("<pre class=\"markdown\"><code>code\n</code></pre>"),
        "{html}"
    );
}

/// The enabled GFM extensions: tables and strikethrough.
#[test]
fn converts_tables_and_strikethrough() {
    let html = to_html("| a | b |\n|---|---|\n| 1 | 2 |\n");
    assert!(html.contains("<table class=\"markdown\">"), "{html}");
    assert!(html.contains("<td class=\"markdown\">2</td>"), "{html}");
    let html = to_html("~~gone~~\n");
    assert!(
        html.contains("<del class=\"markdown\">gone</del>"),
        "{html}"
    );
}

/// Raw HTML passes through, inline and (with blank lines around it)
/// block — a Markdown page may embed real UI, unclassed. (The blank
/// line ends the raw block, so the following Markdown paragraph is
/// constructed and classed.)
#[test]
fn passes_raw_html_through() {
    let html = to_html("before <span class=\"hl\">marked</span> after\n");
    assert!(
        html.contains("before <span class=\"hl\">marked</span> after"),
        "{html}"
    );
    let html = to_html("text\n\n<div data-on-click=\"buy\" class=\"action\">Buy</div>\n\ntail\n");
    assert!(
        html.contains("<div data-on-click=\"buy\" class=\"action\">Buy</div>"),
        "{html}"
    );
    assert!(html.contains("<p class=\"markdown\">tail</p>"), "{html}");
}

/// Statement separation reads code and lines as CommonMark does
/// (review_0003 G17/G18): a longer fence closer closes (the statements
/// after it separate instead of merging into a `<p>`), and a statement
/// after inline Tera on its line stays inline (it was split off, cutting
/// the paragraph in two).
#[test]
fn separation_follows_fences_and_lines() {
    let html = to_html_template("```\ncode\n````\n{% if a %}\nShown\n{% endif %}\n");
    assert!(
        html.contains("{% if a %}\n<p class=\"markdown\">Shown</p>"),
        "{html}"
    );
    let html = to_html_template("````\n```\n{% if a %}\n````\n");
    assert!(
        html.contains("<code>```\n{{ \"{\" }}% if a %}"),
        "a shorter closer doesn't close: {html}"
    );
    let html = to_html_template("Hello {# c #} {% if a %}\nShown\n{% endif %}\n");
    assert!(
        html.contains("<p class=\"markdown\">Hello {# c #} {% if a %}\nShown</p>"),
        "{html}"
    );
}

/// Indentation inside Tera blocks is the author's, not Markdown's
/// (review_0004 H11): an indented body converts like an unindented one —
/// it became an indented code block once separation put a blank line
/// after its statement. Relative indentation inside a body is kept, and
/// Tera shown inside a fence is code, not structure.
#[test]
fn indented_tera_bodies_are_not_code() {
    let html = to_html_template("{% if a %}\n    Some *text*\n{% endif %}\n");
    assert!(
        html.contains(r#"<p class="markdown">Some <em class="markdown">text</em></p>"#),
        "{html}"
    );
    assert!(!html.contains("<pre"), "{html}");
    // Nested blocks line up with their own statements.
    let html = to_html_template(
        "{% for x in xs %}\n    {% if x %}\n        - item {{ x }}\n    {% endif %}\n{% endfor %}\n",
    );
    assert!(
        html.contains(r#"<li class="markdown">item {{ x }}</li>"#),
        "{html}"
    );
    // Each `elif`/`else` segment dedents on its own.
    let html = to_html_template(
        "{% if a %}\n    A\n{% elif b %}\n      B\n{% else %}\n\tC\n{% endif %}\n",
    );
    for letter in ["A", "B", "C"] {
        assert!(
            html.contains(&format!(r#"<p class="markdown">{letter}</p>"#)),
            "{letter}: {html}"
        );
    }
    // Relative indentation inside the body is still Markdown's.
    let html = to_html_template("{% if a %}\n    Example:\n\n        code here\n{% endif %}\n");
    assert!(html.contains("<code>code here\n</code>"), "{html}");
    // A fence's content at column 0 doesn't pin the body's indentation.
    let html = to_html_template("{% if a %}\n    ```\ncode at 0\n    ```\n{% endif %}\n");
    assert!(html.contains("<code>code at 0\n</code>"), "{html}");
    // Tera inside a fence is a sample: untouched, still literal.
    let sample = "```\n{% if a %}\n    sample\n{% endif %}\n```\n";
    assert_eq!(dedent_blocks(sample).0, sample);
    // A raw body dedents, but its statements are text.
    let raw = "{% raw %}\n    {% if a %}\n        x\n    {% endif %}\n{% endraw %}\n";
    assert_eq!(
        dedent_blocks(raw).0,
        "{% raw %}\n{% if a %}\n    x\n{% endif %}\n{% endraw %}\n"
    );
}

/// Random token soup of Tera blocks, fences, backticks, tabs and
/// multi-byte text never panics the dedent or the conversion, and every
/// mapped code range is an ordered, in-bounds slice of the source on
/// character boundaries.
#[test]
fn dedent_survives_token_soup() {
    const TOKENS: [&str; 23] = [
        "{% if a %}",
        "{% endif %}",
        "{% else %}",
        "{% for x in y %}",
        "{% endfor %}",
        "{% raw %}",
        "{% endraw %}",
        "{% set x %}",
        "{% endset %}",
        "```",
        "~~~",
        "`",
        "    ",
        "\t",
        "\n",
        "\n\n",
        "é x",
        "{{ x }}",
        "<div class=\"a\">",
        "</div>",
        "<pre>",
        "</pre>",
        "<br>",
    ];
    let mut state: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..3000 {
        let length = (next() % 40) as usize;
        let source: String = (0..length)
            .map(|_| TOKENS[(next() % 23) as usize])
            .collect();
        let _ = to_html_template(&source);
        let mut last = 0;
        for range in template_code_ranges(&source) {
            assert!(
                range.start <= range.end && range.end <= source.len(),
                "{source:?}"
            );
            assert!(range.start >= last, "unordered: {source:?}");
            assert!(
                source.is_char_boundary(range.start) && source.is_char_boundary(range.end),
                "{source:?}"
            );
            last = range.start;
        }
    }
}

/// Raw HTML containers dedent like Tera blocks (review_0004 H11
/// follow-up, ADR 0025): an indented `<div>` body after a blank line was
/// an indented code block. Containers and Tera blocks nest in any order;
/// `<pre>`-like elements, void and self-closing tags, and lines holding
/// more than one tag aren't containers.
#[test]
fn indented_html_container_bodies_are_not_code() {
    let html = to_html_template("<div class=\"card\">\n\n    Some **text**\n\n</div>\n");
    assert!(
        html.contains(r#"<p class="markdown">Some <strong class="markdown">text</strong></p>"#),
        "{html}"
    );
    let html = to_html_template(
        "<section>\n\n    {% if a %}\n        <DIV class=\"x\">\n\n            - item\n\n        </div>\n    {% endif %}\n\n</section>\n",
    );
    assert!(html.contains(r#"<li class="markdown">item</li>"#), "{html}");
    assert!(!html.contains("<pre"), "{html}");
    // Whitespace is content in a <pre> (and its lines aren't structure).
    let pre = "<pre>\n    <div>\n        keep\n    </div>\n</pre>\n";
    assert_eq!(dedent_blocks(pre).0, pre);
    // Not containers: void, self-closing, comment, two tags on a line.
    for line in [
        "<br>",
        "<img src=\"a.png\">",
        "<x-icon />",
        "<!-- note -->",
        "<p>hi</p>",
    ] {
        assert!(block_tag(line).is_none(), "{line}");
    }
}

/// Offsets map back through the dedent: a code range found in the
/// dedented text lands on the same characters of the source.
#[test]
fn dedent_maps_offsets_back() {
    let source = "{% if a %}\n    text `code` here\n\t\tdeep `x`\n{% endif %}\n";
    let ranges = template_code_ranges(source);
    let texts: Vec<&str> = ranges.iter().map(|range| &source[range.clone()]).collect();
    assert_eq!(texts, ["`code`", "`x`"]);
}

/// Content can supply `MARKER` (plain U+0001-delimited text): a class-like
/// run inside another attribute's value with no closing `"` used to slice
/// past the end or inside a multi-byte character and panicked the loader
/// (review_0003 G04). The marker is dropped and the tag stays verbatim.
#[test]
fn crafted_markers_cannot_panic_inject_class() {
    let cases = [
        "\u{1}bevy-markup\u{1}<b data-x=' class=\"\u{e9}'>x</b>",
        "\u{1}bevy-markup\u{1}<b data-x=' class=\"'>x</b>",
        "\u{1}bevy-markup\u{1}<b data-x=' class=\"y\">x</b>",
    ];
    for case in cases {
        let html = std::panic::catch_unwind(|| to_html(case)).expect("no panic");
        assert!(
            html.contains("x</b>") || html.contains("</b>"),
            "{case}: {html}"
        );
        // The unclassed tag carries no injected class.
        assert!(
            !html.contains("class=\"markdown markdown\""),
            "{case}: {html}"
        );
    }
}

/// Entities survive: escaped text is not re-interpreted as markup
/// (`&lt;` stays an entity for `tl`/`decode_text`).
#[test]
fn keeps_entities_as_entities() {
    let html = to_html("a &lt;b&gt; c\n");
    assert!(
        html.contains("<p class=\"markdown\">a &lt;b&gt; c</p>"),
        "{html}"
    );
}

/// A one-line value gains a `<p>` wrapper: the walk reads fragments
/// through their content, so this is transparent.
#[test]
fn wraps_a_paragraph() {
    // The marker leaves the output mid-line, so pulldown prefixes the
    // first block with a newline.
    assert!(to_html("Hello").contains("<p class=\"markdown\">Hello</p>"));
}

/// Every constructed element carries [`MARKDOWN_CLASS`] — including
/// images (`img.markdown`) and links — while a raw-HTML `<img>` in the
/// same document passes through unclassed.
#[test]
fn constructed_elements_carry_the_class() {
    let html = to_html("![cat](../ui/cat.png)");
    assert!(
        html.contains("<img class=\"markdown\" src=\"../ui/cat.png\" alt=\"cat\" />"),
        "{html}"
    );

    let html = to_html("[text](page.md)");
    assert!(
        html.contains("<a class=\"markdown\" href=\"page.md\">text</a>"),
        "{html}"
    );

    let html = to_html("text\n\n<img class=\"seal\" src=\"cat.png\">\n");
    assert!(
        html.contains("<img class=\"seal\" src=\"cat.png\">"),
        "{html}"
    );
    assert!(
        !html.contains("class=\"markdown markdown\""),
        "no double class: {html}"
    );
}

/// A footnote definition already carries a class: `markdown` is
/// appended to the list, not a second attribute.
#[test]
fn appends_to_an_existing_class() {
    let html = to_html("text[^1]\n\n[^1]: the note\n");
    assert!(
        html.contains("class=\"footnote-definition markdown\""),
        "{html}"
    );
}

/// ADR 0020: a template's Tera syntax survives verbatim — a
/// pure-Tera paragraph passes unwrapped (no `<p>`, no class), inline
/// Tera inside text passes raw while the surrounding Markdown still
/// constructs and classes, and code is Tera-literal. Tera statements
/// sit on their own lines (like after a Tera expansion), so they never
/// shape Markdown structure.
#[test]
fn template_mode_passes_tera_through() {
    // A pure-Tera paragraph (Tera lines and the whitespace between
    // them): no wrapper, no class, raw syntax. Plain text between
    // statements becomes its own paragraph, as after a Tera expansion.
    let html = to_html_template("{% if score > 3 %}\n{% endif %}\n");
    assert!(!html.contains("<p"), "PURE = {html:?}");
    assert!(html.contains("{% if score > 3 %}"), "{html}");
    assert!(html.contains("{% endif %}"), "{html}");
    let html = to_html_template("{% if score > 3 %}\nshow it\n{% endif %}\n");
    assert!(html.contains("{% if score > 3 %}"), "MIXED = {html:?}");
    assert!(
        html.contains("<p class=\"markdown\">show it</p>"),
        "MIXED = {html:?}"
    );
    assert!(html.contains("{% endif %}"), "MIXED = {html:?}");

    // A block-level loop: the wrapper-free Tera lines bracket the
    // constructed Markdown.
    let html = to_html_template("{% for i in range(2) %}\n## Section {{ i }}\n{% endfor %}\n");
    assert!(html.contains("{% for i in range(2) %}"), "{html}");
    assert!(html.contains("{% endfor %}"), "{html}");
    assert!(
        html.contains("<h2 class=\"markdown\">Section {{ i }}</h2>"),
        "{html}"
    );

    // Inline Tera inside text: raw alongside constructed emphasis.
    let html = to_html_template("hello {{ name }}, *slanted*\n");
    assert!(
        html.contains("hello {{ name }}, <em class=\"markdown\">slanted</em>"),
        "INLINE = {html:?}"
    );

    // Code stays Tera-literal: a code span's `{{ x }}` is escaped
    // text, not passed through.
    let html = to_html_template("a `{{ x }}` span\n");
    assert!(html.contains("<code>"), "{html}");
    assert!(
        !html.contains("<p class=\"markdown\">{{ x }}</p>"),
        "{html}"
    );

    // The `to_html` path (values, not templates) converts Tera
    // looking text as text, as before.
    let html = to_html("hello {{ name }}\n");
    assert!(html.contains("hello {{ name }}"), "{html}");
    assert!(html.contains("<p class=\"markdown\">"), "{html}");
}

/// bug_0178 (UPSTREAM.md U13): pulldown-cmark 0.13.4's offset iterator
/// (`code_ranges`, `dedent_blocks`) panicked on a list item holding
/// only a link reference definition followed by a whitespace-only line
/// (`\u{0B}`); fixed upstream in 0.13.5 (pulldown-cmark#1021). A `.md`
/// template is user content: its conversion must never panic.
#[test]
fn a_refdef_only_list_item_before_a_blank_line_does_not_panic() {
    for source in [
        "- [a]: b\n\u{0B}",
        "+\t[<]:\u{FFFD}\n\u{0B}",
        "* [a]: b\n\u{0C}",
    ] {
        let html = to_html_template(source);
        assert!(
            !html.contains("[a]: b"),
            "the definition is not text: {html}"
        );
    }
}

/// Tera in a template (ADR 0020): a paragraph of only statements
/// passes through unwrapped; inline statements (inside a line, an
/// attribute value, a list item, a heading) stay inline and render
/// where they are; a code span/block is Tera-literal; and a raw
/// `{% raw %}` example in text doesn't break the template.
#[test]
fn tera_templates_survive_the_conversion() {
    // A pure-Tera paragraph: unwrapped.
    let html = to_html_template("{% if hd %}<p>hd</p>{% endif %}\n");
    assert!(html.contains("<p>hd</p>"), "{html}");
    // An inline statement inside an attribute value: no newlines.
    let html = to_html_template("<img src=\"{% if hd %}hd{% else %}sd{% endif %}.png\">\n");
    assert!(
        html.contains("src=\"{% if hd %}hd{% else %}sd{% endif %}.png\""),
        "{html}"
    );
    // A statement inside a list item, a heading and a table cell.
    let html = to_html_template("# Hello {% if a %}world{% endif %}\n");
    assert!(
        html.contains("<h1 class=\"markdown\">Hello {% if a %}world{% endif %}</h1>"),
        "{html}"
    );
    let html = to_html_template("* {% if a %}one{% endif %} item\n");
    assert!(
        html.contains("<li class=\"markdown\">{% if a %}one{% endif %} item</li>"),
        "{html}"
    );
    let html = to_html_template("| a | b |\n|---|---|\n| {% if a %}1{% endif %} | 2 |\n");
    assert!(html.contains("{% if a %}1{% endif %}"), "{html}");
    // A code span and a fenced block are Tera-literal: the converted
    // template contains no executable Tera from the code (`code_is_
    // teraliteral_when_rendered` pins the rendered result).
    let html = to_html_template("a `{{ x }}` span\n");
    assert!(html.contains("<code>"), "{html}");
    assert!(
        !html.contains("<code>{{ x }}</code>"),
        "the code's opener must not survive the conversion: {html}"
    );
    let html = to_html_template("```\nlet s = \"{%\"; // %}\n```\n");
    assert!(
        !html.contains("let s = \"{%\";"),
        "the fenced code's opener must not survive the conversion: {html}"
    );
    // A literal `{% raw %}` in text: Tera-literal via the code span...
    let html = to_html_template("text `{% raw %}` tail\n");
    assert!(
        !html.contains("<code>{% raw %}</code>"),
        "the raw opener must not survive the conversion: {html}"
    );
}

/// Code content renders verbatim (ADR 0020; R34): Tera never sees an
/// opener inside a code span or block, so `{{ x }}` stays `{{ x }}`
/// (not the variable), a fenced `{%`/`endraw`/unbalanced string is
/// literal, and prose Tera still executes.
#[test]
fn code_is_teraliteral_when_rendered() {
    let render = |source: &str, json: &str| -> String {
        let html = to_html_template(source);
        let value: serde_json::Value = serde_json::from_str(json).unwrap();
        crate::template::test_render("md", &html, value).unwrap()
    };

    let html = render("a `{{ x }}` span\n", r#"{"x":"VALUE"}"#);
    assert!(html.contains("<code>{{ x }}</code>"), "{html}");
    assert!(!html.contains("VALUE"), "{html}");

    let html = render("```\nlet s = \"{%\"; // %}\n{% endraw %}\n```\n", "{}");
    assert!(html.contains("let s = \"{%\"; // %}"), "{html}");
    assert!(html.contains("{% endraw %}"), "{html}");

    let html = render("text `{% raw %}` tail\n", "{}");
    assert!(html.contains("<code>{% raw %}</code>"), "{html}");

    // Inside a raw block Tera passes content through verbatim: the
    // code is NOT Tera-literalized (the escape braces would show as
    // `{{ "{" }}` garbage — review_0003 G07); Tera's raw ends even
    // inside a code fence (its scan is textual), so the code after
    // the endraw is literalized again.
    let html = render(
        "{% raw %}\n\n```\n{{ x }}\n```\n\n{% endraw %}\n\n`{{ x }}`\n",
        r#"{"x":"VALUE"}"#,
    );
    assert!(html.contains("<code>{{ x }}</code>"), "{html}");
    assert!(!html.contains("{{ \"\""), "{html}");
    assert!(!html.contains("VALUE"), "{html}");
    assert_eq!(html.matches("{{ x }}").count(), 2, "{html}");

    // Prose Tera still executes; only code is literal.
    let html = render("hello {{ name }}, code `{{ name }}`\n", r#"{"name":"Ada"}"#);
    assert!(html.contains("hello Ada"), "{html}");
    assert!(html.contains("<code>{{ name }}</code>"), "{html}");
}

/// bug_0263: MiniJinja's `macro`, `call`, `with`, and `autoescape` block
/// tags dedent their indented bodies instead of turning them into
/// CommonMark indented code blocks.
#[test]
fn bug_0263_minijinja_block_tags_dedent() {
    let render = |source: &str, json: &str| -> String {
        let html = to_html_template(source);
        let value: serde_json::Value = serde_json::from_str(json).unwrap();
        crate::template::test_render("md", &html, value).unwrap()
    };

    let macro_and_call = "\
{% macro card(title) %}
    **{{ title }}**
{% endmacro %}
{% macro box() %}
<div>{{ caller() }}</div>
{% endmacro %}
{{ card(title) }}
{% call box() %}
    Some **bold** text
{% endcall %}
";
    let html = render(macro_and_call, r#"{"title":"Hello"}"#);
    assert!(
        !html.contains("<pre"),
        "macro/call turned into code block: {html}"
    );
    assert!(
        html.contains(r#"<strong class="markdown">Hello</strong>"#),
        "{html}"
    );
    assert!(
        html.contains(r#"<strong class="markdown">bold</strong>"#),
        "{html}"
    );

    let fluent_block = "\
{% t \"missing-key\" who=text %}
    **{{ text }}**
{% endt %}
";
    let html = render(fluent_block, r#"{"text":"Safe"}"#);
    assert!(
        !html.contains("<pre"),
        "fluent block turned into code block: {html}"
    );
    assert!(
        html.contains(r#"<strong class="markdown">Safe</strong>"#),
        "{html}"
    );
}

proptest::proptest! {
    /// bug_0263: any indented template block tag body dedents as Markdown,
    /// never as an indented `<pre><code>` block.
    #[test]
    fn bug_0263_indented_minijinja_blocks_never_become_code_blocks(
        tag in proptest::sample::select(vec![
            ("macro m()", "endmacro"),
            ("call m()", "endcall"),
            ("t \"k\"", "endt"),
            ("if true", "endif"),
            ("for x in items", "endfor"),
            ("block b", "endblock"),
        ]),
        indent in 4usize..=12,
        word in "[a-zA-Z]{2,8}",
    ) {
        let pad = " ".repeat(indent);
        let src = format!("{{% {} %}}\n{pad}**{word}**\n{{% {} %}}\n", tag.0, tag.1);
        let html = to_html_template(&src);
        proptest::prop_assert!(!html.contains("<pre"), "{:?} -> {:?}", src, html);
        proptest::prop_assert!(html.contains(&format!(r#"<strong class="markdown">{word}</strong>"#)), "{:?} -> {:?}", src, html);
    }
}

/// Regression: a raw HTML block containing `{% raw %}`/`{% endraw %}` keeps its
/// HTML tags unescaped while still tracking raw-block depth for subsequent code.
#[test]
fn raw_html_block_with_raw_tag_keeps_html_unescaped() {
    let md = "<div>{% raw %}{{ literal }}{% endraw %}</div>\n\n`{{ eval_me }}`";
    let html = to_html_template(md);
    assert!(
        html.contains("<div>{% raw %}{{ literal }}{% endraw %}</div>"),
        "HTML tags inside raw HTML block were escaped: {html}"
    );
    assert!(!html.contains("&lt;div&gt;"), "escaped <div>: {html}");
}

/// Dedenting, case by case: tabs advance to the next multiple of four;
/// lines inside a fence don't set the shared indent (and a fence closes
/// only on a bare run as long as its opener); an all-blank body keeps its
/// whitespace; a `<pre>` body is verbatim; bodies nest down to
/// `MAX_DEDENT_DEPTH` levels below the top (17 deep), no further.
#[test]
fn dedent_cases() {
    for (source, expected) in [
        (
            "{% if a %}\n \tx\n    y\n{% endif %}\n",
            "{% if a %}\nx\ny\n{% endif %}\n",
        ),
        (
            "{% if a %}\n\t\tx\n\t\ty\n{% endif %}\n",
            "{% if a %}\nx\ny\n{% endif %}\n",
        ),
        (
            "{% if a %}\n    ```\n  code\n    ```\n  more\n{% endif %}\n",
            "{% if a %}\n  ```\ncode\n  ```\nmore\n{% endif %}\n",
        ),
        (
            "{% if a %}\n   ```\n  ```x\n   ```\n   text\n{% endif %}\n",
            "{% if a %}\n```\n```x\n```\ntext\n{% endif %}\n",
        ),
        (
            "{% if a %}\n   \n{% endif %}\n",
            "{% if a %}\n   \n{% endif %}\n",
        ),
        (
            "<div>\n  <pre>\n      <div>\n          x\n      </div>\n  </pre>\n</div>\n",
            "<div>\n<pre>\n    <div>\n        x\n    </div>\n</pre>\n</div>\n",
        ),
    ] {
        assert_eq!(dedent_blocks(source).0, expected, "{source:?}");
    }
    let nested = |levels: usize| {
        let mut s = String::new();
        for i in 0..levels {
            s += &format!("{}{{% if a %}}\n", "  ".repeat(i));
        }
        s += &format!("{}x\n", "  ".repeat(levels));
        for i in (0..levels).rev() {
            s += &format!("{}{{% endif %}}\n", "  ".repeat(i));
        }
        let out = dedent_blocks(&s).0;
        out.lines().find(|l| l.trim() == "x").unwrap().to_owned()
    };
    assert_eq!(nested(MAX_DEDENT_DEPTH + 1), "x");
    assert_eq!(nested(MAX_DEDENT_DEPTH + 2), "  x");
}

/// Own-line HTML tags that open blocks: a name of letters, digits and
/// `-` starting with a letter, then whitespace or `>`.
#[test]
fn html_block_tags() {
    assert!(matches!(block_tag("<my-el>"), Some(BlockTag::Open(_))));
    assert!(matches!(
        block_tag("<div class=\"a\">"),
        Some(BlockTag::Open(_))
    ));
    for line in ["<1a>", "<a_b>", "<div;>", "<br>", "<div/>", "<div><b>"] {
        assert!(block_tag(line).is_none(), "{line}");
    }
}

/// Statements and comments alone on a line get blank lines around them;
/// inline ones stay; code ranges map back to the source through the
/// inserted lines and the dedent.
#[test]
fn separation_and_code_ranges() {
    for (source, expected) in [
        (
            "a\n{% if a %}\nb\n{% endif %}\n",
            "a\n\n{% if a %}\n\nb\n\n{% endif %}\n\n",
        ),
        (
            "x {% if a %}y{% endif %}\n{# c #}\nz",
            "x {% if a %}y{% endif %}\n\n{# c #}\n\nz",
        ),
        (
            "a {% if x %}{% endif %}\n{% if y %}\nb\n{% endif %}",
            "a {% if x %}{% endif %}\n\n{% if y %}\n\nb\n\n{% endif %}\n",
        ),
    ] {
        assert_eq!(separate_statements(source), expected, "{source:?}");
    }
    for source in [
        "{% if a %}\n`x`\n{% endif %}\n",
        "{% if a %}\n    `x`\n    {% if b %}\n        `y`\n    {% endif %}\n{% endif %}\n",
    ] {
        let spans: Vec<&str> = template_code_ranges(source)
            .iter()
            .map(|r| &source[r.clone()])
            .collect();
        assert!(
            spans
                .iter()
                .all(|span| span.starts_with('`') && span.ends_with('`')),
            "{source:?}: {spans:?}"
        );
        assert!(!spans.is_empty());
    }
}

/// Conversion details: code blocks decode the references pulldown keeps
/// (then escape once), text doesn't; template runs pass through whole
/// (strings holding closers included), a multi-line comment paragraph
/// too; inline code is template-literal except inside `raw`; an element
/// with its own class gets `markdown` added to it.
#[test]
fn conversion_details() {
    assert_eq!(
        to_html("```\n&lt;b&gt;\n```\n\n`&lt;i&gt;` and a &amp;lt; b\n"),
        "\n<pre class=\"markdown\"><code>&lt;b&gt;\n</code></pre>\n\n<p class=\"markdown\"><code>&lt;i&gt;</code> and a &amp;lt; b</p>\n"
    );
    assert_eq!(
        to_html_template("text {{ \"}}\" }} and {% if b %}x{% endif %} y {# c #} z\n"),
        "\n<p class=\"markdown\">text {{ \"}}\" }} and {% if b %}x{% endif %} y {# c #} z</p>\n"
    );
    assert_eq!(to_html_template("{# a\nb #}\n"), "{# a\nb #}");
    assert_eq!(
        to_html_template("{% raw %}\n`{{ x }}`\n{% endraw %}\n"),
        "{% raw %}\n<p class=\"markdown\"><code>{{ x }}</code></p>\n{% endraw %}"
    );
    assert_eq!(
        to_html_template("`{{ x }}`\n"),
        "\n<p class=\"markdown\"><code>{{ \"{\" }}{{ \"{\" }} x }}</code></p>\n"
    );
    assert!(
        to_html("a[^1]\n\n[^1]: note\n")
            .contains("<div class=\"footnote-definition markdown\" id=\"1\">")
    );
}

/// Separation with comments only, statements after inline ones and
/// statements closing on a later line; code ranges that start inside
/// a dedented line's remaining indentation; `raw` bodies dedent but
/// nothing inside them opens a block (`pre` bodies stay verbatim);
/// template runs by kind (comments ignore strings).
#[test]
fn separation_dedent_and_runs_edge_cases() {
    for (source, expected) in [
        ("text\n{# note #}\nmore", "text\n\n{# note #}\n\nmore"),
        (
            "a {{ v }}\n{% if b %}\nc\n{% endif %}\n",
            "a {{ v }}\n\n{% if b %}\n\nc\n\n{% endif %}\n\n",
        ),
        (
            "{% if a %}x{% endif %} y\nz {% if b %}\n{% endif %}",
            "{% if a %}x{% endif %} y\nz {% if b %}\n\n{% endif %}\n",
        ),
        (
            "a\nb {% if c %}\n{% if d %}\ne\n{% endif %}{% endif %}",
            "a\nb {% if c %}\n\n{% if d %}\n\ne\n{% endif %}{% endif %}",
        ),
        (
            "ab\ncd {% if a %}{% endif %}\nef\n{% if b %}\n",
            "ab\ncd {% if a %}{% endif %}\nef\n\n{% if b %}\n\n",
        ),
        // The second statement's line is its own: text follows it there.
        (
            "{% if a %}\n{% endif %} tail",
            "\n{% if a %}\n\n{% endif %} tail",
        ),
    ] {
        assert_eq!(separate_statements(source), expected, "{source:?}");
    }
    // Dedented by 2, the line keeps 6 spaces: the code block's content
    // starts 2 spaces into them, which are the source's spaces 6 and 7.
    let source = "{% if a %}\n  x\n\n        code\n{% endif %}\n";
    let spans: Vec<&str> = template_code_ranges(source)
        .into_iter()
        .map(|r| &source[r])
        .collect();
    assert_eq!(spans, ["  code\n"]);
    for (source, expected) in [
        (
            "<pre>\n  {% if a %}\n    x\n  {% endif %}\n</pre>\n",
            "<pre>\n  {% if a %}\n    x\n  {% endif %}\n</pre>\n",
        ),
        (
            "{% raw %}\n  {% if a %}\n    x\n  {% endif %}\n{% endraw %}\n",
            "{% raw %}\n{% if a %}\n  x\n{% endif %}\n{% endraw %}\n",
        ),
        (
            "{% if q %}\n  {% raw %}\n    {% if a %}\n      x\n    {% endif %}\n  {% endraw %}\n{% endif %}\n",
            "{% if q %}\n{% raw %}\n{% if a %}\n  x\n{% endif %}\n{% endraw %}\n{% endif %}\n",
        ),
        // Inside `raw` an `endif` is text: it doesn't close `if q`.
        (
            "{% if q %}\n  {% raw %}\n    {% endif %}\n  {% endraw %}\n  y\n{% endif %}\n",
            "{% if q %}\n{% raw %}\n{% endif %}\n{% endraw %}\ny\n{% endif %}\n",
        ),
    ] {
        assert_eq!(dedent_blocks(source).0, expected, "{source:?}");
    }
    for (text, runs) in [
        ("{% if a %}x", &[(true, "{% if a %}"), (false, "x")][..]),
        (
            "ab {{ x }} cd",
            &[(false, "ab "), (true, "{{ x }}"), (false, " cd")],
        ),
        (
            "ab {{ \"}}\" }} cd",
            &[(false, "ab "), (true, "{{ \"}}\" }}"), (false, " cd")],
        ),
        (
            "ab {# \"#}\" x #} cd",
            &[(false, "ab "), (true, "{# \"#}"), (false, "\" x #} cd")],
        ),
        (
            "ab {% \"%}\" %} cd",
            &[(false, "ab "), (true, "{% \"%}\" %}"), (false, " cd")],
        ),
        ("abc {% x", &[(false, "abc "), (true, "{% x")]),
        // A closer right after the opener ends the run there.
        (
            "abcdef {{}} x {{ y }}",
            &[
                (false, "abcdef "),
                (true, "{{}}"),
                (false, " x "),
                (true, "{{ y }}"),
            ],
        ),
    ] {
        assert_eq!(tera_runs(text), runs, "{text:?}");
    }
}

/// The padding bound: a delimiter row's `-`s (an upper bound on its
/// columns, less the one every row keeps) × the lines after it, the
/// largest over lines holding `|`; `\r` breaks lines too.
#[test]
fn table_padding_is_bounded_by_dashes_times_later_lines() {
    assert_eq!(table_padding_bound(""), 0);
    assert_eq!(table_padding_bound("no table\n-----\nhere\n"), 0);
    // `-|-|-`: 3 dashes, 2 padded at most; 3 lines after (the last empty).
    assert_eq!(table_padding_bound("a|b|c\n-|-|-\nx\ny\n"), 2 * 3);
    assert_eq!(table_padding_bound("a|b|c\r-|-|-\rx\ry"), 2 * 2);
    // The largest delimiter row counts, wherever it is.
    // 4 dashes (3 padded) × 2 later lines.
    assert_eq!(table_padding_bound("|-|\nx\n|-|-|-|-|\nx\n"), 3 * 2);
    assert_eq!(table_padding_bound("|-|-|\n\n\n\n\n"), 5);
}

/// Text whose bound reaches `MAX_TABLE_PADDING` converts without table
/// support, in the conversion and the code scan alike; below it, tables
/// convert as before.
#[test]
fn text_that_could_pad_past_the_limit_converts_without_tables() {
    let table = "| a | b |\n|---|---|\n| `x` | y |\n";
    assert!(to_html(table).contains("<table"), "{}", to_html(table));
    assert_eq!(options_for(table), OPTIONS);

    // 1025 dashes × 256 later lines: 1024 × 256 = 2¹⁸.
    let at_limit = format!("{table}|{}|\n{}", "-".repeat(1025), "\n".repeat(255));
    assert_eq!(table_padding_bound(&at_limit), MAX_TABLE_PADDING);
    assert_eq!(options_for(&at_limit), OPTIONS - Options::ENABLE_TABLES);
    let html = to_html(&at_limit);
    assert!(!html.contains("<table"), "{html}");
    // The code span still converts, and the scan finds it in both cases.
    assert!(html.contains("<code"), "{html}");
    assert_eq!(code_ranges(table).len(), 1);
    assert_eq!(code_ranges(&at_limit).len(), 1);

    let below = format!("{table}|{}|\n{}", "-".repeat(1025), "\n".repeat(254));
    assert_eq!(options_for(&below), OPTIONS);
}

/// The plain-paragraph fast path in `to_html` matches `convert(_, false)`
/// verbatim across tricky ASCII, punctuation, ordered-list prefixes, PUA
/// stand-ins, and Unicode inputs.
#[test]
fn plain_paragraph_fast_path_matches_pulldown() {
    let cases = [
        "",
        " ",
        "a",
        "42 items in slot 42",
        "one item in slot 1",
        "Row 12: Alice (active) - 100%, 'quoted'; $5 @home /path?a=1",
        "1. ordered",
        "123) ordered",
        "123456789. ordered",
        "1234567890. too long",
        "1.no-space",
        " leading space",
        "trailing space ",
        "\u{00A0}nbsp\u{00A0}",
        "héllo wörld 🌍 \u{200F}rtl\u{200E}",
        "stand-in \u{F72A}foo\u{F72A}",
        "# heading",
        "- item",
        "+ item",
        "> quote",
        "= eq",
        "a *b* c",
        "a _b_ c",
        "a `b` c",
        "a [b](c)",
        "a &amp; b",
        "a \"b\" c",
        "a <b",
        "a ~b~ c",
        "a | b",
        "a [^1]",
        "a\nb",
        "a\0b",
    ];
    for case in cases {
        assert_eq!(
            to_html(case),
            convert(case, false),
            "fast path diverged on {case:?}"
        );
    }
    // Pseudo-random fuzz check across printable ASCII + Unicode + control chars.
    let alphabet: Vec<char> = (0x20u8..=0x7eu8)
        .map(char::from)
        .chain(['\n', '\r', '\t', '\u{00A0}', 'é', '中', '🦀', '\u{F72A}'])
        .collect();
    let mut seed = 0x1234_5678_9abc_def0u64;
    let mut next = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed
    };
    for _ in 0..2000 {
        let len = (next() as usize) % 32;
        let mut s = String::new();
        for _ in 0..len {
            let idx = (next() as usize) % alphabet.len();
            s.push(alphabet[idx]);
        }
        assert_eq!(
            to_html(&s),
            convert(&s, false),
            "fast path diverged on generated {s:?}"
        );
    }
}
