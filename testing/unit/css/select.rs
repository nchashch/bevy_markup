//! The selector grammar: which selectors parse (an invalid one fails its
//! rule's whole list, as in CSS), what parses to an unsupported part, and
//! the specificity and display of the result. The validity rules are
//! parcel_selectors' (ADR 0050: exactly the grammar it accepted).

use cssparser::{Parser, ParserInput};

use super::*;

fn parsed(text: &str) -> Option<SelectorList> {
    let mut input = ParserInput::new(text);
    Parser::new(&mut input).parse_entirely(parse_list).ok()
}

fn valid(text: &str) -> bool {
    parsed(text).is_some()
}

fn first(text: &str) -> std::sync::Arc<Selector> {
    parsed(text).unwrap_or_else(|| panic!("{text}: invalid")).0[0].clone()
}

fn validity(rows: &[(&str, bool)]) {
    for &(text, expected) in rows {
        assert_eq!(valid(text), expected, "{text}");
    }
}

/// Nothing follows a pseudo-element, `::part()` or `::slotted()` but what
/// each allows; pseudo-elements aren't allowed in argument lists.
#[test]
fn what_may_follow_pseudo_elements() {
    validity(&[
        ("p::before", true),
        ("p:before", true),
        ("p::foo", true),
        ("::part(a)", true),
        ("::part(a b)", true),
        ("::part", true),
        ("::slotted(p)", true),
        ("::slotted", true),
        ("::part(a)::before", true),
        ("p::before.x", false),
        ("p:before.x", false),
        ("p::foo.x", false),
        ("p::before#x", false),
        ("p::before[data-x]", false),
        ("p::before div", false),
        ("p::before::after", false),
        ("p::before:hover", false),
        ("::part(a).x", false),
        ("::part(a) div", false),
        ("::part(a)::part(b)", false),
        ("::part(a):nth-child(1)", false),
        ("::part(a):not(.x)", false),
        ("::slotted(p).x", false),
        ("::slotted(p)::before", false),
        ("::slotted(p)::part(a)", false),
        ("::slotted(p::before)", false),
        ("::slotted(div p)", false),
        (":not(::before)", false),
        (":not(p, ::before)", false),
        (":is(.a, ::before)", true),
        (":host(.a)", true),
        (":host(p::before)", false),
        (":host(div p)", false),
        ("td:nth-col(2)", true),
        ("td:nth-col(foo)", false),
        ("::part(a):nth-col(2)", false),
    ]);
}

/// Namespace prefixes and the nesting selector parse, unsupported;
/// a declared namespace never exists.
#[test]
fn namespaces_and_nesting_parse_unsupported() {
    validity(&[
        ("|p", true),
        ("*|*", true),
        ("*|p", true),
        ("&|", true),
        ("p&", true),
        ("& p", true),
        ("svg|p", false),
        ("*|.x", false),
        ("[*|data-x]", true),
        ("[|data-x]", true),
        ("[svg|data-x]", false),
        ("[*data-x]", false),
        ("[|]", false),
    ]);
    for text in [
        "|p",
        "*|p",
        "p&",
        "[*|data-x]",
        "[data-X=a]",
        "[*|data-x=a]",
    ] {
        assert!(
            first(text).to_string().contains(":…"),
            "{text}: {}",
            first(text)
        );
    }
    // `|name`: no namespace, the plain attribute.
    assert_eq!(first("[|data-x]").to_string(), "[data-x]");
}

/// Attribute tests: flags, and the tests that can never match.
#[test]
fn attribute_tests() {
    let test = |text: &str| match &first(text).parts[0] {
        Simple::Attribute(Attribute { test, .. }) => test.clone(),
        other => panic!("{text}: {other:?}"),
    };
    let flags = |text: &str| test(text).map(|t| (t.case_insensitive, t.never));
    assert_eq!(flags("[data-x=a]"), Some((false, false)));
    assert_eq!(flags("[data-x=a i]"), Some((true, false)));
    assert_eq!(flags("[data-x=a I]"), Some((true, false)));
    assert_eq!(flags("[data-x=a s]"), Some((false, false)));
    assert_eq!(flags("[data-x~=\"\"]"), Some((false, true)));
    assert_eq!(flags("[data-x~=\"a b\"]"), Some((false, true)));
    assert_eq!(flags("[data-x~=a]"), Some((false, false)));
    assert_eq!(flags("[data-x^=\"\"]"), Some((false, true)));
    assert_eq!(flags("[data-x=\"\"]"), Some((false, false)));
    assert_eq!(flags("[data-x]"), None);
    validity(&[("[data-x=a q]", false), ("[data-x=a i s]", false)]);
}

/// Specificity of the parts bevy_markup doesn't match: `:has()` and
/// `:host()` count their argument, `:host`/`:scope` nothing, a
/// pseudo-element as a type.
#[test]
fn unsupported_parts_keep_their_specificity() {
    for (text, expected) in [
        ("div:has(> p)", (0, 0, 2)),
        ("div:has(+ .a, ~ #b)", (1, 0, 1)),
        ("div:has(.a)", (0, 1, 1)),
        (":host", (0, 0, 0)),
        (":scope", (0, 0, 0)),
        (":root", (0, 1, 0)),
        (":host(.a)", (0, 2, 0)),
        ("p:before", (0, 0, 2)),
        ("p::foo", (0, 0, 2)),
        ("::slotted(.a)", (0, 1, 1)),
        (":nth-child(2 of .a, #b)", (1, 1, 0)),
    ] {
        assert_eq!(first(text).specificity(), expected, "{text}");
    }
    // The relative combinator is part of `:has()`'s argument, not a
    // dropped selector.
    assert_eq!(first(":has(> p, > .a)").specificity(), (0, 1, 0));
}

/// Display: close to the source, argument lists comma-separated.
#[test]
fn selectors_display_close_to_the_source() {
    for (text, shown) in [
        ("div > p.a", "div > p.a"),
        ("div p + #b ~ *", "div p + #b ~ *"),
        (":is(.b)", ":is(.b)"),
        ("p:is(.b, .c, .d)", "p:is(.b, .c, .d)"),
        ("p:not(.b, .c)", "p:not(.b, .c)"),
        ("p:where(.b, .c)", "p:where(.b, .c)"),
        ("[data-x=a i]", "[data-x=\"a\" i]"),
        ("[data-x]", "[data-x]"),
        ("p:first-child", "p:nth(0n+1)"),
    ] {
        assert_eq!(first(text).to_string(), shown, "{text}");
    }
}

/// A sheet's error names the selector problem and its position.
#[test]
fn selector_errors_are_described() {
    let error = |sheet: &str| {
        crate::css::sheet::parse_sheet(sheet)
            .err()
            .unwrap_or_default()
    };
    assert!(
        error("div > { color: red }").contains("DanglingCombinator"),
        "{}",
        error("div > { color: red }")
    );
    assert!(
        error("{ color: red }").contains("invalid selector (Empty)"),
        "{}",
        error("{ color: red }")
    );
    assert!(error("p { color: red }\np::before.x { color: red }").contains(" at 2:"));
}
