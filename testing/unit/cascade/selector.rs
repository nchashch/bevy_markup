use super::*;
use crate::cascade::{SiblingLink, SiblingList};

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

/// One child in a model sibling list.
#[derive(Clone, Copy)]
struct Sib {
    tag: &'static str,
    x: bool,
}

type Pred = Box<dyn Fn(&[Sib], usize) -> bool>;

fn nth(a: i64, b: i64, index: i64) -> bool {
    if a == 0 {
        index == b
    } else {
        let steps = index - b;
        steps % a == 0 && steps / a >= 0
    }
}

/// 1-based index of `i` among the children (`of_type`: of its tag),
/// counted from the start or the end.
fn model_index(list: &[Sib], i: usize, of_type: bool, from_end: bool) -> i64 {
    let same = |j: usize| !of_type || list[j].tag == list[i].tag;
    let count = if from_end {
        (i..list.len()).filter(|&j| same(j)).count()
    } else {
        (0..=i).filter(|&j| same(j)).count()
    };
    count as i64
}

/// The compound selectors of the model: (CSS, predicate).
fn compounds() -> Vec<(&'static str, Pred)> {
    let pos = |of_type: bool, from_end: bool, a: i64, b: i64| -> Pred {
        Box::new(move |l: &[Sib], i: usize| nth(a, b, model_index(l, i, of_type, from_end)))
    };
    vec![
        ("*", Box::new(|_: &[Sib], _: usize| true)),
        ("p", Box::new(|l: &[Sib], i: usize| l[i].tag == "p")),
        ("div", Box::new(|l: &[Sib], i: usize| l[i].tag == "div")),
        (".x", Box::new(|l: &[Sib], i: usize| l[i].x)),
        (":first-child", pos(false, false, 0, 1)),
        (":last-child", pos(false, true, 0, 1)),
        (":only-child", Box::new(|l: &[Sib], _: usize| l.len() == 1)),
        (":first-of-type", pos(true, false, 0, 1)),
        (":last-of-type", pos(true, true, 0, 1)),
        (
            ":only-of-type",
            Box::new(|l: &[Sib], i: usize| l.iter().filter(|s| s.tag == l[i].tag).count() == 1),
        ),
        (":nth-child(2)", pos(false, false, 0, 2)),
        (":nth-last-child(2)", pos(false, true, 0, 2)),
        (":nth-child(2n+1)", pos(false, false, 2, 1)),
        (":nth-last-child(-n+2)", pos(false, true, -1, 2)),
        (":nth-of-type(2)", pos(true, false, 0, 2)),
        (":nth-last-of-type(2)", pos(true, true, 0, 2)),
    ]
}

/// Every list of up to four children (tags `p`/`div`, class `x` or not).
fn sibling_lists() -> Vec<Vec<Sib>> {
    let kinds = [
        Sib { tag: "p", x: false },
        Sib { tag: "p", x: true },
        Sib {
            tag: "div",
            x: false,
        },
        Sib {
            tag: "div",
            x: true,
        },
    ];
    let mut lists = vec![Vec::new()];
    let mut all = Vec::new();
    for _ in 0..4 {
        lists = lists
            .into_iter()
            .flat_map(|list: Vec<Sib>| {
                kinds.iter().map(move |kind| {
                    let mut next = list.clone();
                    next.push(*kind);
                    next
                })
            })
            .collect();
        all.extend(lists.iter().cloned());
    }
    all
}

/// The children as the cascade threads them: entries with their
/// positions, shared in one list.
fn threaded(list: &[Sib]) -> std::rc::Rc<SiblingList> {
    let entries = (0..list.len())
        .map(|i| Ancestor {
            tag: list[i].tag.to_owned(),
            classes: if list[i].x {
                vec!["x".to_owned()]
            } else {
                Vec::new()
            },
            position: position_of(list, i),
            ..Ancestor::default()
        })
        .collect();
    SiblingList::new(entries)
}

fn position_of(list: &[Sib], i: usize) -> Position {
    Position {
        tag_index: i + 1,
        tag_count: list.len(),
        type_index: model_index(list, i, true, false) as usize,
        type_count: list.iter().filter(|s| s.tag == list[i].tag).count(),
        ..Position::default()
    }
}

/// Matching over a threaded sibling list agrees with the model for every
/// child: each compound alone, after `+` and `~` (one and two steps), on
/// the subject and on an ancestor (the subject a `span` inside the
/// child). A stand-in (no list) agrees wherever only positions are read.
#[test]
fn threaded_siblings_match_the_model() {
    let compounds = compounds();
    let span = element("span");
    for list in sibling_lists() {
        let shared = threaded(&list);
        for i in 0..list.len() {
            let mut entry = Ancestor {
                tag: list[i].tag.to_owned(),
                classes: if list[i].x {
                    vec!["x".to_owned()]
                } else {
                    Vec::new()
                },
                position: position_of(&list, i),
                ..Ancestor::default()
            };
            entry.link = SiblingLink(Some(shared.preceding(i)));
            let subject = HtmlElement {
                classes: entry.classes.clone(),
                ..element(list[i].tag)
            };
            let state = ElementState {
                previous_siblings: Some(shared.preceding(i)),
                ..ElementState::at(position_of(&list, i))
            };
            let phantom_state = ElementState::at(position_of(&list, i));
            let ancestors = [entry, ancestor_ul()];
            let span_state = ElementState::at(Position {
                tag_index: 1,
                tag_count: 1,
                type_index: 1,
                type_count: 1,
                ..Position::default()
            });
            let show = || {
                list.iter()
                    .map(|s| format!("{}{}", s.tag, if s.x { ".x" } else { "" }))
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            for (css, pred) in &compounds {
                // The compound alone, on the subject and on its parent.
                // A type compound stands alone; the others qualify the tag.
                let typed = css.starts_with(|c: char| c.is_ascii_alphabetic() || c == '*');
                let own = if typed {
                    (*css).to_owned()
                } else {
                    format!("{}{css}", list[i].tag)
                };
                let text = own.clone();
                let expected = pred(&list, i);
                let sel = Selector::parse(&text).expect(&text);
                assert_eq!(
                    sel.matches(&subject, Pseudo::default(), &ancestors[1..], &state),
                    expected,
                    "{text} at {i} of [{}]",
                    show()
                );
                if !css.contains('x') {
                    assert_eq!(
                        sel.matches(&subject, Pseudo::default(), &ancestors[1..], &phantom_state),
                        expected,
                        "phantom {text} at {i} of [{}]",
                        show()
                    );
                }
                let text = format!("{own} > span");
                let sel = Selector::parse(&text).expect(&text);
                assert_eq!(
                    sel.matches(&span, Pseudo::default(), &ancestors, &span_state),
                    expected,
                    "{text} at {i} of [{}]",
                    show()
                );
                // After a sibling combinator (allowed next to the subject only).
                let adjacent = i >= 1 && pred(&list, i - 1);
                let later = (0..i).any(|j| pred(&list, j));
                for (text, expected) in [
                    (format!("{css} + *"), adjacent),
                    (format!("{css} ~ *"), later),
                ] {
                    let sel = Selector::parse(&text).expect(&text);
                    assert_eq!(
                        sel.matches(&subject, Pseudo::default(), &ancestors[1..], &state),
                        expected,
                        "{text} at {i} of [{}]",
                        show()
                    );
                }
            }
        }
    }
}

/// Stand-in siblings (no list threaded) put the element's own type
/// nearest: of three preceding siblings, two of them `p`, the farthest is
/// another type.
#[test]
fn stand_in_siblings_put_the_same_type_nearest() {
    let p = element("p");
    let matches = |text: &str, state: &ElementState| {
        Selector::parse(text)
            .expect(text)
            .matches(&p, Pseudo::default(), &[], state)
    };
    // Third of three, all `p`.
    let all_p = state_at(3, 3, 3, 3);
    assert!(matches("p:first-child ~ p", &all_p));
    assert!(matches("p:nth-child(2) + p", &all_p));
    // Fourth child, third `p`: the first child is the other type.
    let mixed = state_at(4, 4, 3, 3);
    assert!(!matches("p:first-child ~ p", &mixed));
    assert!(matches("*:first-child ~ p", &mixed));
    assert!(matches("p:nth-child(2) ~ p", &mixed));
    assert!(matches("p:first-of-type ~ p", &mixed));
}

fn ancestor_ul() -> Ancestor {
    Ancestor {
        tag: "ul".to_owned(),
        position: Position {
            tag_index: 1,
            tag_count: 1,
            type_index: 1,
            type_count: 1,
            ..Position::default()
        },
        ..Ancestor::default()
    }
}
