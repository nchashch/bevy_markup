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
