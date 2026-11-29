use super::*;

fn parse(html: &str) -> Option<CustomElement> {
    let dom = tl::parse(html, tl::ParserOptions::default()).unwrap();
    let node = dom.children()[0].get(dom.parser()).unwrap();
    custom_element(node.as_tag().unwrap())
}

#[test]
fn is_and_dataset_are_parsed() {
    let custom = parse(
        r#"<div is=" icon " data-icon="key_e" data-Size="2" data-flag class="x" data-note="a &amp; b"></div>"#,
    )
    .unwrap();
    assert_eq!(custom.name, "icon");
    let mut dataset: Vec<_> = custom.dataset.into_iter().collect();
    dataset.sort();
    assert_eq!(
        dataset,
        [
            ("flag".into(), String::new()),
            ("icon".into(), "key_e".into()),
            ("note".into(), "a & b".into()),
            ("size".into(), "2".into()),
        ]
    );
}

#[test]
fn no_or_blank_is_is_not_custom() {
    assert!(parse(r#"<div data-icon="x"></div>"#).is_none());
    assert!(parse(r#"<div is="  "></div>"#).is_none());
    assert!(parse(r#"<div is></div>"#).is_none());
}

/// Undefined names are remembered (to warn once each) only up to a
/// bound: content naming thousands of distinct undefined elements no
/// longer grows the set for the app's lifetime (review_0003 G22).
#[test]
fn undefined_name_warnings_are_bounded() {
    let mut world = World::new();
    let entity = world.spawn_empty().id();
    for index in 0..1000 {
        connect(
            &mut world,
            ElementConnected {
                entity,
                root: entity,
                name: format!("undefined-{index}"),
                dataset: HashMap::default(),
            },
        );
    }
    assert_eq!(
        world.resource::<CustomElements>().warned.len(),
        MAX_WARNED_NAMES
    );
}
