use super::*;

fn element(tag: &str) -> HtmlElement {
    HtmlElement {
        tag: tag.to_owned(),
        ..HtmlElement::default()
    }
}

fn state_at(
    tag_index: usize,
    tag_count: usize,
    type_index: usize,
    type_count: usize,
) -> ElementState {
    ElementState {
        tag_index,
        tag_count,
        type_index,
        type_count,
        ..ElementState::default()
    }
}

#[test]
fn phantom_siblings_match_positional_and_combinator_selectors() {
    let li = element("li");
    let parent = Ancestor {
        tag: "ul".to_owned(),
        position: Position {
            tag_index: 2,
            tag_count: 3,
            type_index: 1,
            type_count: 2,
            ..Position::default()
        },
        ..Ancestor::default()
    };
    let ancestors = [parent];
    // Subject is the 4th child of 6, 2nd `li` of 3 — no sibling list threaded.
    let state = state_at(4, 6, 2, 3);

    // Adjacent and general sibling combinators step through Kind::Phantom.
    assert!(Selector::parse("li + li").unwrap().matches(
        &li,
        Pseudo::default(),
        &ancestors,
        &state
    ));
    assert!(Selector::parse("ul > li ~ li").unwrap().matches(
        &li,
        Pseudo::default(),
        &ancestors,
        &state
    ));
    assert!(!Selector::parse("div + li").unwrap().matches(
        &li,
        Pseudo::default(),
        &ancestors,
        &state
    ));

    // Phantom siblings carry no id, classes, pseudo-state, or dataset.
    for non_matching in [".cls + li", "#id + li", "[data-k] + li", ":hover + li"] {
        assert!(
            !Selector::parse(non_matching).unwrap().matches(
                &li,
                Pseudo::default(),
                &ancestors,
                &state
            ),
            "{non_matching}"
        );
    }
    assert!(Selector::parse(":not(.cls) + li").unwrap().matches(
        &li,
        Pseudo::default(),
        &ancestors,
        &state
    ));

    // Positional pseudo-classes on phantom siblings walk their stand-in chain.
    assert!(Selector::parse("*:nth-child(3) + li").unwrap().matches(
        &li,
        Pseudo::default(),
        &ancestors,
        &state
    ));
    assert!(Selector::parse("li:nth-of-type(1) + li").unwrap().matches(
        &li,
        Pseudo::default(),
        &ancestors,
        &state
    ));
    assert!(Selector::parse("*:nth-child(1) ~ li").unwrap().matches(
        &li,
        Pseudo::default(),
        &ancestors,
        &state
    ));
    assert!(!Selector::parse("*:nth-child(5) ~ li").unwrap().matches(
        &li,
        Pseudo::default(),
        &ancestors,
        &state
    ));
    // Forward-walking from a backward phantom stops (direction mismatch) → index 1.
    assert!(
        Selector::parse("*:nth-last-child(1) + li")
            .unwrap()
            .matches(&li, Pseudo::default(), &ancestors, &state)
    );

    // First child has no preceding phantom sibling.
    let first = state_at(1, 3, 1, 2);
    assert!(!Selector::parse("li + li").unwrap().matches(
        &li,
        Pseudo::default(),
        &ancestors,
        &first
    ));
    assert!(!Selector::parse("* ~ li").unwrap().matches(
        &li,
        Pseudo::default(),
        &ancestors,
        &first
    ));
}

#[test]
fn forward_phantom_and_chain_placement() {
    let li = element("li");
    let parent = Ancestor {
        tag: "ul".to_owned(),
        position: Position {
            tag_index: 2,
            tag_count: 4,
            type_index: 1,
            type_count: 2,
            ..Position::default()
        },
        ..Ancestor::default()
    };
    let ancestors = [parent];
    let state = state_at(2, 5, 1, 3);
    let scope = Scope {
        element: &li,
        pseudo: Pseudo::default(),
        ancestors: &ancestors,
        state: &state,
        wild: false,
    };
    let subject = Node {
        scope: &scope,
        kind: Kind::Subject,
    };

    // Forward phantom stepping from Subject (3 siblings follow: 5 - 2 = 3).
    let mut forward_count = 0;
    let mut cursor = subject;
    while let Some(next) = cursor.sibling(false) {
        forward_count += 1;
        assert_eq!(next.position(), Position::default());
        cursor = next;
    }
    assert_eq!(forward_count, 3);
    assert!(format!("{cursor:?}").contains("Phantom"));

    // Chain ancestor placement & forward/backward phantom stepping.
    let chain = subject.parent().unwrap();
    assert!(chain.sibling(true).is_some());
    assert!(chain.sibling(false).is_some());
}
