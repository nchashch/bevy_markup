use super::*;

/// What usvg builds: svgtypes' simplifier (kurbo's arcs) run for real.
fn simplified(d: &str) -> usize {
    svgtypes::SimplifyingPathParser::from(d)
        .take_while(Result::is_ok)
        .count()
}

/// The counted segments are the simplifier's, arc by arc: radii from
/// tiny (scaled up to reach the endpoint) to large, every flag,
/// rotations, relative and absolute endpoints, after a close.
#[test]
fn path_segments_match_the_simplifier() {
    let mut checked = 0;
    let mut exact = 0;
    let mut singles = 0;
    for radius in ["0.5", "3", "40", "1e3", "1e6", "1e9", "1e12"] {
        for (large, sweep) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            for rotation in ["0", "30", "-120"] {
                for (command, end) in [("A", "7 3"), ("a", "-5 9"), ("A", "1e4 -2e3")] {
                    let arc =
                        format!("{command}{radius} {radius} {rotation} {large} {sweep} {end}");
                    // The repeated arc ends where it starts: a whole
                    // turn here, not always there.
                    for (d, single) in [
                        (format!("M1 2 {arc}"), true),
                        (format!("M1 2 L4 4 Z {arc} {arc}"), false),
                        (format!("M1 2 H5 V7 Q1 1 3 3 T6 6 {arc}"), true),
                    ] {
                        let (segments, _) = path_segments(&d);
                        let built = simplified(&d);
                        // Never fewer; more only by the rounding
                        // margins (an arc that ends where it starts
                        // counts a whole turn: 4 cubics up to radius
                        // 40, more for larger ones).
                        let small = radius.parse::<f64>().unwrap() <= 40.0;
                        assert!(
                            segments as usize >= built
                                && (!small || segments as usize <= built + 8),
                            "{d}: counted {segments}, built {built}"
                        );
                        // Past `EXACT_SWEEP_SUBDIVISIONS` (radius ~1.5e6)
                        // an arc counts a whole turn.
                        let exact_sweep = radius.parse::<f64>().unwrap() <= 1e6;
                        if single && exact_sweep {
                            // The margin rounds a whole count (a half
                            // turn: exactly 2) up by one.
                            assert!(segments as usize <= built + 1, "{d}");
                            exact += usize::from(segments as usize == built);
                            singles += 1;
                        }
                        checked += 1;
                    }
                }
            }
        }
    }
    assert!(checked > 700);
    // 276 of 360 (radii up to 1e6; the rest is the `+ 1` margin).
    assert!(
        exact * 4 > singles * 3,
        "{exact} of {singles} single arcs exact"
    );
}

#[test]
fn the_largest_arcs_count_without_being_built() {
    // ~7·10¹¹ cubics: counted, never generated.
    let (segments, squares) = path_segments("M0 0 A1e70 1e70 0 1 1 1e70 0");
    assert!(segments > 1e11 && squares > 1e22, "{segments} {squares}");
    // Past ~1e77, kurbo's `rx·ry` squared overflows f64 and its
    // arithmetic can turn NaN (no cubics); counted as a whole turn
    // anyway, which is infinite: refused.
    let d = "M0 0 A1e120 1e120 0 1 1 1e120 0";
    assert!(path_segments(d).0 as usize >= simplified(d));
    assert!(path_segments(d).0.is_infinite());
    // The simplifier starts an arc where the previous one's last cubic
    // ended, `(1e9 + 5e-6, -2.9e-6)` here; with `rx = 1e92` that error
    // makes the sweep ~3·10¹⁵ cubics, where the exact start gives one
    // (a fuzz find: a 30 GB allocation). Large radii count a whole turn.
    let (segments, _) = path_segments("M0 0 A1e9 1e9 0 1 1 1e9 0 A1e92 1e9 0 1 1 0 0");
    assert!(segments > 3e15, "{segments}");
    // A zero radius is a line, as in kurbo.
    assert_eq!(path_segments("M0 0 A0 5 0 1 1 9 9").0, 2.0);
}

#[test]
fn arcs_after_a_huge_one_count_from_where_it_really_ended() {
    // The first arc's last cubic ends far from `(1e12, 1)` (its
    // rotation is a huge angle), so the second, which ends where it
    // starts here, crosses a long chord there: the radii scale up to
    // it, ~4300 cubics where the exact start gives ~150 (a fuzz find,
    // at 4.4e17: ~10⁵ cubics, seconds of conversion).
    let d = "M1e9 0 A1e9 1e9 1e19 1 1 1e12 1 A1 1e12 1 1 0 1e12 1";
    let built = simplified(d);
    assert!(built > 4000, "{built}");
    let (segments, _) = path_segments(d);
    assert!(segments as usize >= built, "{segments} < {built}");
    // An absolute point puts the count back on the exact track.
    let (after, _) = path_segments(&format!("{d} L0 0 A5 5 0 0 1 10 0"));
    assert!(after - segments <= 1.0 + 4.0, "{after} vs {segments}");
}

#[test]
fn long_runs_of_closes_are_refused() {
    let run = |n: usize| format!("M0 0 L1 1 {}", "Z".repeat(n));
    assert!(path_segments(&run(MAX_CLOSE_RUN)).0.is_finite());
    assert!(path_segments(&run(MAX_CLOSE_RUN + 1)).0.is_infinite());
    // Closes between other segments don't add up.
    let spaced = "M0 0 L1 1 Z Z L2 2 Z ".repeat(1000);
    assert!(path_segments(&spaced).0.is_finite());
}

#[test]
fn lengths_resolve_as_usvg_does() {
    assert_eq!(length("12", 16.0, 100.0), 12.0);
    assert_eq!(length("2em", 16.0, 100.0), 32.0);
    assert_eq!(length("2ex", 16.0, 100.0), 16.0);
    assert_eq!(length("1in", 16.0, 100.0), 96.0);
    assert_eq!(length("50%", 16.0, 300.0), 150.0);
    assert_eq!(length("-4px", 16.0, 100.0), 4.0);
    assert_eq!(length("auto", 16.0, 100.0), 0.0);
    assert_eq!(font_size("150%", 10.0), 15.0);
    assert!(font_size("larger", 10.0) >= 12.0);
}

#[test]
fn square_corners_have_no_arcs() {
    assert_eq!(quarter_arc(0.0), 0.0);
    // kurbo makes one; the rounding margin may count two.
    assert!((1.0..=2.0).contains(&quarter_arc(10.0)));
    assert!(quarter_arc(1e30) > 1e4);
}
