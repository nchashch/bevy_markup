use super::*;

/// An `<img>` size attribute in px is the image's size; a percentage
/// waits for the layout pass.
#[test]
fn image_sizes_in_px_only() {
    assert_eq!(ImageSize::Px(20.0).px(), Some(20.0));
    assert_eq!(ImageSize::Percent(0.5).px(), None);
}

/// `text-transform: capitalize` starts a word after a `.` between two
/// letters (`a.b`, which UAX #29 keeps as one word); after a digit the
/// segmenter already splits (`1.b`); a leading `.` is no letter's
/// neighbour.
#[test]
fn capitalize_splits_at_dots_between_letters() {
    assert_eq!(capitalize("a.b", None), "A.B");
    assert_eq!(capitalize("1.b", None), "1.B");
    assert_eq!(capitalize(".abc", None), ".Abc");
}
