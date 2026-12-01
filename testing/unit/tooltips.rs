use super::*;

/// `data-tooltip-placement` picks the side; anything else is right.
#[test]
fn tooltip_placement_by_attribute() {
    let element = |placement: Option<&str>| {
        let mut element = HtmlElement::default();
        element
            .dataset
            .insert("tooltip".to_owned(), "key".to_owned());
        if let Some(placement) = placement {
            element
                .dataset
                .insert("tooltip-placement".to_owned(), placement.to_owned());
        }
        element
    };
    for (placement, side) in [
        (Some("left"), AnchorPlacement::Left),
        (Some("above"), AnchorPlacement::Above),
        (Some("below"), AnchorPlacement::Below),
        (Some("right"), AnchorPlacement::Right),
        (Some("middle"), AnchorPlacement::Right),
        (None, AnchorPlacement::Right),
    ] {
        assert_eq!(
            tooltip_of(&element(placement)).map(|(_, side)| side),
            Some(side),
            "{placement:?}"
        );
    }
    assert!(tooltip_of(&HtmlElement::default()).is_none());
}
