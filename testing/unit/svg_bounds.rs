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

fn measured(body: &str) -> Bounds {
    let source = format!("<svg xmlns=\"http://www.w3.org/2000/svg\">{body}</svg>");
    let document = roxmltree::Document::parse(&source).unwrap();
    bounds(&document, MAX_REFERENCES).unwrap()
}

/// An element's work by its kind, exactly as documented: `ELEMENT_WORK`
/// each, `SEGMENT_WORK` per path segment (a line: move + line; a
/// polyline: its points + a close; a rect: five + its corners' arcs),
/// `ARC_SQUARE_WORK` per squared arc cubic; each element counted once.
#[test]
fn work_by_element_kind() {
    let svg = ELEMENT_WORK;
    let element = |segments: u64| ELEMENT_WORK + segments * SEGMENT_WORK;
    assert_eq!(measured("").work, svg);
    assert_eq!(measured("<line x2=\"5\"/>").work, svg + element(2));
    assert_eq!(
        measured("<polygon points=\"0,0 1,0 1,1\"/>").work,
        svg + element(4)
    );
    assert_eq!(
        measured("<polyline points=\"0,0 1,0 1,1 2,2\"/>").work,
        svg + element(5)
    );
    assert_eq!(
        measured("<rect width=\"1\" height=\"1\"/>").work,
        svg + element(5)
    );
    assert_eq!(
        measured("<g><g><rect width=\"1\" height=\"1\"/></g></g>").work,
        3 * svg + element(5)
    );
    let d = "M0 0 A1e6 1e6 0 1 1 10 0";
    let (segments, squares) = path_segments(d);
    assert!(squares > 64.0, "{squares}");
    assert_eq!(
        measured(&format!("<path d=\"{d}\"/>")).work,
        svg + element(segments.ceil() as u64) + (squares / 64.0).ceil() as u64
    );
}

/// Gradient stops cost `STOP_WORK` each, and a painted shape gains twice
/// its server's content (fill and stroke); `<use>` copies its target;
/// a reference adds `DEPTH_REFERENCE` plus the target's weight.
#[test]
fn stops_uses_and_reference_depth() {
    let gradient = |stops: usize| {
        format!(
            "<linearGradient id=\"g\">{}</linearGradient><rect fill=\"url(#g)\" width=\"1\" height=\"1\"/>",
            "<stop/>".repeat(stops)
        )
    };
    // A stop's work: once per gradient instance (its place in the
    // document, and the rect's reference converts it once more), plus
    // twice through the painted rect (fill and stroke copy the content).
    let one_more = measured(&gradient(3)).work - measured(&gradient(2)).work;
    assert_eq!(one_more, STOP_WORK * 4);
    let unpainted = |stops: usize| {
        measured(&format!(
            "<linearGradient>{}</linearGradient>",
            "<stop/>".repeat(stops)
        ))
        .work
    };
    assert_eq!(unpainted(3) - unpainted(2), STOP_WORK);
    let used = measured("<g id=\"a\"><line x2=\"5\"/></g><use href=\"#a\"/>").work;
    let unused = measured("<g id=\"a\"><line x2=\"5\"/></g>").work;
    assert_eq!(
        used - unused,
        ELEMENT_WORK + ELEMENT_WORK + ELEMENT_WORK + 2 * SEGMENT_WORK
    );
    // svg (2) → rect (1) → reference (6) → gradient (1) → stop (1).
    assert_eq!(
        measured(&gradient(1)).depth,
        DEPTH_SVG + DEPTH_ELEMENT + DEPTH_REFERENCE + DEPTH_ELEMENT + DEPTH_ELEMENT
    );
    // A nested `<svg>` weighs `DEPTH_SVG`, a group one element.
    assert_eq!(
        measured("<svg><g/></svg>").depth,
        DEPTH_SVG + DEPTH_SVG + DEPTH_ELEMENT
    );
}

/// Radii resolve against the inherited font size (`font-size` or the
/// `font` shorthand) and the nearest viewport's size (`<svg>` and
/// `<symbol>` set one, a group doesn't).
#[test]
fn radii_resolve_against_fonts_and_viewports() {
    let circle = |wrap: &str| {
        measured(&wrap.replace(
            "()",
            "<circle r=\"50%\"/><rect width=\"1\" height=\"1\" rx=\"1em\"/>",
        ))
        .work
    };
    assert!(circle("<svg width=\"1e6\">()</svg>") > circle("<svg width=\"10\">()</svg>"));
    assert!(circle("<svg height=\"1e6\">()</svg>") > circle("<svg height=\"10\">()</svg>"));
    assert!(
        circle("<symbol id=\"s\" width=\"1e6\">()</symbol><use href=\"#s\"/>")
            > circle("<symbol id=\"s\" width=\"10\">()</symbol><use href=\"#s\"/>")
    );
    assert_eq!(
        circle("<g width=\"1e6\">()</g>"),
        circle("<g width=\"10\">()</g>")
    );
    assert!(circle("<g font-size=\"1e6\">()</g>") > circle("<g font-size=\"1\">()</g>"));
    // The same length: each `style` is charged for its text too.
    assert!(
        circle("<g style=\"font: 1000000px serif\">()</g>")
            > circle("<g style=\"font: 0000001px serif\">()</g>")
    );
}

#[test]
fn absolute_lengths_and_relative_font_sizes() {
    let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
    assert!(close(length("1cm", 16.0, 100.0), 96.0 / 2.54));
    assert!(close(length("1mm", 16.0, 100.0), 96.0 / 25.4));
    assert!(close(length("1pt", 16.0, 100.0), 96.0 / 72.0));
    assert!(close(length("1pc", 16.0, 100.0), 16.0));
    assert!(close(font_size("larger", 10.0), 12.0 * 1.728));
    assert!(close(font_size("larger", 20.0), 20.0 * 1.728));
    assert!(close(font_size("2em", 10.0), 20.0));
}

/// The point is tracked through relative and absolute moves, lines and
/// curves before an arc (an arc whose radius scales to its chord counts
/// by the chord), ellipses and rotations count like kurbo; after a huge
/// arc the count never falls short; a line-like arc resets the drift only
/// when absolute, as a line does.
#[test]
fn arcs_count_from_the_tracked_point() {
    for prefix in [
        "m3 4 l5 -2",
        "M1 2 h7 v-3",
        "M1 2 h-4 v9",
        "m1 1 c1 1 2 2 30 3 s1 1 20 2",
        "M1 1 q1 1 30 3 t20 2",
    ] {
        for arc in [
            "a0.5 0.5 0 0 1 40 30",
            "A0.5 0.5 0 0 1 60 20",
            "a0.3 2 30 1 0 -50 9",
        ] {
            let d = format!("{prefix} {arc}");
            let (segments, _) = path_segments(&d);
            let built = simplified(&d);
            assert!(
                segments as usize >= built && segments as usize <= built + 1,
                "{d}: {segments} vs {built}"
            );
        }
    }
    for (rx, ry) in [("3", "7"), ("40", "9"), ("0.7", "12")] {
        for rotation in ["0", "30", "-120", "400"] {
            for (large, sweep) in [(0, 1), (1, 0)] {
                let d = format!("M1 2 A{rx} {ry} {rotation} {large} {sweep} 9 5");
                let (segments, _) = path_segments(&d);
                let built = simplified(&d);
                assert!(
                    segments as usize >= built && segments as usize <= built + 1,
                    "{d}: {segments} vs {built}"
                );
            }
        }
    }
    for d in [
        "M0 0 A2e6 2e6 0 0 1 1 0 A3 3 0 0 1 9 2",
        "M0 0 A2e6 1e6 0 1 1 5 0 a2 2 0 0 1 30 2",
        "M0 0 A2e6 2e6 0 0 1 3 3 A2e6 2e6 0 0 1 3 3",
    ] {
        let (segments, _) = path_segments(d);
        assert!(segments as usize >= simplified(d), "{d}");
    }
    let huge = "M0 0 A1e70 1e70 0 1 1 1e70 0";
    assert_eq!(
        path_segments(&format!("{huge} A0 0 0 0 1 5 5 A3 3 0 0 1 9 5")),
        path_segments(&format!("{huge} L5 5 A3 3 0 0 1 9 5"))
    );
    assert_eq!(
        path_segments(&format!("{huge} a0 0 0 0 1 5 5 A3 3 0 0 1 9 5")),
        path_segments(&format!("{huge} l5 5 A3 3 0 0 1 9 5"))
    );
}

/// Relative commands move from the tracked point: an arc of radius 5 over
/// a 6-unit chord is one cubic, which it only is from the right start
/// (from the mirrored start the chord outgrows the radius: a half turn).
#[test]
fn relative_moves_track_the_arcs_start() {
    for d in [
        "M0 0 m6 0 A5 5 0 0 1 12 0",
        "M0 0 m0 6 A5 5 0 0 1 0 12",
        "M0 0 h6 A5 5 0 0 1 12 0",
        "M0 0 v6 A5 5 0 0 1 0 12",
    ] {
        assert_eq!(
            path_segments(d).0,
            3.0,
            "{d}: move, line or move, one cubic"
        );
    }
}

/// `arc_curves` on its own: off the exact point (drift) it counts a
/// whole turn of the radius the widened chord allows and ends within
/// 2·reach + chord; a closed arc (`from == to`) ends exactly unless its
/// turn is too fine to trust; the rotation is periodic; the half chord
/// decides whether the radii scale up.
#[test]
fn arc_curves_in_detail() {
    // Chord 5 (3-4-5) + drift 1 = 6; reach = 2 · max(6 / (2 · 1), 1) = 6.
    let (count, end) = arc_curves((1.0, 1.0), (4.0, 5.0), (1.0, 2.0), 0.0, false, true, 1.0);
    assert_eq!(end, Some(2.0 * 6.0 + 6.0));
    assert_eq!(count, whole(subdivisions(6.0)));
    let closed = |radius: f64| {
        arc_curves(
            (0.0, 0.0),
            (0.0, 0.0),
            (radius, radius),
            0.0,
            false,
            true,
            0.0,
        )
    };
    assert_eq!(closed(1.0).1, Some(0.0), "a coarse turn is exact");
    assert_eq!(closed(1e8).1, Some(2e8), "past the exact subdivisions");
    // Radius 5 over a 6-unit chord: 2·asin(3/5) ≈ 1.287 rad of a turn of
    // 4 cubics (the minimum) is 0.82: one cubic.
    assert_eq!(
        arc_curves((0.0, 0.0), (6.0, 0.0), (5.0, 5.0), 0.0, false, true, 0.0).0,
        1.0
    );
    // A thin ellipse across a 150-unit chord: along the chord its radii
    // scale up 75×, across it they don't. A rotation and the same plus a
    // whole turn count alike.
    let rotated = |angle: f64| {
        arc_curves(
            (0.0, 0.0),
            (150.0, 0.0),
            (1.0, 100.0),
            angle,
            false,
            true,
            0.0,
        )
        .0
    };
    let half_pi = std::f64::consts::FRAC_PI_2;
    assert!(rotated(half_pi) < rotated(0.0));
    assert_eq!(
        rotated(half_pi),
        rotated(half_pi + 2.0 * std::f64::consts::PI)
    );
}

/// A `<use>` passes its paint on to what it copies: the copied shape is
/// painted by the use's gradient, a reference deep.
#[test]
fn a_use_passes_its_paint_on() {
    let depth = measured(
        "<linearGradient id=\"g\"><stop/></linearGradient>\
         <g id=\"a\"><rect width=\"1\" height=\"1\"/></g>\
         <use href=\"#a\" fill=\"url(#g)\"/>",
    )
    .depth;
    // svg → use → reference to g → rect → painted (to the gradient) →
    // stop: a reference edge carries its target's own weight.
    assert_eq!(
        depth,
        DEPTH_SVG
            + DEPTH_ELEMENT
            + DEPTH_REFERENCE
            + DEPTH_ELEMENT
            + DEPTH_ELEMENT
            + DEPTH_REFERENCE
            + DEPTH_ELEMENT
            + DEPTH_ELEMENT
    );
}

/// The reference budget counts every edge and attribute declaration,
/// then the painted edges and the inherited context's entries: a
/// gradient on a group of two shapes is 11 — the root's two children,
/// the gradient's `id`, the group's two children, its reference and its
/// `fill`, two painted edges and two entries.
#[test]
fn the_reference_budget_is_exact() {
    let source = "<svg xmlns=\"http://www.w3.org/2000/svg\"><linearGradient id=\"g\"/>\
                  <g fill=\"url(#g)\"><rect/><rect/></g></svg>";
    let document = roxmltree::Document::parse(source).unwrap();
    assert!(bounds(&document, 11).is_ok());
    assert!(matches!(
        bounds(&document, 10),
        Err(SvgError::TooManyReferences { max: 10 })
    ));
}

/// Exact sweeps: from (r, 0) to (0, r) on a circle (or the 2:1 ellipse
/// through them) the short way is a quarter turn and the long way three
/// quarters, whichever direction; each is that share of the whole turn's
/// subdivisions. Past the exact limit, the whole turn of the scaled radius
/// ending within 2·radius + chord. `whole` rounds up with a margin that
/// grows with `n`.
#[test]
fn arc_sweeps_by_quarter() {
    for (from, to, radii) in [
        ((1000.0, 0.0), (0.0, 1000.0), (1000.0f64, 1000.0f64)),
        ((2000.0, 0.0), (0.0, 1000.0), (2000.0, 1000.0)),
    ] {
        let turn = subdivisions(radii.0.max(radii.1));
        for (large, sweep, share) in [
            (false, true, 0.25),
            (false, false, 0.25),
            (true, true, 0.75),
            (true, false, 0.75),
        ] {
            assert_eq!(
                arc_curves(from, to, radii, 0.0, large, sweep, 0.0),
                (whole(turn * share), Some(0.0)),
                "{radii:?} large {large} sweep {sweep}"
            );
        }
    }
    let huge = 1e8;
    assert_eq!(
        arc_curves((0.0, 0.0), (10.0, 0.0), (huge, huge), 0.0, false, true, 0.0),
        (whole(subdivisions(huge)), Some(2.0 * huge + 10.0))
    );
    assert_eq!(whole(4.0), 5.0);
    assert_eq!(whole(1e7), 1e7 + 10.0);
    assert_eq!(whole(0.5), 1.0);
}

/// A `style` attribute costs its length² / 256 per instance (on any
/// element, a stop included) and fails past `MAX_STYLE_BYTES`, before
/// its declarations are read.
#[test]
fn style_attributes_are_charged_and_capped() {
    let style = |len: usize| format!("fill:red{}", " ".repeat(len - 8));
    let squares = |len: usize| (len * len).div_ceil(256) as u64;
    let styled = |len: usize, uses: usize| {
        let body = format!(
            "<defs><g id='g'><circle r='10' style='{}'/></g></defs>{}",
            style(len),
            "<use href='#g'/>".repeat(uses)
        );
        measured(&body)
    };
    let work = |len: usize, uses: usize| styled(len, uses).work;
    for len in [8, 9, 100, 1000, MAX_STYLE_BYTES] {
        for uses in [0, 3] {
            // The `<defs>` copy and one per `<use>`.
            let instances = 1 + uses as u64;
            assert_eq!(styled(len, uses).style_work, instances * squares(len));
            assert_eq!(
                work(len, uses) - work(8, uses),
                instances * (squares(len) - squares(8)),
                "{len} bytes, {uses} uses"
            );
        }
    }
    let stop = |len: usize| {
        measured(&format!(
            "<linearGradient id='p'><stop style='{}'/></linearGradient>",
            style(len)
        ))
        .work
    };
    assert_eq!(stop(1000) - stop(8), squares(1000) - squares(8));

    let source = |len: usize| {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg'><rect width='1' height='1' style='{}'/></svg>",
            style(len)
        )
    };
    for (len, ok) in [(MAX_STYLE_BYTES, true), (MAX_STYLE_BYTES + 1, false)] {
        let source = source(len);
        let document = roxmltree::Document::parse(&source).expect("xml");
        match bounds(&document, MAX_REFERENCES) {
            Ok(_) => assert!(ok, "{len} bytes accepted"),
            Err(SvgError::StyleTooLong { len: got, max }) => {
                assert!(!ok, "{len} bytes refused");
                assert_eq!((got, max), (len, MAX_STYLE_BYTES));
            }
            Err(err) => panic!("{len} bytes: {err}"),
        }
    }
}

/// The scan before bug_0269, as a reference model: each candidate searched
/// for its own terminator; an `href` also as usvg reads it, to the next
/// space (bug_0277).
fn reference_targets_model<'a>(value: &'a str) -> Vec<&'a str> {
    let id = |rest: &'a str| {
        let end = rest
            .find(|c: char| c == ')' || c == '"' || c == '\'' || c.is_ascii_whitespace())
            .unwrap_or(rest.len());
        &rest[..end]
    };
    let mut targets = Vec::new();
    if let Some(rest) = value.trim_start().strip_prefix('#') {
        targets.push(id(rest));
        let exact = &rest[..rest.find(' ').unwrap_or(rest.len())];
        if !exact.is_empty() && exact != id(rest) {
            targets.push(exact);
        }
    }
    let bytes = value.as_bytes();
    let mut at = 0;
    while let Some(found) = bytes[at..]
        .windows(4)
        .position(|window| window.eq_ignore_ascii_case(b"url("))
    {
        let rest = value[at + found + 4..]
            .trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '"' || c == '\'');
        if let Some(rest) = rest.strip_prefix('#') {
            targets.push(id(rest));
        }
        at += found + 4;
    }
    targets
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(4000))]

    /// bug_0269: the linear scan finds the model's candidates, in order,
    /// less those longer than the longest id.
    #[test]
    fn reference_targets_match_the_model(
        pieces in proptest::collection::vec(
            proptest::sample::select(vec![
                "url(", "URL(", "uRl( ", "url('", "url(\"", "#", "a", "bc", ")", "'", "\"",
                " ", "\n", "\t", "x", "é", "url(#", "url( '#", "w.wurl(#r", "#id", ";",
            ]),
            0..24,
        ),
        longest in 0usize..12,
    ) {
        let value: String = pieces.concat();
        for limit in [usize::MAX, longest] {
            let mut ours = Vec::new();
            reference_targets(&value, limit, &mut ours);
            let model: Vec<&str> = reference_targets_model(&value)
                .into_iter()
                .filter(|target| target.len() <= limit)
                .collect();
            proptest::prop_assert_eq!(&ours, &model, "{:?} limit {}", value, limit);
        }
    }
}

/// bug_0277: usvg resolves an `href` with svgtypes' IRI, whose id runs to
/// the next space, quotes and `)` included. A group whose `<use>` names
/// it as `#g"` is a cycle, refused.
#[test]
fn href_targets_run_to_the_next_space() {
    fn targets(value: &str) -> Vec<&str> {
        let mut targets = Vec::new();
        reference_targets(value, usize::MAX, &mut targets);
        targets
    }
    assert_eq!(targets("#g\""), ["g", "g\""]);
    assert_eq!(targets("  #a)b  "), ["a", "a)b"]);
    assert_eq!(targets("#a\tb c"), ["a", "a\tb"]);
    assert_eq!(targets("#plain"), ["plain"]);
    assert!(targets("#").iter().all(|target| target.is_empty()));
    let source = "<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'><defs>\
                  <g id='g\"'><rect width='1' height='1'/><use href='#g\"'/></g>\
                  </defs></svg>";
    let document = roxmltree::Document::parse(source).unwrap();
    assert!(matches!(
        bounds(&document, MAX_REFERENCES),
        Err(SvgError::ReferenceCycle)
    ));
}

/// bug_0269: a value of unterminated `url(` fragments costs linear time
/// (best of three at N and 4N, the larger at most 8× the smaller: it was
/// 16× when each fragment searched to the end).
#[test]
fn reference_scanning_stays_linear() {
    let time = |n: usize| {
        let source = format!(
            "<svg xmlns='http://www.w3.org/2000/svg'><rect id='r' width='1' height='1'/>\
             <ellipse cx='{}' rx='1' ry='1'/></svg>",
            "w.wurl(#r".repeat(n)
        );
        let document = roxmltree::Document::parse(&source).unwrap();
        (0..3)
            .map(|_| {
                let started = std::time::Instant::now();
                bounds(&document, MAX_REFERENCES).unwrap();
                started.elapsed()
            })
            .min()
            .unwrap()
    };
    // Large enough to time (tens of ms in debug): the quadratic scan took
    // 333 ms at 4,000 fragments and 5.3 s at 16,000.
    let small = time(25_000);
    let large = time(100_000);
    assert!(large < small * 8, "{small:?} → {large:?}");
}

/// An `id` up to `MAX_ID_BYTES` loads; one byte more fails the load.
#[test]
fn ids_are_capped() {
    for (len, ok) in [(MAX_ID_BYTES, true), (MAX_ID_BYTES + 1, false)] {
        let source = format!(
            "<svg xmlns='http://www.w3.org/2000/svg'><rect id='{}' width='1' height='1'/></svg>",
            "i".repeat(len)
        );
        let document = roxmltree::Document::parse(&source).unwrap();
        match bounds(&document, MAX_REFERENCES) {
            Ok(_) => assert!(ok, "{len}"),
            Err(SvgError::IdTooLong { len: got, max }) => {
                assert!(!ok, "{len}");
                assert_eq!((got, max), (len, MAX_ID_BYTES));
            }
            Err(err) => panic!("{len}: {err}"),
        }
    }
}

/// What the fuzz target predicts for a refusal: every `style` read once,
/// its length² / 256, rounded up per attribute.
#[cfg(feature = "fuzzing")]
#[test]
fn style_reading_work_sums_each_attribute() {
    let text = format!(
        "<svg xmlns='http://www.w3.org/2000/svg'><g style='{}'><rect style='{}'/></g><g/></svg>",
        "a".repeat(16),
        "b".repeat(32)
    );
    let document = roxmltree::Document::parse(&text).unwrap();
    // 16² / 256 = 1, 32² / 256 = 4.
    assert_eq!(style_read_work(&document), 5);
}
