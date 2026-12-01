//! The property parsers, value by value: what each declaration parses to
//! (`Some`), and which spellings are invalid (`None`: the declaration
//! drops). Expectations follow the CSS specs the parsers cite.

use super::*;

/// `parse` printed: `None` for an invalid value, else the `Decl`.
fn parsed(name: &str, text: &str) -> String {
    format!("{:?}", parse(name, text))
}

/// Rows of (property, value, expected `parsed`).
fn check(rows: &[(&str, &str, &str)]) {
    for &(name, text, expected) in rows {
        assert_eq!(parsed(name, text), expected, "{name}: {text}");
    }
}

/// Rows of (property, value, valid).
fn validity(rows: &[(&str, &str, bool)]) {
    for &(name, text, valid) in rows {
        assert_eq!(parse(name, text).is_some(), valid, "{name}: {text}");
    }
}

#[test]
fn opacity_takes_numbers_and_percentages() {
    check(&[
        ("opacity", "0.25", "Some(Opacity(0.25))"),
        ("opacity", "50%", "Some(Opacity(0.5))"),
        ("opacity", "1px", "None"),
    ]);
}

/// `border-image-width`/`-outset` parse (valid, not drawn); only the width
/// takes `auto`. The transition longhands are valid and unsupported.
#[test]
fn ignored_properties_still_validate() {
    check(&[
        (
            "border-image-width",
            "1 auto 2px 10%",
            "Some(BorderImageIgnored)",
        ),
        ("border-image-outset", "1 2px", "Some(BorderImageIgnored)"),
        ("border-image-outset", "auto", "None"),
        ("border-image-width", "-1", "None"),
        ("transition-delay", "1s", "Some(TransitionLonghand)"),
        (
            "transition-property",
            "color, opacity",
            "Some(TransitionLonghand)",
        ),
    ]);
}

#[test]
fn flex_flow_takes_either_part_alone() {
    check(&[
        ("flex-flow", "column", "Some(FlexFlow(Column, NoWrap))"),
        ("flex-flow", "wrap", "Some(FlexFlow(Row, Wrap))"),
        ("flex-flow", "wrap column", "Some(FlexFlow(Column, Wrap))"),
        ("flex-flow", "row column", "None"),
    ]);
}

/// `auto` sizes `width`/`min-*`, `none` the `max-*`; the intrinsic
/// keywords are valid and unsupported.
#[test]
fn size_keywords_by_property() {
    check(&[
        ("width", "auto", "Some(Length(Width, Val(Auto)))"),
        ("width", "none", "None"),
        ("max-width", "none", "Some(Length(MaxWidth, Val(Auto)))"),
        ("max-width", "auto", "None"),
        ("width", "min-content", "Some(Length(Width, Unsupported))"),
        (
            "max-height",
            "-webkit-fill-available",
            "Some(Length(MaxHeight, Unsupported))",
        ),
        ("width", "bogus", "None"),
    ]);
}

/// `none` and `hidden` draw no outline; the other styles do.
#[test]
fn outline_styles_that_draw() {
    check(&[
        ("outline-style", "none", "Some(OutlineStyle(false))"),
        ("outline-style", "hidden", "Some(OutlineStyle(false))"),
        ("outline-style", "dotted", "Some(OutlineStyle(true))"),
        ("outline-style", "auto", "Some(OutlineStyle(true))"),
    ]);
}

/// `display`: legacy keywords, the multi-keyword syntax (each part at
/// most once), and valid values bevy_markup can't map (`Some(None)`).
#[test]
fn display_values() {
    check(&[
        ("display", "flex", "Some(Display(Some(Flex)))"),
        ("display", "-webkit-flex", "Some(Display(Some(Flex)))"),
        ("display", "inline-flex", "Some(Display(Some(Flex)))"),
        ("display", "flow-root", "Some(Display(Some(Block)))"),
        ("display", "list-item", "Some(Display(Some(Block)))"),
        ("display", "block list-item", "Some(Display(Some(Block)))"),
        ("display", "inline grid", "Some(Display(Some(Grid)))"),
        ("display", "contents", "Some(Display(None))"),
        ("display", "table-cell", "Some(Display(None))"),
        ("display", "inline-block", "Some(Display(None))"),
        ("display", "inline-table", "Some(Display(None))"),
        ("display", "-webkit-box", "Some(Display(None))"),
        ("display", "inline", "Some(Display(None))"),
        ("display", "ruby", "Some(Display(None))"),
        ("display", "block inline", "None"),
        ("display", "flex grid", "None"),
        ("display", "list-item list-item", "None"),
        ("display", "bogus", "None"),
    ]);
}

/// `left`/`right` are valid (unsupported) only for the `justify-*`
/// properties; baselines, `auto`, `normal` and `legacy` by property.
#[test]
fn item_and_self_alignment_keywords() {
    check(&[
        ("justify-self", "left", "Some(JustifySelf(None))"),
        ("justify-self", "safe right", "Some(JustifySelf(None))"),
        ("align-self", "left", "None"),
        ("align-items", "right", "None"),
        (
            "align-items",
            "first baseline",
            "Some(AlignItems(Some(Baseline)))",
        ),
        (
            "align-items",
            "baseline",
            "Some(AlignItems(Some(Baseline)))",
        ),
        ("align-items", "last baseline", "Some(AlignItems(None))"),
        ("align-items", "first", "None"),
        ("align-items", "auto", "None"),
        ("align-self", "auto", "Some(AlignSelf(Some(Auto)))"),
        ("justify-items", "legacy", "Some(JustifyItems(None))"),
        ("justify-items", "legacy center", "Some(JustifyItems(None))"),
        ("justify-items", "left legacy", "Some(JustifyItems(None))"),
        ("justify-self", "legacy", "None"),
        ("justify-self", "left legacy", "None"),
    ]);
}

/// One case mapping, `full-width` and `full-size-kana` each at most once
/// (valid, unsupported).
#[test]
fn text_transform_parts() {
    check(&[
        (
            "text-transform",
            "uppercase",
            "Some(TextTransform(Some(Uppercase)))",
        ),
        ("text-transform", "none", "Some(TextTransform(Some(None)))"),
        ("text-transform", "full-width", "Some(TextTransform(None))"),
        (
            "text-transform",
            "full-size-kana",
            "Some(TextTransform(None))",
        ),
        (
            "text-transform",
            "capitalize full-width full-size-kana",
            "Some(TextTransform(None))",
        ),
        ("text-transform", "uppercase lowercase", "None"),
        ("text-transform", "full-width full-width", "None"),
        ("text-transform", "full-size-kana full-size-kana", "None"),
    ]);
}

/// `list-style-type` refuses the CSS-wide keywords as counter names;
/// `list-style`'s parts each at most once, up to two `none`s.
#[test]
fn list_style_parts() {
    check(&[
        ("list-style-type", "square", "Some(ListStyle(Some(Square)))"),
        ("list-style-type", "inherit", "None"),
        ("list-style-type", "hebrew", "Some(ListStyle(None))"),
        ("list-style", "inside", "Some(ListStyle(Some(Disc)))"),
        ("list-style", "url(a.png)", "Some(ListStyle(Some(Disc)))"),
        (
            "list-style",
            "outside square",
            "Some(ListStyle(Some(Square)))",
        ),
        ("list-style", "none", "Some(ListStyle(Some(None)))"),
        ("list-style", "none none", "Some(ListStyle(Some(None)))"),
        ("list-style", "none none none", "None"),
        // The second position word is a (custom, unsupported) counter name.
        ("list-style", "inside outside", "Some(ListStyle(None))"),
        ("list-style", "url(a.png) url(b.png)", "None"),
        ("list-style", "", "None"),
    ]);
}

/// Generics bevy_markup doesn't map leave the list; the CSS-wide keywords
/// aren't family names.
#[test]
fn font_family_generics_and_keywords() {
    check(&[
        ("font-family", "emoji", "Some(FontFamily([]))"),
        (
            "font-family",
            "ui-monospace, serif",
            "Some(FontFamily([Generic(Serif)]))",
        ),
        ("font-family", "inherit", "None"),
        (
            "font-family",
            "My Font",
            "Some(FontFamily([Named(\"My Font\")]))",
        ),
    ]);
}

/// `text-decoration`: line, style, color and thickness each at most
/// once, any one of them alone.
#[test]
fn text_decoration_parts() {
    validity(&[
        ("text-decoration", "underline", true),
        ("text-decoration", "solid", true),
        ("text-decoration", "2px", true),
        ("text-decoration", "red", true),
        ("text-decoration", "underline solid", true),
        ("text-decoration", "underline wavy red 2px", true),
        ("text-decoration", "solid dotted", false),
        ("text-decoration", "underline 2px from-font", false),
        ("text-decoration", "red blue", false),
    ]);
}

/// A background layer's parts each at most once, at most two boxes.
#[test]
fn background_layer_parts() {
    validity(&[
        ("background", "center", true),
        ("background", "no-repeat", true),
        ("background", "fixed", true),
        ("background", "red center no-repeat fixed", true),
        ("background", "border-box", true),
        ("background", "border-box padding-box", true),
        ("background", "border-box padding-box content-box", false),
        ("background", "no-repeat repeat-x", false),
        ("background", "fixed scroll", false),
        ("background", "center / 10px no-repeat center", false),
    ]);
}

#[test]
fn border_image_parts() {
    check(&[
        ("border-image-slice", "-1", "None"),
        ("border-image-slice", "-10%", "None"),
        (
            "border-image-slice",
            "0 50%",
            "Some(BorderImageSlice(([Px(0.0), Fraction(0.5), Px(0.0), Fraction(0.5)], false)))",
        ),
        (
            "border-image-repeat",
            "stretch",
            "Some(BorderImageRepeat(false))",
        ),
        (
            "border-image-repeat",
            "repeat stretch",
            "Some(BorderImageRepeat(true))",
        ),
        (
            "border-image-repeat",
            "stretch round",
            "Some(BorderImageRepeat(true))",
        ),
    ]);
    validity(&[
        ("border-image", "url(a.png)", true),
        ("border-image", "30", true),
        ("border-image", "round", true),
        ("border-image", "url(a.png) 30 / 1", true),
        ("border-image", "url(a.png) 30 / / 2", true),
        ("border-image", "url(a.png) 30 / 1 / 2 round", true),
        ("border-image", "url(a.png) 30 /", false),
    ]);
}

/// The easing functions, through `transition` (their only user).
#[test]
fn transition_easings() {
    validity(&[
        (
            "transition",
            "color 1s cubic-bezier(0.1, 0.2, 0.3, 0.4)",
            true,
        ),
        ("transition", "color 1s cubic-bezier(0, -2, 1, 3)", true),
        ("transition", "color 1s cubic-bezier(2, 0, 0.5, 1)", false),
        ("transition", "color 1s cubic-bezier(0.5, 0, 2, 1)", false),
        (
            "transition",
            "color 1s cubic-bezier(-0.1, 0, 0.5, 1)",
            false,
        ),
        ("transition", "color 1s steps(3)", true),
        ("transition", "color 1s steps(1)", true),
        ("transition", "color 1s steps(0)", false),
        ("transition", "color 1s steps(1, jump-none)", false),
        ("transition", "color 1s steps(2, jump-none)", true),
        ("transition", "color 1s steps(1, start)", true),
        ("transition", "color 1s bogus(1)", false),
    ]);
    check(&[(
        "transition",
        "color 1s steps(4, jump-both)",
        "Some(Transition([TransitionDecl { property: TextColor, duration: 1.0, delay: 0.0, easing: Steps { count: 4, position: JumpBoth } }]))",
    )]);
}

/// A negative duration is invalid (a delay may be), `none` only alone,
/// the behavior keyword at most once.
#[test]
fn transition_entries() {
    validity(&[
        ("transition", "color 1s", true),
        ("transition", "color 0s", true),
        ("transition", "color -1s", false),
        ("transition", "color 1s -1s", true),
        ("transition", "none", true),
        ("transition", "none, color 1s", false),
        ("transition", "color 1s, none", false),
        ("transition", "color 1s allow-discrete", true),
        ("transition", "color 1s normal allow-discrete", false),
        ("transition", "inherit 1s", false),
    ]);
}

/// Grid values: line names exclude the CSS-wide keywords, `span` and
/// `auto`; `fr` only positive and finite; a lone `auto` track list is
/// the initial value; area names take letters, digits, `_`, `-`;
/// `grid-template`'s columns after areas must be explicit.
#[test]
fn grid_values() {
    validity(&[
        ("grid-template-columns", "[a] 1fr", true),
        ("grid-template-columns", "[inherit] 1fr", false),
        ("grid-template-columns", "[span] 1fr", false),
        ("grid-template-columns", "[auto] 1fr", false),
        ("grid-template-columns", "2fr", true),
        ("grid-template-columns", "1foo", false),
        ("grid-template-columns", "-1fr", false),
        ("grid-template-columns", "minmax(1fr, 2fr)", false),
        ("grid-template-areas", "\"a_b c-d\"", true),
        ("grid-template-areas", "\"a b\" \"a\"", false),
        ("grid-template", "\"a\" 10px / 1fr", true),
        ("grid-template", "\"a\" / repeat(2, 10px)", true),
        ("grid-template", "\"a\" / repeat(auto-fill, 10px)", false),
        ("grid-template", "\"a\" / repeat(auto-fit, 10px)", false),
        ("grid-auto-flow", "row dense", true),
        ("grid-auto-flow", "dense column", true),
        ("grid-auto-flow", "row column", false),
        ("grid-auto-flow", "dense dense", false),
        ("grid-row-start", "a 2", true),
        ("grid-row-start", "a 0", false),
        ("grid-row-start", "0", false),
        ("grid-area", "1 / 2 / 3 / 4", true),
        ("grid-area", "1 / 2 / 3 / 4 / 5", false),
    ]);
    check(&[("grid-auto-rows", "auto", "Some(GridAutoRows([]))")]);
    assert!(
        matches!(parse("grid-auto-rows", "10px"), Some(Decl::GridAutoRows(sizes)) if sizes.len() == 1)
    );
    let Some(Decl::GridTemplateAreas(GridTemplateAreas::Areas {
        rows,
        columns,
        bounds,
    })) = parse("grid-template-areas", "\"a_b c-d\"")
    else {
        panic!("areas");
    };
    assert_eq!((rows, columns), (1, 2));
    let mut names: Vec<_> = bounds.into_iter().collect();
    names.sort();
    // Zero-based rows and columns, first and last inclusive.
    assert_eq!(
        names,
        [
            ("a_b".to_owned(), [0, 0, 0, 0]),
            ("c-d".to_owned(), [0, 0, 1, 1])
        ]
    );
}
