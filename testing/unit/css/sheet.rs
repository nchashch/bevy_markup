//! Sheet-level parsing: at-rules (top level and nested) are skipped
//! without failing the sheet, and `urls` finds both `url()` spellings.

use super::*;

#[test]
fn at_rules_are_skipped_whole() {
    for source in [
        "@media screen and (min-width: 10px) { p { color: red } } p { color: blue }",
        "@font-face { font-family: X; src: url(x.ttf) } p { color: blue }",
        "@import url(a.css) screen; p { color: blue }",
        "p { @media screen { color: red } color: blue }",
        "p { @supports (display: grid) { color: red; } color: blue; }",
        "p { @apply --x; color: blue }",
    ] {
        let sheet = parse_sheet(source).unwrap_or_else(|e| panic!("{source}: {e}"));
        let declarations: Vec<String> = sheet
            .rules
            .iter()
            .flat_map(|rule| rule.declarations.iter().map(|d| format!("{d:?}")))
            .collect();
        assert_eq!(declarations.len(), 1, "{source}: {declarations:?}");
        assert!(
            declarations[0].contains("0.0, 0.0, 1.0") || declarations[0].contains("blue"),
            "{source}: {declarations:?}"
        );
    }
}

#[test]
fn urls_finds_both_spellings_at_the_top_level() {
    assert_eq!(
        urls("url(a.png) foo(\"x.png\") URL(\"b.png\") url( c.png )"),
        ["a.png", "b.png", "c.png"]
    );
    assert!(urls("image(\"a.png\") attr(x)").is_empty());
}
