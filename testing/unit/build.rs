use super::transitions::transition_color;
use super::*;
use crate::cascade::TransitionDecl;
use crate::css::property::Easing as CssEasing;
use bevy::ecs::system::RunSystemOnce;
use std::time::Duration;

/// ADR 0031: the measured heights are logical pixels — `ComputedNode`
/// sizes are physical, and on a HiDPI display (the inverse scale
/// factor < 1) an unconverted model is the display's scale times too
/// tall: the band maps every scroll offset to rows deeper than the
/// viewport, and the visible list empties as the user scrolls.
#[test]
fn window_heights_are_measured_in_logical_pixels() {
    let mut world = World::new();
    // A UI root and a laid-out child at a 2x display: the child's
    // physical height is 40 px; logical is 20.
    let root = world
        .spawn((
            HtmlUi::new(Handle::default()),
            HtmlWindowed::default(),
            WindowModel::default(),
            ComputedNode {
                size: Vec2::new(600.0, 400.0),
                inverse_scale_factor: 0.5,
                ..default()
            },
        ))
        .id();
    let child = world
        .spawn((
            WindowKey(tl::NodeHandle::new(0)),
            Node::default(),
            // The layout sets both; the measurement reads the
            // unrounded one (bug_0176).
            ComputedNode {
                size: Vec2::new(110.0, 40.0),
                unrounded_size: Vec2::new(110.0, 40.0),
                inverse_scale_factor: 0.5,
                ..default()
            },
            ChildOf(root),
        ))
        .id();
    world.run_system_once(measure_window_heights).unwrap();
    let model = world.get::<WindowModel>(root).expect("the root's model");
    assert_eq!(model.width, 300.0, "the root's content width, logical");
    assert_eq!(
        model.heights.get(&tl::NodeHandle::new(0)),
        Some(&(0.0, 20.0, Some(20.0))),
        "the child's outer height, logical (40 physical at a 2x display)"
    );
    let _ = child;
}

/// The easing curves' endpoints are exact and their midpoints sane:
/// linear is identity; the named cubic Béziers pass through 0 and 1
/// and stay within (0, 1) inside; a step function jumps.
#[test]
fn easing_curves_have_exact_endpoints_and_sane_middles() {
    for easing in [
        EasingFunction::Linear,
        CssEasing::Ease,
        CssEasing::EaseIn,
        CssEasing::EaseOut,
        CssEasing::EaseInOut,
        CssEasing::CubicBezier {
            x1: 0.3,
            y1: 1.5,
            x2: 0.7,
            y2: -0.5,
        },
    ] {
        assert_eq!(eased(0.0, &easing), 0.0, "{easing:?}");
        assert_eq!(eased(1.0, &easing), 1.0, "{easing:?}");
        // Monotone in x-input by construction; a sane midpoint (except
        // the deliberately overshooting custom curve, which swings
        // past 1 and back).
        let middle = eased(0.5, &easing);
        if !matches!(easing, CssEasing::CubicBezier { .. }) {
            assert!((0.0..=1.0).contains(&middle), "{easing:?}: {middle}");
        }
    }
    // Linear is identity everywhere.
    for t in [0.1, 0.25, 0.5, 0.75, 0.9] {
        assert!((eased(t, &EasingFunction::Linear) - t).abs() < 1e-6);
    }
    // Steps: end stays on the floor of the interval; start rises at 0.
    let end = EasingFunction::Steps {
        count: 2,
        position: StepPosition::End,
    };
    assert_eq!(eased(0.4, &end), 0.0);
    assert_eq!(eased(0.6, &end), 0.5);
    assert_eq!(eased(1.0, &end), 1.0);
    let start = EasingFunction::Steps {
        count: 2,
        position: StepPosition::Start,
    };
    assert_eq!(eased(0.0, &start), 0.0);
    assert_eq!(eased(0.1, &start), 0.5);
}

/// The curves' values inside (0, 1): the named cubic Béziers and a custom
/// overshooting one against an independent solver (bisection to f64
/// precision; `ease` at 0.5 is CSS's well-known 0.8024), and every step
/// position by CSS Easing's definitions.
#[test]
fn easing_curves_match_reference_values() {
    let curves = [
        (CssEasing::Ease, [0.4085, 0.8024, 0.9756]),
        (CssEasing::EaseIn, [0.0935, 0.3154, 0.6916]),
        (CssEasing::EaseOut, [0.3781, 0.6846, 0.9377]),
        (CssEasing::EaseInOut, [0.1292, 0.5, 0.9183]),
        (
            CssEasing::CubicBezier {
                x1: 0.3,
                y1: 1.5,
                x2: 0.7,
                y2: -0.5,
            },
            [0.5829, 0.5, 0.4536],
        ),
    ];
    for (easing, expected) in curves {
        for (t, want) in [0.25, 0.5, 0.8].into_iter().zip(expected) {
            let got = eased(t, &easing);
            assert!(
                (got - want).abs() < 1e-3,
                "{easing:?} at {t}: {got}, not {want}"
            );
        }
    }
    let steps = |count, position| EasingFunction::Steps { count, position };
    // (count, position, [at 0, 0.5, 0.99]): jump-start rises at once,
    // jump-end at the end of each interval, jump-both has count + 1
    // levels, jump-none reaches both ends (one step: never leaves 0).
    for (count, position, expected) in [
        (3, StepPosition::Start, [0.0, 2.0 / 3.0, 1.0]),
        (3, StepPosition::End, [0.0, 1.0 / 3.0, 2.0 / 3.0]),
        (3, StepPosition::JumpBoth, [0.25, 0.5, 0.75]),
        (3, StepPosition::JumpNone, [0.0, 0.5, 1.0]),
        (1, StepPosition::JumpNone, [0.0, 0.0, 0.0]),
    ] {
        for (t, want) in [0.0, 0.5, 0.99].into_iter().zip(expected) {
            let got = eased(t, &steps(count, position));
            assert!(
                (got - want).abs() < 1e-6,
                "steps({count}, {position:?}) at {t}: {got}"
            );
        }
    }
}

/// A background color transition: the entry animates from the current
/// value (written so the target never shows early) to the target, and
/// finished entries are dropped with the target in place.
#[test]
fn advance_transitions_interpolates_and_finishes() {
    let from = Color::srgb(0.0, 0.0, 0.0);
    let to = Color::srgb(1.0, 1.0, 1.0);
    let transition = |start: f32, duration: f32, delay: f32| {
        Transitions(vec![ActiveTransition {
            property: TransitionProp::BackgroundColor,
            from: [from; 4],
            to: [to; 4],
            start,
            duration,
            delay,
            easing: CssEasing::Linear,
        }])
    };

    // Mid-animation: halfway between, at t = 0.5 of a 1s linear one.
    let mut world = World::new();
    world.insert_resource::<Time>(Time::default());
    let entity = world
        .spawn((transition(0.0, 1.0, 0.0), BackgroundColor(from)))
        .id();
    // Simulate 0.5s of elapsed time.
    let mut time = world.resource_mut::<Time>();
    let _ = time.advance_by(Duration::from_secs_f32(0.5));
    drop(time);
    world.run_system_once(super::advance_transitions).unwrap();
    let color = world.get::<BackgroundColor>(entity).unwrap().0;
    let (
        Srgba {
            red, green, blue, ..
        },
        _,
    ) = (color.to_srgba(), ());
    assert!((red - 0.5).abs() < 1e-4, "{red}");
    assert!((green - 0.5).abs() < 1e-4, "{green}");
    assert!((blue - 0.5).abs() < 1e-4, "{blue}");
    // Still running: the entry stays.
    assert_eq!(world.get::<Transitions>(entity).unwrap().0.len(), 1);

    // Past the end: the target is written and the entry is gone.
    let mut time = world.resource_mut::<Time>();
    let _ = time.advance_by(Duration::from_secs_f32(1.0));
    drop(time);
    world.run_system_once(super::advance_transitions).unwrap();
    assert_eq!(world.get::<Transitions>(entity).unwrap().0, Vec::new());
    assert_eq!(world.get::<BackgroundColor>(entity).unwrap().0, to);

    // Delay: at `now` = 2.0 (the clock accumulated above), an entry
    // that started 0.2s ago with a 1.5s delay hasn't begun animating.
    let entity = world
        .spawn((transition(1.8, 1.0, 1.5), BackgroundColor(from)))
        .id();
    let mut time = world.resource_mut::<Time>();
    let _ = time.advance_by(Duration::from_secs_f32(0.5));
    drop(time);
    world.run_system_once(super::advance_transitions).unwrap();
    assert_eq!(world.get::<BackgroundColor>(entity).unwrap().0, from);
    assert_eq!(world.get::<Transitions>(entity).unwrap().0.len(), 1);

    // Zero duration: finishes immediately.
    let entity = world
        .spawn((transition(0.0, 0.0, 0.0), BackgroundColor(from)))
        .id();
    world.run_system_once(super::advance_transitions).unwrap();
    assert_eq!(world.get::<BackgroundColor>(entity).unwrap().0, to);
    assert_eq!(world.get::<Transitions>(entity).unwrap().0, Vec::new());
}

mod ua_default_tests {
    use super::super::*;

    /// ADR 0028: a `th`'s text is bold unless a rule declares the weight
    /// (the UA sheet). The visual check needs a registered family (a
    /// handle font ignores the weight — bevy uses the file as-is); the
    /// computed style is the contract here.
    #[test]
    fn th_text_is_bold_by_default() {
        let sheet = crate::css::sheet::parse_sheet("th {}").expect("css");
        let styles = HtmlStyles::from_sheet(&sheet);
        let fonts = FontFamilies::default();
        let images = Assets::<Image>::default();
        let styler = Styler {
            styles: &styles,
            fonts: &fonts,
            root_size: 16.0,
            sheet: None,
            images: &images,
            server: None,
            template: None,
            #[cfg(feature = "svg")]
            inline_svgs: None,
            font_sizes: None,
        };
        let defaults = Style {
            color: DEFAULT_COLOR,
            family: None,
            size: DEFAULT_FONT_SIZE,
            bold: false,
            italic: false,
            pointer_events: true,
            opacity: 1.0,
            align: TextAlignSpec::Left,
            line_height: LineHeightSpec::Normal,
            letter_spacing: 0.0,
            list_style: None,
            text_transform: TextTransformSpec::None,
            white_space: None,
            caret_color: None,
        };
        let state = ElementState::default();
        let style = styler.style_of(
            &element_tag("th"),
            &defaults,
            Pseudo::default(),
            None,
            &[],
            &state,
        );
        assert!(style.bold, "a th's text is bold by default");
        // An explicit weight wins.
        let sheet = crate::css::sheet::parse_sheet("th { font-weight: normal }").expect("css");
        let styles = HtmlStyles::from_sheet(&sheet);
        let styler = Styler {
            styles: &styles,
            ..styler
        };
        let style = styler.style_of(
            &element_tag("th"),
            &defaults,
            Pseudo::default(),
            None,
            &[],
            &state,
        );
        assert!(!style.bold, "a declared weight wins");
    }
}

mod transform_tests {
    use super::super::*;

    #[test]
    fn text_transform_cases() {
        let t = |text, transform| transform_text(text, transform, None);
        assert_eq!(t("mixed Case", TextTransformSpec::None), "mixed Case");
        assert_eq!(t("mixed Case", TextTransformSpec::Uppercase), "MIXED CASE");
        assert_eq!(t("MIXED Case", TextTransformSpec::Lowercase), "mixed case");
        // Full mappings: ß uppercases to SS; Σ lowercases to a final ς.
        assert_eq!(t("ß", TextTransformSpec::Uppercase), "SS");
        assert_eq!(t("ΟΔΟΣ.", TextTransformSpec::Lowercase), "οδος.");
        // Capitalize, as Chrome renders it (the browser oracle checks the
        // full set in tests/vectors/text_transform_unicode).
        for (text, chrome) in [
            ("hello world", "Hello World"),
            ("don't stop-me_now (yes)", "Don't Stop-Me_now (Yes)"),
            ("\"quoted\"", "\"Quoted\""),
            ("v2next 2nd", "V2next 2nd"),
            ("a.b.c o:clock e·g 'tis", "A.B.C O:Clock E·g 'Tis"),
            // Full titlecase mappings (Chrome 159; 156 kept ß, ﬁ, ŉ).
            ("ǆemal ßtraße ﬁne ŉa", "ǅemal Sstraße Fine ʼNa"),
            // The first letter past connector punctuation; a digit first
            // leaves the word alone.
            ("_foo __bar 2nd", "_Foo __Bar 2nd"),
            ("e\u{301}cole 漢字abc", "E\u{301}cole 漢字Abc"),
            ("a  b", "A  B"),
        ] {
            assert_eq!(t(text, TextTransformSpec::Capitalize), chrome, "{text}");
        }
        // A word continues across elements: `<b>foo</b>bar`.
        assert_eq!(
            transform_text("bar baz", TextTransformSpec::Capitalize, Some('o')),
            "bar Baz"
        );
        assert_eq!(
            transform_text("bar", TextTransformSpec::Capitalize, Some(' ')),
            "Bar"
        );
    }
}

/// Text and border transitions interpolate every channel (each moving its
/// own way); a second property's transition joins the first instead of
/// replacing it.
#[test]
fn transitions_mix_every_channel_and_property() {
    let from = Color::srgba(0.2, 0.4, 0.6, 0.8);
    let to = Color::srgba(0.6, 0.2, 1.0, 0.4);
    let quarter = Color::srgba(0.3, 0.35, 0.7, 0.7);
    let close = |a: Color, b: Color| {
        let (a, b) = (a.to_srgba(), b.to_srgba());
        [
            a.red - b.red,
            a.green - b.green,
            a.blue - b.blue,
            a.alpha - b.alpha,
        ]
        .iter()
        .all(|d| d.abs() < 1e-4)
    };
    let entry = |property| ActiveTransition {
        property,
        from: [from, to, from, to],
        to: [to, from, to, from],
        start: 0.0,
        duration: 1.0,
        delay: 0.0,
        easing: CssEasing::Linear,
    };
    let mut world = World::new();
    world.insert_resource::<Time>(Time::default());
    let entity = world
        .spawn((
            Transitions(vec![
                entry(TransitionProp::TextColor),
                entry(TransitionProp::BorderColor),
            ]),
            TextColor(from),
            BorderColor::all(from),
        ))
        .id();
    let mut time = world.resource_mut::<Time>();
    let _ = time.advance_by(Duration::from_secs_f32(0.25));
    drop(time);
    world.run_system_once(super::advance_transitions).unwrap();
    let text = world.get::<TextColor>(entity).unwrap().0;
    assert!(close(text, quarter), "{text:?}");
    let border = *world.get::<BorderColor>(entity).unwrap();
    let three_quarters = Color::srgba(0.5, 0.25, 0.9, 0.5);
    assert!(close(border.top, quarter), "{border:?}");
    assert!(close(border.right, three_quarters), "{border:?}");
    assert!(close(border.bottom, quarter), "{border:?}");
    assert!(close(border.left, three_quarters), "{border:?}");

    // Starting a background transition keeps the text one.
    let decls = [
        TransitionDecl {
            property: TransitionProp::TextColor,
            duration: 1.0,
            delay: 0.0,
            easing: CssEasing::Linear,
        },
        TransitionDecl {
            property: TransitionProp::BackgroundColor,
            duration: 1.0,
            delay: 0.0,
            easing: CssEasing::Linear,
        },
    ];
    let entity = world.spawn((TextColor(from), BackgroundColor(from))).id();
    let mut handle = world.entity_mut(entity);
    assert!(transition_color(
        &mut handle,
        &decls,
        TransitionProp::TextColor,
        [to; 4],
        0.0
    ));
    assert!(transition_color(
        &mut handle,
        &decls,
        TransitionProp::BackgroundColor,
        [to; 4],
        0.0
    ));
    let properties: Vec<_> = world
        .get::<Transitions>(entity)
        .unwrap()
        .0
        .iter()
        .map(|e| e.property)
        .collect();
    assert_eq!(
        properties,
        [TransitionProp::TextColor, TransitionProp::BackgroundColor]
    );
}
