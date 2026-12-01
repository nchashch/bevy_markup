use super::{dimension, intrinsic_size};
use crate::cascade::LayoutDecl;
use bevy::ui::Val;
use proptest::prelude::*;

/// HTML's rules for parsing non-negative integers, case by case.
#[test]
fn dimensions_parse_like_html() {
    for (value, expected) in [
        ("256", Some(256)),
        ("  256", Some(256)),
        ("\t\n\x0C\r 7", Some(7)),
        ("256px", Some(256)),
        ("12.9", Some(12)),
        ("+5", Some(5)),
        ("-0", Some(0)),
        ("0", Some(0)),
        ("007", Some(7)),
        ("2147483647", Some(2_147_483_647)),
        ("000000000000002147483647", Some(2_147_483_647)),
        // Errors: the default size.
        ("", None),
        ("   ", None),
        ("px", None),
        ("-5", None),
        ("+", None),
        ("+-5", None),
        ("2147483648", None),
        ("99999999999999999999", None),
        // Not ASCII whitespace (U+00A0, U+3000).
        ("\u{a0}5", None),
        ("\u{3000}5", None),
    ] {
        assert_eq!(dimension(value), expected, "{value:?}");
    }
}

proptest! {
    /// Any in-range number survives ASCII whitespace before it, a `+`,
    /// leading zeros and any suffix that doesn't start with a digit.
    #[test]
    fn a_number_reads_back_whatever_surrounds_it(
        number in 0u32..=i32::MAX as u32,
        space in "[\t\n\x0C\r ]{0,3}",
        plus in proptest::bool::ANY,
        zeros in 0usize..4,
        suffix in "([^0-9].*)?",
    ) {
        let value = format!(
            "{space}{}{}{number}{suffix}",
            if plus { "+" } else { "" },
            "0".repeat(zeros),
        );
        prop_assert_eq!(dimension(&value), Some(number));
    }

    /// Never a panic, and never more than `i32::MAX`.
    #[test]
    fn any_text_parses_in_range_or_not_at_all(value in ".{0,24}") {
        if let Some(number) = dimension(&value) {
            prop_assert!(number <= i32::MAX as u32);
        }
    }
}

/// One CSS side declared: the other follows the attributes' ratio, and a
/// zero attribute side gives no ratio at all (`canvas_boxes_follow_css_sizing`
/// reached the zero cases only on some seeds).
#[test]
fn one_declared_side_takes_the_attributes_ratio() {
    for (attributes, expected) in [
        (r#"width="200" height="100""#, Some(2.0)),
        ("", Some(2.0)),
        (r#"width="0" height="100""#, None),
        (r#"width="200" height="0""#, None),
        (r#"width="0" height="0""#, None),
    ] {
        let html = format!("<canvas {attributes}></canvas>");
        let dom = tl::parse(&html, tl::ParserOptions::default()).expect("parses");
        let tag = dom.nodes()[0].as_tag().expect("a tag");
        for width_declared in [true, false] {
            let mut layout = LayoutDecl::default();
            if width_declared {
                layout.width = Some(Val::Px(50.0));
            } else {
                layout.height = Some(Val::Px(50.0));
            }
            intrinsic_size(tag, &mut layout);
            assert_eq!(
                layout.aspect_ratio, expected,
                "{html}, width declared: {width_declared}"
            );
            assert_eq!(
                layout.width.is_some() && layout.height.is_some(),
                false,
                "{html}"
            );
        }
    }
}
