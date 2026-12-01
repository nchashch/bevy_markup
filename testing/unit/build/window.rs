use super::*;

fn key(n: usize) -> tl::NodeHandle {
    tl::NodeHandle::new(n as u32)
}

/// A model of 50-px-tall subtrees `0..n`.
fn model(n: usize) -> WindowModel {
    let mut model = WindowModel::default();
    for i in 0..n {
        model.heights.insert(key(i), (0.0, 50.0, None));
    }
    model
}

/// The slack a single decision leaves, against the band 100–300 (one
/// valid frame, gap 4).
fn slack_after(model: &WindowModel, decide: impl FnOnce(&WindowCtx)) -> (f32, f32) {
    let slack = (Cell::new(f32::INFINITY), Cell::new(f32::INFINITY));
    let stale = Cell::new(false);
    let ctx = WindowCtx {
        model,
        band: (100.0, 300.0),
        frames: RefCell::new(vec![CursorFrame {
            y: Cell::new(0.0),
            gap: 4.0,
            valid: Cell::new(true),
        }]),
        default_gap: 0.0,
        slack: &slack,
        stale: &stale,
    };
    decide(&ctx);
    (slack.0.get(), slack.1.get())
}

/// Each cull decision narrows the slack to the distance its subtree may
/// move before it flips: above the band, by how far it is from the top
/// edge (up); below, from the bottom edge (down); inside, to either edge
/// less an epsilon. A reused subtree keeps the band clear of both its ends.
#[test]
fn decisions_narrow_the_slack_by_their_distance() {
    let model = model(1);
    let above = slack_after(&model, |ctx| assert!(ctx.culled(0, 0.0, key(0)).is_some()));
    assert_eq!(above, (f32::INFINITY, 100.0 - 50.0));
    let below = slack_after(&model, |ctx| {
        assert!(ctx.culled(0, 400.0, key(0)).is_some())
    });
    assert_eq!(below, (400.0 - 300.0, f32::INFINITY));
    let inside = slack_after(&model, |ctx| {
        assert!(ctx.culled(0, 200.0, key(0)).is_none())
    });
    assert_eq!(inside, (250.0 - 100.0 - 1e-3, 300.0 - 200.0 - 1e-3));
    let reused = slack_after(&model, |ctx| ctx.note_reused(0, 150.0, key(0)));
    assert_eq!(
        reused,
        (150.0 - 100.0 - 1e-3, 300.0 - (150.0 + 50.0) - 1e-3)
    );
}

/// ADR 0033: an unmeasured child is estimated at the mean of its
/// measured, unpositioned siblings; with none measured there is no
/// estimate; a positioned child is never estimated; the step adds the gap.
#[test]
fn estimates_are_the_measured_siblings_mean() {
    let mut model = WindowModel::default();
    model.heights.insert(key(0), (0.0, 10.0, None));
    model.heights.insert(key(1), (0.0, 30.0, None));
    model.heights.insert(key(2), (0.0, 1000.0, None));
    model.positioned.insert(key(2));
    let children = [key(0), key(1), key(2), key(3)];
    slack_after(&model, |ctx| {
        assert_eq!(ctx.estimate(&children), Some(20.0));
        assert_eq!(ctx.estimate(&[key(3), key(4)]), None);
        assert_eq!(ctx.estimate_for(key(3), Some(20.0), 4.0), Some(24.0));
        assert_eq!(ctx.estimate_for(key(2), Some(20.0), 4.0), None);
    });
}

/// A remap that keeps every height leaves nothing to re-measure; one
/// that drops some re-measures (bug_0166). The probe reports width,
/// entries and total height.
#[test]
fn remap_and_probe() {
    let mut model = model(2);
    model.width = 300.0;
    assert_eq!(model.probe(), (300.0, 2, 100.0));
    let all: HashMap<_, _> = [(key(0), key(5)), (key(1), key(6))].into_iter().collect();
    model.remap(&all);
    assert!(!model.remeasure);
    assert_eq!(model.heights.get(&key(5)).map(|h| h.1), Some(50.0));
    let some: HashMap<_, _> = [(key(5), key(7))].into_iter().collect();
    model.remap(&some);
    assert!(model.remeasure);
}

/// Only a non-wrapping, start-packed column or block is trackable.
#[test]
fn only_start_packed_columns_are_transparent() {
    let column = Node {
        flex_direction: FlexDirection::Column,
        ..default()
    };
    assert!(!children_are_opaque(&column));
    assert!(!children_are_opaque(&Node {
        display: Display::Block,
        ..default()
    }));
    assert!(children_are_opaque(&Node::default()), "a row");
    assert!(children_are_opaque(&Node {
        flex_wrap: FlexWrap::Wrap,
        ..column.clone()
    }));
    assert!(children_are_opaque(&Node {
        justify_content: JustifyContent::Center,
        ..column.clone()
    }));
    assert!(children_are_opaque(&Node {
        display: Display::Grid,
        ..default()
    }));
}

/// A windowed root (300 px content wide, its model anchored at
/// `model_width`) with one keyed row, measured once.
struct Measured {
    world: World,
    root: Entity,
    row: Entity,
}

impl Measured {
    fn new(model_width: f32, node: Node, computed: ComputedNode) -> Self {
        let mut world = World::new();
        let root = world
            .spawn((
                HtmlUi::new(Handle::default()),
                HtmlWindowed::default(),
                ComputedNode {
                    size: Vec2::new(300.0, 500.0),
                    unrounded_size: Vec2::new(300.0, 500.0),
                    inverse_scale_factor: 1.0,
                    ..default()
                },
                WindowModel {
                    width: model_width,
                    ..default()
                },
            ))
            .id();
        // A height the row's measurement doesn't touch: a clear drops it.
        world
            .get_mut::<WindowModel>(root)
            .unwrap()
            .heights
            .insert(key(9), (0.0, 7.0, None));
        let row = world
            .spawn((WindowKey(key(1)), node, computed, ChildOf(root)))
            .id();
        let mut measured = Self { world, root, row };
        measured.run();
        measured
    }

    fn run(&mut self) {
        use bevy::ecs::system::RunSystemOnce;
        self.world.run_system_once(measure_window_heights).unwrap();
    }

    fn model(&self) -> &WindowModel {
        self.world.get::<WindowModel>(self.root).unwrap()
    }

    /// Re-measures the row with a new layout; whether the model changed.
    fn remeasure(&mut self, computed: ComputedNode) -> bool {
        self.world
            .get_mut::<WindowModel>(self.root)
            .unwrap()
            .changed = false;
        self.world.entity_mut(self.row).insert(computed);
        self.run();
        self.model().changed
    }
}

fn laid_out(size: Vec2, content: Vec2, scale: f32) -> ComputedNode {
    ComputedNode {
        size,
        unrounded_size: size,
        content_size: content,
        inverse_scale_factor: scale,
        ..default()
    }
}

/// `(margin_top, outer height, reach)` per row, in logical px: margins
/// (`%` of the parent's width), the unrounded size, and the reach — the
/// border box or the visible overflow, nothing for an empty box or one
/// clipping its x overflow.
#[test]
fn rows_measure_their_margins_height_and_reach() {
    let margins = Node {
        margin: UiRect {
            top: Val::Px(10.0),
            bottom: Val::Percent(5.0),
            ..default()
        },
        ..default()
    };
    // At scale factor 2: 80 × 40 logical, content 60 tall → reach 70.
    let measured = Measured::new(
        300.0,
        margins.clone(),
        laid_out(Vec2::new(160.0, 80.0), Vec2::new(160.0, 120.0), 0.5),
    );
    assert_eq!(
        measured.model().heights.get(&key(1)),
        Some(&(10.0, 10.0 + 40.0 + 15.0, Some(10.0 + 60.0)))
    );
    assert!(
        measured.model().heights.contains_key(&key(9)),
        "not cleared"
    );
    // Clipped horizontally: the border box alone.
    let clipped = Measured::new(
        300.0,
        Node {
            overflow: Overflow {
                x: OverflowAxis::Hidden,
                y: OverflowAxis::Visible,
            },
            ..default()
        },
        laid_out(Vec2::new(100.0, 40.0), Vec2::new(100.0, 90.0), 1.0),
    );
    assert_eq!(
        clipped.model().heights.get(&key(1)),
        Some(&(0.0, 40.0, Some(40.0)))
    );
    // No width: it adds nothing to a scroll range.
    let empty = Measured::new(
        300.0,
        Node::default(),
        laid_out(Vec2::new(0.0, 40.0), Vec2::new(0.0, 40.0), 1.0),
    );
    assert_eq!(empty.model().heights.get(&key(1)), Some(&(0.0, 40.0, None)));
}

/// An `auto` margin on either side: the row (and its keyed ancestors)
/// never culls, and has no height.
#[test]
fn an_unresolvable_margin_marks_the_row_positioned() {
    for margin in [
        UiRect {
            top: Val::Auto,
            ..default()
        },
        UiRect {
            bottom: Val::Auto,
            ..default()
        },
    ] {
        let measured = Measured::new(
            300.0,
            Node {
                margin,
                ..default()
            },
            laid_out(Vec2::new(100.0, 40.0), Vec2::new(100.0, 40.0), 1.0),
        );
        assert!(measured.model().positioned.contains(&key(1)));
        assert!(!measured.model().heights.contains_key(&key(1)));
    }
}

/// The model clears when the content width moves by more than half a
/// pixel from its anchor (not at exactly 0.5, nor before any anchor).
#[test]
fn a_width_change_past_half_a_pixel_clears_the_model() {
    let row = || laid_out(Vec2::new(100.0, 40.0), Vec2::new(100.0, 40.0), 1.0);
    for (anchor, cleared) in [(0.0, false), (299.5, false), (299.0, true)] {
        let measured = Measured::new(anchor, Node::default(), row());
        assert_eq!(
            !measured.model().heights.contains_key(&key(9)),
            cleared,
            "anchored at {anchor}"
        );
    }
}

/// A re-measurement flags the model changed only when the outer height
/// moves by more than half a pixel, or the reach does, or the reach
/// appears or goes.
#[test]
fn only_real_moves_change_the_model() {
    let at = |height: f32, width: f32, content: f32| {
        laid_out(Vec2::new(width, height), Vec2::new(width, content), 1.0)
    };
    let mut measured = Measured::new(300.0, Node::default(), at(40.0, 100.0, 40.0));
    assert!(!measured.remeasure(at(40.5, 100.0, 40.5)), "half a pixel");
    assert!(measured.remeasure(at(42.0, 100.0, 42.0)), "the height");
    assert!(measured.remeasure(at(42.0, 100.0, 60.0)), "the reach alone");
    assert!(measured.remeasure(at(42.0, 0.0, 60.0)), "the reach goes");
    assert!(!measured.remeasure(at(42.0, 0.0, 60.0)), "nothing");
}
