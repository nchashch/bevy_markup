use super::*;
use proptest::prelude::*;

const PHASES: [Option<Phase>; 4] = [
    None,
    Some(Phase::Ready),
    Some(Phase::Loading),
    Some(Phase::Failed),
];

/// The stylesheet an update must use, or `None` while one it depends on
/// loads (stated per CSS-like fallback, independently of `decide`).
fn expected_source(own: Option<Phase>, default: Option<Phase>) -> Option<Source> {
    if own == Some(Phase::Ready) {
        return Some(Source::Own);
    }
    if own == Some(Phase::Loading) {
        return None;
    }
    // No override, or it failed: the default decides.
    match default {
        Some(Phase::Ready) => Some(Source::Default),
        Some(Phase::Loading) => None,
        _ => Some(Source::Unstyled),
    }
}

/// ADR 0029's latch: a full-page style change that lands during a
/// `Wait` (the sheet loading) reaches the resolution frame's
/// `pending_full_style` — its own flags are consumed by then, and
/// without the latch the latched restyle would run scoped and reuse
/// the (now-stale) specs. The swap's resolution as `Unstyled` (the
/// failed sheet) is the failing shape.
#[test]
fn a_full_page_change_latched_in_a_wait_survives_to_the_resolution() {
    // The swap frame: the sheet loads, the change waits.
    let mut state = built();
    let waited = state.decide(Frame {
        own: None,
        default: Some(Phase::Loading),
        document_ready: true,
        default_changed: true,
        ..Frame::default()
    });
    assert_eq!(waited, Decision::Wait);
    assert!(state.pending_full_style(), "the swap latched full-style");
    // The resolution frame: the sheet failed; every flag is false.
    let resolved = state.decide(Frame {
        own: None,
        default: Some(Phase::Failed),
        document_ready: true,
        ..Frame::default()
    });
    assert_eq!(
        resolved,
        Decision::Restyle(Source::Unstyled),
        "the latched restyle ran unstyled"
    );
    assert!(state.pending_full_style(), "the latch read by the consumer");
    // The applied update clears it.
    state.style_pending_applied();
    assert!(!state.pending_full_style(), "cleared on apply");
    // And a later frame without signals skips (no stuck latch).
    assert_eq!(
        state.decide(Frame {
            own: None,
            default: Some(Phase::Failed),
            document_ready: true,
            ..Frame::default()
        }),
        Decision::Skip
    );
}

/// A state that has built once (so restyles are possible).
fn built() -> RebuildState {
    let mut state = RebuildState::default();
    let first = state.decide(Frame {
        document_ready: true,
        content_changed: true,
        ..Frame::default()
    });
    assert_eq!(first, Decision::Build(Source::Unstyled));
    state
}

/// Every combination of load states, with a structure change: builds
/// from the right source, or waits exactly when a needed sheet loads.
#[test]
fn source_follows_fallback_for_every_phase_combination() {
    for own in PHASES {
        for default in PHASES {
            let decision = built().decide(Frame {
                own,
                default,
                document_ready: true,
                content_changed: true,
                ..Frame::default()
            });
            let expected = match expected_source(own, default) {
                Some(source) => Decision::Build(source),
                None => Decision::Wait,
            };
            assert_eq!(decision, expected, "own {own:?}, default {default:?}");
        }
    }
}

/// No change, nothing pending: never updates, whatever the load states.
#[test]
fn nothing_changed_never_updates() {
    for own in PHASES {
        for default in PHASES {
            let decision = built().decide(Frame {
                own,
                default,
                document_ready: true,
                ..Frame::default()
            });
            assert!(
                matches!(decision, Decision::Skip | Decision::Wait),
                "own {own:?}, default {default:?}: {decision:?}"
            );
        }
    }
}

/// A context `--` value change restyles; a `Wait` (a needed sheet
/// loading) keeps the signal so the change outlives the wait.
#[test]
fn context_var_changes_restyle_and_survive_a_wait() {
    let mut state = built();
    let decision = state.decide(Frame {
        document_ready: true,
        vars_changed: true,
        ..Frame::default()
    });
    assert_eq!(decision, Decision::Restyle(Source::Unstyled));

    // While a needed sheet loads: wait, and the change is still pending.
    let mut state = built();
    let decision = state.decide(Frame {
        own: Some(Phase::Loading),
        document_ready: true,
        vars_changed: true,
        ..Frame::default()
    });
    assert_eq!(decision, Decision::Wait);
    let decision = state.decide(Frame {
        own: Some(Phase::Ready),
        document_ready: true,
        vars_changed: true,
        ..Frame::default()
    });
    // The wait kept the (style-kind) change: it applies as a restyle,
    // from the sheet that just became ready.
    assert_eq!(decision, Decision::Restyle(Source::Own));
}

/// A style change seen during a `Wait` marks the build that finally
/// resolves it, even when that frame's own signals are content-only:
/// the reuse gate must not serve cached specs styled by the previous
/// sheet. The consumer clears the bit when the update runs.
#[test]
fn style_change_during_a_wait_marks_the_resolving_build() {
    let mut state = built();
    let wait = state.decide(Frame {
        own: Some(Phase::Loading),
        document_ready: true,
        own_changed: true,
        content_changed: true,
        ..Frame::default()
    });
    assert_eq!(wait, Decision::Wait);
    assert!(state.style_pending());

    // The sheet resolved; this frame only the content changed.
    let decision = state.decide(Frame {
        own: Some(Phase::Ready),
        document_ready: true,
        content_changed: true,
        ..Frame::default()
    });
    assert!(matches!(decision, Decision::Build(_)));
    assert!(state.style_pending());
    state.style_pending_applied();
    assert!(!state.style_pending());

    // Consumed: the next content-only build may reuse again.
    let decision = state.decide(Frame {
        document_ready: true,
        content_changed: true,
        ..Frame::default()
    });
    assert!(matches!(decision, Decision::Build(_)));
    assert!(!state.style_pending());
}

/// Style signals restyle a built UI; structure signals rebuild it; both
/// at once rebuild.
#[test]
fn style_changes_restyle_and_structure_changes_rebuild() {
    let ready = Frame {
        default: Some(Phase::Ready),
        document_ready: true,
        ..Frame::default()
    };
    let cases = [
        (
            Frame {
                default_changed: true,
                ..ready
            },
            Decision::Restyle(Source::Default),
        ),
        (
            Frame {
                fonts_changed: true,
                ..ready
            },
            Decision::Restyle(Source::Default),
        ),
        (
            Frame {
                own_changed: true,
                ..ready
            },
            Decision::Restyle(Source::Default),
        ),
        (
            Frame {
                content_changed: true,
                ..ready
            },
            Decision::Build(Source::Default),
        ),
        (
            Frame {
                content_changed: true,
                fonts_changed: true,
                ..ready
            },
            Decision::Build(Source::Default),
        ),
    ];
    for (frame, expected) in cases {
        assert_eq!(built().decide(frame), expected, "{frame:?}");
    }
}

/// The first update of an entity is a build, even if only style changed
/// (there's nothing to restyle).
#[test]
fn first_update_builds() {
    let frame = Frame {
        default: Some(Phase::Ready),
        document_ready: true,
        default_changed: true,
        ..Frame::default()
    };
    assert_eq!(
        RebuildState::default().decide(frame),
        Decision::Build(Source::Default)
    );
}

/// A default-stylesheet change under a ready override changes nothing
/// (the override wins); under a failed or missing override it restyles.
#[test]
fn default_changes_count_only_while_the_default_applies() {
    let frame = |own| Frame {
        own,
        default: Some(Phase::Ready),
        document_ready: true,
        default_changed: true,
        ..Frame::default()
    };
    assert_eq!(built().decide(frame(Some(Phase::Ready))), Decision::Skip);
    for own in [None, Some(Phase::Failed)] {
        assert_eq!(
            built().decide(frame(own)),
            Decision::Restyle(Source::Default),
            "own {own:?}"
        );
    }
}

/// bug_0001/0010 shape: a change while the sheet loads, then the sheet
/// fails with no further signal — the failure itself must update
/// (unstyled), exactly once. A restyle waiting together with a rebuild
/// becomes the rebuild.
#[test]
fn deferred_changes_update_once_when_the_sheet_resolves() {
    let mut state = built();
    let loading = Frame {
        default: Some(Phase::Loading),
        document_ready: true,
        ..Frame::default()
    };
    assert_eq!(
        state.decide(Frame {
            default_changed: true,
            ..loading
        }),
        Decision::Wait
    );
    assert_eq!(
        state.decide(Frame {
            content_changed: true,
            ..loading
        }),
        Decision::Wait
    );
    assert_eq!(state.decide(loading), Decision::Wait);
    let failed = Frame {
        default: Some(Phase::Failed),
        document_ready: true,
        ..Frame::default()
    };
    assert_eq!(state.decide(failed), Decision::Build(Source::Unstyled));
    assert_eq!(state.decide(failed), Decision::Skip);
}

/// Nothing happens before the document has rendered; changes seen
/// meanwhile update once it has.
#[test]
fn waits_for_the_document() {
    let mut state = RebuildState::default();
    let pending = Frame {
        content_changed: true,
        ..Frame::default()
    };
    assert_eq!(state.decide(pending), Decision::Wait);
    assert_eq!(state.decide(Frame::default()), Decision::Wait);
    let ready = Frame {
        document_ready: true,
        ..Frame::default()
    };
    assert_eq!(state.decide(ready), Decision::Build(Source::Unstyled));
}

fn phase() -> impl Strategy<Value = Option<Phase>> {
    prop_oneof![
        Just(None),
        Just(Some(Phase::Ready)),
        Just(Some(Phase::Loading)),
        Just(Some(Phase::Failed)),
    ]
}

fn frame() -> impl Strategy<Value = Frame> {
    (
        phase(),
        phase(),
        prop::bool::weighted(0.8),
        prop::array::uniform6(any::<bool>()),
    )
        .prop_map(
            |(
                own,
                default,
                document_ready,
                [
                    own_changed,
                    default_changed,
                    fonts_changed,
                    state_changed,
                    images_changed,
                    content_changed,
                ],
            )| {
                Frame {
                    own,
                    default,
                    document_ready,
                    own_changed,
                    default_changed,
                    fonts_changed,
                    state_changed,
                    // The vars signal is a restyle like the others;
                    // modeling it separately would need the hash
                    // bookkeeping, which build.rs owns.
                    vars_changed: images_changed,
                    images_changed,
                    content_changed,
                }
            },
        )
}

proptest! {
    /// Over any frame sequence: updates use the fallback's source, never
    /// happen while a needed sheet loads or the document renders, and
    /// happen exactly on the first possible frame at or after each
    /// relevant change — no change is lost, none is invented. The kind is
    /// a rebuild if any waiting change was structural or nothing was
    /// built yet, else a restyle.
    #[test]
    fn no_change_is_lost_and_none_is_invented(frames in prop::collection::vec(frame(), 1..40)) {
        let mut state = RebuildState::default();
        let (mut waiting_structure, mut waiting_style, mut built) = (false, false, false);
        for (index, frame) in frames.iter().enumerate() {
            waiting_structure |= frame.content_changed;
            waiting_style |= frame.own_changed
                || frame.fonts_changed
                || frame.state_changed
                || frame.images_changed
                || (frame.own != Some(Phase::Ready) && frame.default_changed);
            let decision = state.decide(*frame);
            match expected_source(frame.own, frame.default) {
                Some(source) if frame.document_ready => {
                    let expected = if waiting_structure || (waiting_style && !built) {
                        built = true;
                        Decision::Build(source)
                    } else if waiting_style {
                        Decision::Restyle(source)
                    } else {
                        Decision::Skip
                    };
                    prop_assert_eq!(decision, expected, "frame {}", index);
                    waiting_structure = false;
                    waiting_style = false;
                }
                _ => prop_assert_eq!(decision, Decision::Wait, "frame {}", index),
            }
        }
    }
}
