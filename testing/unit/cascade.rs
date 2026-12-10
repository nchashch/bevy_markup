#[test]
fn calc_collapses_to_a_single_value() {
    // Single-unit expressions become the field directly.
    let style = declared("width: calc(10px + 5px); height: calc(2em); margin-left: calc(3rem)");
    assert_eq!(style.layout.width, Some(Val::Px(15.0)));
    assert_eq!(style.layout.height, Some(Val::Em(2.0)));
    assert_eq!(style.layout.margin[3], Some(Val::Rem(3.0)));
    assert!(style.calc.is_empty());
}

#[test]
fn calc_mixed_units_go_to_the_layout_pass() {
    let style = declared("width: calc(50% + 10px); top: calc(1em + 2vh)");
    assert_eq!(style.layout.width, None); // placeholder: the pass resolves
    assert_eq!(style.layout.inset[0], None);
    assert_eq!(style.calc.len(), 2);
    assert_eq!(style.calc[0].0, CalcProp::Width);
    assert_eq!(style.calc[1].0, CalcProp::Top);
}

#[test]
fn calc_later_declaration_replaces_the_calc() {
    // The cascade order: a later plain declaration wins over the calc.
    let style = declared("width: calc(50% + 10px); width: 80px");
    assert_eq!(style.layout.width, Some(Val::Px(80.0)));
    assert!(style.calc.is_empty());
    // And vice versa.
    let style = declared("width: 80px; width: calc(50% + 10px)");
    assert_eq!(style.layout.width, None);
    assert_eq!(style.calc.len(), 1);
}

#[test]
fn calc_min_max_clamp_and_products() {
    let style = declared(
        "margin-top: calc(min(10px, 20px)); margin-right: calc(max(10px, 20px)); \
         margin-bottom: calc(clamp(5px, 50%, 30px)); top: calc(2 * (10px + 5px))",
    );
    assert_eq!(style.layout.margin[0], Some(Val::Px(10.0)));
    assert_eq!(style.layout.margin[1], Some(Val::Px(20.0)));
    // clamp(5px, 50%, 30px): mixed (px bounds, % value) → the pass.
    assert_eq!(style.layout.margin[2], None);
    assert_eq!(style.calc[0].0, CalcProp::MarginBottom);
    // A product over a parenthesized sum collapses (all px).
    assert_eq!(style.layout.inset[0], Some(Val::Px(30.0)));
}

#[test]
fn calc_percent_resolves_by_axis() {
    // Percentages in sizes resolve against the containing block's
    // content box per axis; the pass is checked in the layout vector.
    let style = declared("height: calc(50% + 1px)");
    assert_eq!(style.layout.height, None);
    assert_eq!(style.calc[0].0, CalcProp::Height);
    assert!(
        style.calc[0]
            .1
            .resolve(
                &CalcBasis {
                    em: 16.0,
                    rem: 16.0,
                    viewport: Vec2::new(800.0, 600.0),
                    content: Vec2::new(400.0, 300.0),
                },
                false
            )
            .map(|v| (v - 151.0).abs() < f32::EPSILON)
            .unwrap_or(false)
    );
}

use super::*;
use crate::css::property::Easing;
use crate::css::sheet::parse_sheet;
use crate::fonts::GenericFamily;

fn sheet(css: &'static str) -> Sheet {
    parse_sheet(css).expect("valid css")
}

fn element(tag: &str, id: Option<&str>, classes: &[&str]) -> HtmlElement {
    HtmlElement {
        tag: tag.to_owned(),
        id: id.map(str::to_owned),
        classes: classes.iter().map(|class| (*class).to_owned()).collect(),
        ..Default::default()
    }
}

const RED: Color = Color::srgb_u8(255, 0, 0);
const GREEN: Color = Color::srgb_u8(0, 128, 0);
const BLUE: Color = Color::srgb_u8(0, 0, 255);

fn color(css: &'static str, element: &HtmlElement) -> Option<Color> {
    color_with(css, element, Pseudo::default())
}

fn color_with(css: &'static str, element: &HtmlElement, pseudo: Pseudo) -> Option<Color> {
    let sheet = sheet(css);
    HtmlStyles::from_sheet(&sheet)
        .get(element, pseudo, &[], &ElementState::default())
        .color
}

#[test]
fn more_specific_selector_wins_regardless_of_order() {
    let note = element("p", None, &["note"]);
    assert_eq!(
        color(".note { color: green } p { color: red }", &note),
        Some(GREEN)
    );
    assert_eq!(
        color(".note { color: red } p.note { color: green }", &note),
        Some(GREEN)
    );
    let titled = element("p", Some("title"), &["note", "big"]);
    assert_eq!(
        color("#title { color: green } p.note.big { color: red }", &titled),
        Some(GREEN)
    );
}

/// `:hover`/`:active` match only in that state; they add class-level
/// specificity; other pseudo-classes skip the rule.
#[test]
fn interaction_pseudo_classes() {
    let p = element("p", None, &[]);
    let hovered = color_with(
        "p:hover { color: green } p { color: red }",
        &p,
        Pseudo {
            hover: true,
            ..Pseudo::default()
        },
    );
    assert_eq!(hovered, Some(GREEN));
    assert_eq!(
        color("p:hover { color: green } p { color: red }", &p),
        Some(RED)
    );

    let active = color_with(
        "p:active { color: green } p { color: red }",
        &p,
        Pseudo {
            active: true,
            ..Pseudo::default()
        },
    );
    assert_eq!(active, Some(GREEN));

    // `:hover` and `:active` combine; equal specificity → source order.
    let both = color_with(
        "p:hover { color: red } p:active { color: blue } p { color: green }",
        &p,
        Pseudo {
            hover: true,
            active: true,
            ..Pseudo::default()
        },
    );
    assert_eq!(both, Some(BLUE));
}

/// A state-qualified rule beats an unqualified one of equal base
/// specificity (the pseudo-class counts).
#[test]
fn pseudo_class_adds_specificity() {
    let button = element("div", None, &["opt"]);
    let hovered = Pseudo {
        hover: true,
        ..Pseudo::default()
    };
    assert_eq!(
        color_with(
            ".opt { color: red } div:hover { color: blue }",
            &button,
            hovered
        ),
        Some(BLUE)
    );
    assert_eq!(
        color_with(
            ".opt { color: red } div:hover { color: blue }",
            &button,
            Pseudo::default()
        ),
        Some(RED)
    );
}

/// Unsupported pseudo-classes skip the whole rule.
#[test]
fn unsupported_pseudo_classes_are_skipped() {
    let p = element("p", None, &[]);
    let every = Pseudo {
        hover: true,
        active: true,
        focus: true,
        focus_visible: true,
    };
    for state in [Pseudo::default(), every] {
        assert_eq!(
            color("p:visited { color: green } p { color: red }", &p),
            Some(RED)
        );
        assert_eq!(
            color_with(
                "p:focus-within { color: green } p { color: red }",
                &p,
                state
            ),
            Some(RED)
        );
    }
}

/// `:focus` matches the focused element, `:focus-visible` only while
/// focus is shown; each adds class-level specificity.
#[test]
fn focus_pseudo_classes_match_and_add_specificity() {
    let p = element("p", None, &["note"]);
    let focused = Pseudo {
        focus: true,
        ..Pseudo::default()
    };
    let shown = Pseudo {
        focus: true,
        focus_visible: true,
        ..Pseudo::default()
    };
    let css = "p:focus { color: red } p:focus-visible { color: green } p { color: blue }";
    assert_eq!(
        color_with(css, &p, Pseudo::default()),
        Some(Color::srgb_u8(0, 0, 255))
    );
    assert_eq!(color_with(css, &p, focused), Some(RED));
    assert_eq!(color_with(css, &p, shown), Some(GREEN));
    // `p:focus` (0,1,1) beats `.note` (0,1,0) regardless of order.
    assert_eq!(
        color_with("p:focus { color: red } .note { color: green }", &p, focused),
        Some(RED)
    );
}

/// `outline` shorthand and longhands; `none` and an absent style draw
/// nothing; `outline-offset` is px.
#[test]
fn outline_declarations() {
    let outline = |css: &str| declared(css).outline;
    assert_eq!(
        outline("outline: 2px solid #ff0000; outline-offset: 3px"),
        OutlineDecl {
            visible: Some(true),
            width: Some(2.0),
            color: Some(Some(RED)),
            offset: Some(3.0)
        }
    );
    assert_eq!(outline("outline: none").visible, Some(false));
    assert_eq!(outline("outline-width: 4px").visible, None);
    let longhands =
        outline("outline-style: dashed; outline-color: currentColor; outline-width: thin");
    assert_eq!(
        (longhands.visible, longhands.width, longhands.color),
        (Some(true), Some(1.0), Some(None))
    );
    assert_eq!(outline("outline-offset: 1em").offset, None);
}

#[test]
fn equal_specificity_later_rule_wins() {
    let both = element("p", None, &["a", "b"]);
    assert_eq!(
        color(".a { color: red } .b { color: green }", &both),
        Some(GREEN)
    );
    assert_eq!(
        color(".b { color: green } .a { color: red }", &both),
        Some(RED)
    );
}

#[test]
fn important_beats_specificity() {
    let titled = element("p", Some("title"), &[]);
    assert_eq!(
        color(
            "p { color: green !important } #title { color: red }",
            &titled
        ),
        Some(GREEN)
    );
}

#[test]
fn compound_requires_every_part() {
    let css = "p.note.big { color: red } h1#x { color: blue }";
    assert_eq!(color(css, &element("p", None, &["note"])), None);
    assert_eq!(color(css, &element("div", None, &["note", "big"])), None);
    assert_eq!(
        color(css, &element("p", None, &["big", "note", "extra"])),
        Some(RED)
    );
    assert_eq!(color(css, &element("h1", Some("y"), &[])), None);
    assert_eq!(color(css, &element("h1", Some("x"), &[])), Some(BLUE));
}

#[test]
fn comma_list_matches_each_selector_with_its_own_specificity() {
    // `.note` in the list beats the later, less specific `p`.
    let css = "h1, .note { color: green } p { color: red }";
    assert_eq!(color(css, &element("p", None, &["note"])), Some(GREEN));
    assert_eq!(color(css, &element("p", None, &[])), Some(RED));
    assert_eq!(color(css, &element("h1", None, &[])), Some(GREEN));
}

#[test]
fn universal_loses_to_everything_and_unsupported_selectors_are_skipped() {
    let css = "* { color: red } p { color: green } div p { color: blue } p:hover { color: blue }";
    assert_eq!(color(css, &element("p", None, &[])), Some(GREEN));
    assert_eq!(color(css, &element("span", None, &[])), Some(RED));
}

/// Non-ASCII selector characters are unsupported idents here: they must
/// skip the rule, not panic (a `[1..]` byte slice once crashed on them).
#[test]
fn multibyte_selector_characters_are_skipped() {
    let css = "é { color: red } .é { color: red } p.é { color: red } p { color: green }";
    assert_eq!(color(css, &element("p", None, &[])), Some(GREEN));
    assert_eq!(color(css, &element("span", None, &[])), None);
}

/// `css` parsed and owned (no borrowed input), like the asset loader does.
fn owned_sheet(css: &str) -> Sheet {
    parse_sheet(css).expect("valid css")
}

/// Parses a selector the test expects to be supported.
fn selector(text: &str) -> Selector {
    Selector::parse(text).expect(text)
}

fn ancestor(tag: &str, classes: &[&str]) -> Ancestor {
    Ancestor {
        tag: tag.to_owned(),
        id: None,
        classes: classes.iter().map(|c| c.to_string()).collect(),
        submit: false,
        pseudo: Pseudo::default(),
        ..Ancestor::default()
    }
}

/// `.panel p` matches a paragraph under a `.panel` at any depth, and
/// nothing when the panel isn't an ancestor.
#[test]
fn descendant_combinator_matches_at_any_depth() {
    // A deep chain of non-matching candidates: the descendant
    // backtracking retried every combination and took ~600 ms per
    // element; the failure memo makes it linear.
    let start = std::time::Instant::now();
    let deep = selector(".b .a .a .a .a .a .a p");
    let ancestors: Vec<Ancestor> = (0..40).map(|_| ancestor("div", &["a"])).collect();
    assert!(!deep.matches(
        &element("p", None, &[]),
        Pseudo::default(),
        &ancestors,
        &ElementState::default()
    ));
    assert!(
        start.elapsed() < std::time::Duration::from_millis(100),
        "the combinator matching took {:?}",
        start.elapsed()
    );
    let selector = selector(".panel p");
    let ancestors = vec![ancestor("div", &["panel"]), ancestor("section", &["page"])];
    assert!(
        selector.matches(
            &element("p", None, &[]),
            Pseudo::default(),
            &ancestors,
            &ElementState::default()
        ),
        "the panel is an ancestor"
    );
    assert!(
        !selector.matches(
            &element("p", None, &[]),
            Pseudo::default(),
            &[],
            &ElementState::default()
        ),
        "no ancestors"
    );
    assert!(
        !selector.matches(
            &element("p", None, &[]),
            Pseudo::default(),
            &[ancestor("div", &["page"])],
            &ElementState::default()
        ),
        "the wrong ancestor"
    );
}

/// `.panel > p` matches only a direct child of a `.panel`.
#[test]
fn child_combinator_needs_the_direct_parent() {
    let selector = selector(".panel > p");
    let direct = vec![ancestor("div", &["panel"]), ancestor("section", &["page"])];
    assert!(
        selector.matches(
            &element("p", None, &[]),
            Pseudo::default(),
            &direct,
            &ElementState::default()
        ),
        "the panel is the parent"
    );
    let deep = vec![ancestor("div", &["other"]), ancestor("div", &["panel"])];
    assert!(
        !selector.matches(
            &element("p", None, &[]),
            Pseudo::default(),
            &deep,
            &ElementState::default()
        ),
        "the panel is a grandparent"
    );
    assert!(
        !selector.matches(
            &element("p", None, &[]),
            Pseudo::default(),
            &[],
            &ElementState::default()
        ),
        "no parent"
    );
}

/// A descendant compound may match a non-nearest ancestor; the walk
/// continues above it.
#[test]
fn descendant_picks_the_matching_ancestor() {
    let selector = selector(".a .b p");
    let ancestors = vec![
        ancestor("div", &["b"]),
        ancestor("section", &["a"]),
        ancestor("main", &["outer"]),
    ];
    assert!(
        selector.matches(
            &element("p", None, &[]),
            Pseudo::default(),
            &ancestors,
            &ElementState::default()
        ),
        ".b is the parent, .a is above it"
    );
    // .b and .a are the other way round: no chain satisfies both.
    let wrong_order = vec![ancestor("div", &["a"]), ancestor("section", &["b"])];
    assert!(
        !selector.matches(
            &element("p", None, &[]),
            Pseudo::default(),
            &wrong_order,
            &ElementState::default()
        ),
        ".a must be above .b"
    );
}

/// Pseudo-classes work on ancestors too (`.panel:hover p`).
#[test]
fn pseudo_classes_work_on_ancestors() {
    let selector = selector(".panel:hover p");
    let hovered = Ancestor {
        tag: "div".to_owned(),
        id: None,
        classes: vec!["panel".to_owned()],
        submit: false,
        pseudo: Pseudo {
            hover: true,
            ..Pseudo::default()
        },
        ..Ancestor::default()
    };
    assert!(selector.matches(
        &element("p", None, &[]),
        Pseudo::default(),
        std::slice::from_ref(&hovered),
        &ElementState::default()
    ));
    assert!(!selector.matches(
        &element("p", None, &[]),
        Pseudo::default(),
        &[ancestor("div", &["panel"])],
        &ElementState::default()
    ));
}

/// Specificity sums over the compounds (`.panel p` beats `p`).
#[test]
fn specificity_sums_over_compounds() {
    assert_eq!(selector(".panel p").specificity(), (0, 1, 1));
    assert_eq!(selector("#a .b > p").specificity(), (1, 1, 1));
    assert_eq!(selector("p").specificity(), (0, 0, 1));
}

/// Structural pseudo-classes count as classes, and `:not()` counts its
/// argument (CSS Selectors 4): they counted nothing, so `p:first-child`
/// tied with `p` and a later `p` rule won (review_0005 fix session).
#[test]
fn structural_pseudo_classes_count_in_specificity() {
    assert_eq!(selector("p:first-child").specificity(), (0, 1, 1));
    assert_eq!(selector("li:nth-of-type(2n+1)").specificity(), (0, 1, 1));
    assert_eq!(selector("p:empty:last-child").specificity(), (0, 2, 1));
    assert_eq!(selector("p:not(.a)").specificity(), (0, 1, 1));
    assert_eq!(selector("p:not(#x)").specificity(), (1, 0, 1));
    assert_eq!(selector("p:not(:hover)").specificity(), (0, 1, 1));
    assert_eq!(selector("p:not(div)").specificity(), (0, 0, 2));
    let sheet = owned_sheet("p:first-child { color: red } p { color: blue }");
    let styles = HtmlStyles::from_sheet(&sheet);
    let first = ElementState {
        tag_index: 1,
        tag_count: 2,
        ..ElementState::default()
    };
    let style = styles.get(&element("p", None, &[]), Pseudo::default(), &[], &first);
    assert_eq!(
        style.color,
        Some(Color::srgb_u8(255, 0, 0)),
        "the more specific rule wins"
    );
}

/// Escaped class and id names match the unescaped name (lightningcss
/// decodes CSS escapes; ADR 0034 replaced the crate's own decoder).
#[test]
fn escaped_selector_names_match() {
    let state = ElementState::default();
    for (text, id, classes) in [
        (r".a\:b", None, &["a:b"][..]),
        (r".\31 23", None, &["123"][..]),
        (r"#\41 B", Some("AB"), &[][..]),
        (r".\1F600x", None, &["\u{1F600}x"][..]),
    ] {
        let element = element("p", id, classes);
        assert!(
            selector(text).matches(&element, Pseudo::default(), &[], &state),
            "{text}"
        );
    }
}

/// What a sheet's selectors read (the cache key's and the reuse
/// rule's input), per kind and position — `:not()` arguments
/// included.
#[test]
fn selector_reads_by_kind_and_position() {
    let reads = |css: &str| {
        let sheet = owned_sheet(css);
        HtmlStyles::from_sheet(&sheet).reads()
    };
    let none = SelectorReads::default();
    assert_eq!(reads("p { color: red } .a > #b { color: red }"), none);
    assert_eq!(
        reads("[data-x] { color: red }"),
        SelectorReads {
            dataset: true,
            ..none
        }
    );
    assert_eq!(
        reads("p:not([data-x]) { color: red }"),
        SelectorReads {
            dataset: true,
            ..none
        }
    );
    assert_eq!(
        reads(".a + p { color: red }"),
        SelectorReads {
            adjacent_siblings: true,
            ..none
        }
    );
    assert_eq!(
        reads(".a ~ p { color: red }"),
        SelectorReads {
            general_siblings: true,
            ..none
        }
    );
    assert_eq!(
        reads("p:first-child { color: red }"),
        SelectorReads {
            subject_position: true,
            ..none
        }
    );
    assert_eq!(
        reads("p:not(:last-child) { color: red }"),
        SelectorReads {
            subject_position: true,
            ..none
        }
    );
    assert_eq!(
        reads("li:first-child p { color: red }"),
        SelectorReads {
            context_position: true,
            ..none
        }
    );
    assert_eq!(
        reads("[data-x] + p:nth-child(2) { color: red }"),
        SelectorReads {
            dataset: true,
            adjacent_siblings: true,
            general_siblings: false,
            subject_position: true,
            context_position: false
        }
    );
    assert!(!none.sibling_dependent());
    for dependent in [
        SelectorReads {
            adjacent_siblings: true,
            ..none
        },
        SelectorReads {
            general_siblings: true,
            ..none
        },
        SelectorReads {
            subject_position: true,
            ..none
        },
        SelectorReads {
            context_position: true,
            ..none
        },
    ] {
        assert!(dependent.sibling_dependent(), "{dependent:?}");
    }
    assert!(
        !SelectorReads {
            dataset: true,
            ..none
        }
        .sibling_dependent()
    );
}

/// A `+` or a space inside parentheses, brackets or quotes is no
/// combinator: `:nth-child(-n+3)` (lightningcss keeps it as written)
/// and a spaced attribute value parse, and still match.
#[test]
fn combinator_characters_inside_arguments_and_values() {
    for (css, index, value, matches) in [
        ("p:nth-child(-n+3) { color: red }", 3, None, true),
        ("p:nth-child(-n+3) { color: red }", 4, None, false),
        ("p:nth-of-type(3n+1) { color: red }", 4, None, true),
        ("p:nth-of-type(3n+1) { color: red }", 2, None, false),
        (r#"p[data-x="a b"] { color: red }"#, 1, Some("a b"), true),
        (
            r#"p[data-x="a+b~c>d"] { color: red }"#,
            1,
            Some("a+b~c>d"),
            true,
        ),
        (r#"p[data-x="a b"] { color: red }"#, 1, Some("a"), false),
        // A `]` and a backslash-escaped quote inside the value.
        (r#"p[data-x="a] b"] { color: red }"#, 1, Some("a] b"), true),
        (r#"p[data-x='a"b'] { color: red }"#, 1, Some("a\"b"), true),
        (r#"p[data-x="a\\b"] { color: red }"#, 1, Some("a\\b"), true),
        (r#"p[data-x="\41 B"] { color: red }"#, 1, Some("AB"), true),
        // An escaped quote, then a `]` and a space, all in the value.
        (
            r#"p[data-x='a"] b'] { color: red }"#,
            1,
            Some("a\"] b"),
            true,
        ),
    ] {
        let sheet = owned_sheet(css);
        let styles = HtmlStyles::from_sheet(&sheet);
        assert_eq!(styles.sheet.rules.len(), 1, "{css} parses");
        let mut element = element("p", None, &[]);
        if let Some(value) = value {
            element.dataset.insert("x".to_owned(), value.to_owned());
        }
        let state = ElementState {
            tag_index: index,
            tag_count: 5,
            type_index: index,
            type_count: 5,
            ..ElementState::default()
        };
        let style = styles.get(&element, Pseudo::default(), &[], &state);
        assert_eq!(
            style.color.is_some(),
            matches,
            "{css} at {index} with {value:?}"
        );
    }
}

/// `X ~ subject` asks each element "does a preceding sibling match
/// `X`"; the list answers from one forward scan, so a whole list costs
/// at most one `X` match per entry (the engine's walk back per element
/// cost n²/2 — review_0005 I03's scaling test, failing in CI). Both
/// answers stay right: none before the match, all after it.
#[test]
fn later_sibling_scans_each_list_once() {
    let n = 200;
    let hot_at = 120;
    let list = SiblingList::new(
        (0..n)
            .map(|i| ancestor("p", if i == hot_at { &["hot"] } else { &[] }))
            .collect(),
    );
    let calls = std::cell::Cell::new(0);
    let answers: Vec<bool> = (0..n)
        .map(|count| {
            list.any_before(count, (7, false), |index| {
                calls.set(calls.get() + 1);
                list.list[index].classes.iter().any(|class| class == "hot")
            })
        })
        .collect();
    assert!(answers[..=hot_at].iter().all(|answer| !answer));
    assert!(answers[hot_at + 1..].iter().all(|answer| *answer));
    assert_eq!(calls.get(), hot_at + 1, "one scan, stopping at the match");
    // Another key (selector, either-way mode) scans on its own.
    assert!(!list.any_before(n, (7, true), |_| false));
}

/// Unsupported selectors skip the whole rule: sibling combinators,
/// attributes, and other pseudo-classes.
#[test]
fn sibling_combinators_match_preceding_siblings() {
    // DOM order: the section precedes the div; the div is the
    // immediately preceding sibling.
    let prev = vec![ancestor("section", &["page"]), ancestor("div", &["hot"])];
    let state = ElementState {
        previous_siblings: Some(Siblings::of(prev.clone())),
        ..ElementState::default()
    };
    // `+`: the immediately preceding sibling.
    assert!(
        selector(".hot + p").matches(&element("p", None, &[]), Pseudo::default(), &[], &state),
        "the hot div is the immediately preceding sibling"
    );
    // `+` does not reach past the adjacent sibling.
    assert!(
        !selector(".page + p").matches(&element("p", None, &[]), Pseudo::default(), &[], &state),
        "the page section is not adjacent"
    );
    // `~`: any preceding sibling.
    assert!(
        selector(".page ~ p").matches(&element("p", None, &[]), Pseudo::default(), &[], &state),
        "the page section precedes"
    );
    // The wrong sibling.
    assert!(!selector(".cold + p").matches(
        &element("p", None, &[]),
        Pseudo::default(),
        &[],
        &state
    ));
    // The first element has no preceding siblings.
    assert!(!selector(".hot + p").matches(
        &element("p", None, &[]),
        Pseudo::default(),
        &[],
        &ElementState::default()
    ));
    // A sibling combinator at a NON-subject position is outside the
    // grammar (ADR 0028's limit, kept by ADR 0034's allowlist): the
    // rule is skipped.
    assert!(Selector::parse(".hot + div p").is_none());
    // The sibling's parts still combine with the rest's ancestors
    // (`a b + c`: a is in c's chain, above the shared parent).
    assert!(
        selector(".page .hot + p").matches(
            &element("p", None, &[]),
            Pseudo::default(),
            &[ancestor("div", &["hot"]), ancestor("section", &["page"])],
            &state
        ),
        "the shared parent's chain backs the rest"
    );
    // The reactivity: a selector testing the SIBLING's pseudo state
    // (`:hover` on it) — a flip on the sibling may change this
    // element (the sibling's parts wildcarded).
    let sheet = owned_sheet(".hot:hover + p { color: #00ff00 }");
    assert!(HtmlStyles::from_sheet(&sheet).pseudo_reactive(&element("p", None, &[]), &[], &state));
    // A sibling keyed by class only (no pseudo) isn't: a flip on the
    // sibling can't change the match.
    let sheet = owned_sheet(".hot + p { color: #00ff00 }");
    assert!(!HtmlStyles::from_sheet(&sheet).pseudo_reactive(&element("p", None, &[]), &[], &state));
}

#[test]
fn attribute_selectors_match_data_attributes() {
    let element = element("p", None, &[]);
    let mut element = element;
    element
        .dataset
        .insert("kind".to_owned(), "magic".to_owned());
    let state = ElementState::default();
    // Presence.
    assert!(selector("p[data-kind]").matches(&element, Pseudo::default(), &[], &state));
    assert!(!selector("p[data-missing]").matches(&element, Pseudo::default(), &[], &state));
    // Value.
    assert!(selector("p[data-kind=\"magic\"]").matches(&element, Pseudo::default(), &[], &state));
    assert!(!selector("p[data-kind=\"other\"]").matches(&element, Pseudo::default(), &[], &state));
    // Single quotes.
    assert!(selector("p[data-kind='magic']").matches(&element, Pseudo::default(), &[], &state));
    // Prefix and suffix operators: a value shorter than the operand, or
    // one the operand's length would cut inside a character, matches
    // nothing (and must not be sliced). The selector model's random
    // documents reached these only on some seeds.
    for (value, text, expected) in [
        ("magic", "p[data-kind^=\"ma\"]", true),
        ("magic", "p[data-kind$=\"ic\"]", true),
        ("magic", "p[data-kind^=\"MA\" i]", true),
        ("magic", "p[data-kind^=\"mx\"]", false),
        ("m", "p[data-kind^=\"ma\"]", false),
        ("m", "p[data-kind$=\"ma\"]", false),
        ("aé", "p[data-kind^=\"ab\"]", false),
        ("éa", "p[data-kind$=\"ba\"]", false),
        ("é", "p[data-kind^=\"é\"]", true),
        ("en", "p[data-kind|=\"en\"]", true),
        ("en-US", "p[data-kind|=\"en\"]", true),
        ("english", "p[data-kind|=\"en\"]", false),
    ] {
        let mut element = element.clone();
        element.dataset.insert("kind".to_owned(), value.to_owned());
        assert_eq!(
            selector(text).matches(&element, Pseudo::default(), &[], &state),
            expected,
            "{text} on {value:?}"
        );
    }
    // A non-data attribute drops the rule (the crate's element model
    // carries only data-* attributes).
    assert!(Selector::parse("p[href]").is_none());
    // The specificity: an attribute counts as a class (a data rule
    // beats a type rule).
    let sheet = owned_sheet("p { color: #ffffff } p[data-kind] { color: #00ff00 }");
    let style = HtmlStyles::from_sheet(&sheet).get(&element, Pseudo::default(), &[], &state);
    assert_eq!(style.color, Some(Color::srgb(0.0, 1.0, 0.0)));
}

#[test]
fn unsupported_selectors_are_skipped() {
    // The sibling combinators are SUPPORTED now (ADR 0028, chunk E);
    // attributes stay unsupported. A structural pseudo in an ANCESTOR
    // position parses but never matches (the ancestor's own position
    // isn't threaded — a documented limit).
    assert!(Selector::parse("p[attr]").is_none());
    assert!(Selector::parse("div:nth-child(2) p").is_some());
    assert!(
        !selector("div:nth-child(2) p").matches(
            &element("p", None, &[]),
            Pseudo::default(),
            &[ancestor("div", &[])],
            &ElementState::default()
        ),
        "the ancestor's structural pseudo can't evaluate"
    );
    assert!(
        Selector::parse(".a > p b").is_some(),
        "chains of any length"
    );
}

/// `grid-template-areas` parses the areas' bounds and the implied
/// track counts; a declaration without areas is `None`.
#[test]
fn grid_areas_bounds_and_implied_tracks() {
    let style =
        declared("display: grid; grid-template-areas: \"logo nav\" \"main side\" \"main foot\";");
    let names = style.layout.grid_names.clone().expect("areas");
    assert_eq!(names.implied_rows, 3);
    assert_eq!(names.implied_columns, 2);
    assert_eq!(names.areas["logo"], [1, 2, 1, 2]);
    assert_eq!(names.areas["main"], [2, 4, 1, 2]);
    assert_eq!(names.areas["side"], [2, 3, 2, 3]);
    assert_eq!(names.areas["foot"], [3, 4, 2, 3]);
    // The implied tracks materialize on the node.
    let mut node = Node::default();
    style.layout.apply_to(&mut node);
    assert_eq!(node.grid_template_rows.len(), 3);
    assert_eq!(node.grid_template_columns.len(), 2);
}

/// `[name]` line names in the track lists register at their lines
/// (positive and negative).
#[test]
fn grid_line_names_register() {
    let style = declared("display: grid; grid-template-columns: [start] 1fr [mid] 2fr [end];");
    let names = style.layout.grid_names.expect("line names");
    // Two tracks, three lines: line `i` of 3 is also `i - 4`.
    assert_eq!(names.columns["start"], &[1, -3]);
    assert_eq!(names.columns["mid"], &[2, -2]);
    assert_eq!(names.columns["end"], &[3, -1]);
    // `grid-template`'s areas form: names before, between and after the
    // row strings land on their lines (a row without names still counts).
    let style =
        declared("display: grid; grid-template: [top] \"a\" 10px [mid] \"b\" [bottom] / 1fr;");
    let names = style.layout.grid_names.expect("line names");
    assert_eq!(names.rows["top"], &[1, -3]);
    assert_eq!(names.rows["mid"], &[2, -2]);
    assert_eq!(names.rows["bottom"], &[3, -1]);
    let style = declared("display: grid; grid-template: \"a\" [x] \"b\" / 1fr;");
    let names = style.layout.grid_names.expect("line names");
    assert_eq!(names.rows["x"], &[2, -2]);
}

/// A child's named placement resolves against the parent's template:
/// area names to their region's lines per side, line names to their
/// line; unknown names become `auto`.
#[test]
fn named_placement_resolves_against_the_parent() {
    let mut child = declared("grid-column: main / span 2; grid-row: side;");
    child.layout.resolve_names(None); // no parent grid: names become auto
    assert_eq!(child.layout.grid_column[0], Some(GridLineDecl::Auto));

    let parent = declared(
        "display: grid; grid-template-columns: [main-start] 1fr [main-end] 1fr; \
         grid-template-areas: \"head head\" \"side main\";",
    );
    let grid = parent.layout.grid_names.as_ref();
    let mut child = declared("grid-column: main / span 2; grid-row: side;");
    child.layout.resolve_names(grid);
    // The area `main`: column 2/3, row 2/3.
    assert_eq!(
        child.layout.grid_column,
        [Some(GridLineDecl::Line(2)), Some(GridLineDecl::Span(2)),]
    );
    assert_eq!(
        child.layout.grid_row,
        [Some(GridLineDecl::Line(2)), Some(GridLineDecl::Line(3)),]
    );
    // A named LINE: `main-start` is column line 1.
    let mut child = declared("grid-column: main-start / main-end;");
    child.layout.resolve_names(grid);
    assert_eq!(
        child.layout.grid_column,
        [Some(GridLineDecl::Line(1)), Some(GridLineDecl::Line(2)),]
    );
    // Unknown names become auto.
    let mut child = declared("grid-column: nope / nope;");
    child.layout.resolve_names(grid);
    assert_eq!(
        child.layout.grid_column,
        [Some(GridLineDecl::Auto), Some(GridLineDecl::Auto)]
    );
    // An occurrence index: the second line named `main-start` (none
    // here — only one) stays unresolvable.
    let mut child = declared("grid-column: 2 main-start;");
    child.layout.resolve_names(grid);
    assert_eq!(child.layout.grid_column[0], Some(GridLineDecl::Auto));
}

/// Negative named-line occurrences count from the end: `-1 a` is the
/// last `a` line (its negative spelling), and going further back than
/// there are occurrences leaves the placement auto (the old code
/// clamped to the first).
#[test]
fn negative_named_lines_count_from_the_end() {
    let style = declared("display: grid; grid-template-columns: [a] 1fr [a] 1fr [a] 1fr [b]");
    let grid = style.layout.grid_names.as_ref();
    let resolve = |placement: &str| {
        let mut child = declared(&format!("grid-column: {placement}"));
        child.layout.resolve_names(grid);
        child.layout.grid_column[0].clone()
    };
    // `-1 a` = the last `a` (line 3 of 4 = `-2`), `-2 a` = line 2
    // (`-3`), `-3 a` = line 1 (`-4`), and `-4 a` doesn't exist.
    assert_eq!(resolve("-1 a"), Some(GridLineDecl::Line(-2)));
    assert_eq!(resolve("-2 a"), Some(GridLineDecl::Line(-3)));
    assert_eq!(resolve("-3 a"), Some(GridLineDecl::Line(-4)));
    assert_eq!(resolve("-4 a"), Some(GridLineDecl::Auto));
}

/// A name at the end of a `repeat()` registers (the end boundary
/// exists after the last repetition), and the names around an
/// `auto-fill` repeat keep their knowable spellings: before the
/// repeat as positive lines, the final boundary from the end.
#[test]
fn repeat_names_register() {
    let style = declared("display: grid; grid-template-columns: repeat(2, [a] 1fr [b]) [c]");
    let names = style.layout.grid_names.expect("line names");
    // One track per repetition: `a`@1, the merged boundary (`b` and
    // `a` on the SAME line — registered once each; a duplicate
    // occurrence made `3 a` resolve to the first occurrence), then
    // `b` and the trailing `c`.
    assert_eq!(names.columns["a"], &[1, -3, 2, -2]);
    assert_eq!(names.columns["b"], &[2, -2, 3, -1]);
    assert_eq!(names.columns["c"], &[3, -1]);

    // A name on both sides of a merged boundary counts once: `3 a`
    // resolves to the third occurrence (the second track's end).
    let style =
        declared("display: grid; grid-template-columns: repeat(2, [a] 1fr [a]); grid-column: 3 a");
    let names = style.layout.grid_names.expect("line names");
    assert_eq!(names.columns["a"], &[1, -3, 2, -2, 3, -1]);
    let line = names.line(Axis::Column, Side::Start, "a", Some(3));
    assert_eq!(
        line,
        Some(GridLineDecl::Line(3)),
        "the merged boundary counts once, so the third occurrence is the last line"
    );
    let line = names.line(Axis::Column, Side::Start, "a", Some(-3));
    assert_eq!(
        line,
        Some(GridLineDecl::Line(-3)),
        "the third occurrence from the end resolves to the first line"
    );

    let style = declared(
        "display: grid; grid-template-columns: [full-start] repeat(auto-fill, 100px) [full-end]",
    );
    let names = style.layout.grid_names.expect("line names");
    assert_eq!(names.columns["full-start"], &[1]);
    assert_eq!(names.columns["full-end"], &[-1]);
}

/// A later grid declaration takes the earlier rule's names back: a
/// nameless `grid-template-rows` clears the row names, `none` clears
/// the areas, and the `grid-template`/`grid` shorthands reset the
/// whole table.
#[test]
fn later_grid_declarations_reset_names() {
    let style = declared("display: grid; grid-template-rows: [a] 1fr; grid-template-rows: 1fr");
    assert_eq!(
        style.layout.grid_names.map(|names| names.rows.is_empty()),
        Some(true)
    );
    let style = declared("display: grid; grid-template-areas: \"x y\"; grid-template-areas: none");
    let names = style.layout.grid_names.expect("table");
    assert!(names.areas.is_empty() && names.implied_rows == 0);
    let style = declared("display: grid; grid-template-areas: \"x y\"; grid-template: 1fr / 1fr");
    let names = style.layout.grid_names.expect("table");
    assert!(names.areas.is_empty() && names.rows.is_empty() && names.columns.is_empty());
}

/// `grid-area: name` places on the area's whole region (all four
/// sides, side-aware).
#[test]
fn grid_area_places_the_region() {
    let parent = declared("display: grid; grid-template-areas: \"head head\" \"side main\";");
    let grid = parent.layout.grid_names.as_ref();
    let mut child = declared("grid-area: main;");
    child.layout.resolve_names(grid);
    assert_eq!(
        child.layout.grid_row,
        [Some(GridLineDecl::Line(2)), Some(GridLineDecl::Line(3)),]
    );
    assert_eq!(
        child.layout.grid_column,
        [Some(GridLineDecl::Line(2)), Some(GridLineDecl::Line(3)),]
    );
    let placement = grid_placement(&child.layout.grid_row);
    assert_eq!(placement, Some(GridPlacement::start_end(2, 3)));
}

fn declared(declarations: &str) -> ElementStyle {
    let sheet = owned_sheet(&format!("p {{ {declarations} }}"));
    HtmlStyles::from_sheet(&sheet).get(
        &element("p", None, &[]),
        Pseudo::default(),
        &[],
        &ElementState::default(),
    )
}

/// `declared` with a `TemplateContext` lookup: `context(name)` answers
/// `var(--name)`.
fn declared_with_context(declarations: &str, context: &[(&str, &str)]) -> ElementStyle {
    let sheet = owned_sheet(&format!("p {{ {declarations} }}"));
    let context = |name: &str| {
        context
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.to_string())
    };
    HtmlStyles::from_sheet(&sheet).with_context(&context).get(
        &element("p", None, &[]),
        Pseudo::default(),
        &[],
        &ElementState::default(),
    )
}

/// bug_0238 (honggfuzz, CI): an `hsl()`/`hwb()` hue that overflowed to
/// infinity made lightningcss hand cssparser-color a NaN hue, which it
/// `debug_assert!`ed (UPSTREAM U45). bevy_markup's parser (ADR 0048)
/// refuses a non-finite number anywhere: the declaration drops, in
/// every build, from a sheet, a `style` attribute or a substituted
/// `var()` value; the rest of the sheet applies.
#[test]
fn an_infinite_hue_drops_its_declaration() {
    for color in [
        "hsl(1e39 50% 50%)",
        "hsl(1e39, 50%, 50%)",
        "hwb(1e39 2% 8%)",
        "hsl(calc(infinity) 50% 50%)",
        "hsl(calc(NaN) 50% 50%)",
    ] {
        // The sheet loader's parse: the sheet loads, the color drops.
        let style = declared(&format!("color: {color}; opacity: 0.5"));
        assert!(style.color.is_none(), "{color}: {:?}", style.color);
        assert_eq!(style.opacity, Some(0.5), "{color}");
        // A `style` attribute.
        let html = format!(r#"<p style="color: {color}">x</p>"#);
        let dom = tl::parse(&html, tl::ParserOptions::default()).unwrap();
        let tag = dom
            .children()
            .iter()
            .find_map(|handle| handle.get(dom.parser()).and_then(|node| node.as_tag()))
            .expect("the <p>");
        assert!(inline_style(tag).is_none(), "{color}");
    }
    // A substituted `var()` value: the declaration is dropped.
    let style = declared_with_context("color: hsl(var(--h) 50% 50%)", &[("--h", "1e39")]);
    assert!(style.color.is_none(), "{:?}", style.color);
    // Finite hues, however large, are colors.
    for color in ["hsl(1e30 50% 50%)", "hwb(-1e30 2% 8%)"] {
        let style = declared(&format!("color: {color}"));
        assert!(style.color.is_some(), "{color}");
    }
}

/// bug_0245 (honggfuzz, CI): a NaN in `min()`/`max()`/`clamp()` reached
/// an `unreachable!()` in lightningcss (UPSTREAM U49), in release builds
/// too. bevy_markup's math refuses NaN and infinity, and parses the
/// other math functions as unsupported: each declaration drops.
#[test]
fn a_nan_math_argument_drops_its_declaration() {
    for value in [
        "min(1, NaN)",
        "min(1%, nan)",
        "max(1%, NaN)",
        "clamp(1%, NaN, 3%)",
        "min(1, sqrt(-1))",
        "min(1, mod(1, 0))",
        "min(1, calc(infinity - infinity))",
    ] {
        let style = declared(&format!("opacity: {value}; color: red"));
        assert!(style.opacity.is_none(), "{value}: {:?}", style.opacity);
        assert!(style.color.is_some(), "{value}: the rest applies");
        // A `style` attribute.
        let html = format!(r#"<p style="opacity: {value}">x</p>"#);
        let dom = tl::parse(&html, tl::ParserOptions::default()).unwrap();
        let tag = dom
            .children()
            .iter()
            .find_map(|handle| handle.get(dom.parser()).and_then(|node| node.as_tag()))
            .expect("the <p>");
        assert!(inline_style(tag).is_none(), "{value}");
    }
    // A substituted `var()` value: the declaration is dropped.
    let style = declared_with_context("color: hsl(0 min(1%, var(--n)) 50%)", &[("--n", "NaN")]);
    assert!(style.color.is_none(), "{:?}", style.color);
    // Finite arguments are ordinary CSS.
    let style = declared("opacity: min(1, 2); color: hsl(0 min(1%, 2%) 50%)");
    assert_eq!(style.opacity, Some(1.0));
    assert!(style.color.is_some());
}

/// A `var()` graph can be exponential: a self-reference with two
/// fallbacks recursed ~2³² times, and a doubling reference chain
/// doubled the output per level (20 levels ≈ 1.5 s). Resolution is
/// memoized per declaration with cycle detection and a budget, so
/// both terminate fast; the declaration is dropped when unresolvable
/// or over budget.
#[test]
fn var_substitution_terminates_on_pathological_sheets() {
    let start = std::time::Instant::now();
    // A self-reference with fallbacks (the depth-bounded recursion
    // never finished this).
    let _ = declared("p { --a: var(--a, 1px) var(--a, 1px); width: var(--a) }");
    // A doubling chain whose output would exceed the budget.
    let mut sheet = String::from("--v0: 1px; ");
    for i in 1..24 {
        sheet.push_str(&format!("--v{i}: var(--v{}) var(--v{}); ", i - 1, i - 1));
    }
    sheet.push_str("width: var(--v23)");
    let _ = declared(&sheet);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(2),
        "the pathological sheets took {:?}",
        start.elapsed()
    );
}

/// The substitution budget counts what is read, not only what is
/// written: a fallback is read twice (cut out of its `var()`, then
/// substituted) at every level of nesting, and comments and
/// whitespace write nothing. A tiny value reached through 70 KB of
/// comment is dropped; through a short one it resolves.
#[test]
fn var_substitution_budget_counts_what_is_read() {
    let through = |comment: usize| {
        declared(&format!(
            "width: var(--missing, /*{}*/ 3px)",
            "x".repeat(comment)
        ))
        .layout
        .width
    };
    assert_eq!(through(16), Some(Val::Px(3.0)));
    assert_eq!(through(70 * 1024), None);
    // Nested fallbacks re-read the rest at every level: 128 levels of
    // a 1 KB comment read ~16 MB, though the output is one length.
    let mut value = String::from("3px");
    for _ in 0..128 {
        value = format!("var(--missing, /*{}*/ {value})", "x".repeat(1024));
    }
    assert_eq!(declared(&format!("width: {value}")).layout.width, None);
}

/// A `var()` declaration resolves once per cascade, not once per
/// element it applies to: its result depends only on its text, the
/// sheet's custom properties and the context.
#[test]
fn var_declarations_resolve_once_per_cascade() {
    let sheet = owned_sheet("p { --w: 3px; width: var(--w); height: var(--w, 1px) }");
    let styles = HtmlStyles::from_sheet(&sheet);
    for class in 0..50 {
        let class = format!("c{class}");
        let style = styles.get(
            &element("p", None, &[class.as_str()]),
            Pseudo::default(),
            &[],
            &ElementState::default(),
        );
        assert_eq!(style.layout.width, Some(Val::Px(3.0)));
    }
    // 50 elements, one cache entry each; two declarations resolved.
    assert_eq!(styles.cache.borrow().len(), 50);
    assert_eq!(styles.resolved.borrow().len(), 2);
}

/// The transitive var() closure runs in linear time (a worklist): a
/// 4000-level chain used to re-scan every declaration per fixpoint
/// round (quadratic, seconds at load).
#[test]
fn var_names_closure_is_linear() {
    // The chain points BACKWARD (`--v{i}` reads `--v{i-1}`): the old
    // fixpoint loop re-scanned every declaration per round and
    // resolved one link per round (20k rounds × 20k declarations);
    // the worklist visits each name once. A forward chain converges
    // in one pass even for the loop, guarding nothing. The 2 s bound
    // leaves ~25x headroom over the worklist's cost while failing
    // the fixpoint loop by 60x.
    let mut sheet = String::from("p { --v0: 1px; ");
    for i in 1..=20000 {
        sheet.push_str(&format!("--v{i}: var(--v{}); ", i - 1));
    }
    sheet.push_str("width: var(--v20000) }");
    let parsed = owned_sheet(&sheet);
    let start = std::time::Instant::now();
    let names = var_names(&parsed);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(2),
        "the closure took {:?}",
        start.elapsed()
    );
    assert!(names.contains(&"--v0".to_owned()));
    assert!(names.contains(&"--v19999".to_owned()));
}

/// Pathologically large track counts drop the declaration instead of
/// overflowing the line arithmetic (an `i16` line number; debug
/// builds panicked on the subtraction).
#[test]
fn pathological_track_counts_drop_the_declaration() {
    // A 40 000-way repeat: no panic, no columns.
    let style = declared("display: grid; grid-template-columns: repeat(40000, 1fr)");
    assert_eq!(style.layout.grid_template_columns, None);
    // With names (the registration path).
    let style = declared("display: grid; grid-template-columns: repeat(40000, [a] 1fr)");
    assert_eq!(style.layout.grid_template_columns, None);
    // A 40 000-row template with names.
    let style = declared(concat!(
        "display: grid; grid-template-columns: 1fr; grid-template-rows: ",
        "repeat(40000, auto)"
    ));
    assert_eq!(style.layout.grid_template_rows, None);
    // The count × tracks product saturates (review_0003 G38): this
    // one is 2^32 + 2, which wrapped to 2 on 32-bit targets and
    // slipped under the cap. (On 64-bit it never wrapped; the test
    // pins the outcome on every target.)
    let style =
        declared("display: grid; grid-template-columns: repeat(1431655766, [a] 1px 1px 1px)");
    assert_eq!(style.layout.grid_template_columns, None);
    // A normal grid still resolves.
    let style = declared("display: grid; grid-template-columns: repeat(3, [a] 1fr)");
    assert!(
        style.layout.grid_template_columns.is_some(),
        "a normal repeat was dropped"
    );
    let names = style.layout.grid_names.expect("line names");
    assert_eq!(names.columns["a"], &[1, -4, 2, -3, 3, -2]);
}

/// A dashed custom declaration's substitution is skipped whether
/// anything reads it or not: the substituted value is re-parsed and
/// discarded either way (F20 skipped only the unconsumed ones; a
/// *consumed* chain still substituted per element — 20k links took
/// 3.45 s, review_0003 G29). Var resolution is untouched: it reads
/// the raw sheet values.
#[test]
fn consumed_custom_declarations_arent_substituted_either() {
    let mut sheet = String::from("p { ");
    for i in 0..20_000 {
        sheet.push_str(&format!("--v{i}: var(--v{}); ", i + 1));
    }
    // The chain is consumed: `width` reads --v0 (transitively the
    // whole chain) — the resolution itself is capped by
    // MAX_VAR_DEPTH and drops, which is fine; the point is the cost.
    sheet.push_str("width: var(--v0) }");
    let parsed = owned_sheet(&sheet);
    let styles = HtmlStyles::from_sheet(&parsed);
    let start = std::time::Instant::now();
    let style = styles.get(
        &element("p", None, &[]),
        Pseudo::default(),
        &[],
        &ElementState::default(),
    );
    let elapsed = start.elapsed();
    assert!(
        elapsed < std::time::Duration::from_millis(150),
        "the consumed chain was substituted: {elapsed:?}"
    );
    assert_eq!(style.layout.width, None);
    // A short chain still resolves through the raw values.
    let style = declared("--a: var(--b); --b: 1px; width: var(--a)");
    assert_eq!(style.layout.width, Some(Val::Px(1.0)));
}

/// A cycle is invalid at computed-value time, *including* the
/// fallbacks on the cycle's `var()`s (CSS Variables 1 §2.3): the
/// declaration drops instead of resolving through the fallback.
#[test]
fn var_cycle_fallbacks_dont_apply() {
    // A self-reference with a fallback: the fallback doesn't rescue it.
    let style = declared("--a: var(--a, 5px); width: var(--a)");
    assert_eq!(style.layout.width, None);
    // An indirect cycle: --a → --b → --a.
    let style = declared("--a: var(--b); --b: var(--a, 5px); width: var(--a)");
    assert_eq!(style.layout.width, None);
    // Every member is invalid, not only the one closing the cycle:
    // the declaration's own fallback applies (review_0002 F25: `--a`
    // resolved to its fallback 1px, and the width became 1px).
    let style = declared("--a: var(--b, 1px); --b: var(--a, 2px); width: var(--a, 7px)");
    assert_eq!(style.layout.width, Some(Val::Px(7.0)));
    let style = declared("--a: var(--b, 1px); --b: var(--a, 2px); width: var(--b, 8px)");
    assert_eq!(style.layout.width, Some(Val::Px(8.0)));
    // A name outside the cycle that references a member takes its own
    // fallback: --x isn't on the cycle.
    let style =
        declared("--a: var(--b, 1px); --b: var(--a, 2px); --x: var(--a, 3px); width: var(--x)");
    assert_eq!(style.layout.width, Some(Val::Px(3.0)));
    // The cycle is local: an unrelated property still resolves.
    let style = declared("--a: var(--a, 5px); color: #00ff00; width: 10px");
    assert_eq!(style.color, Some(Color::srgb(0.0, 1.0, 0.0)));
    assert_eq!(style.layout.width, Some(Val::Px(10.0)));
}

/// A `var()` chain whose every link nests functions: the substitution
/// recursion is bounded (G08's 64 × ~500-frame shape aborted the
/// process). On a 2 MiB thread the unbounded recursion would abort;
/// with the bound the declaration is dropped. Within the bound,
/// values still resolve.
#[test]
fn var_function_nesting_is_capped() {
    // 64 var links × 50 nested functions each: without the bound the
    // chain runs thousands of frames deep (a 2 MiB thread aborts).
    let mut sheet = String::from("--v0: 1px; ");
    for i in 1..64 {
        sheet.push_str(&format!(
            "--v{i}: {}var(--v{}){} ; ",
            "f(".repeat(50),
            i - 1,
            ")".repeat(50)
        ));
    }
    sheet.push_str("width: var(--v63)");
    // The probe runs on a 2 MiB thread (cargo test's default is
    // larger): a stack overflow aborts the whole process, so the
    // join's Err (or the abort) is the falsification signal.
    let handle = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn({
            let sheet = sheet.clone();
            move || {
                let style = declared(&sheet);
                assert_eq!(style.layout.width, None, "the over-bound chain drops");
            }
        })
        .expect("spawn");
    handle.join().expect("no stack overflow");

    // A long plain chain still resolves through the cap (the
    // substitute depth of 20 links ≈ 22, far under the bound).
    let mut sheet = String::from("--v0: 1px; ");
    for i in 1..20 {
        sheet.push_str(&format!("--v{i}: var(--v{}); ", i - 1));
    }
    sheet.push_str("width: var(--v19)");
    // 4 links × `calc()` nests: the substituted value's parens add up
    // across the links. 4 × 2 = 8 stays within the paren bound and
    // resolves; 4 × 3 = 12 passes the load (each link is 3 deep) but
    // its substitution is dropped before the re-parse (bug_0179: a
    // chain of comma-less `light-dark(` links would otherwise re-parse
    // in exponential time per element).
    let chain = |nests: usize| {
        let mut s2 = String::from("--w0: 1px; ");
        for i in 1..=4 {
            s2.push_str(&format!(
                "--w{i}: {}var(--w{}){} ; ",
                "calc(".repeat(nests),
                i - 1,
                ")".repeat(nests)
            ));
        }
        s2 + "width: var(--w4)"
    };
    assert_eq!(declared(&chain(2)).layout.width, Some(Val::Px(1.0)));
    assert_eq!(declared(&chain(3)).layout.width, None);
    assert_eq!(declared(&sheet).layout.width, Some(Val::Px(1.0)));
}

/// A reference that failed the depth cap is not memoized: a sibling
/// reference from a shallower depth still resolves, so the result
/// does not depend on reference order (G34). The chain ends in
/// `--x`/`--y` so that a reference reached at the var-depth limit
/// fails inside the chain, while the same names resolve from the top.
#[test]
fn depth_cap_failures_are_not_memoized() {
    let mut sheet = String::from("--v1: var(--x); --x: var(--y); --y: 1px; ");
    for i in 2..64 {
        sheet.push_str(&format!("--v{i}: var(--v{}); ", i - 1));
    }
    // `--v63`'s chain is 66 var()s deep: `--x`/`--y` are past the var
    // depth cap within it and the fallback applies; reached directly,
    // they resolve.
    let first = declared(&format!("{sheet}margin: var(--v63, 2px) var(--x)"));
    let second = declared(&format!("{sheet}margin: var(--x) var(--v63, 2px)"));
    let px = |v: f32| Some(Val::Px(v));
    assert_eq!(
        first.layout.margin,
        [px(2.0), px(1.0), px(2.0), px(1.0)],
        "the chain fails at depth, the fallback applies, --x still resolves"
    );
    // Reversed, the chain's `--x` is already memoized as resolved, so
    // `--v63` resolves too. Without the fix the first chain's depth
    // failure was memoized and this order dropped the declaration.
    assert_eq!(second.layout.margin, [px(1.0); 4]);
}

/// Untrusted CSS text that nests parentheses (functions included)
/// deeper than any authored value is rejected before lightningcss's
/// own unbounded parser runs (G08's load-time abort): an inline
/// `style=` attribute is dropped, and the substitution of a context
/// value into a declaration cannot produce an unparseable value.
#[test]
fn pathological_nesting_is_rejected_before_the_parser() {
    let deep = |count: usize| "(".repeat(count) + "1px" + &")".repeat(count);
    assert!(nesting_over_limit(&deep(40)));
    assert!(!nesting_over_limit(&deep(MAX_CSS_PAREN_NESTING)));
    // Unbalanced closing parens don't trip the scan.
    assert!(!nesting_over_limit("))))) width: 1px"));

    // Every block kind counts (review_0004 H02: nested style rules
    // weren't counted, and 1000 of them aborted the parser).
    let rules = |count: usize| format!("p {{ {} }}", "a {".repeat(count));
    assert!(nesting_over_limit(&rules(40)));
    assert!(nesting_over_limit(&"[".repeat(40)));
    // Closers that cssparser doesn't treat as closing this block
    // can't hide the nesting: in a string, a comment, an escape, an
    // unquoted URL, or of another kind.
    for filler in [r#""}""#, "'}'", "/* } */", r"\}", "url(})", "]", ")"] {
        let text = format!("a {{ {filler} ").repeat(40);
        assert!(nesting_over_limit(&text), "{filler}");
    }
    assert!(!nesting_over_limit(r#"(")")"#));
    assert!(nesting_over_limit(&r#"( ")" "#.repeat(40)));
    // Real CSS: nested at-rules and rules, functions, quoted and
    // unquoted URLs, strings and comments holding brackets, escapes.
    let authored = r#"
        @supports (display: grid) { @media (min-width: 600px) {
            .panel { & > p { width: calc(min(100%, max(10px, 2em)) - 4px) } }
        } }
        .a::after { content: "{ ( [" }  /* } ) ] */
        .b { background: url(img/a\).png); border-image: url("x{.png") 4 }
        .c\{ { color: red }
    "#;
    assert!(!nesting_over_limit(authored), "authored CSS passes");

    // The inline path drops the attribute instead of crashing.
    let html = format!(r#"<p style="width: {}">x</p>"#, deep(400));
    let dom = tl::parse(&html, tl::ParserOptions::default()).unwrap();
    let tag = dom
        .children()
        .iter()
        .find_map(|handle| handle.get(dom.parser()).and_then(|node| node.as_tag()))
        .expect("the <p>");
    assert!(inline_style(tag).is_none(), "the deep attribute is dropped");

    // A context value's parens are scanned where its substitution is
    // re-parsed: the declaration drops.
    assert_eq!(
        declared_with_context("width: calc(var(--w) - 10px)", &[("--w", &deep(400))])
            .layout
            .width,
        None,
    );
}

/// Nested functions whose parse time doubles per level in lightningcss
/// are rejected by depth, well inside the block bound (bug_0179: the
/// nightly css fuzzer timed out on nested `light-dark(`; lightningcss
/// #1382 and #1389). Without the paren bound a depth-30 `style=`
/// attribute took minutes (`light-dark(`) or hours (`calc(var(…))`).
#[test]
fn exponential_function_nesting_is_rejected() {
    let light_dark = |depth: usize| format!("color: {}", "light-dark(".repeat(depth));
    // `depth` is the paren depth: the inner `var(` is one of them.
    let custom = |depth: usize| {
        format!(
            "--x: {}var(--a){}",
            "light-dark(".repeat(depth - 1),
            ")".repeat(depth - 1)
        )
    };
    let calc_var =
        |depth: usize| (1..depth).fold("var(--x)".to_owned(), |v, _| format!("calc({v} - 1px)"));
    for (name, shape) in [
        ("light-dark", &light_dark as &dyn Fn(usize) -> String),
        ("custom-property light-dark", &custom),
        ("calc(var)", &calc_var),
    ] {
        assert!(
            !nesting_over_limit(&shape(MAX_CSS_PAREN_NESTING)),
            "{name} at the bound passes"
        );
        assert!(
            nesting_over_limit(&shape(MAX_CSS_PAREN_NESTING + 1)),
            "{name} past the bound"
        );
    }
    // Brackets between the functions don't hide them: parens count alone.
    assert!(nesting_over_limit(
        &"[light-dark(".repeat(MAX_CSS_PAREN_NESTING + 1)
    ));
    // Closed parens give their depth back.
    assert!(!nesting_over_limit(&"calc(1px) ".repeat(100)));

    // The inline path drops the attribute at once.
    let start = std::time::Instant::now();
    for value in [light_dark(30), calc_var(30)] {
        let html = format!(r#"<p style="width: 1px; {value}">x</p>"#);
        let dom = tl::parse(&html, tl::ParserOptions::default()).unwrap();
        let tag = dom
            .children()
            .iter()
            .find_map(|handle| handle.get(dom.parser()).and_then(|node| node.as_tag()))
            .expect("the <p>");
        assert!(inline_style(tag).is_none(), "the attribute is dropped");
    }
    assert!(
        start.elapsed().as_secs() < 5,
        "rejected before the parser runs"
    );
}

/// bug_0183: whether a `url(` is a URL token is cssparser's answer.
/// A name that only ends in `url` (`\0url`, `\(url`, `\28 url`), a
/// hash, an at-keyword or a unit is a function or plain `(` whose
/// blocks count; a URL spelled with an escape (`u\72l(`) hides its
/// `/*`; a string ends at any CSS newline. Each passed the pre-scan
/// with nested `light-dark(` after it and parsed for seconds.
#[test]
fn names_ending_in_url_are_not_url_tokens() {
    let nested = "light-dark(".repeat(MAX_CSS_PAREN_NESTING + 1);
    for prefix in [
        "\0url(",
        "\\(url(",
        "\\28 url(",
        "\\28\r\nurl(",
        "#url(",
        "#-url(",
        "@url(",
        "1url(",
        "1e5url(",
        "-.5url(",
        "u\\72l(/*)",
        "URL(a)",
        "url(\u{a0}\"x)",
        "\"x\r",
        "'x\x0c",
        "/* url( */",
    ] {
        let text = format!("a{{color:{prefix}{nested}*/");
        assert!(nesting_over_limit(&text), "counted after {prefix:?}");
    }
    // What cssparser reads as one token still hides what's inside.
    for hidden in [
        format!("url({nested})"),
        format!("url( {nested})"),
        format!("u\\72l({nested})"),
        format!("\\75rl({nested})"),
        format!("x url({nested}"),
        format!("<!--url({nested}"),
        format!("-->url({nested}"),
        format!("1..url({nested})"),
        format!("url(\\){nested})"),
        format!("\"{nested}\""),
        format!("\"\\\r\n{nested}\""),
        format!("/*{nested}*/"),
    ] {
        assert!(!nesting_over_limit(&hidden), "hidden: {hidden:.24?}");
    }
}

/// bug_0184: an unquoted URL ends where cssparser ends it. After the
/// URL's whitespace the next byte is consumed unescaped, so `\)` there
/// closes the URL; a quote, `(`, a non-printable byte or an escaped
/// newline makes it a bad URL that ends at the next `)`; in the body,
/// a hex escape eats one whitespace, so `\41 \)` stays inside. Each
/// expectation is derived from cssparser 0.37's `consume_unquoted_url`
/// and confirmed by its tokenizer.
#[test]
fn unquoted_urls_end_where_cssparser_ends_them() {
    let nested = "light-dark(".repeat(MAX_CSS_PAREN_NESTING + 1);
    for (url, counted) in [
        ("url(a \\)", true),
        ("url(\\( \\)", true),
        ("url( a b)", true),
        ("url(a\")", true),
        ("url(a()", true),
        ("url(a\x01)", true),
        ("url(a\\\n)", true),
        ("url(a \\\\)", false),
        ("url(\\41 \\)", false),
        ("url(a\\))", true),
    ] {
        let text = format!("{url}{nested})");
        assert_eq!(nesting_over_limit(&text), counted, "{url:?}");
        let (parens, _) = cssparser_nesting(&text);
        assert_eq!(
            parens > MAX_CSS_PAREN_NESTING,
            counted,
            "cssparser on {url:?}"
        );
    }
}

/// The walk recurses at most to the limits: a million unclosed blocks
/// of each kind are rejected on the test's 2 MB thread, in one linear
/// pass (cssparser skips what the walk doesn't enter iteratively).
#[test]
fn the_pre_scan_recursion_is_bounded() {
    for opener in ["(", "[", "{", "a(", "url(\"x\" ", "light-dark("] {
        let text = opener.repeat(1_000_000);
        assert!(nesting_over_limit(&text), "{opener:?}");
    }
}

/// The tokenizer's own nesting of `text`: the deepest `(` blocks
/// (functions included) and the deepest blocks of any kind.
fn cssparser_nesting(text: &str) -> (usize, usize) {
    use cssparser::{ParseError, Parser, ParserInput, Token};
    fn walk(input: &mut Parser, parens: usize, blocks: usize, deepest: &mut (usize, usize)) {
        loop {
            let paren = match input.next_including_whitespace_and_comments() {
                Err(_) => return,
                Ok(Token::Function(_) | Token::ParenthesisBlock) => true,
                Ok(Token::SquareBracketBlock | Token::CurlyBracketBlock) => false,
                Ok(_) => continue,
            };
            let (parens, blocks) = (parens + usize::from(paren), blocks + 1);
            *deepest = (deepest.0.max(parens), deepest.1.max(blocks));
            let _ = input.parse_nested_block(|inner| {
                walk(inner, parens, blocks, deepest);
                Ok::<_, ParseError<()>>(())
            });
        }
    }
    let mut input = ParserInput::new(text);
    let mut deepest = (0, 0);
    walk(&mut Parser::new(&mut input), 0, 0, &mut deepest);
    deepest
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(4096))]

    /// The pre-scan never counts less than cssparser: whatever text
    /// nests past a bound for the tokenizer, it rejects. The scan walks
    /// cssparser's own tokens now, so this pins the walk (its early
    /// exit, its two counts) against a full walk of the same tokens;
    /// the hand-written scan it replaced failed it twice (bug_0183,
    /// bug_0184). Text built from the tokens that open, close or hide
    /// blocks, and the ones whose boundaries decide what hides.
    #[test]
    fn the_pre_scan_never_undercounts_the_tokenizer(
        parts in proptest::collection::vec(
            proptest::sample::select(&[
                "(", ")", "[", "]", "{", "}", "a(", "url(", "URL(", "u\\72l(",
                "\\75rl(", "\\", "\\(", "\\)", "\\28 ", "\\\n", "\0", "#", "@",
                "1", "1e", "+", "-", ".", "-->", "<!--", "\"", "'", "/*", "*/",
                " ", "\n", "\r", "\r\n", "\x0c", "\t", "\x01", "\x7f", "\u{a0}", "é",
                "x", "_", "%",
                "light-dark(", "calc(",
            ][..]),
            0..60,
        )
    ) {
        let text = parts.concat();
        let (parens, blocks) = cssparser_nesting(&text);
        if parens > MAX_CSS_PAREN_NESTING || blocks > MAX_CSS_NESTING {
            proptest::prop_assert!(
                nesting_over_limit(&text),
                "cssparser nests {parens} parens, {blocks} blocks: {text:?}"
            );
        }
    }
}

/// A name-heavy `repeat()` is linear in the registrations (G28: the
/// duplicate check scanned every entry per registration — a
/// repeat(1000, [a0 … a999]) took seconds per element style). The
/// bound leaves ~10x headroom while failing the quadratic by 2x+.
#[test]
fn name_heavy_repeats_stay_linear() {
    use std::time::Instant;
    let names = (0..1000)
        .map(|i| format!("a{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    // The registration runs per element style, not at sheet parse.
    // (`declared` wraps its argument in `p { … }` itself.)
    let sheet = format!("display: grid; grid-template-columns: repeat(1000, [{names}] 1px)");
    let t = Instant::now();
    let _ = declared(&sheet).layout.grid_names;
    let elapsed = t.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "grid-name registration is quadratic again: {elapsed:?}"
    );
}

/// A shorthand whose value has an unsupported side drops the whole
/// declaration (the earlier rule's values stand): the per-side
/// `.or(take)` half-applied — `grid-column: 2 / 3` then `span x / 5`
/// gave [2, 5], `border-radius: 8px` then `calc(10% + 2px) 4px`
/// gave [8, 4, 8, 4] — neither rule's value (review_0003 G33).
#[test]
fn unsupported_shorthand_sides_drop_the_whole_declaration() {
    let get = |rules: &str| {
        HtmlStyles::from_sheet(&owned_sheet(rules)).get(
            &element("p", None, &[]),
            Pseudo::default(),
            &[],
            &ElementState::default(),
        )
    };
    let style =
        get("p { display: grid; grid-column: 2 / 3 } p { display: grid; grid-column: span x / 5 }");
    assert_eq!(style.layout.grid_column[0], Some(GridLineDecl::Line(2)));
    assert_eq!(style.layout.grid_column[1], Some(GridLineDecl::Line(3)));

    let style = get(concat!(
        "p { display: grid; grid-area: 1 / 2 / 3 / 4 } ",
        "p { display: grid; grid-area: span x / 7 / 8 / 9 }",
    ));
    assert_eq!(style.layout.grid_row[0], Some(GridLineDecl::Line(1)));
    assert_eq!(style.layout.grid_row[1], Some(GridLineDecl::Line(3)));
    assert_eq!(style.layout.grid_column[0], Some(GridLineDecl::Line(2)));
    assert_eq!(style.layout.grid_column[1], Some(GridLineDecl::Line(4)));

    let style = get("p { border-radius: 8px } p { border-radius: calc(10% + 2px) 4px }");
    assert_eq!(
        style.layout.border_radius[0],
        Some((Val::Px(8.0), Val::Px(8.0)))
    );
    assert_eq!(
        style.layout.border_radius[1],
        Some((Val::Px(8.0), Val::Px(8.0)))
    );
    assert_eq!(
        style.layout.border_radius[2],
        Some((Val::Px(8.0), Val::Px(8.0)))
    );
    assert_eq!(
        style.layout.border_radius[3],
        Some((Val::Px(8.0), Val::Px(8.0)))
    );
    // A supported shorthand still applies.
    let style = get("p { border-radius: 8px } p { border-radius: 4px 6px }");
    assert_eq!(
        style.layout.border_radius[1],
        Some((Val::Px(6.0), Val::Px(6.0)))
    );
}

/// Deep: drops instead of overflowing.
#[test]
fn var_chain_depth_is_capped() {
    // Deep: drops instead of overflowing.
    let mut sheet = String::from("--v0: 7px; ");
    for i in 1..1000 {
        sheet.push_str(&format!("--v{i}: var(--v{}); ", i - 1));
    }
    sheet.push_str("width: var(--v999)");
    assert_eq!(declared(&sheet).layout.width, None);

    // Within the cap: resolves through the chain.
    let mut sheet = String::from("--v0: 7px; ");
    for i in 1..20 {
        sheet.push_str(&format!("--v{i}: var(--v{}); ", i - 1));
    }
    sheet.push_str("width: var(--v19)");
    assert_eq!(declared(&sheet).layout.width, Some(Val::Px(7.0)));
}

/// `var()` resolves in properties lightningcss has no typed form for
/// (`pointer-events`, `outline-offset`): they arrive as custom
/// properties, whose raw tokens are substituted like any other value.
#[test]
fn var_resolves_in_unknown_properties() {
    let style = declared("--pe: none; pointer-events: var(--pe)");
    assert_eq!(style.pointer_events, Some(false));
    let style = declared("--offset: 2px; outline-offset: var(--offset)");
    assert_eq!(style.outline.offset, Some(2.0));
    let style = declared_with_context("pointer-events: var(--pe)", &[("--pe", "auto")]);
    assert_eq!(style.pointer_events, Some(true));
}

/// `var_names` follows references through the sheet's own `--`
/// declarations: `--a: var(--brand)` contributes `--brand` when `--a`
/// is referenced (a template change to `--brand` must restyle), and
/// an unreferenced declaration contributes nothing.
#[test]
fn var_names_are_transitive() {
    assert_eq!(
        var_names(&owned_sheet(
            "p { --a: var(--brand); color: var(--a) } div { --unused: var(--other) }"
        )),
        ["--a", "--brand"]
    );
    assert_eq!(
        var_names(&owned_sheet("p { color: var(--brand) }")),
        ["--brand"]
    );
}

/// `restore_from` undoes everything `apply_to` writes: a `fixed`
/// position (the insets and the position type are the node's; the
/// old code restored only `absolute`/`relative`) and the `auto`
/// tracks implied by `grid-template-areas` (written when the
/// template fields are undeclared).
#[test]
fn restore_from_undoes_fixed_and_implied_tracks() {
    let mut names = GridNames::default();
    names.implied_rows = 2;
    let layout = LayoutDecl {
        position: Some(CssPosition::Fixed),
        inset: [Some(Val::Px(10.0)), None, None, None],
        grid_names: Some(names),
        ..LayoutDecl::default()
    };
    let base = Node::default();
    let mut node = base.clone();
    layout.apply_to(&mut node);
    assert_eq!(node.position_type, PositionType::Absolute);
    assert_eq!(node.top, Val::Px(10.0));
    assert_eq!(node.grid_template_rows.len(), 2);
    layout.restore_from(&base, &mut node);
    assert_eq!(node.position_type, base.position_type);
    assert_eq!(node.top, base.top);
    assert_eq!(node.grid_template_rows, base.grid_template_rows);
}

/// An unsupported value drops the declaration: the earlier rule's
/// value (and its calc) stand, instead of being erased.
#[test]
fn unsupported_values_dont_erase_earlier_values() {
    let get = |rules: &str, classes: &[&str]| {
        HtmlStyles::from_sheet(&owned_sheet(rules)).get(
            &element("p", None, classes),
            Pseudo::default(),
            &[],
            &ElementState::default(),
        )
    };
    // An unsupported track invalidates the whole declaration.
    let style = get(
        "p { grid-template-columns: 100px 1fr } p.x { grid-template-columns: fit-content(2em) 1fr }",
        &["x"],
    );
    assert_eq!(
        style.layout.grid_template_columns.as_ref().map(|t| t.len()),
        Some(2)
    );
    let style = get("p { row-gap: 8px } p { row-gap: 5% }", &[]);
    assert_eq!(style.row_gap, Some(8.0));
    let style = get(
        "p { width: calc(50% - 10px) } p { width: fit-content }",
        &[],
    );
    assert!(style.calc.iter().any(|(prop, _)| *prop == CalcProp::Width));
    // Control: without the invalid value the later declaration wins.
    let style = get("p { width: 10px } p { width: 20px }", &[]);
    assert_eq!(style.layout.width, Some(Val::Px(20.0)));
    // The remaining `= helper(value)` sites keep the earlier value
    // when the helper rejects it.
    let style = get(
        "p { grid-column: 2 / 3 } p { grid-column: span x / 4 }",
        &[],
    );
    assert_eq!(style.layout.grid_column[0], Some(GridLineDecl::Line(2)));
    let style = get("p { outline-width: 2px } p { outline-width: 1ex }", &[]);
    assert_eq!(style.outline.width, Some(2.0));
    let style = get("p { outline-offset: 2px } p { outline-offset: 1em }", &[]);
    assert_eq!(style.outline.offset, Some(2.0));
    let style = get(
        "p { pointer-events: none } p { pointer-events: visiblePainted }",
        &[],
    );
    assert_eq!(style.pointer_events, Some(false));
    let style = get("p { visibility: hidden } p { visibility: collapse }", &[]);
    assert_eq!(style.layout.visibility, Some(false));
    let style = get(
        "p { border-radius: 8px } p { border-radius: calc(10% + 2px) }",
        &[],
    );
    assert_eq!(
        style.layout.border_radius[0],
        Some((Val::Px(8.0), Val::Px(8.0)))
    );
}

/// `initial`/`inherit`/`unset`/`revert` return the field to its
/// initial value instead of being ignored (the earlier rule's value
/// used to show through). `inherit` resolves to the initial value
/// too: the cascade keeps no parent computed style (documented).
#[test]
fn inherit_initial_unset_clear_the_field() {
    let get = |rules: &str| {
        HtmlStyles::from_sheet(&owned_sheet(rules)).get(
            &element("p", None, &[]),
            Pseudo::default(),
            &[],
            &ElementState::default(),
        )
    };
    assert_eq!(get("p { color: #ff0000 } p { color: initial }").color, None);
    assert_eq!(get("p { color: #ff0000 } p { color: inherit }").color, None);
    assert_eq!(get("p { color: #ff0000 } p { color: unset }").color, None);
    // A layout keyword: the field clears.
    assert_eq!(
        get("p { width: 200px } p { width: initial }").layout.width,
        None
    );
    // Control: without the keyword the later value still wins.
    assert_eq!(
        get("p { color: #ff0000 } p { color: #0000ff }").color,
        Some(Color::srgb(0.0, 0.0, 1.0))
    );
    // A keyword drops the property's calc() too (the field and its
    // calc reset together; the calc used to survive the keyword and
    // resolve again at layout).
    let style = get("p { width: calc(50% + 10px) } p { width: initial }");
    assert!(style.layout.width.is_none());
    assert!(style.calc.iter().all(|(p, _)| p != &CalcProp::Width));
    let style = get("p { margin: calc(1em + 2px) } p { margin: unset }");
    assert!(style.calc.iter().all(|(p, _)| !matches!(
        p,
        CalcProp::MarginTop | CalcProp::MarginRight | CalcProp::MarginBottom | CalcProp::MarginLeft
    )));
    // A shorthand's keyword owns its own sides only (G31: mapping
    // both `margin` and `inset` to all eight dropped the other
    // property's calc entries).
    let style = get("p { left: calc(50% - 10px) } p { margin: initial }");
    assert_eq!(
        style
            .calc
            .iter()
            .find(|(p, _)| *p == CalcProp::Left)
            .map(|(_, c)| c.clone()),
        Some(CalcExpr::Sum(
            Box::new(CalcExpr::Val(Val::Percent(50.0))),
            Box::new(CalcExpr::Val(Val::Px(-10.0)))
        )),
        "left's calc survives margin: initial"
    );
    let style = get("p { margin: calc(1em + 2px) } p { inset: initial }");
    assert!(
        style
            .calc
            .iter()
            .any(|(p, _)| matches!(p, CalcProp::MarginTop)),
        "the margin calc survives inset: initial"
    );

    // A per-corner keyword resets its corner only.
    let style = get(concat!(
        "p { border-radius: 8px } p { border-top-left-radius: initial }"
    ));
    assert_eq!(style.layout.border_radius[0], None);
    assert_eq!(
        style.layout.border_radius[1],
        Some((Val::Px(8.0), Val::Px(8.0)))
    );
    assert_eq!(
        style.layout.border_radius[3],
        Some((Val::Px(8.0), Val::Px(8.0)))
    );

    // An unknown property's keyword resets too (G32: they arrived as
    // a Custom with an Unknown name and fell through to the
    // substitution, where F38's keep-earlier rule kept the old
    // value).
    let style = get("p { pointer-events: none } p { pointer-events: initial }");
    assert_eq!(style.pointer_events, None, "pointer-events resets");
    let style = get("p { outline-offset: 2px } p { outline-offset: initial }");
    assert_eq!(style.outline.offset, None, "outline-offset resets");
    // A keyword after the reset keeps working (the keep-earlier rule
    // must not resurrect the old value).
    let style =
        get("p { pointer-events: none } p { pointer-events: initial } p { pointer-events: none }");
    assert_eq!(style.pointer_events, Some(false));
}

/// `*:hover` (lightningcss prints it back without the `*`) and a bare
/// `:focus-visible` match any element in that state — the focus-ring
/// rule's shape.
#[test]
fn pseudo_only_compounds_match_any_element() {
    let style = |pseudo| {
        let sheet = owned_sheet(":focus-visible { color: #ff0000 } *:hover { color: #00ff00 }");
        HtmlStyles::from_sheet(&sheet).get(
            &element("p", None, &[]),
            pseudo,
            &[],
            &ElementState::default(),
        )
    };
    assert_eq!(
        style(Pseudo {
            focus_visible: true,
            ..default()
        })
        .color,
        Some(Color::srgb(1.0, 0.0, 0.0))
    );
    assert_eq!(
        style(Pseudo {
            hover: true,
            ..default()
        })
        .color,
        Some(Color::srgb(0.0, 1.0, 0.0))
    );
    assert_eq!(style(Pseudo::default()).color, None);
}

/// `visibility`: `hidden`/`visible` map to the subtree-hide flag;
/// `collapse` (table-specific) is skipped, left undeclared.
#[test]
fn visibility_maps_to_subtree_hide() {
    let layout = |css: &str| declared(css).layout;
    assert_eq!(layout("visibility: hidden").visibility, Some(false));
    assert_eq!(layout("visibility: visible").visibility, Some(true));
    assert_eq!(layout("visibility: collapse").visibility, None);
    assert_eq!(layout("width: 5px").visibility, None);
}

/// The `transition` shorthand parses to the animatable properties'
/// entries: durations/delays in seconds, easings kept as curves; other
/// properties (and `all`) are skipped; a repeated property keeps the
/// last declaration; the longhands are unsupported.
#[test]
fn transition_shorthand_parses_per_property() {
    let style = declared("transition: background-color 0.2s ease-in, color 0.1s linear 0.05s");
    assert_eq!(style.transitions.len(), 2);
    assert_eq!(
        style.transitions[0].property,
        TransitionProp::BackgroundColor
    );
    assert!((style.transitions[0].duration - 0.2).abs() < 1e-5);
    assert_eq!(style.transitions[0].delay, 0.0);
    assert_eq!(style.transitions[0].easing, Easing::EaseIn);
    assert_eq!(style.transitions[1].property, TransitionProp::TextColor);
    assert!((style.transitions[1].duration - 0.1).abs() < 1e-5);
    assert!((style.transitions[1].delay - 0.05).abs() < 1e-5);
    assert_eq!(style.transitions[1].easing, Easing::Linear);

    // Unanimatable properties and `all` are dropped; border-color (all
    // four sides at once) is animatable.
    let style = declared("transition: width 1s, all 1s, border-color 2s");
    assert_eq!(style.transitions.len(), 1);
    assert_eq!(style.transitions[0].property, TransitionProp::BorderColor);
    assert!((style.transitions[0].duration - 2.0).abs() < 1e-5);

    // A repeated property keeps the last declaration.
    let style = declared("transition: color 1s, color 3s");
    assert_eq!(style.transitions.len(), 1);
    assert!((style.transitions[0].duration - 3.0).abs() < 1e-5);

    // Longhands are unsupported (skipped, logged).
    let style = declared("transition-property: color; transition-duration: 1s");
    assert_eq!(style.transitions, Vec::new());

    // No transition: nothing declared.
    let style = declared("color: #ff0000");
    assert_eq!(style.transitions, Vec::new());
}

/// bug_0249: a mixed-unit `calc()` is added up at layout time, after
/// parsing bounded its terms; a non-finite sum is skipped (an infinite
/// or NaN size panics in bevy_ui and parley, UPSTREAM U52, U53), and a
/// finite one is clamped to the bound.
#[test]
fn calc_resolution_is_finite_and_bounded() {
    let basis = CalcBasis {
        em: 16.0,
        rem: 16.0,
        viewport: Vec2::new(800.0, 600.0),
        content: Vec2::new(400.0, 300.0),
    };
    let px = |v| Box::new(CalcExpr::Val(Val::Px(v)));
    let infinite = CalcExpr::Sum(px(f32::MAX), px(f32::MAX));
    assert_eq!(infinite.resolve(&basis, true), None);
    let nan = CalcExpr::Sum(px(f32::INFINITY), px(f32::NEG_INFINITY));
    assert_eq!(nan.resolve(&basis, true), None);
    let product = CalcExpr::Product(f32::MAX, Box::new(CalcExpr::Val(Val::Em(10.0))));
    assert_eq!(product.resolve(&basis, true), None);
    let huge = CalcExpr::Sum(px(1e20), Box::new(CalcExpr::Val(Val::Em(1.0))));
    assert_eq!(
        huge.resolve(&basis, true),
        Some(crate::css::value::MAX_CSS_MAGNITUDE)
    );
    let ordinary = CalcExpr::Sum(px(10.0), Box::new(CalcExpr::Val(Val::Percent(50.0))));
    assert_eq!(ordinary.resolve(&basis, true), Some(210.0));

    // Through the cascade: the expression the parser kept resolves to a
    // bounded number however the terms were written.
    let style = declared(
        "width: calc(3e38px + 1em + 3e38px); height: calc((3e38px + 1em + 3e38px) + (-3e38px + 1em - 3e38px))",
    );
    assert_eq!(style.calc.len(), 2, "{:?}", style.calc);
    for (prop, expr) in &style.calc {
        let value = expr.resolve(&basis, prop.horizontal());
        assert!(
            value.is_none_or(|v| v.is_finite() && v.abs() <= crate::css::value::MAX_CSS_MAGNITUDE),
            "{prop:?}: {value:?}"
        );
    }
}

/// bug_0249: relative font sizes multiply down the tree; the computed
/// size stays within [0, `MAX_FONT_SIZE`] (glyph rasterization panics
/// far below `f32::MAX`, UPSTREAM U54).
#[test]
fn computed_font_sizes_are_bounded() {
    assert_eq!(FontSizeSpec::Px(1e8).resolve(16.0, 16.0), MAX_FONT_SIZE);
    assert_eq!(
        FontSizeSpec::Inherited(1e8).resolve(1e8, 16.0),
        MAX_FONT_SIZE
    );
    assert_eq!(FontSizeSpec::Root(1e8).resolve(16.0, 1e8), MAX_FONT_SIZE);
    assert_eq!(FontSizeSpec::Inherited(f32::NAN).resolve(16.0, 16.0), 0.0);
    assert_eq!(FontSizeSpec::Px(-5.0).resolve(16.0, 16.0), 0.0);
    assert_eq!(FontSizeSpec::Inherited(2.0).resolve(16.0, 16.0), 32.0);
    // Ten levels of 1000em: past f32::MAX unclamped.
    let mut size = 16.0;
    for _ in 0..10 {
        size = FontSizeSpec::Inherited(1000.0).resolve(size, 16.0);
        assert!(size.is_finite() && size <= MAX_FONT_SIZE, "{size}");
    }
}

/// CSS variables: `var(--x)` resolves from the sheet's `--x`
/// declarations, then the context (which wins), then the reference's
/// fallback; an unresolvable reference without a fallback drops the
/// declaration; recursion is bounded.
#[test]
fn css_variables_resolve_from_sheet_context_and_fallback() {
    let style = declared("--accent: #f0b429; color: var(--accent)");
    assert_eq!(
        style.color,
        Some(Color::srgb(240.0 / 255.0, 180.0 / 255.0, 41.0 / 255.0))
    );

    // Context wins over the sheet, and works for names the sheet
    // doesn't declare.
    let style = declared_with_context(
        "--accent: red; color: var(--accent); width: var(--w)",
        &[("--accent", "blue"), ("--w", "160")],
    );
    assert_eq!(style.color, Some(Color::srgb(0.0, 0.0, 1.0)));
    assert_eq!(style.layout.width, Some(Val::Px(160.0)));

    // Fallback: used when neither the context nor the sheet has the
    // name; the fallback's own `var()`s resolve.
    let style = declared("color: var(--missing, #ffffff)");
    assert_eq!(style.color, Some(Color::srgb(1.0, 1.0, 1.0)));
    let style = declared("--c: #00ff00; color: var(--missing, var(--c))");
    assert_eq!(style.color, Some(Color::srgb(0.0, 1.0, 0.0)));

    // Unresolvable (no fallback): the declaration is dropped, the
    // element styles as if it weren't declared.
    let style = declared("color: var(--missing); width: 5px");
    assert_eq!(style.color, None);
    assert_eq!(style.layout.width, Some(Val::Px(5.0)));

    // A fallback does not rescue a resolution failure inside itself.
    let style = declared("color: var(--missing, var(--also-missing))");
    assert_eq!(style.color, None);

    // Self-referential variables drop the declaration instead of
    // recursing forever.
    let style = declared("--a: var(--b); --b: var(--a); color: var(--a)");
    assert_eq!(style.color, None);

    // A var() in a multi-part (unparsed) property resolves too.
    let style = declared_with_context("margin: var(--m)", &[("--m", "1px 2px")]);
    assert_eq!(
        style.layout.margin,
        [
            Some(Val::Px(1.0)),
            Some(Val::Px(2.0)),
            Some(Val::Px(1.0)),
            Some(Val::Px(2.0))
        ]
    );

    // calc() around var(): substitution is textual (as in browsers —
    // a unitless number where a length is required is invalid), so a
    // same-unit sum collapses at style time.
    let style = declared_with_context("width: calc(var(--w) + 40px)", &[("--w", "120px")]);
    assert_eq!(style.layout.width, Some(Val::Px(160.0)));
    let style = declared_with_context("width: calc(var(--w) + 40px)", &[("--w", "120")]);
    assert_eq!(style.layout.width, None);
}

/// Every supported layout property and value maps onto the Bevy value
/// CSS means, through its longhand and its shorthand, so a dropped or
/// crossed arm shows up per property.
#[test]
fn layout_properties_map_to_bevy_values() {
    let layout = |css: &str| declared(css).layout;
    assert_eq!(layout("display: none").display, Some(Display::None));
    assert_eq!(layout("display: block").display, Some(Display::Block));
    assert_eq!(layout("display: flex").display, Some(Display::Flex));
    assert_eq!(layout("display: inline-flex").display, Some(Display::Flex));
    assert_eq!(layout("display: inline").display, None);

    assert_eq!(
        layout("overflow: hidden scroll").overflow,
        [
            Some(OverflowAxisDecl::Hidden),
            Some(OverflowAxisDecl::Scroll)
        ]
    );
    assert_eq!(
        layout("overflow: clip").overflow,
        [Some(OverflowAxisDecl::Clip), Some(OverflowAxisDecl::Clip)]
    );
    // ADR 0027: `auto` keeps its own declaration (the build clips and
    // the promotion system scrolls if needed).
    assert_eq!(
        layout("overflow-y: auto").overflow,
        [None, Some(OverflowAxisDecl::Auto)]
    );
    assert_eq!(
        layout("overflow-x: visible").overflow,
        [Some(OverflowAxisDecl::Visible), None]
    );

    let flow = layout("flex-flow: column-reverse wrap");
    assert_eq!(flow.flex_direction, Some(FlexDirection::ColumnReverse));
    assert_eq!(flow.flex_wrap, Some(FlexWrap::Wrap));
    assert_eq!(
        layout("flex-wrap: wrap-reverse").flex_wrap,
        Some(FlexWrap::WrapReverse)
    );

    let flex = layout("flex: 2 3 40px");
    assert_eq!(
        (flex.flex_grow, flex.flex_shrink, flex.flex_basis),
        (Some(2.0), Some(3.0), Some(Val::Px(40.0)))
    );
    assert_eq!(layout("flex-shrink: 0.5").flex_shrink, Some(0.5));
    assert_eq!(layout("flex-basis: auto").flex_basis, Some(Val::Auto));

    assert_eq!(
        layout("justify-content: normal").justify_content,
        Some(JustifyContent::Default)
    );
    assert_eq!(
        layout("justify-content: end").justify_content,
        Some(JustifyContent::End)
    );
    assert_eq!(layout("justify-content: left").justify_content, None);
    for (value, expected) in [
        ("normal", AlignContent::Default),
        ("space-between", AlignContent::SpaceBetween),
        ("space-around", AlignContent::SpaceAround),
        ("space-evenly", AlignContent::SpaceEvenly),
        ("stretch", AlignContent::Stretch),
        ("center", AlignContent::Center),
        ("start", AlignContent::Start),
        ("end", AlignContent::End),
        ("flex-start", AlignContent::FlexStart),
        ("flex-end", AlignContent::FlexEnd),
    ] {
        let css = format!("align-content: {value}");
        assert_eq!(layout(&css).align_content, Some(expected), "{css}");
    }
    assert_eq!(
        layout("align-items: baseline").align_items,
        Some(AlignItems::Baseline)
    );
    assert_eq!(
        layout("align-self: normal").align_self,
        Some(AlignSelf::Stretch)
    );

    assert_eq!(layout("width: auto").width, Some(Val::Auto));
    assert_eq!(layout("height: 50%").height, Some(Val::Percent(50.0)));
    assert_eq!(layout("min-height: 10vh").min_height, Some(Val::Vh(10.0)));
    assert_eq!(layout("max-height: 30px").max_height, Some(Val::Px(30.0)));
    assert_eq!(layout("max-width: none").max_width, Some(Val::Auto));
    assert_eq!(layout("width: min-content").width, None);
    assert_eq!(layout("width: 2em").width, Some(Val::Em(2.0)));

    assert_eq!(
        layout("margin-top: 1px").margin,
        [Some(Val::Px(1.0)), None, None, None]
    );
    assert_eq!(
        layout("margin-right: 2px").margin,
        [None, Some(Val::Px(2.0)), None, None]
    );
    assert_eq!(
        layout("margin-bottom: auto").margin,
        [None, None, Some(Val::Auto), None]
    );
    assert_eq!(
        layout("margin-left: 10%").margin,
        [None, None, None, Some(Val::Percent(10.0))]
    );
    assert_eq!(layout("column-gap: 6px").column_gap, Some(6.0));
    assert_eq!(
        layout("box-sizing: border-box").box_sizing,
        Some(BoxSizing::BorderBox)
    );
}

/// Grid containers: `display`, explicit and implicit tracks (every track
/// size form, `repeat()`, shorthands), auto flow and box alignment's
/// inline axis, mapped onto the Bevy value CSS means; unsupported parts
/// (font-relative tracks, areas, named lines) drop the declaration.
#[test]
fn grid_container_properties_map_to_bevy_values() {
    use MaxTrackSizingFunction as Max;
    use MinTrackSizingFunction as Min;
    let layout = |css: &str| declared(css).layout;
    assert_eq!(layout("display: grid").display, Some(Display::Grid));
    assert_eq!(layout("display: inline-grid").display, Some(Display::Grid));

    let columns =
        |css: &str| layout(&format!("grid-template-columns: {css}")).grid_template_columns;
    assert_eq!(
        columns("100px 1fr 20% 10vw"),
        Some(vec![
            GridTrack::px(100.0),
            GridTrack::fr(1.0),
            GridTrack::percent(20.0),
            GridTrack::vw(10.0),
        ])
    );
    assert_eq!(
        columns("auto min-content max-content fit-content(40px) fit-content(50%)"),
        Some(vec![
            GridTrack::auto(),
            GridTrack::min_content(),
            GridTrack::max_content(),
            GridTrack::fit_content_px(40.0),
            GridTrack::fit_content_percent(50.0),
        ])
    );
    assert_eq!(
        columns("minmax(50px, 2fr) minmax(min-content, 25%)"),
        Some(vec![
            GridTrack::minmax(Min::Px(50.0), Max::Fraction(2.0)),
            GridTrack::minmax(Min::MinContent, Max::Percent(25.0)),
        ])
    );
    assert_eq!(
        columns("20px repeat(3, 1fr 10px)"),
        Some(vec![
            GridTrack::px(20.0),
            RepeatedGridTrack::repeat_many(3, vec![GridTrack::fr(1.0), GridTrack::px(10.0)]),
        ])
    );
    assert_eq!(
        columns("repeat(auto-fill, minmax(50px, 1fr))"),
        Some(vec![RepeatedGridTrack::minmax(
            GridTrackRepetition::AutoFill,
            Min::Px(50.0),
            Max::Fraction(1.0),
        )])
    );
    assert_eq!(
        columns("repeat(auto-fit, 40px)"),
        Some(vec![RepeatedGridTrack::px(
            GridTrackRepetition::AutoFit,
            40.0
        )])
    );
    assert_eq!(
        columns("[a] 1fr [b]"),
        Some(vec![GridTrack::fr(1.0)]),
        "the tracks map; the names register on the table"
    );
    // Font-relative tracks map to taffy's `Em`/`Rem` sizing functions.
    assert_eq!(
        columns("1fr 2em"),
        Some(vec![
            GridTrack::fr(1.0),
            GridTrack::minmax(
                MinTrackSizingFunction::Em(2.0),
                MaxTrackSizingFunction::Em(2.0)
            )
        ])
    );
    assert_eq!(
        layout("grid-template-rows: none").grid_template_rows,
        Some(Vec::new())
    );
    assert_eq!(
        layout("grid-template-rows: 30px auto").grid_template_rows,
        Some(vec![GridTrack::px(30.0), GridTrack::auto()])
    );

    assert_eq!(
        layout("grid-auto-rows: 30px").grid_auto_rows,
        Some(vec![GridTrack::px(30.0)])
    );
    assert_eq!(
        layout("grid-auto-columns: minmax(10px, auto) 1fr").grid_auto_columns,
        Some(vec![
            GridTrack::minmax(Min::Px(10.0), Max::Auto),
            GridTrack::fr(1.0)
        ])
    );
    for (value, expected) in [
        ("row", GridAutoFlow::Row),
        ("column", GridAutoFlow::Column),
        // Bare `dense` is `row dense` (lightningcss refused it,
        // UPSTREAM U10).
        ("dense", GridAutoFlow::RowDense),
        ("dense row", GridAutoFlow::RowDense),
        ("column dense", GridAutoFlow::ColumnDense),
    ] {
        let css = format!("grid-auto-flow: {value}");
        assert_eq!(layout(&css).grid_auto_flow, Some(expected), "{css}");
    }

    let template = layout("grid-template: 30px auto / 1fr 2fr");
    assert_eq!(
        template.grid_template_rows,
        Some(vec![GridTrack::px(30.0), GridTrack::auto()])
    );
    assert_eq!(
        template.grid_template_columns,
        Some(vec![GridTrack::fr(1.0), GridTrack::fr(2.0)])
    );
    let grid = layout("grid: auto-flow dense 40px / repeat(2, 1fr)");
    assert_eq!(grid.grid_auto_flow, Some(GridAutoFlow::RowDense));
    assert_eq!(grid.grid_auto_rows, Some(vec![GridTrack::px(40.0)]));
    assert_eq!(
        grid.grid_template_columns,
        Some(vec![RepeatedGridTrack::fr(2, 1.0)])
    );
    assert_eq!(grid.grid_template_rows, Some(Vec::new()));
    let areas = layout("grid-template-areas: \"a b\"");
    assert_eq!(areas.grid_template_rows, None);
    assert_eq!(areas.grid_template_columns, None);

    for (value, expected) in [
        ("normal", Some(JustifyItems::Default)),
        ("stretch", Some(JustifyItems::Stretch)),
        ("baseline", Some(JustifyItems::Baseline)),
        ("center", Some(JustifyItems::Center)),
        ("start", Some(JustifyItems::Start)),
        ("flex-start", Some(JustifyItems::Start)),
        ("end", Some(JustifyItems::End)),
        ("self-end", Some(JustifyItems::End)),
        ("left", None),
        ("legacy", None),
    ] {
        let css = format!("justify-items: {value}");
        assert_eq!(layout(&css).justify_items, expected, "{css}");
    }
    for (value, expected) in [
        ("auto", Some(JustifySelf::Auto)),
        ("normal", Some(JustifySelf::Stretch)),
        ("stretch", Some(JustifySelf::Stretch)),
        ("baseline", Some(JustifySelf::Baseline)),
        ("center", Some(JustifySelf::Center)),
        ("self-start", Some(JustifySelf::Start)),
        ("flex-end", Some(JustifySelf::End)),
        ("right", None),
    ] {
        let css = format!("justify-self: {value}");
        assert_eq!(layout(&css).justify_self, expected, "{css}");
    }
}

/// Grid item placement (`grid-row`/`-column`, their longhands and
/// `grid-area`) resolves onto Bevy's start/span/end the way CSS
/// placement does, with later longhands overriding one side.
#[test]
fn grid_placements_map_to_bevy_values() {
    let node = |css: &str| {
        let mut node = Node::default();
        declared(css).layout.apply_to(&mut node);
        node
    };
    let column = |css: &str| node(css).grid_column;
    assert_eq!(column("grid-column: 1 / 3"), GridPlacement::start_end(1, 3));
    assert_eq!(column("grid-column: 2"), GridPlacement::start(2));
    assert_eq!(column("grid-column: span 2"), GridPlacement::span(2));
    assert_eq!(column("grid-column: auto"), GridPlacement::auto());
    assert_eq!(
        column("grid-column: 2 / span 3"),
        GridPlacement::start_span(2, 3)
    );
    assert_eq!(
        column("grid-column: span 2 / 4"),
        GridPlacement::end_span(4, 2)
    );
    assert_eq!(column("grid-column: auto / -1"), GridPlacement::end(-1));
    assert_eq!(
        column("grid-column: span 2 / span 3"),
        GridPlacement::span(2),
        "end span dropped"
    );
    assert_eq!(column("grid-column-start: 2"), GridPlacement::start(2));
    assert_eq!(column("grid-column-end: 3"), GridPlacement::end(3));
    assert_eq!(
        column("grid-column: 1 / 3; grid-column-end: span 2"),
        GridPlacement::start_span(1, 2)
    );
    assert_eq!(
        column("grid-column: a / 3"),
        GridPlacement::end(3),
        "named line skipped"
    );
    assert_eq!(
        column("color: red"),
        GridPlacement::default(),
        "undeclared keeps the node's"
    );

    let row = |css: &str| node(css).grid_row;
    assert_eq!(row("grid-row: 2 / span 3"), GridPlacement::start_span(2, 3));
    assert_eq!(row("grid-row-start: span 2"), GridPlacement::span(2));
    assert_eq!(row("grid-row-end: -2"), GridPlacement::end(-2));

    let area = node("grid-area: 1 / 2 / 3 / 4");
    assert_eq!(area.grid_row, GridPlacement::start_end(1, 3));
    assert_eq!(area.grid_column, GridPlacement::start_end(2, 4));
    let area = node("grid-area: 2 / 3");
    assert_eq!(area.grid_row, GridPlacement::start(2));
    assert_eq!(area.grid_column, GridPlacement::start(3));
}

/// Per-side border widths go to their own side; `border-image-width` and
/// `-outset` are ignored without disturbing the rest.
#[test]
fn border_sides_and_ignored_border_image_parts() {
    let sides = |css: &str| declared(css).border_width;
    assert_eq!(
        sides("border-top-width: 1px"),
        [Some(1.0), None, None, None]
    );
    assert_eq!(
        sides("border-right-width: 2px"),
        [None, Some(2.0), None, None]
    );
    assert_eq!(
        sides("border-bottom-width: 3px"),
        [None, None, Some(3.0), None]
    );
    assert_eq!(
        sides("border-left-width: 4px"),
        [None, None, None, Some(4.0)]
    );
    let style = declared("border-image-width: 9px; border-image-outset: 3px; border-width: 2px");
    assert_eq!(style.border_width, [Some(2.0); 4]);
    assert!(style.border_image.is_none(), "{:?}", style.border_image);
}

/// Every `justify-content`, `align-items` and `align-self` value and
/// the remaining flex keywords map onto the Bevy value CSS means; the
/// unsupported ones (`left`/`right`, `last baseline`) are skipped.
#[test]
fn alignment_values_map_to_bevy_values() {
    let layout = |css: String| declared(&css).layout;
    for (value, expected) in [
        ("space-between", JustifyContent::SpaceBetween),
        ("space-around", JustifyContent::SpaceAround),
        ("space-evenly", JustifyContent::SpaceEvenly),
        ("stretch", JustifyContent::Stretch),
        ("center", JustifyContent::Center),
        ("start", JustifyContent::Start),
        ("flex-start", JustifyContent::FlexStart),
        ("flex-end", JustifyContent::FlexEnd),
    ] {
        assert_eq!(
            layout(format!("justify-content: {value}")).justify_content,
            Some(expected),
            "{value}"
        );
    }
    assert_eq!(
        layout("justify-content: right".into()).justify_content,
        None
    );
    for (value, expected) in [
        ("normal", AlignItems::Default),
        ("stretch", AlignItems::Stretch),
        ("center", AlignItems::Center),
        ("start", AlignItems::Start),
        ("self-start", AlignItems::Start),
        ("end", AlignItems::End),
        ("self-end", AlignItems::End),
        ("flex-start", AlignItems::FlexStart),
        ("flex-end", AlignItems::FlexEnd),
    ] {
        assert_eq!(
            layout(format!("align-items: {value}")).align_items,
            Some(expected),
            "{value}"
        );
    }
    assert_eq!(
        layout("align-items: last baseline".into()).align_items,
        None
    );
    for (value, expected) in [
        ("auto", AlignSelf::Auto),
        ("stretch", AlignSelf::Stretch),
        ("baseline", AlignSelf::Baseline),
        ("center", AlignSelf::Center),
        ("start", AlignSelf::Start),
        ("self-start", AlignSelf::Start),
        ("end", AlignSelf::End),
        ("self-end", AlignSelf::End),
        ("flex-start", AlignSelf::FlexStart),
        ("flex-end", AlignSelf::FlexEnd),
    ] {
        assert_eq!(
            layout(format!("align-self: {value}")).align_self,
            Some(expected),
            "{value}"
        );
    }
    assert_eq!(layout("align-self: last baseline".into()).align_self, None);
    assert_eq!(layout("align-content: baseline".into()).align_content, None);

    assert_eq!(
        layout("flex-direction: column".into()).flex_direction,
        Some(FlexDirection::Column)
    );
    assert_eq!(
        layout("flex-direction: row".into()).flex_direction,
        Some(FlexDirection::Row)
    );
    assert_eq!(
        layout("flex-wrap: nowrap".into()).flex_wrap,
        Some(FlexWrap::NoWrap)
    );
    assert_eq!(
        layout("display: contents".into()).display,
        None,
        "unsupported keyword"
    );
    assert_eq!(
        layout("box-sizing: content-box".into()).box_sizing,
        Some(BoxSizing::ContentBox)
    );
}

/// Lengths, keywords and fallbacks: viewport units, the border-width
/// keywords, the CSS Fonts 4 font-size keyword scale (medium = 16px),
/// `normal`/`lighter` weights; `calc()`, `%` padding/gap, intrinsic max
/// sizes and non-`url()` border-image sources are skipped (left
/// undeclared), never mis-mapped.
#[test]
fn units_keywords_and_unsupported_values() {
    let layout = |css: &str| declared(css).layout;
    assert_eq!(layout("min-width: 10vmin").min_width, Some(Val::VMin(10.0)));
    assert_eq!(layout("max-width: 20vmax").max_width, Some(Val::VMax(20.0)));
    assert_eq!(layout("width: calc(10px + 5%)").width, None);
    assert_eq!(layout("max-height: min-content").max_height, None);

    assert_eq!(
        declared("border-top-width: thin").border_width[0],
        Some(1.0)
    );
    assert_eq!(
        declared("border-top-width: medium").border_width[0],
        Some(3.0)
    );
    assert_eq!(
        declared("border-top-width: thick").border_width[0],
        Some(5.0)
    );
    assert_eq!(declared("padding-top: 10%").padding[0], None);
    assert_eq!(declared("row-gap: normal").row_gap, None);
    assert_eq!(declared("row-gap: 5%").row_gap, None);

    let size = |css: &str| declared(css).font_size.map(|size| size.resolve(20.0, 10.0));
    for (keyword, px) in [
        ("xx-small", 9.0),
        ("x-small", 10.0),
        ("small", 13.0),
        ("medium", 16.0),
        ("large", 18.0),
        ("x-large", 24.0),
        ("xx-large", 32.0),
        ("xxx-large", 48.0),
    ] {
        assert_eq!(
            size(&format!("font-size: {keyword}")),
            Some(px),
            "{keyword}"
        );
    }
    assert_eq!(size("font-size: calc(1em + 2px)"), None);
    assert_eq!(declared("font-weight: normal").bold, Some(false));
    assert_eq!(declared("font-weight: lighter").bold, Some(false));

    let source = declared("border-image-source: linear-gradient(red, blue)")
        .border_image
        .and_then(|decl| decl.source);
    assert!(
        matches!(source, Some(None)),
        "gradient source treated as no image: {source:?}"
    );
}

/// `font-weight` 500 stays regular, anything above picks bold (the CSS
/// font-matching boundary).
#[test]
fn font_weight_boundary_is_above_500() {
    assert_eq!(declared("font-weight: 500").bold, Some(false));
    assert_eq!(declared("font-weight: 501").bold, Some(true));
}

/// A `strong` type selector matches the element by tag: translation
/// markup (fluent) and Markdown (`**x**` → `<strong>`) rely on it.
#[test]
fn strong_type_selector_matches() {
    let sheet = owned_sheet("strong { font-weight: bold }");
    let style = HtmlStyles::from_sheet(&sheet).get(
        &element("strong", None, &[]),
        Pseudo::default(),
        &[],
        &ElementState::default(),
    );
    assert_eq!(style.bold, Some(true));
}

/// Each CSS generic family keyword maps to its own `GenericFamily`.
#[test]
fn generic_family_keywords_map_one_to_one() {
    for (keyword, generic) in [
        ("serif", GenericFamily::Serif),
        ("sans-serif", GenericFamily::SansSerif),
        ("monospace", GenericFamily::Monospace),
        ("cursive", GenericFamily::Cursive),
        ("fantasy", GenericFamily::Fantasy),
        ("system-ui", GenericFamily::SystemUi),
    ] {
        match declared(&format!("font-family: {keyword}"))
            .font_family
            .as_deref()
        {
            Some([FamilyRef::Generic(found)]) => assert_eq!(*found, generic, "{keyword}"),
            other => panic!("{keyword}: {other:?}"),
        }
    }
}

/// `border-image-source: none` declares "no image" (overriding an
/// earlier shorthand), and a sheet's image URLs include longhand sources,
/// so they load as dependencies.
#[test]
fn border_image_sources_none_and_longhands() {
    let style = declared(r#"border-image: url("a.png") 4; border-image-source: none"#);
    assert!(matches!(
        style.border_image.and_then(|decl| decl.source),
        Some(None)
    ));
    let sheet = owned_sheet(
        r#"p { border-image-source: url("b.png") } div { border-image: url("c.png") 4 }"#,
    );
    assert_eq!(image_urls(&sheet), ["b.png", "c.png"]);
    // A url() behind a var(): the sheet's `--` declaration carries the
    // URL — it is loaded even though the frame declaration only
    // references the name. The custom-property URL is a separate
    // list: unresolvable ones (a data URI, a scheme) are skipped by
    // the loader instead of failing the sheet.
    let sheet = owned_sheet(r#"p { --frame: url("a.png"); border-image: var(--frame) 4 }"#);
    assert_eq!(image_urls(&sheet), Vec::<String>::new());
    assert_eq!(custom_image_urls(&sheet), ["a.png"]);
}

/// Background images load as sheet dependencies like border-images,
/// from the longhand and from the shorthand's first layer (ADR 0028;
/// the background vector reuses `frame.png`, which the border-image
/// already loads, so it can't tell).
#[test]
fn background_image_urls_are_sheet_dependencies() {
    let sheet = owned_sheet(
        r#"p { background-image: url("a.png") } div { background: url("b.png") no-repeat }"#,
    );
    assert_eq!(image_urls(&sheet), ["a.png", "b.png"]);
}

/// `position` and the insets: shorthand and longhands, `static` kept as
/// such (it ignores insets), `sticky` unsupported, `fixed` mapped to
/// absolute insets (the `FixedNode` component is the build's).
#[test]
fn position_and_insets() {
    let layout = |css: &str| declared(css).layout;
    assert_eq!(
        layout("position: absolute").position,
        Some(CssPosition::Absolute)
    );
    assert_eq!(
        layout("position: relative").position,
        Some(CssPosition::Relative)
    );
    assert_eq!(
        layout("position: static").position,
        Some(CssPosition::Static)
    );
    assert_eq!(layout("position: fixed").position, Some(CssPosition::Fixed));
    assert_eq!(layout("position: sticky").position, None);
    assert_eq!(
        layout("inset: 1px 2% auto 4px").inset,
        [
            Some(Val::Px(1.0)),
            Some(Val::Percent(2.0)),
            Some(Val::Auto),
            Some(Val::Px(4.0))
        ]
    );
    assert_eq!(
        layout("top: 1px; right: 2px; bottom: 3px; left: 4vw").inset,
        [
            Some(Val::Px(1.0)),
            Some(Val::Px(2.0)),
            Some(Val::Px(3.0)),
            Some(Val::Vw(4.0))
        ]
    );

    let mut node = Node::default();
    layout("position: absolute; top: 5px; left: 6px").apply_to(&mut node);
    assert_eq!(
        (node.position_type, node.top, node.left),
        (PositionType::Absolute, Val::Px(5.0), Val::Px(6.0))
    );
    // `fixed` uses the same inset mapping (its `FixedNode` component
    // makes the viewport the containing block).
    let mut node = Node::default();
    layout("position: fixed; top: 5px; left: 6px").apply_to(&mut node);
    assert_eq!(
        (node.position_type, node.top, node.left),
        (PositionType::Absolute, Val::Px(5.0), Val::Px(6.0))
    );
    // `static` (and no `position`): insets don't apply, as in CSS.
    for css in ["position: static; top: 5px", "top: 5px"] {
        let mut node = Node::default();
        layout(css).apply_to(&mut node);
        assert_eq!(
            (node.position_type, node.top),
            (PositionType::Relative, Val::Auto),
            "{css}"
        );
    }
}

/// `border-radius` per corner as `[x, y]` pairs, `border-color` per
/// side, `z-index` and `pointer-events`.
#[test]
fn radius_border_color_z_index_and_pointer_events() {
    assert_eq!(
        declared("border-radius: 1px 2px 3px 50%")
            .layout
            .border_radius,
        [
            Some((Val::Px(1.0), Val::Px(1.0))),
            Some((Val::Px(2.0), Val::Px(2.0))),
            Some((Val::Px(3.0), Val::Px(3.0))),
            Some((Val::Percent(50.0), Val::Percent(50.0)))
        ]
    );
    assert_eq!(
        declared("border-top-right-radius: 7px")
            .layout
            .border_radius[1],
        Some((Val::Px(7.0), Val::Px(7.0)))
    );
    assert_eq!(
        declared("border-radius: 4px / 8px").layout.border_radius[0],
        Some((Val::Px(4.0), Val::Px(8.0))),
        "elliptical"
    );
    let mut node = Node::default();
    declared("border-radius: 9px").layout.apply_to(&mut node);
    assert_eq!(
        node.border_radius,
        BorderRadius::all((Val::Px(9.0), Val::Px(9.0)))
    );

    let colors = declared("border-color: #ff0000 green; border-left-color: #0000ff").border_color;
    assert_eq!(
        colors,
        [
            Some(RED),
            Some(GREEN),
            Some(RED),
            Some(Color::srgb_u8(0, 0, 255))
        ]
    );
    assert_eq!(
        declared("border-color: currentColor").border_color,
        [None; 4]
    );

    assert_eq!(declared("z-index: 7").z_index, Some(Some(7)));
    assert_eq!(declared("z-index: -2").z_index, Some(Some(-2)));
    assert_eq!(declared("z-index: auto").z_index, Some(None));

    assert_eq!(declared("pointer-events: none").pointer_events, Some(false));
    assert_eq!(declared("pointer-events: AUTO").pointer_events, Some(true));
    assert_eq!(
        declared("pointer-events: visiblePainted").pointer_events,
        None
    );
    assert_eq!(declared("color: red").pointer_events, None);
}

/// Elliptical `border-radius`: the `h / v` shorthand and per-corner
/// longhands keep both radii.
#[test]
fn elliptical_border_radius() {
    let layout = |css: &str| declared(css).layout;
    // One pair: all four corners share it.
    assert_eq!(
        layout("border-radius: 10px / 20px").border_radius,
        [
            Some((Val::Px(10.0), Val::Px(20.0))),
            Some((Val::Px(10.0), Val::Px(20.0))),
            Some((Val::Px(10.0), Val::Px(20.0))),
            Some((Val::Px(10.0), Val::Px(20.0)))
        ]
    );
    // Per-corner pairs.
    assert_eq!(
        layout("border-radius: 1px 2px / 3px 4px").border_radius,
        [
            Some((Val::Px(1.0), Val::Px(3.0))),
            Some((Val::Px(2.0), Val::Px(4.0))),
            Some((Val::Px(1.0), Val::Px(3.0))),
            Some((Val::Px(2.0), Val::Px(4.0)))
        ]
    );
    // Longhand with mixed units; `%` resolves per-axis against the
    // node's dimensions.
    assert_eq!(
        layout("border-top-left-radius: 25% 10px").border_radius[0],
        Some((Val::Percent(25.0), Val::Px(10.0)))
    );
    // Relative lengths map to Bevy's font-relative `Val`s (resolved
    // against `EmSize`/`RemSize` at layout time).
    assert_eq!(
        layout("border-radius: 1em").border_radius,
        [
            Some((Val::Em(1.0), Val::Em(1.0))),
            Some((Val::Em(1.0), Val::Em(1.0))),
            Some((Val::Em(1.0), Val::Em(1.0))),
            Some((Val::Em(1.0), Val::Em(1.0)))
        ]
    );
}

/// Font-relative lengths map to `Val::Em`/`Val::Rem` (Bevy resolves
/// them against the node's `EmSize` and the `RemSize` resource).
#[test]
fn font_relative_lengths_map_to_em_rem() {
    let layout = |css: &str| declared(css).layout;
    assert_eq!(
        layout("width: 1.5em; margin: 2rem; inset: 1em").inset[0],
        Some(Val::Em(1.0))
    );
    assert_eq!(layout("width: 1.5em").width, Some(Val::Em(1.5)));
    assert_eq!(layout("margin: 2rem").margin, [Some(Val::Rem(2.0)); 4]);
    // `ex`/`ch` have no Bevy counterpart.
    assert_eq!(layout("width: 3ch").width, None);
}

/// `p:nth-child(pattern)` at a 1-based position among `count` siblings.
fn nth_child(pattern: &str, index: usize) -> bool {
    let state = ElementState::at(Position {
        tag_index: index,
        tag_count: index.max(10),
        type_index: index,
        type_count: index.max(10),
        ..Position::default()
    });
    selector(&format!("p:nth-child({pattern})")).matches(
        &element("p", None, &[]),
        Pseudo::default(),
        &[],
        &state,
    )
}

/// review_0005 I02: offsets near `i32`'s bounds once overflowed and
/// panicked the build. `a*n + b == index` for a non-negative integer
/// `n`: `n-2147483647` reaches every index; `-n-2147483647` none;
/// `-n+2147483647` every index. ADR 0050's matcher computes in `i64`,
/// as CSS defines it (parcel_selectors' checked `i32` answered no for
/// `n-2147483647`).
#[test]
fn an_b_extreme_offsets_match_without_overflow() {
    for index in [1, 2, 7] {
        assert!(nth_child("n-2147483647", index), "n-2147483647 at {index}");
        assert!(
            !nth_child("-n-2147483647", index),
            "-n-2147483647 at {index}"
        );
        assert!(
            nth_child("-n+2147483647", index),
            "-n+2147483647 at {index}"
        );
    }
}

/// review_0005 I11: `+n+3` and `+3n-1` are valid CSS (a `+` sign on
/// `a`).
#[test]
fn an_b_accepts_a_leading_plus() {
    assert!(nth_child("+n+3", 3) && !nth_child("+n+3", 2));
    assert!(nth_child("+3n-1", 2) && nth_child("+3n-1", 5) && !nth_child("+3n-1", 3));
    assert!(nth_child("+5", 5) && !nth_child("+5", 4));
}

#[test]
fn an_b_patterns_match_positions() {
    for (pattern, hits, misses) in [
        ("odd", &[1usize, 3, 5][..], &[2usize, 4][..]),
        ("even", &[2, 4], &[1, 3]),
        ("3", &[3], &[2, 4]),
        ("2n", &[2, 4], &[1, 3]),
        ("2n+1", &[1, 3, 5], &[2, 4]),
        ("-n+3", &[1, 2, 3], &[4, 5]),
        ("n", &[1, 2, 3], &[]),
        ("-2n-1", &[], &[1, 2, 3]),
    ] {
        for &index in hits {
            assert!(nth_child(pattern, index), "{pattern} at {index}");
        }
        for &index in misses {
            assert!(!nth_child(pattern, index), "{pattern} at {index}");
        }
    }
    assert!(Selector::parse("p:nth-child(nonsense)").is_none());
}

#[test]
fn structural_pseudos_match_the_state() {
    let nth = selector("p:nth-child(2)").matches(
        &element("p", None, &[]),
        Pseudo::default(),
        &[],
        &ElementState {
            tag_index: 2,
            ..ElementState::default()
        },
    );
    assert!(nth, "the second p matches nth-child(2)");
    assert!(
        !selector("p:nth-child(2)").matches(
            &element("p", None, &[]),
            Pseudo::default(),
            &[],
            &ElementState::default()
        ),
        "the first p doesn't"
    );
    // :first-child/:last-child/:empty/:focus-within.
    let state = ElementState {
        tag_index: 1,
        tag_count: 1,
        focus_within: true,
        empty: true,
        ..ElementState::default()
    };
    assert!(selector("p:first-child").matches(
        &element("p", None, &[]),
        Pseudo::default(),
        &[],
        &state
    ));
    assert!(selector("p:last-child").matches(
        &element("p", None, &[]),
        Pseudo::default(),
        &[],
        &state
    ));
    assert!(selector("p:empty").matches(&element("p", None, &[]), Pseudo::default(), &[], &state));
    assert!(selector("p:focus-within").matches(
        &element("p", None, &[]),
        Pseudo::default(),
        &[],
        &state
    ));
    assert!(!selector("p:empty").matches(
        &element("p", None, &[]),
        Pseudo::default(),
        &[],
        &ElementState {
            empty: false,
            ..state
        }
    ));
}

#[test]
fn not_negates_a_compound() {
    // `:not(.special)` — a non-special p matches; a special one doesn't.
    assert!(selector("p:not(.special)").matches(
        &element("p", None, &[]),
        Pseudo::default(),
        &[],
        &ElementState::default()
    ));
    assert!(!selector("p:not(.special)").matches(
        &element("p", None, &["special"]),
        Pseudo::default(),
        &[],
        &ElementState::default()
    ));
    // The argument's own structural parts evaluate for the same
    // element.
    assert!(!selector("p:not(:first-child)").matches(
        &element("p", None, &[]),
        Pseudo::default(),
        &[],
        &ElementState {
            tag_index: 1,
            tag_count: 2,
            ..ElementState::default()
        }
    ));
    assert!(selector("p:not(:first-child)").matches(
        &element("p", None, &[]),
        Pseudo::default(),
        &[],
        &ElementState {
            tag_index: 2,
            tag_count: 2,
            ..ElementState::default()
        }
    ));
    // ADR 0034: a selector list inside `:not()` is supported.
    assert!(Selector::parse("p:not(.a, .b)").is_some());
}

/// bug_0180: a structural pseudo-class's argument must open right after
/// its name. The css fuzzer's `:not\0(){` panicked: lightningcss
/// serializes the NUL as U+FFFD (3 bytes), and the parser sliced past
/// an assumed `(` into it. ASCII in that spot was misread instead
/// (`:not.a)` matched as `:not(a)`).
#[test]
fn structural_pseudo_arguments_must_follow_the_name() {
    for name in ["not", "nth-child", "nth-of-type"] {
        for text in [
            format!("p:{name}\u{FFFD}(2)"),
            format!("p:{name}\u{FFFD}()"),
            format!("p:{name}.a)"),
            format!("p:{name} (2)"),
            format!("p:{name}()"),
            format!("p:{name}("),
        ] {
            assert!(Selector::parse(&text).is_none(), "{text:?}");
        }
    }
    assert!(Selector::parse("p:not(.a)").is_some());
    assert!(Selector::parse("li:nth-child(-n+3)").is_some());
    // The whole path, as the fuzzer reached it: the sheet's rule skips.
    let css = String::from_utf8_lossy(b":not\0(){");
    if let Ok(sheet) = parse_sheet(&css) {
        let _ = HtmlStyles::from_sheet(&sheet);
    }
}

/// ADR 0034's allowlist: parts parcel's matcher panics on (`NthOf`,
/// `Has`, `:nth-col()`), and forms the cascade can't invalidate (a
/// sibling combinator away from the subject or inside an argument,
/// a `:not()` inside a `:not()`), skip their rule; the Level 4 forms
/// the trial turned on parse.
#[test]
fn the_engine_allowlist() {
    for text in [
        "li:nth-child(2 of .a)",
        "p:has(> img)",
        "li:nth-col(2)",
        "li:nth-last-col(1)",
        ".a + .b p",
        ".a ~ div p",
        ":is(.a + .b)",
        "p:not(.a ~ p)",
        "p:not(:not(.a))",
        "p:not(:is(:not(.a)))",
        // A combinator inside a second level of arguments (bug_0213).
        ":is(:is(.a div) div) p",
        ":is(.x, :where(.a > div)) p",
        "p:not(:is(.a .b))",
        "p[href]",
        "p::before",
        ":root",
        "a:link",
        ":host",
    ] {
        assert!(Selector::parse(text).is_none(), "{text}");
    }
    for text in [
        ":is(.a, .b) p",
        ":where(.a) > p",
        "p:not(.a, .b)",
        "p:not(.a .b)",
        // One level of combinators, and nested lists of compounds.
        ":is(.a div) :is(.b div) :where(.c > div) p",
        ":is(.a, :where(.b, .c)) p",
        "p:not(:is(.a, .b))",
        "li:only-child",
        "li:only-of-type",
        "li:nth-last-child(2n)",
        "li:nth-last-of-type(1)",
        "[data-x^=\"a\"]",
        "[data-x$=\"a\" i]",
        "[data-x~=\"a\"]",
        "[data-x|=\"a\"]",
        "[data-x*=\"a\"]",
    ] {
        assert!(Selector::parse(text).is_some(), "{text}");
    }
    // The panicking forms through a whole sheet and a match: no panic,
    // the rules skip (nested rules aren't visited at all).
    let sheet = owned_sheet(
        "li:nth-child(2 of .a), li:has(.b), li:nth-col(2) { color: #ff0000 }
         .a { & > li { color: #ff0000 } }",
    );
    let styles = HtmlStyles::from_sheet(&sheet);
    let style = styles.get(
        &element("li", None, &["a"]),
        Pseudo::default(),
        &[ancestor("ul", &["a"])],
        &ElementState::default(),
    );
    assert_eq!(style.color, None);
}

/// What the allowlist still admits matches in time polynomial in the
/// depth, not exponential: bug_0213's document (95 nested `<div>`s)
/// under six compounds with one level of `:is()` each, where nesting
/// them six deep took two minutes. One argument with a combinator is
/// walked to the root from every ancestor, so depth² per element
/// (review_0008 L13: the old name said linear, and an 8× bound for 4×
/// the depth passed only on fixed overhead). Scaling, not wall time:
/// best of three, at most 24× for 4× the depth (depth² is 16×; the
/// nesting bug_0213 refused, depth⁶, would be 4096×). The number of
/// such arguments per sheet is capped
/// (`combinator_arguments_are_budgeted_per_sheet`).
#[test]
fn allowed_is_arguments_match_in_quadratic_time() {
    let selector = format!("{}p", ":is(.never div) div ".repeat(6));
    assert!(Selector::parse(&selector).is_some(), "admitted");
    let sheet = owned_sheet(&format!("{selector} {{ color: #ff0000 }}"));
    let time = |depth: usize| {
        let chain: Vec<Ancestor> = (0..depth).map(|_| ancestor("div", &[])).collect();
        (0..3)
            .map(|_| {
                let styles = HtmlStyles::from_sheet(&sheet);
                let start = std::time::Instant::now();
                for _ in 0..20 {
                    let _ = styles.get(
                        &element("p", None, &[]),
                        Pseudo::default(),
                        &chain,
                        &ElementState::default(),
                    );
                }
                start.elapsed()
            })
            .min()
            .unwrap()
    };
    let (short, long) = (time(24), time(96));
    assert!(long <= short * 24, "{long:?} for 4× the depth of {short:?}");
}

/// bug_0235: a sheet holds at most `MAX_COMBINATOR_ARGUMENTS`
/// combinators inside `:is()`/`:where()`/`:not()` arguments (each
/// costs depth² per element); the rules past it are skipped, and
/// arguments without a combinator don't count.
#[test]
fn combinator_arguments_are_budgeted_per_sheet() {
    let max = selector::MAX_COMBINATOR_ARGUMENTS as usize;
    let rules: String = (0..max + 4)
        .map(|i| format!(":is(.a div) .x{i} {{ color: #ff0000 }}\n"))
        .chain((0..200).map(|i| format!(":is(.a, .b) .y{i} {{ color: #ff0000 }}\n")))
        .collect();
    let sheet = owned_sheet(&rules);
    let styles = HtmlStyles::from_sheet(&sheet);
    let color = |class: &str| {
        styles
            .get(
                &element("p", None, &[class]),
                Pseudo::default(),
                &[ancestor("div", &[]), ancestor("section", &["a"])],
                &ElementState::default(),
            )
            .color
    };
    assert!(
        color(&format!("x{}", max - 1)).is_some(),
        "within the budget"
    );
    assert_eq!(color(&format!("x{max}")), None, "past it: skipped");
    assert!(color("y199").is_some(), "compound arguments are free");
    // Two arguments in one selector count twice.
    assert_eq!(
        Selector::parse(":is(.a div):not(.b p) span")
            .unwrap()
            .combinator_arguments(),
        2
    );
}

/// ADR 0029's reactivity record through ADR 0034's new arguments: a
/// pseudo-class inside `:is()` or a `:not()` list goes either way.
#[test]
fn reactivity_through_is_and_not_lists() {
    let reactive = |css: &str, element: HtmlElement, ancestors: &[Ancestor]| {
        let sheet = owned_sheet(css);
        HtmlStyles::from_sheet(&sheet).pseudo_reactive(
            &element,
            ancestors,
            &ElementState::default(),
        )
    };
    let p = |classes: &[&str]| element("p", None, classes);
    assert!(reactive(
        ":is(.a:hover, .b) p { color: #ff0000 }",
        p(&[]),
        &[ancestor("div", &["a"])]
    ));
    assert!(!reactive(
        ":is(.a:hover) p { color: #ff0000 }",
        p(&[]),
        &[ancestor("div", &["b"])]
    ));
    assert!(reactive(
        "p:not(.x:hover, .y) { color: #ff0000 }",
        p(&["x"]),
        &[]
    ));
    // `.y` decides the `:not()` whatever the hover: not reactive.
    assert!(!reactive(
        "p:not(.y, .x:hover) { color: #ff0000 }",
        p(&["y"]),
        &[]
    ));
}

#[test]
fn text_align_values_map_one_to_one() {
    for (declaration, expected) in [
        ("text-align: left", TextAlignSpec::Left),
        ("text-align: start", TextAlignSpec::Left),
        ("text-align: right", TextAlignSpec::Right),
        ("text-align: end", TextAlignSpec::Right),
        ("text-align: center", TextAlignSpec::Center),
        ("text-align: justify", TextAlignSpec::Justify),
    ] {
        assert_eq!(declared(declaration).text_align, Some(expected));
    }
    // `match-parent`/`justify-all` need direction/text-justify: the
    // declaration drops (an earlier rule's value stands).
    assert_eq!(
        declared("text-align: center; text-align: match-parent").text_align,
        Some(TextAlignSpec::Center)
    );
    assert_eq!(declared("text-align: justify-all").text_align, None);
}

#[test]
fn line_height_kinds_resolve_per_kind() {
    assert_eq!(
        declared("line-height: normal").line_height,
        Some(LineHeightSpec::Normal)
    );
    assert_eq!(
        declared("line-height: 1.5").line_height,
        Some(LineHeightSpec::Relative(1.5))
    );
    assert_eq!(
        declared("line-height: 150%").line_height,
        Some(LineHeightSpec::Relative(1.5))
    );
    // `em` is a multiple of the element's own size (re-multiplied per
    // element, like CSS's unitless inheritance).
    assert_eq!(
        declared("line-height: 1.25em").line_height,
        Some(LineHeightSpec::Relative(1.25))
    );
    assert_eq!(
        declared("line-height: 30px").line_height,
        Some(LineHeightSpec::Px(30.0))
    );
    assert_eq!(
        declared("line-height: 2rem").line_height,
        Some(LineHeightSpec::Rem(2.0))
    );
    // A calc or a viewport unit drops the declaration.
    assert_eq!(declared("line-height: 10vh").line_height, None);
}

#[test]
fn letter_spacing_units_keep_their_kind() {
    assert_eq!(
        declared("letter-spacing: normal").letter_spacing,
        Some(LetterSpacingSpec::Normal)
    );
    assert_eq!(
        declared("letter-spacing: 2px").letter_spacing,
        Some(LetterSpacingSpec::Px(2.0))
    );
    assert_eq!(
        declared("letter-spacing: 0.1em").letter_spacing,
        Some(LetterSpacingSpec::Em(0.1))
    );
    assert_eq!(
        declared("letter-spacing: 0.5rem").letter_spacing,
        Some(LetterSpacingSpec::Rem(0.5))
    );
    // Other absolute units convert (2.54cm = 96px).
    assert_eq!(
        declared("letter-spacing: 2.54cm").letter_spacing,
        Some(LetterSpacingSpec::Px(96.0))
    );
    assert_eq!(declared("letter-spacing: 1vw").letter_spacing, None);
}

#[test]
fn list_style_types_map_to_the_markers() {
    for (declaration, expected) in [
        ("list-style-type: disc", ListStyleSpec::Disc),
        ("list-style-type: circle", ListStyleSpec::Circle),
        ("list-style-type: square", ListStyleSpec::Square),
        ("list-style-type: decimal", ListStyleSpec::Decimal),
        (
            "list-style-type: decimal-leading-zero",
            ListStyleSpec::Decimal,
        ),
        ("list-style-type: none", ListStyleSpec::None),
    ] {
        assert_eq!(declared(declaration).list_style, Some(expected));
    }
    // An explicit marker string or another counter style drops the
    // declaration (an earlier rule's value stands).
    assert_eq!(
        declared("list-style-type: disc; list-style-type: \"\\2605\"").list_style,
        Some(ListStyleSpec::Disc)
    );
    assert_eq!(declared("list-style-type: upper-roman").list_style, None);
}

#[test]
fn text_transform_values_map_to_the_cases() {
    for (declaration, expected) in [
        ("text-transform: none", TextTransformSpec::None),
        ("text-transform: uppercase", TextTransformSpec::Uppercase),
        ("text-transform: lowercase", TextTransformSpec::Lowercase),
        ("text-transform: capitalize", TextTransformSpec::Capitalize),
    ] {
        assert_eq!(declared(declaration).text_transform, Some(expected));
    }
    // full-width / full-size-kana / mixed forms drop the declaration
    // (an earlier rule's value stands).
    assert_eq!(
        declared("text-transform: uppercase; text-transform: full-width").text_transform,
        Some(TextTransformSpec::Uppercase)
    );
    assert_eq!(declared("text-transform: full-width").text_transform, None);
    assert_eq!(
        declared("text-transform: uppercase full-width").text_transform,
        None
    );
}

#[test]
fn white_space_values_map_to_the_modes() {
    for (declaration, expected) in [
        ("white-space: normal", WhiteSpaceSpec::Normal),
        ("white-space: nowrap", WhiteSpaceSpec::NoWrap),
        ("white-space: pre", WhiteSpaceSpec::Preserve),
        ("white-space: pre-wrap", WhiteSpaceSpec::PreserveWrap),
    ] {
        assert_eq!(declared(declaration).white_space, Some(expected));
    }
    // break-spaces / pre-line drop the declaration (an earlier rule's
    // value stands).
    assert_eq!(
        declared("white-space: pre; white-space: break-spaces").white_space,
        Some(WhiteSpaceSpec::Preserve)
    );
    assert_eq!(declared("white-space: pre-line").white_space, None);
}

#[test]
fn the_list_style_shorthand_takes_its_type() {
    assert_eq!(
        declared("list-style: none").list_style,
        Some(ListStyleSpec::None)
    );
    assert_eq!(
        declared("list-style: square inside").list_style,
        Some(ListStyleSpec::Square)
    );
}

/// bug_0260: non-`px` absolute units (`pt`, `in`, `cm`, `mm`, `pc`, `Q`)
/// apply to `font-size` and `outline-offset` just like `px`.
#[test]
fn bug_0260_absolute_units_apply_to_font_size_and_outline_offset() {
    for (decl, expected_px) in [
        ("font-size: 24pt", 32.0f32),
        ("font-size: 0.5in", 48.0),
        ("font-size: 2pc", 32.0),
        ("font-size: 2.54cm", 96.0),
        ("font-size: 25.4mm", 96.0),
        ("font-size: 40Q", 96.0 / 2.54),
    ] {
        let Some(FontSizeSpec::Px(px)) = declared(decl).font_size else {
            panic!("{decl} dropped: {:?}", declared(decl).font_size);
        };
        assert!(
            (px - expected_px).abs() < 1e-3,
            "{decl}: {px} vs {expected_px}"
        );
    }
    for (decl, expected_px) in [
        ("outline-offset: 6pt", 8.0f32),
        ("outline-offset: 0.25in", 24.0),
        ("outline-offset: 1pc", 16.0),
        ("outline-offset: 2.54cm", 96.0),
        ("outline-offset: 25.4mm", 96.0),
        ("outline-offset: 40Q", 96.0 / 2.54),
    ] {
        let Some(px) = declared(decl).outline.offset else {
            panic!("{decl} dropped: {:?}", declared(decl).outline.offset);
        };
        assert!(
            (px - expected_px).abs() < 1e-3,
            "{decl}: {px} vs {expected_px}"
        );
    }
}

/// bug_0261: negative folded `calc()` values clamp to 0 on non-negative
/// properties, while signed properties (`margin`, insets) stay negative.
#[test]
fn bug_0261_negative_calc_clamps_to_zero() {
    let style = declared(
        "padding: calc(-10px); border-width: calc(-5px); gap: calc(-8px); \
         width: calc(-20px); height: calc(5px - 15px); min-width: calc(-4px); \
         max-width: calc(-3px); flex-basis: calc(-12px); \
         border-radius: calc(-6px); font-size: calc(-10px); line-height: calc(-2px); \
         margin-left: calc(-10px); left: calc(-7px);",
    );
    assert_eq!(style.padding, [Some(0.0); 4]);
    assert_eq!(style.border_width, [Some(0.0); 4]);
    assert_eq!(style.row_gap, Some(0.0));
    assert_eq!(style.layout.column_gap, Some(0.0));
    assert_eq!(style.layout.width, Some(Val::Px(0.0)));
    assert_eq!(style.layout.height, Some(Val::Px(0.0)));
    assert_eq!(style.layout.min_width, Some(Val::Px(0.0)));
    assert_eq!(style.layout.max_width, Some(Val::Px(0.0)));
    assert_eq!(style.layout.flex_basis, Some(Val::Px(0.0)));
    assert_eq!(
        style.layout.border_radius,
        [Some((Val::Px(0.0), Val::Px(0.0))); 4]
    );
    assert_eq!(style.font_size, Some(FontSizeSpec::Px(0.0)));
    assert_eq!(style.line_height, Some(LineHeightSpec::Px(0.0)));
    // Signed properties still allow negative calc().
    assert_eq!(style.layout.margin[3], Some(Val::Px(-10.0)));
    assert_eq!(style.layout.inset[3], Some(Val::Px(-7.0)));
}

/// bug_0264: CSS parser and cascade regressions after ADR 0048
/// (`background`, `grid-template-areas`, `repeat(0, ...)`, `transition`).
#[test]
fn bug_0264_css_parser_and_cascade_regressions() {
    // 1. Multi-layer background takes the final layer's color and rejects
    //    a color on a non-final layer.
    let bg = declared("background: url('frame.png'), #ff0000");
    assert_eq!(bg.background, Some(Color::srgba_u8(0xff, 0, 0, 0xff)));
    assert_eq!(
        bg.background_image.as_ref().map(|i| i.url.as_str()),
        Some("frame.png")
    );
    let invalid_bg = declared("background: #00ff00; background: #ff0000, url('frame.png')");
    assert_eq!(
        invalid_bg.background,
        Some(Color::srgba_u8(0, 0xff, 0, 0xff)),
        "color on non-final background layer must be invalid"
    );

    // 2. `initial` resets background, background-image, background-repeat,
    //    and background-clip.
    let reset_bg = declared("background: url('a.png') #ff0000; background: initial");
    assert_eq!(reset_bg.background, None);
    assert!(reset_bg.background_image.is_none());
    let reset_img = declared("background-image: url('a.png'); background-image: initial");
    assert!(reset_img.background_image.is_none());
    let reset_rep = declared(
        "background-image: url('a.png'); background-repeat: no-repeat; background-repeat: initial",
    );
    assert_eq!(
        reset_rep.background_image.as_ref().map(|i| i.tiled),
        Some((true, true))
    );
    let reset_clip = declared(
        "background-image: url('a.png'); background-clip: content-box; background-clip: initial",
    );
    assert_eq!(
        reset_clip.background_image.as_ref().map(|i| i.clip),
        Some(VisualBox::BorderBox)
    );

    // 3. Non-rectangular `grid-template-areas` (and `grid-template`) are
    //    rejected as invalid declarations.
    for bad in [
        "grid-template-areas: 'a b a'",
        "grid-template-areas: 'a a' 'a b'",
        "grid-template-areas: 'a .' '. a'",
        "grid-template: 'a b a' 1fr / 1fr 1fr 1fr",
    ] {
        let style = declared(&format!("grid-template-areas: 'ok'; {bad}"));
        let names = style.layout.grid_names.as_ref().expect("fallback kept");
        assert!(
            names.areas.contains_key("ok"),
            "{bad} overwrote valid areas"
        );
        assert!(!names.areas.contains_key("a"), "{bad} was accepted");
    }

    // 4. `repeat(0, ...)` and negative repeat counts are rejected.
    for bad in [
        "grid-template-columns: repeat(0, 1fr)",
        "grid-template-columns: repeat(-2, 1fr)",
    ] {
        let style = declared(bad);
        assert!(
            style.layout.grid_template_columns.is_none(),
            "{bad} must be rejected: {:?}",
            style.layout.grid_template_columns
        );
    }
    assert!(
        declared("grid-template-columns: repeat(1, 1fr)")
            .layout
            .grid_template_columns
            .is_some()
    );

    // 5. Empty comma-separated items in `transition` are rejected.
    for bad in [
        "transition: color 1s, ",
        "transition: , color 1s",
        "transition: color 1s, , background-color 1s",
    ] {
        let style = declared(bad);
        assert!(
            style.transitions.is_empty(),
            "{bad} must be rejected: {:?}",
            style.transitions
        );
    }
    assert_eq!(
        declared("transition: color 1s, background-color 0.5s")
            .transitions
            .len(),
        2
    );
}

proptest::proptest! {
    /// bug_0260: every absolute CSS unit on `font-size` and
    /// `outline-offset` converts to the exact same `px` value as `calc()`.
    #[test]
    fn bug_0260_absolute_units_match_calc(
        value in 0.1f32..200.0,
        unit in proptest::sample::select(vec!["px", "pt", "in", "cm", "mm", "pc", "Q"]),
    ) {
        let direct = declared(&format!("font-size: {value}{unit}")).font_size;
        let via_calc = declared(&format!("font-size: calc({value}{unit})")).font_size;
        proptest::prop_assert_eq!(direct, via_calc);
        let off = declared(&format!("outline-offset: {value}{unit}")).outline.offset;
        proptest::prop_assert!(off.is_some());
    }

    /// bug_0261: negative folded `calc()` values never produce negative
    /// lengths on non-negative properties.
    #[test]
    fn bug_0261_negative_calc_never_stays_negative(
        a in 1.0f32..500.0,
        b in 1.0f32..500.0,
    ) {
        let neg = -(a + b);
        let css = format!(
            "padding: calc({neg}px); border-width: calc({neg}px); \
             gap: calc({neg}px); width: calc({neg}px); border-radius: calc({neg}px);"
        );
        let style = declared(&css);
        proptest::prop_assert!(style.padding.iter().all(|v| *v == Some(0.0)));
        proptest::prop_assert!(style.border_width.iter().all(|v| *v == Some(0.0)));
        proptest::prop_assert_eq!(style.row_gap, Some(0.0));
        proptest::prop_assert_eq!(style.layout.width, Some(Val::Px(0.0)));
        proptest::prop_assert_eq!(
            style.layout.border_radius,
            [Some((Val::Px(0.0), Val::Px(0.0))); 4]
        );
    }

    /// bug_0264: `grid-template-areas` accepts a grid if and only if
    /// every named area forms a single solid rectangle.
    #[test]
    fn bug_0264_grid_template_areas_accepts_iff_rectangular(
        rows in 2usize..=4,
        cols in 2usize..=4,
        cells in proptest::collection::vec(0u8..4, 16),
    ) {
        let tokens = [".", "a", "b", "c"];
        let grid: Vec<&str> = cells[..rows * cols].iter().map(|&i| tokens[i as usize]).collect();
        // Reference rectangularity oracle: for every name, every cell in
        // its bounding box must carry that same name.
        let mut is_rect = true;
        for name in ["a", "b", "c"] {
            let coords: Vec<(usize, usize)> = grid
                .iter()
                .enumerate()
                .filter(|(_, t)| **t == name)
                .map(|(i, _)| (i / cols, i % cols))
                .collect();
            if coords.is_empty() {
                continue;
            }
            let r1 = coords.iter().map(|c| c.0).min().unwrap();
            let r2 = coords.iter().map(|c| c.0).max().unwrap();
            let c1 = coords.iter().map(|c| c.1).min().unwrap();
            let c2 = coords.iter().map(|c| c.1).max().unwrap();
            for r in r1..=r2 {
                for c in c1..=c2 {
                    if grid[r * cols + c] != name {
                        is_rect = false;
                    }
                }
            }
        }
        let decl: String = (0..rows)
            .map(|r| format!("'{}'", grid[r * cols..(r + 1) * cols].join(" ")))
            .collect::<Vec<_>>()
            .join(" ");
        let accepted = declared(&format!("grid-template-areas: {decl}"))
            .layout
            .grid_names
            .is_some();
        proptest::prop_assert_eq!(accepted, is_rect, "decl={}", decl);
    }
}

#[test]
fn align_content_rejects_safe_left_and_right() {
    // Regression test: `align-content` does not accept `left`/`right`
    // (with or without `safe`/`unsafe`), so an invalid declaration must be
    // dropped without disturbing an earlier valid value.
    let style = declared("align-content: center; align-content: safe left;");
    assert_eq!(style.layout.align_content, Some(AlignContent::Center));

    let style = declared("align-content: flex-end; align-content: unsafe right;");
    assert_eq!(style.layout.align_content, Some(AlignContent::FlexEnd));

    // `align-content: safe center` is valid CSS and maps to Center.
    let style = declared("align-content: safe center;");
    assert_eq!(style.layout.align_content, Some(AlignContent::Center));

    // `justify-content: safe left` is valid CSS (unmapped in Bevy, so earlier value stands).
    let style = declared("justify-content: center; justify-content: safe left;");
    assert_eq!(style.layout.justify_content, Some(JustifyContent::Center));
}

/// Every property's CSS-wide keyword resets exactly what its values set:
/// `P: V` then `P: <keyword>` declares the same style as leaving `P` out
/// (and `P: V` alone declares something, so the row tests a reset). Rows
/// with a base set it before both (a longhand resetting part of what its
/// shorthand set). The keywords cycle through the four.
#[test]
fn every_property_keyword_resets_what_its_values_set() {
    let rows: &[(&str, &str, &str)] = &[
        ("", "background-color", "#ff0000"),
        ("", "opacity", "0.5"),
        ("", "z-index", "3"),
        ("", "font-family", "serif"),
        ("", "font-size", "20px"),
        ("", "font-weight", "bold"),
        ("", "font-style", "italic"),
        ("", "text-decoration", "underline"),
        ("", "text-decoration-line", "underline"),
        (
            "text-decoration: underline",
            "text-decoration-color",
            "#ff0000",
        ),
        ("", "outline", "2px solid #ff0000"),
        ("", "outline-width", "2px"),
        ("", "outline-color", "#ff0000"),
        ("", "outline-style", "solid"),
        ("", "border-image", "url(f.png) 10 stretch"),
        ("", "border-image-source", "url(f.png)"),
        ("", "border-width", "1px"),
        ("", "border-top-width", "1px"),
        ("", "border-right-width", "1px"),
        ("", "border-bottom-width", "1px"),
        ("", "border-left-width", "1px"),
        ("", "border-color", "#ff0000"),
        ("", "border-top-color", "#ff0000"),
        ("", "border-right-color", "#ff0000"),
        ("", "border-bottom-color", "#ff0000"),
        ("", "border-left-color", "#ff0000"),
        ("", "border-radius", "4px"),
        ("", "border-top-left-radius", "4px"),
        ("", "border-top-right-radius", "4px"),
        ("", "border-bottom-right-radius", "4px"),
        ("", "border-bottom-left-radius", "4px"),
        ("", "padding", "1px"),
        ("", "padding-top", "1px"),
        ("", "padding-right", "1px"),
        ("", "padding-bottom", "1px"),
        ("", "padding-left", "1px"),
        ("", "row-gap", "4px"),
        ("", "grid-row-gap", "4px"),
        ("", "column-gap", "4px"),
        ("", "grid-column-gap", "4px"),
        ("", "gap", "4px"),
        ("", "grid-gap", "4px"),
        ("", "display", "flex"),
        ("", "visibility", "hidden"),
        ("", "flex-direction", "row"),
        ("", "flex-wrap", "wrap"),
        ("", "flex-flow", "row wrap"),
        ("", "flex-grow", "2"),
        ("", "flex-shrink", "2"),
        ("", "flex", "2 3"),
        ("", "overflow", "hidden"),
        ("", "overflow-x", "hidden"),
        ("", "overflow-y", "scroll"),
        ("", "justify-content", "center"),
        ("", "align-items", "center"),
        ("", "align-content", "center"),
        ("", "align-self", "center"),
        ("", "justify-items", "center"),
        ("", "justify-self", "center"),
        ("", "box-sizing", "border-box"),
        ("", "grid-template-rows", "10px 1fr"),
        ("", "grid-template-columns", "10px 1fr"),
        ("", "grid-template", "10px / 20px"),
        ("", "grid-auto-rows", "10px"),
        ("", "grid-auto-columns", "10px"),
        ("", "grid-auto-flow", "column"),
        ("", "grid", "10px / 20px"),
        ("", "grid-template-areas", "\"a b\""),
        ("", "grid-row", "1 / 3"),
        ("", "grid-row-start", "2"),
        ("", "grid-row-end", "3"),
        ("", "grid-column", "1 / 3"),
        ("", "grid-column-start", "2"),
        ("", "grid-column-end", "3"),
        ("", "grid-area", "1 / 2 / 3 / 4"),
        ("", "position", "absolute"),
        ("", "transition", "color 1s"),
        ("", "list-style-type", "square"),
        ("", "list-style", "square"),
        ("", "white-space", "pre"),
    ];
    // A track list leaves an empty grid-name table where its axis's names
    // were: it names nothing, like no table.
    let show = |style: ElementStyle| {
        format!("{style:?}").replace(
            "grid_names: Some(GridNames { rows: {}, columns: {}, areas: {}, \
             implied_rows: 0, implied_columns: 0 })",
            "grid_names: None",
        )
    };
    let keywords = ["initial", "inherit", "unset", "revert"];
    for (i, (base, property, value)) in rows.iter().enumerate() {
        let keyword = keywords[i % keywords.len()];
        let without = show(declared(base));
        let set = show(declared(&format!("{base}; {property}: {value}")));
        let reset = show(declared(&format!(
            "{base}; {property}: {value}; {property}: {keyword}"
        )));
        assert_ne!(set, without, "`{property}: {value}` declares nothing");
        assert_eq!(reset, without, "`{property}: {keyword}` after `{value}`");
    }
}

/// A CSS-wide keyword resets each calc-able property's `calc()` entry
/// with its field; the shorthands reset their own sides only.
#[test]
fn keywords_drop_their_calc_entries() {
    let plain = format!("{:?}", declared("").calc);
    for property in [
        "width",
        "height",
        "min-width",
        "min-height",
        "max-width",
        "max-height",
        "flex-basis",
        "margin-top",
        "margin-right",
        "margin-bottom",
        "margin-left",
        "top",
        "right",
        "bottom",
        "left",
    ] {
        let set = declared(&format!("{property}: calc(100% - 10px)"));
        assert_eq!(set.calc.len(), 1, "{property}");
        let reset = declared(&format!(
            "{property}: calc(100% - 10px); {property}: initial"
        ));
        assert_eq!(format!("{:?}", reset.calc), plain, "{property}");
    }
    for (shorthand, longhand) in [("margin", "margin-left"), ("inset", "left")] {
        let reset = declared(&format!(
            "{longhand}: calc(100% - 10px); {shorthand}: initial"
        ));
        assert_eq!(format!("{:?}", reset.calc), plain, "{shorthand}");
    }
    let kept = declared("left: calc(100% - 10px); margin: initial");
    assert_eq!(kept.calc.len(), 1, "margin owns no inset");
}

/// `calc()` terms resolve against their basis: `em`/`rem` the font
/// sizes, `%` the containing block's axis, viewport units the viewport;
/// a kept factor multiplies a collapsed min()/max().
#[test]
fn calc_terms_resolve_against_their_basis() {
    let basis = CalcBasis {
        em: 10.0,
        rem: 20.0,
        viewport: Vec2::new(800.0, 600.0),
        content: Vec2::new(200.0, 100.0),
    };
    for (val, horizontal, expected) in [
        (Val::Em(2.0), true, 20.0),
        (Val::Rem(2.0), true, 40.0),
        (Val::Percent(50.0), true, 100.0),
        (Val::Percent(50.0), false, 50.0),
        (Val::Vw(10.0), true, 80.0),
        (Val::Vh(10.0), true, 60.0),
        (Val::VMin(10.0), true, 60.0),
        (Val::VMax(10.0), false, 80.0),
    ] {
        assert_eq!(
            CalcExpr::Val(val).resolve(&basis, horizontal),
            Some(expected),
            "{val:?}"
        );
    }
    let min = CalcExpr::Min(vec![
        CalcExpr::Val(Val::Px(10.0)),
        CalcExpr::Val(Val::Px(30.0)),
    ]);
    assert_eq!(
        CalcExpr::Product(3.0, Box::new(min)).collapse(),
        Some(Val::Px(30.0))
    );
}

/// `var()` substitution's text: whitespace collapses to one space,
/// comments go, blocks keep their contents and closing brackets, values
/// are fenced by comments.
#[test]
fn substitution_text() {
    let variables: HashMap<String, Raw> = [("--a", "1px"), ("--b", "var(--missing)")]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), Raw(value.to_owned())))
        .collect();
    let substitute = |text: &str| {
        let mut substitution = Substitution {
            variables: &variables,
            context: &|_| None,
            resolved: HashMap::new(),
            resolving: Vec::new(),
            budget: VAR_BUDGET,
            cyclic: HashSet::new(),
            depth: 0,
            depth_failure: false,
        };
        substitution.substitute(text)
    };
    assert_eq!(substitute("a \n\t b").as_deref(), Some("a b"));
    assert_eq!(substitute("a/* x */b").as_deref(), Some("ab"));
    assert_eq!(
        substitute("[x y] {z} (w) f(v)").as_deref(),
        Some("[x y] {z} (w) f(v)")
    );
    assert_eq!(substitute("var(--a)").as_deref(), Some("/**/1px/**/"));
    assert_eq!(
        substitute("[n var(--a)]").as_deref(),
        Some("[n /**/1px/**/]")
    );
    // Many references at one level: the recursion depth comes back down
    // after each.
    let many = (0..300).map(|_| "var(--a)").collect::<Vec<_>>().join(" ");
    assert!(substitute(&many).is_some());
    // A failing name resolves once: re-reading it for every reference
    // would spend the budget (1,500 × its text) and drop the value.
    let fallbacks = (0..1500)
        .map(|_| "var(--b, x)")
        .collect::<Vec<_>>()
        .join(",");
    assert!(substitute(&fallbacks).is_some());
}

/// Named lines in track lists: merged repeat boundaries register once,
/// repetitions step by the repeat's track count, and around an
/// auto-fill repeat the names before it keep their lines.
#[test]
fn track_list_names_by_line() {
    let names = |css: &str| declared(css).layout.grid_names.expect(css);
    let columns = names("display: grid; grid-template-columns: repeat(3, [a] 1px [a]);").columns;
    assert_eq!(columns["a"], &[1, -4, 2, -3, 3, -2, 4, -1]);
    let columns =
        names("display: grid; grid-template-columns: repeat(2, [a] 1px [b] 2px);").columns;
    assert_eq!(columns["a"], &[1, -5, 3, -3]);
    assert_eq!(columns["b"], &[2, -4, 4, -2]);
    let columns = names(
        "display: grid; grid-template-columns: [x] 10px [y] 20px [w] repeat(auto-fill, 5px) [z];",
    )
    .columns;
    assert_eq!(columns["x"], &[1]);
    assert_eq!(columns["y"], &[2]);
    assert_eq!(columns["w"], &[3]);
    assert_eq!(columns["z"], &[-1]);
}

/// The track and area caps: exactly `MAX_GRID_TRACKS` is allowed.
#[test]
fn grid_caps_allow_exactly_the_limit() {
    let style = declared("display: grid; grid-template-columns: repeat(1000, 1px);");
    assert!(style.layout.grid_template_columns.is_some());
    let style = declared("display: grid; grid-template-columns: repeat(1001, 1px);");
    assert!(style.layout.grid_template_columns.is_none());
    let row = |cells: usize| format!("\"{}\"", "a ".repeat(cells));
    let areas = |css: String| {
        declared(&format!("grid-template-areas: {css};"))
            .layout
            .grid_names
    };
    assert_eq!(
        areas(row(1000)).map(|names| names.implied_columns),
        Some(1000)
    );
    // Past the cap no areas apply (an empty table is no names).
    let implied = |names: Option<GridNames>| {
        names.map_or((0, 0, 0), |n| {
            (n.implied_rows, n.implied_columns, n.areas.len())
        })
    };
    assert_eq!(implied(areas(row(1001))), (0, 0, 0));
    let rows = |count: usize| vec!["\"a\""; count].join(" ");
    assert_eq!(
        areas(rows(1000)).map(|names| names.implied_rows),
        Some(1000)
    );
    assert_eq!(implied(areas(rows(1001))), (0, 0, 0));
}

/// An area name places at its region's lines; an occurrence index other
/// than 1 doesn't apply to an area.
#[test]
fn area_names_take_no_occurrence_index() {
    let parent = declared("display: grid; grid-template-areas: \"a b\";");
    let grid = parent.layout.grid_names.as_ref();
    let mut child = declared("grid-column: b;");
    child.layout.resolve_names(grid);
    assert_eq!(child.layout.grid_column[0], Some(GridLineDecl::Line(2)));
    let mut child = declared("grid-column: 1 b;");
    child.layout.resolve_names(grid);
    assert_eq!(child.layout.grid_column[0], Some(GridLineDecl::Line(2)));
    let mut child = declared("grid-column: 2 b;");
    child.layout.resolve_names(grid);
    assert_eq!(child.layout.grid_column[0], Some(GridLineDecl::Auto));
}

/// Implied tracks from areas fill only undeclared templates, and are
/// taken back on restore; with names but no areas nothing is implied,
/// so the node's (the app's) tracks stand.
#[test]
fn implied_area_tracks_apply_and_restore() {
    let px = |v: f32| RepeatedGridTrack::px(1, v);
    // Declared rows win over the areas' implied ones.
    let style = declared(
        "display: grid; grid-template-rows: 1px 2px 3px; grid-template-areas: \"a\" \"b\";",
    );
    let mut node = Node::default();
    style.layout.apply_to(&mut node);
    assert_eq!(node.grid_template_rows.len(), 3);
    let style = declared(
        "display: grid; grid-template-columns: 1px 2px 3px; grid-template-areas: \"a b\";",
    );
    let mut node = Node::default();
    style.layout.apply_to(&mut node);
    assert_eq!(node.grid_template_columns.len(), 3);
    // Line names only (no areas): the node's own tracks stand, in apply and restore.
    let style =
        declared("display: grid; grid-template-areas: none; grid-template-columns: [a] 1px;");
    let app = Node {
        grid_template_rows: vec![px(5.0)],
        ..Node::default()
    };
    let mut node = app.clone();
    style.layout.apply_to(&mut node);
    assert_eq!(node.grid_template_rows, app.grid_template_rows);
    let mut node = app.clone();
    style.layout.restore_from(&Node::default(), &mut node);
    assert_eq!(node.grid_template_rows, app.grid_template_rows);
    // The same on the other axis.
    let style = declared("display: grid; grid-template-areas: none; grid-template-rows: [a] 1px;");
    let app = Node {
        grid_template_columns: vec![px(5.0)],
        ..Node::default()
    };
    let mut node = app.clone();
    style.layout.apply_to(&mut node);
    assert_eq!(node.grid_template_columns, app.grid_template_columns);
    let mut node = app.clone();
    style.layout.restore_from(&Node::default(), &mut node);
    assert_eq!(node.grid_template_columns, app.grid_template_columns);
    // Areas imply both axes; restoring takes both back to the base.
    let style = declared("display: grid; grid-template-areas: \"a b\" \"c d\";");
    let mut node = Node::default();
    style.layout.apply_to(&mut node);
    assert_eq!(
        (
            node.grid_template_rows.len(),
            node.grid_template_columns.len()
        ),
        (2, 2)
    );
    let base = Node {
        grid_template_columns: vec![px(7.0)],
        grid_template_rows: vec![px(8.0)],
        ..Node::default()
    };
    style.layout.restore_from(&base, &mut node);
    assert_eq!(node.grid_template_rows, base.grid_template_rows);
    assert_eq!(node.grid_template_columns, base.grid_template_columns);
    // Declared columns aren't the areas' to restore.
    let style = declared(
        "display: grid; grid-template-columns: 1px 2px 3px; grid-template-areas: \"a b\";",
    );
    let mut node = base.clone();
    style.layout.apply_to(&mut node);
    let applied = node.grid_template_columns.clone();
    let mut restored = node.clone();
    style.layout.restore_from(&Node::default(), &mut restored);
    assert_eq!(
        restored.grid_template_columns,
        Vec::new(),
        "the declared field restores to the base"
    );
    assert_eq!(applied.len(), 3);
}

/// The nesting pre-scan allows exactly the limits.
#[test]
fn nesting_limits_are_inclusive() {
    let parens = |n: usize| format!("p {{ width: {}1px{} }}", "(".repeat(n), ")".repeat(n));
    assert!(!nesting_over_limit(&parens(MAX_CSS_PAREN_NESTING)));
    assert!(nesting_over_limit(&parens(MAX_CSS_PAREN_NESTING + 1)));
    let brackets = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
    assert!(!nesting_over_limit(&brackets(MAX_CSS_NESTING)));
    assert!(nesting_over_limit(&brackets(MAX_CSS_NESTING + 1)));
}

/// What a sheet's selectors read is the union over its rules (two rules
/// reading the same thing still read it).
#[test]
fn selector_reads_are_the_union() {
    let sheet = owned_sheet(
        "[data-a], [data-b], .a + p, .b + p, .a ~ p, .b ~ p, p:first-child, p:last-child, \
         div:first-child p, div:last-child p { color: red }",
    );
    let reads = HtmlStyles::from_sheet(&sheet).reads();
    assert!(reads.dataset);
    assert!(reads.adjacent_siblings);
    assert!(reads.general_siblings);
    assert!(reads.subject_position);
    assert!(reads.context_position);
}

/// A sibling scan caches the first match: a later, shorter prefix that
/// ends at (or before) it has no match.
#[test]
fn sibling_scans_answer_shorter_prefixes() {
    let list = SiblingList::new(vec![
        ancestor("a", &[]),
        ancestor("b", &[]),
        ancestor("c", &[]),
    ]);
    assert!(list.any_before(3, (7, false), |index| index == 1));
    assert!(!list.any_before(1, (7, false), |index| index == 1));
    assert!(list.any_before(2, (7, false), |index| index == 1));
    let siblings = Siblings::of(vec![ancestor("a", &[]), ancestor("b", &[])]);
    assert_eq!(
        siblings.iter().map(|s| s.tag.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_eq!(
        SiblingLink(None),
        SiblingLink(Some(siblings)),
        "links never tell ancestors apart"
    );
}

/// What `:is()` arguments read joins over the arguments and their parts:
/// two arguments that read the same thing still read it, and a part past
/// a combinator reads an ancestor's position.
#[test]
fn argument_reads_are_the_union() {
    let reads = |css: &str| HtmlStyles::from_sheet(&owned_sheet(css)).reads();
    assert!(reads(":is([data-a], [data-b]) { color: red }").dataset);
    assert!(reads(":is(:first-child, :last-child) { color: red }").subject_position);
    assert!(reads(":is(div:first-child p) { color: red }").context_position);
    assert!(reads(":is(div:first-child p, div:last-child p) { color: red }").context_position);
    assert!(!reads(":is(div:first-child p) { color: red }").subject_position);
    let state = ElementState::default();
    let sheet = owned_sheet(":is(:hover, :focus) { color: #00ff00 }");
    assert!(HtmlStyles::from_sheet(&sheet).pseudo_reactive(&element("p", None, &[]), &[], &state));
}

/// The fast byte pre-scan in `nesting_over_limit` agrees bit-for-bit with the
/// full `cssparser` oracle across strings, comments, escapes, `url(...)`,
/// mismatched closers, boundary depths, and generated adversarial inputs.
#[test]
fn nesting_fast_prescan_matches_cssparser_oracle() {
    let cases = [
        "",
        "p { color: red; width: calc(100% - 16px); }",
        "a { background: url(icons/a.png); font-family: \"Fira Sans\"; /* (hi) */ }",
        "(((((((\"\"((",
        "(((((((\")))))\"(((",
        "(((((((/* ))))) */(((",
        "(((((((((",
        "(((((((())))))))",
        "((((((((()))))))))",
        "url(a/*b) (((((((((",
        "url(a/b) ((((((((",
        "foo-url(a/*b) (((((((((",
        "a { content: \"unclosed; (((((((((",
        "a { /* unclosed (((((((((",
        "a { content: \"a\\\"b\"; ((((((((( }",
        "{ ) } (((((((((",
        "(((((((\\)(((",
        &format!("{}{}", "{".repeat(32), "}".repeat(32)),
        &format!("{}{}", "{".repeat(33), "}".repeat(33)),
        &format!("a {{ width: {}1px{} }}", "calc(".repeat(8), ")".repeat(8)),
        &format!("a {{ width: {}1px{} }}", "calc(".repeat(9), ")".repeat(9)),
    ];
    for case in cases {
        assert_eq!(
            nesting_over_limit(case),
            nesting_over_limit_cssparser(case),
            "mismatch on {case:?}"
        );
    }
    let tokens = [
        "(", ")", "[", "]", "{", "}", "\"", "'", "/*", "*/", "\\", "url(", "foo-url(", "\n", "a",
        " ", "1px", "calc(",
    ];
    let mut seed = 0xdead_beef_cafe_babeu64;
    let mut next = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed
    };
    for _ in 0..3000 {
        let len = (next() as usize) % 40;
        let mut s = String::new();
        for _ in 0..len {
            let idx = (next() as usize) % tokens.len();
            s.push_str(tokens[idx]);
        }
        assert_eq!(
            nesting_over_limit(&s),
            nesting_over_limit_cssparser(&s),
            "mismatch on generated {s:?}"
        );
    }
}
