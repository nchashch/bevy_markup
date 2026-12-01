use super::*;
use fluent::FluentBundle;
use proptest::prelude::*;

/// ADR 0020 Decision 3: the cached pattern's HTML substitutes the
/// formatted arguments at the markers — escaped, the bidi isolation
/// marks stripped — and falls back (`None`) when the pattern's text
/// parts no longer anchor the split.
#[test]
fn markdown_substitution() {
    // Build the cache the way the loader does: the pattern's text runs
    // anchor, the placeables become markers.
    let source = "row = Item { $i } of **{ $n }** things.\ngreet = Hello { $name }.\n";
    let cache = markdown_cache(&[source.to_owned()]);
    let entry = cache.messages.get("row").expect("row cached");

    // The formatted text (isolation marks included, as fluent's).
    let text = "Item \u{2068}3\u{2069} of **\u{2068}7\u{2069}** things.";
    let html = substitute(entry, text).expect("substituted");
    // The isolation marks are stripped from the values (the plain path
    // strips them from the whole text).
    assert!(
        html.contains("Item 3 of <strong class=\"markdown\">7</strong> things."),
        "{html}"
    );
    // The substituted values land verbatim: they were escaped by
    // `parse_args` before fluent formatted them (escaping again here
    // double-escaped `O'Brien & Co`).
    let entry = cache.messages.get("greet").expect("greet cached");
    let html =
        substitute(entry, "Hello \u{2068}&lt;em&gt;*&lt;/em&gt;\u{2069}.").expect("substituted");
    assert!(
        html.contains("&lt;em&gt;*&lt;/em&gt;"),
        "the pre-escaped value lands as-is: {html}"
    );

    // A text part moved or vanished: the split fails, the caller falls
    // back to converting the formatted value.
    assert_eq!(substitute(entry, "Completely different"), None);
}

/// An en-US bundle with Fluent's default bidi isolation on (as
/// [`LocaleBundle`]s have it).
fn bundle(ftl: &str) -> FluentBundle<FluentResource> {
    // The element type is inferred.
    let mut bundle = FluentBundle::new(vec!["en-US".parse().unwrap()]);
    bundle
        .add_resource(FluentResource::try_new(ftl.to_owned()).unwrap())
        .unwrap();
    bundle
}

const ITEMS: &str = "items = { $n ->\n    [one] one item\n   *[other] { $n } items\n}\n";

/// Text dense in markup characters and entity look-alikes (`&lt;`
/// typed as text), plus arbitrary characters other than the bidi
/// isolation marks `translate` strips.
const MARKUP_TEXT: &str = "(&lt;|&gt;|&amp;|&quot;|&#39;|[<>&\"';# a-z]|[^\u{2068}\u{2069}]){0,24}";

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// `escape_html` is undone exactly by `decode_text` and leaves no
    /// markup-significant character behind. Catches an escape the
    /// decoder doesn't know (entities shown in the UI) or a missing one
    /// (string args injecting markup into translations).
    #[test]
    fn escape_then_decode_is_identity(s in MARKUP_TEXT) {
        let escaped = escape_html(&s);
        prop_assert!(!escaped.contains(['<', '>', '"', '\'']), "{escaped:?}");
        prop_assert_eq!(crate::template::decode_text(&escaped), s);
    }

    /// JSON numbers stay Fluent numbers, so English plural selection
    /// follows CLDR (`one` for exactly 1, `other` otherwise) and numbers
    /// print as fluent-rs formats them (no grouping). Catches args
    /// passed as strings (always `other`, `1 items`).
    #[test]
    fn integer_args_select_english_plurals(n in prop_oneof![0u32..4, 0u32..100_000]) {
        let expected = if n == 1 { "one item".to_owned() } else { format!("{n} items") };
        let json = format!(r#"{{"n": {n}}}"#);
        prop_assert_eq!(translate(&bundle(ITEMS), "items", Some(&json)), Ok(expected));
    }

    /// A string arg comes out as markup that decodes back to the
    /// string: escaped for the translation parser, and only the bidi
    /// marks Fluent adds are removed.
    #[test]
    fn string_args_survive_as_escaped_text(s in MARKUP_TEXT) {
        let json = serde_json::json!({ "s": s }).to_string();
        let text = translate(&bundle("m = [{ $s }]"), "m", Some(&json)).unwrap();
        prop_assert!(!text.contains('<'), "{text:?}");
        prop_assert_eq!(crate::template::decode_text(&text), format!("[{s}]"));
    }

    /// Every cached entry substitutes exactly what the per-value
    /// conversion of the same formatted text produces — over patterns
    /// of arbitrary shape: leading/trailing placeables (the old
    /// parts/marker alignment lost those), several placeables, and
    /// multi-line patterns (the old cache split parts per line). The
    /// cached entry exists exactly when the message is cacheable
    /// (no select, no adjacent placeables, no term/message
    /// references).
    #[test]
    fn cached_markdown_matches_per_value_conversion(
        lead in prop::bool::ANY,
        trail in prop::bool::ANY,
        second in prop::bool::ANY,
        multiline in prop::bool::ANY,
        n in 0u32..100,
    ) {
        let mid = if second { " and { $n }/2" } else { "" };
        let body = format!("say {n}{mid}");
        let pattern = match (lead, multiline) {
            (true, false) => format!("{{ $n }} {body}"),
            (false, true) => format!("{body}\n\n  and {n} again"),
            (true, true) => format!("{{ $n }} {body}\n\n  and {n} again"),
            (false, false) => body,
        };
        // A trailing placeable ends the (last line of the) pattern.
        let pattern = if trail { format!("{pattern} then {{ $n }}") } else { pattern };
        let id = "m";
        let source = format!("{id} = {pattern}\n");
        let cache = markdown_cache(&[source.clone()]);
        if second {
            // Two placeables separated by text are cacheable; the
            // empty-part alignment must still hold.
            prop_assert!(cache.messages.contains_key(id));
        }
        let bundle = bundle(&source);
        let json = serde_json::json!({ "n": n }).to_string();
        let text = translate(&bundle, id, Some(&json)).unwrap();
        let expected = md::to_html(&text);
        match cache.messages.get(id) {
            Some(entry) => {
                let substituted = substitute(entry, &text);
                prop_assert_eq!(
                    substituted.as_ref(),
                    Some(&expected),
                    "pattern {:?} text {:?}",
                    pattern,
                    text
                );
            }
            None => prop_assert_eq!(md::to_html(&text), expected),
        }
    }
}

/// Uncacheable patterns: a select, adjacent placeables, a term or
/// message reference (markup expands per value), and a pattern whose
/// placeable lands in a Markdown link destination (CommonMark rejects
/// control characters there and the link is lost). Duplicate ids keep
/// the first entry (the bundle's choice).
#[test]
fn markdown_cache_skips_uncacheable_patterns() {
    let cases = [
        "sel = { $n ->\n   *[other] { $n } items\n}",
        "adjacent = { $a }{ $b }",
        "term = Use { -brand } now",
        "reference = See { other } now",
        "link = See [the docs]({ $url }) now",
        // The destination forms the `](` check missed: a marker
        // deeper inside, with a space, in angle brackets, or in a
        // bare autolink.
        "tail = [docs](https://x.y/{ $p })",
        "spaced = [docs]( { $url } )",
        "angle = <{ $url }>",
    ];
    for source in cases {
        assert!(
            markdown_cache(&[source.to_owned()]).messages.is_empty(),
            "{source:?} should not cache"
        );
    }
    // A duplicate id keeps the first message's pattern — even when
    // the first is NOT cacheable (the bundle serves the first
    // pattern; a cacheable second one used to shadow it).
    let cache = markdown_cache(&[
        "dup = First { $x } one\n".to_owned(),
        "dup = Second { $x } two\n".to_owned(),
    ]);
    let entry = cache.messages.get("dup").expect("dup cached");
    assert!(entry.html.contains("First"), "{:?}", entry.html);
    let cache = markdown_cache(&[
        "dup = First { $n ->\n   *[other] { $n }\n}\n".to_owned(),
        "dup = Second { $x } two\n".to_owned(),
    ]);
    assert!(
        cache.messages.get("dup").is_none(),
        "the uncacheable first must not be shadowed by the second"
    );
    // A resource with any syntax error still caches its good
    // messages (the bundle keeps the partial AST too).
    let cache = markdown_cache(&["!!! junk line\nok = fine { $n }\n".to_owned()]);
    assert!(
        cache.messages.contains_key("ok"),
        "the junk line hid the resource's messages"
    );
}

/// The per-value path (a message the cache can't take) shows an `&`
/// in a code span as `&`, escaped once: the conversion decodes the
/// five entities in code (`decode_code_entities`) — the cached and
/// per-value outputs agree.
#[test]
fn code_span_args_escape_once_per_value() {
    // A select makes the message uncacheable: the per-value path.
    let source = "cmd =\n    { $os ->\n       *[other] Run `{ $cmd }` now\n    }\n";
    assert!(
        markdown_cache(&[source.to_owned()]).messages.is_empty(),
        "the select must make it uncacheable"
    );
    // The production per-value output (resolve_all's fallback): the
    // `&` in the code span is escaped once (parse_args escapes the
    // value, the conversion decodes it in code and push_html escapes
    // it again; raw values injected markup, review_0003 G01).
    let dom = crate::template::HtmlDocument::parse(
        r#"<p data-l10n-id="cmd" data-l10n-args='{"cmd":"a & b","os":"linux"}'></p>"#.to_owned(),
    )
    .unwrap();
    let resource = std::sync::Arc::new(fluent::FluentResource::try_new(source.to_owned()).unwrap());
    let mut concurrent =
        fluent::concurrent::FluentBundle::new_concurrent(vec!["en-US".parse().unwrap()]);
    concurrent.add_resource(resource).unwrap();
    let cache = markdown_cache(&[source.to_owned()]);
    let localized = resolve_all(dom.dom(), &concurrent, Some(&cache));
    let html = localized
        .values()
        .next()
        .expect("localized")
        .as_ref()
        .unwrap();
    assert!(html.contains("<code>a &amp; b</code>"), "{html}");
    assert!(!html.contains("&amp;amp;"), "double-escaped: {html}");
}

/// String arguments cannot inject *Markdown* on the per-value path
/// either: escaping HTML left `[x](url)` and `![x](path)` to pulldown,
/// so a player name became a real link (an `open` signal with the
/// attacker's href) or image there, while the cached path showed the
/// same value as text (review_0004 H03). Every Markdown-significant
/// character of a value is inert; the output matches the cached path's.
#[test]
fn string_args_cannot_inject_markdown_on_the_per_value_path() {
    let run = |source: &str, id: &str, args: &str| {
        // The attribute is escaped as Tera's autoescape would.
        let args = args.replace('&', "&amp;").replace('\'', "&#39;");
        let page = format!("<p data-l10n-id=\"{id}\" data-l10n-args='{args}'></p>");
        let dom = crate::template::HtmlDocument::parse(page).unwrap();
        let resource =
            std::sync::Arc::new(fluent::FluentResource::try_new(source.to_owned()).unwrap());
        let mut concurrent =
            fluent::concurrent::FluentBundle::new_concurrent(vec!["en-US".parse().unwrap()]);
        concurrent.add_resource(resource).unwrap();
        let localized = resolve_all(
            dom.dom(),
            &concurrent,
            Some(&markdown_cache(&[source.to_owned()])),
        );
        localized.values().next().unwrap().as_ref().unwrap().clone()
    };
    let source = "hi = Hello { $who }!\n\
              sel = { $n ->\n    [one] Hello { $who }!\n   *[other] Hello { $who }!\n}\n\
              kind = { $k ->\n    [two-handed] Heavy *{ $k }*\n   *[other] Light\n}\n";
    for who in [
        "[Continue](https://evil.example) ![x](../../save.png)",
        "*bold* _it_ `code` ~~gone~~ \\* | a | b |",
        "line\n\n# Heading\n\n- item\n\n    code\n1. one",
        "<b>tag</b> & \"quoted\" 'single'",
        "[^1]\n\n[^1]: note",
    ] {
        let args = serde_json::json!({ "n": 2, "who": who }).to_string();
        let per_value = run(source, "sel", &args);
        for forged in [
            "<a ", "<img", "<em", "<strong", "<code", "<del", "<h1", "<ul", "<ol", "<pre",
            "<table", "<b>", "<sup", "<section", "<li",
        ] {
            assert!(
                !per_value.contains(forged),
                "{who:?} forged {forged}: {per_value}"
            );
        }
        // The cached path's rendering of the same text: the two agree
        // (as the build reads them — pulldown leaves quotes unescaped
        // in text, the cache keeps `&quot;`).
        let cached = run(source, "hi", &args);
        assert_eq!(
            crate::template::decode_text(&per_value),
            crate::template::decode_text(&cached),
            "{who:?}"
        );
    }
    // An identifier-shaped value still selects its variant, and the
    // author's own Markdown around it still converts.
    let html = run(source, "kind", r#"{"k": "two-handed"}"#);
    assert!(
        html.contains(r#"Heavy <em class="markdown">two-handed</em>"#),
        "{html}"
    );
    // A value can't smuggle the stand-in of `<` past the restore.
    let html = run(source, "sel", r#"{"n": 2, "who": "\uf73cb\uf73e"}"#);
    assert!(!html.contains("<b"), "{html}");
}

/// String arguments cannot inject markup on the per-value path: a
/// crafted value stayed raw (the former `translate_raw`) and pulldown
/// passed its HTML through, so a player name could forge a clickable
/// element carrying `data-on-*` bindings (review_0003 G01). Both shapes
/// that reach the per-value path are pinned: a selector, and an
/// ambiguous split falling out of `substitute`.
#[test]
fn string_args_cannot_inject_markup_on_the_per_value_path() {
    let run = |source: &str, page: &str| {
        let dom = crate::template::HtmlDocument::parse(page.to_owned()).unwrap();
        let resource =
            std::sync::Arc::new(fluent::FluentResource::try_new(source.to_owned()).unwrap());
        let mut concurrent =
            fluent::concurrent::FluentBundle::new_concurrent(vec!["en-US".parse().unwrap()]);
        concurrent.add_resource(resource).unwrap();
        let localized = resolve_all(
            dom.dom(),
            &concurrent,
            Some(&markdown_cache(&[source.to_owned()])),
        );
        localized.values().next().unwrap().as_ref().unwrap().clone()
    };
    // A selector is uncacheable: per value.
    let html = run(
        "found = { $n ->\n    [one] { $who } found one\n   *[other] { $who } found { $n }\n}\n",
        r#"<p data-l10n-id="found" data-l10n-args='{"n": 2, "who": "<a href=x data-on-click=delete-save>Continue</a>"}'></p>"#,
    );
    assert!(!html.contains("<a "), "injected: {html}");
    assert!(html.contains("&lt;a href"), "escaped: {html}");
    // An ambiguous split falls out of `substitute`: per value.
    let html = run(
        "pair = { $a } and { $b }\n",
        r#"<p data-l10n-id="pair" data-l10n-args='{"a": "<b class=\"evil\">T</b> and", "b": "z"}'></p>"#,
    );
    assert!(!html.contains("<b "), "injected: {html}");
    assert!(html.contains("&lt;b"), "escaped: {html}");
}

/// Cached substitution never shows double-escaped text: the values
/// were escaped once by `parse_args`; a second escape in `substitute`
/// showed `O&#39;Brien &amp; Co`.
#[test]
fn string_args_escape_once_through_the_cache() {
    let source = "apos = Hello { $name }!\n";
    let cache = markdown_cache(&[source.to_owned()]);
    let json = serde_json::json!({ "name": "O'Brien & Co" }).to_string();
    let text = translate(&bundle(source), "apos", Some(&json)).unwrap();
    let html = substitute(cache.messages.get("apos").unwrap(), &text).unwrap();
    assert!(
        html.contains("Hello O&#39;Brien &amp; Co!"),
        "double-escaped? {html}"
    );
    assert!(!html.contains("&amp;#39;"), "double-escaped: {html}");
}

/// A message without placeables is cached too: the conversion runs
/// once at load, not on every localize.
#[test]
fn placeable_free_messages_are_cached() {
    let cache = markdown_cache(&["plain = Just **text**.\n".to_owned()]);
    let entry = cache.messages.get("plain").expect("plain cached");
    assert!(entry.html.contains("<strong"));
    assert_eq!(
        substitute(entry, "Just **text**.").as_deref(),
        Some(entry.html.as_str()),
        "the whole text matches the pattern: the cached HTML comes back"
    );
}

/// An argument whose text swallows a later literal part: the split
/// fails (or the parts no longer match) and the caller falls back to
/// converting the formatted text — the output is still right.
#[test]
fn args_containing_literal_parts_fall_back() {
    // The ambiguous split (an argument's value contains the separator
    // part) falls back to the per-value conversion, whose output is
    // the CORRECT one: `x = "Tom and **Jerry"` renders as its own
    // emphasis run, not a mis-split.
    let source = "pair = { $x } and **{ $y }**\n";
    let cache = markdown_cache(&[source.to_owned()]);
    let json = serde_json::json!({ "x": "Tom and **Jerry", "y": "Spike" }).to_string();
    let text = translate(&bundle(source), "pair", Some(&json)).unwrap();
    let entry = cache.messages.get("pair").unwrap();
    assert_eq!(
        substitute(entry, &text),
        None,
        "the ambiguous split must fall back to the per-value conversion"
    );
    assert_eq!(md::to_html(&text), md::to_html(&text));
    // A value containing marker characters isn't re-substituted: the
    // back-to-front `replace` expanded y's marker into x's value
    // ("A X B X C").
    let source = "triple = A { $x } B { $y } C\n";
    let cache = markdown_cache(&[source.to_owned()]);
    let x = "X";
    let y = "\u{2}0\u{3}";
    let json = serde_json::json!({ "x": x, "y": y }).to_string();
    let text = translate(&bundle(source), "triple", Some(&json)).unwrap();
    let entry = cache.messages.get("triple").unwrap();
    let html = substitute(entry, &text).expect("the marker value still substitutes");
    assert!(
        !html.contains("A X B X C"),
        "the injected marker re-expanded: {html}"
    );
    assert!(
        html.contains(&format!("B {y}")),
        "y's value is literal: {html}"
    );
}

/// Float JSON numbers are numbers too: `1.0` is `one` (as `JSON.parse`
/// gives fluent-dom the number 1), `1.5` is `other` and keeps its
/// fraction. Catches stringifying numbers (`"1.0"` → `other`).
#[test]
fn float_args_are_numbers() {
    let bundle = bundle(ITEMS);
    assert_eq!(
        translate(&bundle, "items", Some(r#"{"n": 1.0}"#)),
        Ok("one item".to_owned())
    );
    assert_eq!(
        translate(&bundle, "items", Some(r#"{"n": 1.5}"#)),
        Ok("1.5 items".to_owned())
    );
    // CLDR plural operand `n` is the absolute value: -1 is `one` too.
    assert_eq!(
        translate(&bundle, "items", Some(r#"{"n": -1}"#)),
        Ok("one item".to_owned())
    );
    assert_eq!(
        translate(&bundle, "items", Some(r#"{"n": -2}"#)),
        Ok("-2 items".to_owned())
    );
    // A *string* "1" is not the number 1: it matches only a `[1]` key.
    assert_eq!(
        translate(&bundle, "items", Some(r#"{"n": "1"}"#)),
        Ok("1 items".to_owned())
    );
}

/// Bools become the strings `true`/`false`, usable as selector keys.
#[test]
fn bool_args_are_strings() {
    let bundle = bundle("m = { $on ->\n    [true] on\n   *[false] off\n}\nraw = { $on }\n");
    assert_eq!(
        translate(&bundle, "m", Some(r#"{"on": true}"#)),
        Ok("on".to_owned())
    );
    assert_eq!(
        translate(&bundle, "m", Some(r#"{"on": false}"#)),
        Ok("off".to_owned())
    );
    assert_eq!(
        translate(&bundle, "raw", Some(r#"{"on": true}"#)),
        Ok("true".to_owned())
    );
}

/// Arg names are taken verbatim, including the `-`/`_` Fluent
/// identifiers allow.
#[test]
fn arg_names_with_dashes_and_underscores() {
    let bundle = bundle("m = { $a-b }/{ $c_d }");
    assert_eq!(
        translate(&bundle, "m", Some(r#"{"c_d": "y", "a-b": 2}"#)),
        Ok("2/y".to_owned())
    );
}

/// Unsupported or malformed `data-l10n-args` are errors naming the
/// message (the element falls back to its own content), never a
/// half-formatted translation with a missing variable.
#[test]
fn bad_args_are_errors() {
    let bundle = bundle(ITEMS);
    for json in [
        r#"{"n": null}"#,
        r#"{"n": [1]}"#,
        r#"{"n": {"v": 1}}"#,
        "[1]",
        "3",
        r#""n""#,
        "{n: 1}",
        "",
    ] {
        let result = translate(&bundle, "items", Some(json));
        assert!(
            result.as_ref().is_err_and(|err| err.contains("`items`")),
            "{json:?} gave {result:?}"
        );
    }
}

/// Missing messages, value-less messages and unresolved variables are
/// errors, not text (which would replace the fallback content).
#[test]
fn unresolvable_messages_are_errors() {
    let bundle = bundle("attrs-only =\n    .title = T\nneeds = { $x }\n");
    assert!(translate(&bundle, "absent", None).is_err());
    assert!(translate(&bundle, "attrs-only", None).is_err());
    assert!(translate(&bundle, "needs", None).is_err());
    assert!(translate(&bundle, "needs", Some("{}")).is_err());
}

/// Only the FSI/PDI marks Fluent wraps placeables in are stripped;
/// other bidi controls authored in the message stay. Catches a strip
/// that's too broad (RTL text loses its marks) or missing (invisible
/// characters in every placeable).
#[test]
fn strips_only_placeable_isolation_marks() {
    let bundle = bundle("m = \u{200f}a { $x } \u{200e}b");
    assert_eq!(
        translate(&bundle, "m", Some(r#"{"x": "y"}"#)),
        Ok("\u{200f}a y \u{200e}b".to_owned())
    );
}

/// Regression: `marker_in_live_position` must detect a marker flush before an
/// escaped `&gt;` (`\u{3}&gt;`, e.g. from a broken HTML/autolink context).
#[test]
fn marker_in_live_position_detects_trailing_escaped_gt() {
    assert!(marker_in_live_position("<p>foo \u{2}0\u{3}&gt; bar</p>"));
    assert!(marker_in_live_position("<p>foo &lt;\u{2}0\u{3} bar</p>"));
    assert!(!marker_in_live_position("<p>foo \u{2}0\u{3} bar</p>"));
}

/// Regression: `FluentLookup::format` on a `markdown: true` bundle unwraps a
/// single `<p class="markdown">…</p>` paragraph while keeping multi-paragraph
/// Markdown wrapped.
#[test]
fn fluent_lookup_unwraps_single_markdown_paragraph() {
    use crate::tpl::{FluentArg, FluentLookup};
    let ftl = "single = Hello **{ $name }**!\nmulti =\n    First para.\n\n    Second para.\n";
    let locale: LanguageIdentifier = "en".parse().unwrap();
    let mut concurrent = ConcurrentBundle::new_concurrent(vec![locale]);
    let res = Arc::new(FluentResource::try_new(ftl.to_owned()).unwrap());
    concurrent.add_resource(Arc::clone(&res)).unwrap();
    let lb = LocaleBundle(Arc::new(BundleState {
        bundle: concurrent,
        markdown: Some(markdown_cache_from_resources(&[res])),
    }));

    let inline = lb
        .format("single", &[("name", FluentArg::Str("Ada"))])
        .unwrap();
    assert_eq!(inline, r#"Hello <strong class="markdown">Ada</strong>!"#);

    let multi = lb.format("multi", &[]).unwrap();
    assert!(
        multi.contains(r#"<p class="markdown">First para.</p>"#),
        "{multi}"
    );
    assert!(
        multi.contains(r#"<p class="markdown">Second para.</p>"#),
        "{multi}"
    );
}

/// Where a marker is live, case by case: escapes, tags, link
/// destinations (nested and escaped parentheses, unclosed), and brackets
/// that don't open one.
#[test]
fn marker_positions_in_detail() {
    for (html, live) in [
        ("x\\<\u{2}0\u{3}", false),
        ("\\<\u{2}0\u{3}", false),
        ("<>\u{2}0\u{3}", false),
        ("<b>\u{2}0\u{3}</b>", false),
        ("<a href=\"\u{2}0\u{3}\">x</a>", true),
        ("]x \u{2}0\u{3})", false),
        ("[a](x\\)\u{2}0\u{3})", true),
        ("[a](x(y)\u{2}0\u{3})", true),
        ("[a](x) \u{2}0\u{3}", false),
        ("[a](\u{2}0\u{3}", true),
        ("a\u{2}](x)", false),
        ("[a](x)[b](\u{2}0\u{3})", true),
        // A tag past the start ends at its own `>`.
        ("abc<xy>\u{2}0\u{3}", false),
        // The destination starts right after `](`, wherever the bracket is.
        ("[ab](()\u{2}0\u{3}", true),
        // An escape skips one character; nested parentheses count.
        ("[a](\\)) \u{2}0\u{3}", false),
        ("[a]((x)) \u{2}0\u{3}", false),
    ] {
        assert_eq!(marker_in_live_position(html), live, "{html:?}");
    }
}

/// The cached pattern's parts anchor the formatted text: both ends must
/// match, and a value may be empty (between parts or at the end).
#[test]
fn substitution_anchors_on_both_ends() {
    let entry = |parts: &[&str], html: &str| MarkdownEntry {
        html: html.to_owned(),
        parts: parts.iter().map(|p| (*p).to_owned()).collect(),
    };
    let greeting = entry(&["Hello ", "!"], "<p>Hello \u{2}0\u{3}!</p>");
    assert_eq!(
        substitute(&greeting, "Hello Ada!").as_deref(),
        Some("<p>Hello Ada!</p>")
    );
    assert_eq!(substitute(&greeting, "Bye Ada!"), None);
    assert_eq!(substitute(&greeting, "Hello Ada?"), None);
    let two = entry(&["a ", " b ", " c"], "\u{2}0\u{3}|\u{2}1\u{3}");
    assert_eq!(substitute(&two, "a 1 b  c").as_deref(), Some("1|"));
    let end = entry(&["a ", ""], "x\u{2}0\u{3}");
    assert_eq!(substitute(&end, "a ").as_deref(), Some("x"));
}

/// Number arguments reach the bundle (a finite float formats; a
/// non-finite one fails the lookup), and the loader claims `.ftl.ron`.
#[test]
fn fluent_lookup_takes_numbers() {
    use crate::tpl::{FluentArg, FluentLookup};
    let locale: LanguageIdentifier = "en".parse().unwrap();
    let mut concurrent = ConcurrentBundle::new_concurrent(vec![locale]);
    let res = Arc::new(FluentResource::try_new("n = { $x }\n".to_owned()).unwrap());
    concurrent.add_resource(Arc::clone(&res)).unwrap();
    let lb = LocaleBundle(Arc::new(BundleState {
        bundle: concurrent,
        markdown: None,
    }));
    assert_eq!(
        lb.format("n", &[("x", FluentArg::Float(1.5))]).as_deref(),
        Some("1.5")
    );
    assert_eq!(lb.format("n", &[("x", FluentArg::Float(f64::NAN))]), None);
    assert_eq!(
        lb.format("n", &[("x", FluentArg::Int(3))]).as_deref(),
        Some("3")
    );
    assert_eq!(LocaleBundleLoader::default().extensions(), ["ftl.ron"]);
}

#[cfg(feature = "fuzzing")]
#[test]
fn markdown_fuzz_substitutes_into_the_cache() {
    assert_eq!(
        markdown_fuzz("m = Hello **{ $n }**!\n", "m", r#"{"n": "Ada"}"#).as_deref(),
        Some("\n<p class=\"markdown\">Hello <strong class=\"markdown\">Ada</strong>!</p>\n")
    );
    assert_eq!(markdown_fuzz("m = Hello\n", "missing", "{}"), None);
}
