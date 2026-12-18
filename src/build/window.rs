//! Viewport windowing (ADR 0031, ADR 0033): height model, cursor tracking, culling, and spacers.

use std::cell::{Cell, RefCell};

use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;

use crate::html::{HtmlUi, HtmlWindowed};

use super::collect::{CONTAINERS, Ctx, Item, MAX_DOM_DEPTH};
use super::spec::NodeSpec;

/// ADR 0031: the height model of a windowed `HtmlUi` — per DOM handle of
/// the *current* document, the subtree's resolved vertical margin and
/// outer height as last measured (materialized subtrees update it; culled
/// ones keep theirs — corrections are sticky), plus the flags the cull
/// decisions read. Rebuilt into the fresh document's handle space by the
/// build's pairing remap; cleared when the widths diverge or a document
/// changes without a pairing.
#[doc(hidden)]
#[derive(Component, Default)]
pub struct WindowModel {
    /// `(margin_top, outer_height, reach)` per DOM handle; `reach` = how
    /// far below the margin-box top the subtree extends a scroll range,
    /// `None` if it doesn't (see `Item::Spacer`).
    pub(super) heights: HashMap<tl::NodeHandle, (f32, f32, Option<f32>)>,
    /// The subtree holds a positioned (fixed/absolute) element: never
    /// culled (it would vanish with the subtree).
    pub(super) positioned: HashSet<tl::NodeHandle>,
    /// The root's content width the heights were measured at: a
    /// divergence clears the model (wrapping changes heights).
    pub(super) width: f32,
    /// The scroll offset the last build windowed at (`None`: it windowed
    /// nothing — no layout yet).
    pub(super) anchor: Option<f32>,
    /// How far the offset may move down (`.0`) and up (`.1`) from the
    /// anchor before some element crosses a band edge: inside it the band
    /// is the same, so a scroll there rebuilds nothing (review_0006 J05).
    pub(super) slack: (f32, f32),
    /// The visible height the last build windowed for.
    pub(super) viewport: f32,
    /// The model was cleared (or a remap dropped heights): the next
    /// measurement visits every built entity of the UI, not just the added
    /// or re-laid-out ones (bug_0163, bug_0166).
    pub(super) remeasure: bool,
    /// The measurement learned a new or different height since the last
    /// build: the band may cull differently, so the UI rebuilds once. The
    /// first build materializes everything (no heights yet); without this
    /// nothing culled until the user scrolled (review_0006 J08).
    pub(super) changed: bool,
}

impl WindowModel {
    /// The model's health for the testbench's probe: `(width, entries,
    /// total height)`. Not covered by semver.
    #[doc(hidden)]
    pub fn probe(&self) -> (f32, usize, f32) {
        (
            self.width,
            self.heights.len(),
            self.heights.values().map(|(_, outer, _)| outer).sum(),
        )
    }

    pub(super) fn remap(&mut self, pairing: &HashMap<tl::NodeHandle, tl::NodeHandle>) {
        let before = self.heights.len();
        self.heights = std::mem::take(&mut self.heights)
            .into_iter()
            .filter_map(|(handle, entry)| pairing.get(&handle).map(|&fresh| (fresh, entry)))
            .collect();
        // A dropped height (the pairing doesn't reach a changed
        // container's children) belongs to a kept entity whose key may be
        // unchanged — its handle didn't shift — and whose size didn't
        // change: no `Changed` filter revisits it, and the frame it sits
        // in never culls again (bug_0166). Re-measure every keyed entity.
        if self.heights.len() < before {
            self.remeasure = true;
        }
        self.positioned = std::mem::take(&mut self.positioned)
            .into_iter()
            .filter_map(|handle| pairing.get(&handle).copied())
            .collect();
    }

    pub(super) fn clear(&mut self) {
        self.heights.clear();
        self.positioned.clear();
        self.width = 0.0;
        self.changed = false;
        self.remeasure = true;
    }
}

/// The DOM handle a materialized entity's heights are keyed by (ADR
/// 0031): the element's own, or a raw text node's for its anonymous
/// block — carried separately from `DomNode`, which stays element-only.
#[doc(hidden)]
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct WindowKey(pub tl::NodeHandle);

/// The entity is a windowing spacer standing in for a culled subtree;
/// the height is the model's (ADR 0031). Read by the dump.
#[doc(hidden)]
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct WindowSpacer(pub f32);

/// ADR 0031: one container's vertical cursor while collecting.
///
/// Not `Clone`: its cells are the walk's shared state — a write to a copy
/// is lost (an unknown height didn't invalidate a nested frame,
/// bug_0165).
pub(super) struct CursorFrame {
    /// The next child's margin-box top, in the root's content
    /// coordinates.
    pub(super) y: Cell<f32>,
    /// The container's resolved row gap, in px.
    pub(super) gap: f32,
    /// The cursor tracks real positions (an unknown height, a wrap, a
    /// non-column main axis or a non-px margin invalidates it from
    /// there on; invalidated cursors cull nothing).
    pub(super) valid: Cell<bool>,
}

/// ADR 0031: the walk's windowing state: the model's heights against the
/// band the root's scroll exposes.
pub(super) struct WindowCtx<'a> {
    pub(super) model: &'a WindowModel,
    /// The materialized band in content coordinates.
    pub(super) band: (f32, f32),
    /// One frame per culleable container, in collection order; tasks
    /// reference their container's frame by index.
    pub(super) frames: RefCell<Vec<CursorFrame>>,
    /// Nested containers without their own `row-gap` space their children
    /// like the root does (the crate's default gap), in px.
    pub(super) default_gap: f32,
    /// The offset slack the cull decisions allow (down, up): see
    /// [`WindowModel::slack`].
    pub(super) slack: &'a (Cell<f32>, Cell<f32>),
    /// A cull was refused for a stale height (`Ctx::cull`): rebuild once.
    pub(super) stale: &'a Cell<bool>,
}

impl WindowCtx<'_> {
    /// The subtree `key` stands outside the band when its margin box at
    /// `y` doesn't intersect it: culled, replaced by its measured height.
    /// Culled: the spacer item standing in for the subtree (its measured
    /// outer height, and its column's gap for coalescing).
    pub(super) fn culled(&self, frame: usize, y: f32, key: tl::NodeHandle) -> Option<Item> {
        let (valid, gap) = self
            .frames
            .borrow()
            .get(frame)
            .map(|frame| (frame.valid.get(), frame.gap))?;
        if !valid {
            return None;
        }
        let &(_, outer, reach) = self.model.heights.get(&key)?;
        if self.model.positioned.contains(&key) {
            return None;
        }
        let (top, bottom) = (y, y + outer);
        let culled = bottom <= self.band.0 || top >= self.band.1;
        // How far the band may move (strictly more than the slack flips
        // a decision) before this one flips: moving down by `d` shifts
        // both edges by `d`. A culled element materializes only past its
        // distance; a materialized one culls *at* it, hence the epsilon.
        const EDGE: f32 = 1e-3;
        if bottom <= self.band.0 {
            self.narrow(f32::INFINITY, self.band.0 - bottom);
        } else if top >= self.band.1 {
            self.narrow(top - self.band.1, f32::INFINITY);
        } else {
            self.narrow(bottom - self.band.0 - EDGE, self.band.1 - top - EDGE);
        }
        culled.then_some(Item::Spacer {
            height: outer,
            reach,
            gap,
        })
    }

    fn narrow(&self, down: f32, up: f32) {
        self.slack.0.set(self.slack.0.get().min(down.max(0.0)));
        self.slack.1.set(self.slack.1.get().min(up.max(0.0)));
    }

    /// A subtree reused whole (it lies inside the band): its descendants
    /// weren't visited, so the slack keeps the band clear of its top and
    /// bottom — conservative (a child culls no earlier than its parent's
    /// top leaves the band). Without it the worst case is bounded
    /// over-building (rows past the band stay built until the next
    /// rebuild), never a missing visible row. It binds only when nothing
    /// sits between the band's edge and the subtree in its column (a
    /// neighbour there is tighter by one gap) — e.g. the first child of a
    /// container whose padding holds the edge
    /// (`a_reused_section_culls_its_rows_once_they_leave_the_band`).
    pub(super) fn note_reused(&self, frame: usize, y: f32, key: tl::NodeHandle) {
        let valid = self
            .frames
            .borrow()
            .get(frame)
            .is_some_and(|frame| frame.valid.get());
        if let (true, Some(&(_, outer, _))) = (valid, self.model.heights.get(&key)) {
            self.narrow(y - self.band.0 - 1e-3, self.band.1 - (y + outer) - 1e-3);
        }
    }

    /// Whether the subtree `key` lies wholly inside the band (so nothing
    /// in it culls): `true` where the cursor can't track it (an invalid
    /// frame culls nothing below it either).
    pub(super) fn inside(&self, frame: usize, y: f32, key: tl::NodeHandle) -> bool {
        if !self
            .frames
            .borrow()
            .get(frame)
            .is_some_and(|frame| frame.valid.get())
        {
            return true;
        }
        match self.model.heights.get(&key) {
            Some(&(_, outer, _)) => y >= self.band.0 && y + outer <= self.band.1,
            None => true,
        }
    }

    /// ADR 0033: the outer height an unmeasured child is assumed to have —
    /// the mean of its measured siblings' (`None` when none is measured: the
    /// first build, or a cleared model). A new element's height exists only
    /// after its first layout; invalidating the cursor at it built every
    /// row after an insertion (bug_0168). The estimate places the rows
    /// after it for that one frame; the measurement corrects it.
    pub(super) fn estimate(&self, children: &[tl::NodeHandle]) -> Option<f32> {
        let (sum, count) = children
            .iter()
            .filter(|child| !self.model.positioned.contains(*child))
            .filter_map(|child| self.model.heights.get(child))
            .fold((0.0, 0usize), |(sum, count), &(_, outer, _)| {
                (sum + outer, count + 1)
            });
        (count > 0).then(|| sum / count as f32)
    }

    /// The cursor step an unmeasured child is estimated at, if it may be:
    /// never for one the measurement marked untrackable (out of flow or an
    /// `auto` margin — it takes no space, or none the cursor knows).
    pub(super) fn estimate_for(
        &self,
        child: tl::NodeHandle,
        estimate: Option<f32>,
        gap: f32,
    ) -> Option<f32> {
        if self.model.positioned.contains(&child) {
            return None;
        }
        estimate.map(|outer| outer + gap)
    }

    /// A new cursor frame for a container's children, when the container
    /// is one the vertical cursor can track.
    pub(super) fn frame_for(
        &self,
        parent_frame: usize,
        top: f32,
        gap: f32,
        opaque: bool,
    ) -> Option<usize> {
        let mut frames = self.frames.borrow_mut();
        let parent = frames.get(parent_frame)?;
        let valid = parent.valid.get() && !opaque;
        frames.push(CursorFrame {
            y: Cell::new(top),
            gap,
            valid: Cell::new(valid),
        });
        Some(frames.len() - 1)
    }
}

/// ADR 0031: after layout, record the materialized entities' outer
/// heights into the windowing model. Newly materialized entities (their
/// [`WindowKey`] was just added) and entities whose layout changed are
/// measured; a culled one has no entity and keeps its last measured
/// height. An unresolvable vertical margin or an out-of-flow
/// (fixed/absolute) entity marks every ancestor key's subtree
/// never-culled.
///
/// Heights are layout-frame-stale by one frame, like the calc resolver's
/// model; a new materialization measures on the frame it lands.
pub(crate) fn measure_window_heights(
    mut commands: Commands,
    mut models: Query<
        (
            Entity,
            &ComputedNode,
            Option<&'static mut WindowModel>,
            Has<HtmlWindowed>,
        ),
        With<HtmlUi>,
    >,
    // A row whose layout changed re-measures: the first build measures
    // before fonts load (the fallback metrics), and a kept entity is
    // never `Added` again — without this the model keeps the stale
    // heights and the band drifts off the viewport as the user scrolls.
    // `Changed<ComputedNode>` is O(the laid-out changes) per frame.
    added: Query<
        (Entity, &WindowKey, &Node, &ComputedNode, &ChildOf),
        // A kept entity re-keyed by a content change (its node's handle
        // moved) measures under its new key. Defense in depth: every
        // handle shift found so far also changes the entity's
        // `ComputedNode::stack_index` (review_0006's follow-up).
        Or<(Added<WindowKey>, Changed<WindowKey>, Changed<ComputedNode>)>,
    >,
    // Every keyed entity: a cleared model re-measures all of its UI's
    // built entities (a kept entity whose layout didn't change is neither
    // added nor changed — after a clear it was never measured again, and
    // the UI stopped culling for good; bug_0163).
    all_keyed: Query<(Entity, &WindowKey, &Node, &ComputedNode, &ChildOf)>,
    nodes: Query<(&Node, &ComputedNode, &ChildOf, Option<&WindowKey>)>,
    layouts: Query<&ComputedNode>,
) {
    // A new content width rewraps everything: the heights measured at the
    // old width are stale, built or culled. This pass anchors the new
    // width, so the build's own width check never fired once a
    // measurement ran after the resize (bug_0173): clear here, measure
    // every built entity now, and rebuild.
    for (_, computed, model, _) in &mut models {
        if let Some(mut model) = model
            && model.width > 0.0
            && (logical_content_width(computed) - model.width).abs() > 0.5
        {
            model.clear();
            model.changed = true;
        }
    }
    let remeasure = models
        .iter()
        .any(|(_, _, model, _)| model.is_some_and(|model| model.remeasure));
    // `(px, resolvable)`; an unresolvable vertical margin makes the
    // parent's children untrackable.
    let margin = |value: Val, basis: f32| -> (f32, bool) {
        match value {
            Val::Px(px) => (px, true),
            Val::Percent(percent) => (percent / 100.0 * basis, true),
            _ => (0.0, false),
        }
    };
    let candidates: Vec<(Entity, &WindowKey, &Node, &ComputedNode, &ChildOf)> = if remeasure {
        all_keyed.iter().collect()
    } else {
        added.iter().collect()
    };
    for (entity, key, node, computed, parent) in candidates {
        let parent = parent.0;
        // The entity's own UI: the nearest `HtmlUi` ancestor. Every level
        // measures into the root's model — looking the model up on the
        // parent found it only for the root's direct children, so nothing
        // inside a container was ever measured or culled (review_0006
        // J02), and the lookup's fallback put a stray `WindowModel` on
        // every row container.
        let mut root = parent;
        while !models.contains(root) {
            match nodes.get(root) {
                Ok((_, _, child_of, _)) => root = child_of.0,
                Err(_) => break,
            }
        }
        let Ok((_, _, model, windowed)) = models.get_mut(root) else {
            continue;
        };
        if !windowed {
            continue;
        }
        let Some(mut model) = model else {
            // The build inserts it on the UI's first windowed frame;
            // measure next time.
            commands.entity(root).insert(WindowModel::default());
            continue;
        };
        // `layouts`, not `nodes`: the parent of a top-level element is the
        // `HtmlUi` root, which has no `ChildOf` — through `nodes` the
        // lookup failed and every top-level `%` margin measured as 0
        // (bug_0174: each spacer standing in for one was short by it).
        let parent_width = layouts
            .get(parent)
            .map(logical_content_width)
            .unwrap_or(0.0);
        let positioned = node.position_type != PositionType::Relative;
        let (margin_top, top_ok) = margin(node.margin.top, parent_width);
        let (margin_bottom, bottom_ok) = margin(node.margin.bottom, parent_width);
        if positioned || !(top_ok && bottom_ok) {
            // Every ancestor key's subtree must refuse to cull: it can't
            // be replaced by a spacer without losing this entity.
            if let Ok((_, _, _, Some(WindowKey(own)))) = nodes.get(entity) {
                model.positioned.insert(*own);
            }
            let mut current = Some(parent);
            while let Some(entity) = current {
                if let Ok((_, _, child_of, Some(WindowKey(ancestor_key)))) = nodes.get(entity) {
                    model.positioned.insert(*ancestor_key);
                    current = Some(child_of.0);
                } else {
                    current = None;
                }
            }
            continue;
        }
        // The margins resolve in the same logical units the scroll
        // uses; only the measured size is physical (scaling the margins
        // too shrank them on a HiDPI display — review_0006 J03).
        // The unrounded size: the layout rounds each node, and a spacer
        // summing rounded parts drifted a pixel per few rows below
        // fractional (`%`) margins (bug_0176).
        let size = computed.unrounded_size * computed.inverse_scale_factor;
        // What the subtree adds to a scroll range, as taffy's
        // `compute_scrollable_overflow_contribution` has it: the border
        // box, or the visible overflow beyond it; nothing if that's empty
        // (bug_0222).
        let propagates = node.overflow.y == OverflowAxis::Visible
            && !matches!(node.overflow.x, OverflowAxis::Scroll | OverflowAxis::Hidden);
        let extent = if propagates {
            size.y
                .max(computed.content_size.y * computed.inverse_scale_factor)
        } else {
            size.y
        };
        let entry = (
            margin_top,
            margin_top + size.y + margin_bottom,
            (size.x > 0.0 && extent > 0.0).then_some(margin_top + extent),
        );
        let previous = model.heights.insert(key.0, entry);
        // A new reach alone (text overflowing a fixed-height row) changes
        // the spacers' scroll range too.
        let moved = |a: f32, b: f32| (a - b).abs() > 0.5;
        if previous.is_none_or(|(_, outer, reach)| {
            moved(outer, entry.1)
                || match (reach, entry.2) {
                    (Some(a), Some(b)) => moved(a, b),
                    (a, b) => a.is_some() != b.is_some(),
                }
        }) {
            model.changed = true;
        }
    }
    // The width anchor (a divergence clears the model, above and at the
    // build).
    for (_, computed, mut model, _) in &mut models {
        if let Some(model) = model.as_deref_mut() {
            model.width = logical_content_width(computed);
            model.remeasure = false;
        }
    }
}

/// A node's content width in logical pixels (`ComputedNode` is physical;
/// the scroll offset and the CSS lengths the cursor adds are logical).
pub(super) fn logical_content_width(computed: &ComputedNode) -> f32 {
    computed.inverse_scale_factor
        * (computed.size.x
            - computed.border.min_inset.x
            - computed.border.max_inset.x
            - computed.padding.min_inset.x
            - computed.padding.max_inset.x)
}

/// The scroll offset the root shows, in logical pixels: `ScrollPosition`
/// clamped to the last layout's scroll range. Bevy clamps only for its
/// layout and keeps the app's value, so a list that shrinks under a
/// bottom-scrolled view (or any overshoot) leaves `ScrollPosition` past
/// the content — a band placed by it culled the whole visible region.
pub(super) fn visible_scroll(scroll: &ScrollPosition, computed: &ComputedNode) -> f32 {
    let scale = computed.inverse_scale_factor;
    // taffy's `Layout::scroll_height`, from the last layout's fields
    // (`content_size` is the scrollable overflow's bottom; the term is the
    // horizontal scrollbar's height, not the vertical one's width).
    let range = computed.content_size.y + computed.scrollbar_size.y.min(computed.size.y)
        - computed.size.y
        + computed.border.min_inset.y
        + computed.border.max_inset.y;
    scroll.y.clamp(0.0, range.max(0.0) * scale)
}

/// A scrolling root's visible region in logical pixels: the padding box's
/// height (what the viewport shows) and the top padding (the content box
/// starts that far below the visible top at scroll 0).
pub(super) fn visible_region(computed: &ComputedNode) -> (f32, f32) {
    let scale = computed.inverse_scale_factor;
    let height = computed.size.y - computed.border.min_inset.y - computed.border.max_inset.y;
    (height * scale, computed.padding.min_inset.y * scale)
}

/// Whether the node's children are laid out in a way the vertical cursor
/// can't track: anything but a column (or a block) packed from the start
/// without wrapping — a grid, a row, a reversed direction (`row-reverse`,
/// `column-reverse` stack from the far end), wrapping, non-start packing.
pub(super) fn children_are_opaque(node: &Node) -> bool {
    let stacked = match node.display {
        Display::Block => true,
        Display::Flex => node.flex_direction == FlexDirection::Column,
        _ => false,
    };
    !stacked
        || node.flex_wrap != FlexWrap::NoWrap
        || !matches!(
            node.justify_content,
            JustifyContent::Default | JustifyContent::FlexStart
        )
}

/// Whether a spec subtree holds a windowing spacer (it was built under a
/// band that culled part of it).
pub(super) fn spec_has_spacer(spec: &NodeSpec) -> bool {
    let mut stack: Vec<&NodeSpec> = vec![spec];
    while let Some(spec) = stack.pop() {
        if spec.spacer.is_some() {
            return true;
        }
        stack.extend(spec.children.iter().map(|child| child.spec().as_ref()));
    }
    false
}

/// ADR 0031: consecutive culled siblings coalesce into one spacer, so a
/// flat document of culled blocks costs taffy one node per run, not one
/// per block. The run's key = its first member's (the height = the
/// derived sum; the members' own sticky heights re-derive it).
pub(super) fn coalesce_spacers(items: Vec<Item>) -> Vec<Item> {
    let mut coalesced: Vec<Item> = Vec::with_capacity(items.len());
    for item in items {
        if let (
            Item::Spacer { height, reach, gap },
            Some(Item::Spacer {
                height: total,
                reach: run_reach,
                ..
            }),
        ) = (&item, coalesced.last_mut())
        {
            // The column spaced the two members by one gap; the merged
            // node must keep it (bug_0151). The run reaches as far as its
            // furthest member (bug_0222).
            let top = *total + *gap;
            if let Some(reach) = reach.map(|reach| top + reach) {
                *run_reach = Some(run_reach.map_or(reach, |run| run.max(reach)));
            }
            *total = top + *height;
            continue;
        }
        coalesced.push(item);
    }
    coalesced
}

/// ADR 0031: a node that produces no item, so no height and no space: text
/// that collapses away entirely (ASCII whitespace only, as the collapsing
/// is — an NBSP is content), a comment, or a skipped tag (`head`,
/// `script`, `style`). A comment or a `head` invalidated the cursor.
fn is_itemless(ctx: &Ctx, handle: tl::NodeHandle) -> bool {
    match handle.get(ctx.parser) {
        Some(tl::Node::Raw(text)) => text
            .as_utf8_str()
            .bytes()
            .all(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\x0c' | b'\r')),
        Some(tl::Node::Comment(_)) => true,
        Some(tl::Node::Tag(tag)) => {
            matches!(
                tag.name().as_utf8_str().to_ascii_lowercase().as_str(),
                "head" | "script" | "style"
            )
        }
        None => false,
    }
}

/// ADR 0031: a tag the walk passes through without a node of its own
/// (`html`, `body`, unknown tags): not a container, block, widget or
/// skipped tag.
fn is_walked_through(ctx: &Ctx, handle: tl::NodeHandle) -> bool {
    let Some(tl::Node::Tag(tag)) = handle.get(ctx.parser) else {
        return false;
    };
    let name = tag.name().as_utf8_str().to_ascii_lowercase();
    // An inline `<svg>` is an item (one image, ADR 0038 §4), not walked.
    !(cfg!(feature = "svg") && name == "svg")
        && !CONTAINERS.contains(&name.as_str())
        && !matches!(
            name.as_str(),
            "h1" | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "p"
                | "li"
                | "pre"
                | "button"
                | "input"
                | "textarea"
                | "img"
                | "head"
                | "script"
                | "style"
        )
}

/// ADR 0031: how far `handle` advances its column's cursor — its measured
/// outer height plus the column's `gap`; nothing for an itemless node; for
/// a walked-through element (no node of its own: its children are the
/// column's items) the sum over its children. `None`: a height the cursor
/// doesn't know (the frame stops culling from there).
pub(super) fn column_height(
    ctx: &Ctx,
    win: &WindowCtx,
    handle: tl::NodeHandle,
    gap: f32,
    depth: usize,
) -> Option<f32> {
    if let Some(&(_, outer, _)) = win.model.heights.get(&handle) {
        return Some(outer + gap);
    }
    if is_itemless(ctx, handle) {
        return Some(0.0);
    }
    if depth >= MAX_DOM_DEPTH || !is_walked_through(ctx, handle) {
        return None;
    }
    let Some(tl::Node::Tag(tag)) = handle.get(ctx.parser) else {
        return None;
    };
    // A translation replaces the children: the DOM's say nothing.
    if tag.attributes().get("data-l10n-id").flatten().is_some() {
        return None;
    }
    tag.children().top().iter().try_fold(0.0, |sum, child| {
        Some(sum + column_height(ctx, win, *child, gap, depth + 1)?)
    })
}

#[cfg(test)]
#[path = "../../testing/unit/build/window.rs"]
mod tests;
