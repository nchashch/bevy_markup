//! In-flight CSS color transitions (`transition: color / background-color / border-color`).

use bevy::prelude::*;

use crate::cascade::{TransitionDecl, TransitionProp};
use crate::css::property::{Easing as EasingFunction, StepPosition};

use super::diff::put;

/// An in-flight CSS transition: one entry per transitioned property whose
/// value changed on the last update, animating from the previous visual to
/// the new value. Created by `update_spec`'s color writes; driven by
/// [`advance_transitions`]. Empty = idle.
#[derive(Component, Clone, Default, Debug)]
pub(crate) struct Transitions(pub Vec<ActiveTransition>);

/// One property's animation: `[from, to]` colors per border side (the
/// single-color entries repeat them).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ActiveTransition {
    pub property: TransitionProp,
    pub from: [Color; 4],
    pub to: [Color; 4],
    /// `Time`'s virtual seconds when the change was styled.
    pub start: f32,
    /// Seconds; zero plays instantly.
    pub duration: f32,
    /// Seconds before the animation starts.
    pub delay: f32,
    pub easing: EasingFunction,
}

/// The element's current color for `property` (the animation's start: the
/// visual value, mid-animation included). `None` = not set (a spawn, or
/// another system owns it) — no transition.
fn read_color(entity: &EntityWorldMut, property: TransitionProp) -> Option<[Color; 4]> {
    match property {
        TransitionProp::TextColor => entity.get::<TextColor>().map(|color| [color.0; 4]),
        TransitionProp::BackgroundColor => {
            entity.get::<BackgroundColor>().map(|color| [color.0; 4])
        }
        TransitionProp::BorderColor => entity
            .get::<BorderColor>()
            .map(|color| [color.top, color.right, color.bottom, color.left]),
    }
}

/// Writes the color(s) for `property` (a no-op when unchanged, like `put`).
fn write_color(entity: &mut EntityWorldMut, property: TransitionProp, colors: [Color; 4]) {
    match property {
        TransitionProp::TextColor => put(entity, Some(TextColor(colors[0]))),
        TransitionProp::BackgroundColor => put(entity, Some(BackgroundColor(colors[0]))),
        TransitionProp::BorderColor => put(
            entity,
            Some(BorderColor {
                top: colors[0],
                right: colors[1],
                bottom: colors[2],
                left: colors[3],
            }),
        ),
    }
}

/// Writes `property`'s value, as a transition when the element declares one
/// and the value changes. `true` when this handled the write (the caller
/// skips its own). `now` is `Time`'s virtual seconds at the update.
pub(super) fn transition_color(
    entity: &mut EntityWorldMut,
    transitions: &[TransitionDecl],
    property: TransitionProp,
    to: [Color; 4],
    now: f32,
) -> bool {
    let Some(decl) = transitions
        .iter()
        .rev()
        .find(|decl| decl.property == property)
    else {
        return false;
    };
    let Some(from) = read_color(entity, property) else {
        return false;
    };
    // One entry per property: a change during an animation replaces it,
    // starting from the current visual.
    let mut active = entity.get::<Transitions>().cloned().unwrap_or_default();
    active.0.retain(|entry| entry.property != property);
    if from == to {
        // The target is the current value: the entry ends now.
        if active.0.is_empty() {
            entity.remove::<Transitions>();
        } else {
            entity.insert(active);
        }
        write_color(entity, property, to);
        return true;
    }
    active.0.push(ActiveTransition {
        property,
        from,
        to,
        start: now,
        duration: decl.duration,
        delay: decl.delay,
        easing: decl.easing.clone(),
    });
    entity.insert(active);
    // The start value shows until the advance system's first write (later
    // in this frame, before render — the target is never drawn early).
    write_color(entity, property, from);
    true
}

/// Advances every in-flight transition (PostUpdate, after [`Build`], before
/// `UiSystems::Prepare`): interpolates from the recorded start value to the
/// target over the entry's duration and easing, and drops finished entries
/// (whose final write is the target — an idle component holds the value the
/// style system would have written).
///
/// [`Build`]: crate::HtmlUiSystems::Build
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn advance_transitions(
    time: Res<Time>,
    mut animated: Query<(
        &mut Transitions,
        Option<&mut TextColor>,
        Option<&mut BackgroundColor>,
        Option<&mut BorderColor>,
    )>,
) {
    let now = time.elapsed_secs();
    for (mut transitions, mut text, mut background, mut border) in &mut animated {
        let entries = std::mem::take(&mut transitions.0);
        let mut pending = Vec::new();
        for entry in entries {
            let progress = (now - entry.start - entry.delay) / entry.duration.max(f32::EPSILON);
            let done = progress >= 1.0;
            let value = if progress <= 0.0 {
                entry.from
            } else if done {
                entry.to
            } else {
                let t = eased(progress, &entry.easing);
                std::array::from_fn(|side| mix(entry.from[side], entry.to[side], t))
            };
            match entry.property {
                TransitionProp::TextColor => {
                    if let Some(color) = text.as_mut()
                        && color.0 != value[0]
                    {
                        color.0 = value[0];
                    }
                }
                TransitionProp::BackgroundColor => {
                    if let Some(color) = background.as_mut()
                        && color.0 != value[0]
                    {
                        color.0 = value[0];
                    }
                }
                TransitionProp::BorderColor => {
                    if let Some(color) = border.as_mut() {
                        let next = BorderColor {
                            top: value[0],
                            right: value[1],
                            bottom: value[2],
                            left: value[3],
                        };
                        if *color.bypass_change_detection() != next {
                            **color = next;
                        }
                    }
                }
            }
            if !done {
                pending.push(entry);
            }
        }
        transitions.0 = pending;
    }
}

/// The easing curve at input progress `t` (0..1): linear, the named
/// cubic-Bézier curves, a custom one, or the step functions.
pub(super) fn eased(t: f32, easing: &EasingFunction) -> f32 {
    match easing {
        EasingFunction::Linear => t,
        EasingFunction::Ease => cubic_bezier(0.25, 0.1, 0.25, 1.0, t),
        EasingFunction::EaseIn => cubic_bezier(0.42, 0.0, 1.0, 1.0, t),
        EasingFunction::EaseOut => cubic_bezier(0.0, 0.0, 0.58, 1.0, t),
        EasingFunction::EaseInOut => cubic_bezier(0.42, 0.0, 0.58, 1.0, t),
        EasingFunction::CubicBezier { x1, y1, x2, y2, .. } => cubic_bezier(*x1, *y1, *x2, *y2, t),
        EasingFunction::Steps { count, position } => {
            let count = (*count).max(1) as f32;
            let value = match position {
                StepPosition::Start => f32::ceil(t * count) / count,
                StepPosition::End => f32::floor(t * count) / count,
                StepPosition::JumpBoth => (f32::floor(t * count) + 1.0) / (count + 1.0),
                StepPosition::JumpNone if count > 1.0 => {
                    f32::floor(t * count).clamp(0.0, count - 1.0) / (count - 1.0)
                }
                StepPosition::JumpNone => f32::floor(t * count) / count,
            };
            value.clamp(0.0, 1.0)
        }
    }
}

/// The cubic Bézier easing's y at input progress `t`: solves `x(s) = t` for
/// the parameter `s` (x is strictly monotone over CSS's allowed control
/// points) and evaluates `y(s)`. Bisection is plenty for a frame's
/// granularity; the endpoints are exact.
fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let at = |c1: f32, c2: f32, s: f32| {
        let u = 1.0 - s;
        3.0 * u * u * s * c1 + 3.0 * u * s * s * c2 + s * s * s
    };
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if at(x1, x2, mid) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    at(y1, y2, (lo + hi) / 2.0)
}

/// sRGB per-channel lerp (CSS interpolates sRGB colors in sRGB, not
/// linear, and this crate has no premultiplied-alpha transitions).
fn mix(from: Color, to: Color, t: f32) -> Color {
    let (from, to) = (from.to_srgba(), to.to_srgba());
    Color::srgba(
        from.red + (to.red - from.red) * t,
        from.green + (to.green - from.green) * t,
        from.blue + (to.blue - from.blue) * t,
        from.alpha + (to.alpha - from.alpha) * t,
    )
}
