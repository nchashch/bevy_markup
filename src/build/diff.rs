//! Entity tree reconciliation: spawning, keyed/positional diffing, and in-place spec updates.

use std::sync::Arc;

use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
#[cfg(feature = "text-input")]
use bevy::text::EditableText;
use bevy::text::{InlineBox, InlineBoxKind};
#[cfg(feature = "text-input")]
use bevy::ui_widgets::TextInput;

use crate::cascade::TransitionProp;
use crate::custom_elements::{ConnectedAs, ElementConnected};
use crate::html::{HtmlElement, HtmlUi};
use crate::signals::{self, ElementSignals, PseudoState};

use super::layout_passes::{AutoScroll, CalcSized, InlineImageSized};
#[cfg(feature = "text-input")]
use super::spec::InputValue;
use super::spec::{CssOwned, DomNode, NodeSpec, SpecNode, TextSpec};
use super::style::CssFrame;
use super::text::ImageSize;
use super::transitions::{ActiveTransition, Transitions, transition_color};
use super::window::{WindowKey, WindowSpacer};

/// The existing children's structure and identity, for [`update_children`].
pub(super) type Tree<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static Children>,
        Has<Text>,
        Has<TextSpan>,
        Option<&'static HtmlElement>,
        Option<&'static ConnectedAs>,
        Has<CssFrame>,
        // A child updates keep as they found it: an app-nested `HtmlUi`
        // root, or a `<canvas>`'s picture (bug_0215).
        (Has<HtmlUi>, Has<crate::canvas::CanvasPicture>),
    ),
>;

/// Whether `entity` is an app-nested `HtmlUi` root or a `<canvas>`'s picture
/// child — preserved untouched across updates.
pub(super) fn is_kept_child(tree: &Tree, entity: Entity) -> bool {
    tree.get(entity)
        .is_ok_and(|(.., (nested_ui, picture))| nested_ui || picture)
}

/// Spawns a block's inline children: one entity per run — a `TextSpan`
/// with its `TextBackgroundColor`/decoration components, or an inline
/// `<img>` (`InlineBox` + `InlineImage`; Bevy sizes the box from the image
/// when the attributes don't set one). Spans and images carry the block's
/// `pointer-events: none` (bevy_picking resolves text-section hits against
/// the span entity, so an ignored block must ignore its spans too — or the
/// ignored block stays clickable).
fn spawn_spans(spans: &mut ChildSpawnerCommands<'_>, text: &TextSpec, pickable: bool) {
    for span in &text.spans {
        let mut child = if let Some(image) = &span.image {
            let mut child = spans.spawn((
                InlineBox {
                    kind: InlineBoxKind::InFlow,
                    size: span.box_size.unwrap_or_default(),
                },
                InlineImage {
                    image: image.image.clone(),
                    width: image.width.and_then(ImageSize::px),
                    height: image.height.and_then(ImageSize::px),
                    ..default()
                },
            ));
            // A CSS-declared image is sized against its containing block
            // by the layout pass, not from its attributes.
            if image.width.is_some() || image.height.is_some() {
                child.insert(InlineImageSized {
                    width: image.width,
                    height: image.height,
                });
            }
            child
        } else {
            spans.spawn((
                TextSpan::new(span.text.clone()),
                span.font.clone(),
                TextColor(span.color),
            ))
        };
        // ADR 0027: bevy's measure reads the line height and letter
        // spacing from each *span* (`TextSpan` requires its own), so the
        // block's CSS values are copied onto every run.
        child.insert((text.line_height, text.letter_spacing));
        if let Some(link) = &span.link {
            child.insert((
                ElementSignals(link.bindings.clone()),
                link.element.clone(),
                DomNode(link.handle),
            ));
            signals::observe_pointer_signals(&mut child);
        }
        if let Some(background) = span.background {
            child.insert(TextBackgroundColor(background));
        }
        if span.underline {
            child.insert(Underline);
        }
        if span.line_through {
            child.insert(Strikethrough);
        }
        if let Some(color) = span.decoration_color {
            child.insert(UnderlineColor(color));
        }
        if let Some(color) = span.line_through.then_some(span.decoration_color).flatten() {
            child.insert(StrikethroughColor(color));
        }
        if !pickable {
            child.insert(Pickable::IGNORE);
        }
    }
}

/// Spawns `spec` under `parent`, collecting its custom elements (in
/// document order) for `custom_elements::connect`. Iterative: a BFS
/// spawn pass (children attach left-to-right, so `Children` order is
/// document order) plus a DFS pass for the custom elements, so the spec
/// tree's depth costs heap, not stack.
fn spawn_spec(
    commands: &mut Commands,
    parent: Entity,
    spec: &NodeSpec,
    root: Entity,
    connected: &mut Vec<ElementConnected>,
) -> Entity {
    struct Spawned<'a> {
        entity: Entity,
        spec: &'a NodeSpec,
        children: Vec<usize>,
    }
    let mut spawned: Vec<Spawned> = Vec::new();
    let mut queue: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
    let id = spawn_attached(commands, parent, spec);
    spawned.push(Spawned {
        entity: id,
        spec,
        children: Vec::new(),
    });
    queue.push_back(0);
    while let Some(index) = queue.pop_front() {
        let (entity, children) = (
            spawned[index].entity,
            spawned[index].spec.children.as_slice(),
        );
        spawned[index].children = children
            .iter()
            .map(|child| {
                let entity = spawn_attached(commands, entity, child.spec());
                spawned.push(Spawned {
                    entity,
                    spec: child.spec(),
                    children: Vec::new(),
                });
                spawned.len() - 1
            })
            .collect();
        queue.extend(spawned[index].children.iter().copied());
    }
    // The DFS pass: custom elements in document order (pre-order), which
    // is the order `custom_elements::connect` runs them in.
    let mut stack = vec![0usize];
    while let Some(index) = stack.pop() {
        let Spawned { entity, spec, .. } = &spawned[index];
        if let Some(custom) = &spec.custom {
            connected.push(ElementConnected {
                entity: *entity,
                root,
                name: custom.name.clone(),
                dataset: custom.dataset.clone(),
            });
        }
        for child in spawned[index].children.iter().rev() {
            stack.push(*child);
        }
    }
    id
}

/// Spawns one spec's node under `parent` (no children): the node, the
/// element components and, for a text block, its spans.
fn spawn_attached(commands: &mut Commands, parent: Entity, spec: &NodeSpec) -> Entity {
    let mut entity = commands.spawn((spec.node.clone(), ChildOf(parent)));
    let id = entity.id();
    // Non-text nodes get their `EmSize` from the cascade (text blocks and
    // text inputs have a `TextFont`, which Bevy derives it from).
    if spec.text.is_none() && !spec.is_text_input() {
        entity.insert(EmSize(spec.font_size));
    }
    #[cfg(feature = "text-input")]
    if let Some(input) = &spec.text_input {
        let mut text = EditableText::new(input.initial.clone());
        text.max_characters = input.max_characters;
        entity.insert((
            text,
            InputValue(input.initial.clone()),
            input.font.clone(),
            TextColor(input.color),
            TextInput,
        ));
        if let Some(name) = &input.name {
            entity.insert(signals::InputName(name.clone()));
        }
    }
    if spec.submit {
        entity.insert(signals::FormSubmitButton);
    }
    if !spec.calc.is_empty() {
        entity.insert(CalcSized {
            em: spec.font_size,
            exprs: spec.calc.clone(),
        });
    }
    if let Some(custom) = &spec.custom {
        entity.insert(ConnectedAs(custom.clone()));
    }
    if let Some(element) = &spec.element {
        entity.insert(element.clone());
    }
    if let Some(handle) = spec.handle {
        entity.insert(DomNode(handle));
    }
    if let Some(key) = spec.window_key {
        entity.insert(WindowKey(key));
    }
    if let Some(height) = spec.spacer {
        entity.insert(WindowSpacer(height));
    }
    if let Some(focusable) = spec.focus {
        entity.insert(focusable);
    }
    // A submit button has no bindings of its own, but its click submits
    // the enclosing form (`on_pointer` checks the marker).
    if !spec.signals.is_empty() || spec.submit {
        signals::observe_pointer_signals(&mut entity);
        entity.insert(ElementSignals(spec.signals.clone()));
    }
    if let Some(background) = spec.background {
        entity.insert(BackgroundColor(background));
    }
    if let Some(image) = &spec.image {
        entity.insert((image.clone(), CssFrame));
    }
    // CSS-owned components: inserted directly on spawn (no prior state to
    // diff or transition from).
    if let Some(color) = spec.border_color {
        entity.insert(color);
    }
    if let Some(z) = spec.z_index {
        entity.insert(z);
    }
    if let Some(outline) = spec.outline {
        entity.insert(outline);
    }
    if !spec.pickable {
        entity.insert(Pickable::IGNORE);
    }
    if spec.fixed {
        entity.insert(FixedNode);
    }
    if let Some(visibility) = spec.visibility {
        entity.insert(visibility);
    }
    let owned = spec.css_owned();
    if owned != CssOwned::default() {
        entity.insert(owned);
    }
    if spec.auto_scroll[0] || spec.auto_scroll[1] {
        entity.insert(AutoScroll(spec.auto_scroll));
    }
    if let Some(text) = &spec.text {
        entity.insert((
            Text::new(text.prefix.clone()),
            text.font.clone(),
            TextColor(text.color),
            text.line_height,
            text.letter_spacing,
            text.layout(),
        ));
        entity.with_children(|spans| {
            spawn_spans(spans, text, spec.pickable);
        });
    }
    id
}

/// Whether the existing child `entity` can become `spec` in place: the same
/// node kind (text block or not) and the same element (tag, `id`, and `is`
/// with its dataset). Spans and app-nested `HtmlUi` roots never match.
fn same_identity(spec: &NodeSpec, entity: Entity, tree: &Tree) -> bool {
    let Ok((_, has_text, has_span, element, connected, _, (nested_ui, picture))) = tree.get(entity)
    else {
        return false;
    };
    if nested_ui || picture || has_span || has_text != spec.text.is_some() {
        return false;
    }
    let same_element = match (element, &spec.element) {
        (None, None) => true,
        (Some(old), Some(new)) => old.tag == new.tag && old.id == new.id,
        _ => false,
    };
    same_element && connected.map(|connected| &connected.0) == spec.custom.as_ref()
}

/// Updates `parent`'s pipeline-owned children to `specs`. An element with
/// an `id` unique among its old and its new siblings is matched by it, the
/// rest by position among themselves (like keyed list diffing; a duplicated
/// `id` can't key anything). A match with the same
/// identity ([`same_identity`]) is updated in place ([`update_spec`]) —
/// keeping its entity, its interaction state and whatever the app attached;
/// the rest are despawned and spawned, then everything is put in document
/// order. Children the app nested (`HtmlUi` roots) are kept, after the
/// pipeline's own. Returns whether anything below `parent` was spawned.
///
/// Iterative: a level's matching is a flat loop (`update_spec` returns the
/// children to process instead of recursing); a level's finalization
/// (despawn the stale, put the kept ones in order) runs after all the
/// deeper levels matched, deepest first.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
#[allow(clippy::too_many_arguments)]
pub(super) fn update_children(
    commands: &mut Commands,
    parent: Entity,
    specs: &[SpecNode],
    tree: &Tree,
    root: Entity,
    connected: &mut Vec<ElementConnected>,
    dom_nodes: &Query<'_, '_, (&DomNode, Option<&PseudoState>)>,
    pairing: Option<&HashMap<tl::NodeHandle, tl::NodeHandle>>,
    windowed: bool,
) -> bool {
    enum OwnedEntities<'a> {
        Borrowed(&'a [Entity]),
        Vec(Vec<Entity>),
    }
    impl OwnedEntities<'_> {
        #[inline]
        fn as_slice(&self) -> &[Entity] {
            match self {
                OwnedEntities::Borrowed(s) => s,
                OwnedEntities::Vec(v) => v.as_slice(),
            }
        }
    }
    struct Pending<'a> {
        parent: Entity,
        owned: OwnedEntities<'a>,
        nested: Vec<Entity>,
        current: &'a [Entity],
        kept: HashSet<Entity>,
        desired: Vec<Entity>,
    }
    let mut spawned = false;
    let mut levels: Vec<Pending<'_>> = Vec::new();
    let mut work: Vec<(Entity, &[SpecNode])> = vec![(parent, specs)];
    while let Some((parent, specs)) = work.pop() {
        let current: &[Entity] = tree
            .get(parent)
            .ok()
            .and_then(|(children, ..)| children)
            .map_or(&[], |children| children.as_ref());
        let has_nested = current.iter().any(|&child| is_kept_child(tree, child));
        let (owned, nested) = if has_nested {
            let (owned_vec, nested_vec): (Vec<Entity>, Vec<Entity>) = current
                .iter()
                .copied()
                .partition(|&child| !is_kept_child(tree, child));
            (OwnedEntities::Vec(owned_vec), nested_vec)
        } else {
            (OwnedEntities::Borrowed(current), Vec::new())
        };
        let owned_slice = owned.as_slice();
        let id_of = |entity: Entity| -> Option<&str> {
            tree.get(entity)
                .ok()
                .and_then(|(_, _, _, element, ..)| element?.id.as_deref())
        };
        fn spec_id(spec: &SpecNode) -> Option<&str> {
            spec.spec()
                .element
                .as_ref()
                .and_then(|element| element.id.as_deref())
        }
        // Only build `id` matching tables when both sides actually carry at
        // least one `id` (otherwise no `id` can have count `(1, 1)`).
        let has_ids = owned_slice.iter().any(|&c| id_of(c).is_some())
            && specs.iter().any(|s| spec_id(s).is_some());
        let mut counts: HashMap<&str, (usize, usize)> = HashMap::new();
        let mut keyed: HashMap<&str, Entity> = HashMap::new();
        let mut unkeyed_vec: Vec<Entity> = Vec::new();
        if has_ids {
            counts.reserve(owned_slice.len().min(specs.len()));
            for id in owned_slice.iter().filter_map(|&child| id_of(child)) {
                counts.entry(id).or_default().0 += 1;
            }
            for id in specs.iter().filter_map(spec_id) {
                counts.entry(id).or_default().1 += 1;
            }
            for &child in owned_slice {
                match id_of(child).filter(|id| counts.get(id) == Some(&(1, 1))) {
                    Some(id) => {
                        keyed.insert(id, child);
                    }
                    None => unkeyed_vec.push(child),
                }
            }
        }
        // ADR 0031: in a windowed UI, above-band dirty subtrees can split or
        // merge spacers before the visible band, shifting the positional index
        // of every unkeyed visible element. Pair unkeyed windowed elements by
        // their `DomNode` handle (through `pairing`) before falling back to
        // positional order so visible rows keep their entities and `PseudoState`.
        let dom_pairing = windowed
            .then_some(pairing)
            .flatten()
            .filter(|pairing| !pairing.is_empty());
        let mut dom_counts: HashMap<tl::NodeHandle, (usize, usize)> = HashMap::new();
        let mut dom_keyed: HashMap<tl::NodeHandle, Entity> = HashMap::new();
        let mut positional_vec: Vec<Entity> = Vec::new();
        let mut has_dom_keys = false;
        if let Some(dom_pairing) = dom_pairing {
            let unkeyed_slice = if has_ids {
                unkeyed_vec.as_slice()
            } else {
                owned_slice
            };
            if !unkeyed_slice.is_empty() {
                dom_counts.reserve(unkeyed_slice.len().min(specs.len()));
                for &child in unkeyed_slice {
                    if let Ok((DomNode(old_handle), _)) = dom_nodes.get(child) {
                        dom_counts.entry(*old_handle).or_default().0 += 1;
                    }
                }
                for spec in specs {
                    if has_ids
                        && spec_id(spec).is_some_and(|id| counts.get(id) == Some(&(1, 1)))
                    {
                        continue;
                    }
                    // Exclude translation fragments (`window_key` is `None` inside
                    // `walk_translation`), whose handles index the fragment DOM.
                    if spec.spec().window_key.is_some()
                        && let Some(fresh_handle) = spec.spec().handle
                        && let Some(&old_handle) = dom_pairing.get(&fresh_handle)
                    {
                        dom_counts.entry(old_handle).or_default().1 += 1;
                    }
                }
                if dom_counts.values().any(|&count| count == (1, 1)) {
                    has_dom_keys = true;
                    dom_keyed.reserve(unkeyed_slice.len());
                    for &child in unkeyed_slice {
                        match dom_nodes
                            .get(child)
                            .ok()
                            .map(|(DomNode(handle), _)| *handle)
                            .filter(|handle| dom_counts.get(handle) == Some(&(1, 1)))
                        {
                            Some(old_handle) => {
                                dom_keyed.insert(old_handle, child);
                            }
                            None => positional_vec.push(child),
                        }
                    }
                }
            }
        }
        let positional_slice = if has_dom_keys {
            positional_vec.as_slice()
        } else if has_ids {
            unkeyed_vec.as_slice()
        } else {
            owned_slice
        };
        let mut unkeyed_pos = 0usize;

        // Fast path: when there are no nested kept children and every spec
        // matches `owned_slice[idx]` in place, neither `desired`, `kept`, nor
        // a `Pending` finalization entry needs to be allocated.
        let mut in_place = !has_nested && owned_slice.len() == specs.len();
        let mut kept: HashSet<Entity> = HashSet::new();
        let mut desired: Vec<Entity> = if in_place {
            Vec::new()
        } else {
            Vec::with_capacity(specs.len() + nested.len())
        };

        let materialize = |in_place: &mut bool,
                           idx: usize,
                           desired: &mut Vec<Entity>,
                           kept: &mut HashSet<Entity>| {
            if *in_place {
                *in_place = false;
                desired.reserve(specs.len() + nested.len());
                desired.extend_from_slice(&owned_slice[..idx]);
                kept.reserve(owned_slice.len());
                kept.extend(owned_slice[..idx].iter().copied());
            }
        };

        for (idx, spec) in specs.iter().enumerate() {
            let id_match = if has_ids {
                spec_id(spec).filter(|id| counts.get(id) == Some(&(1, 1)))
            } else {
                None
            };
            let candidate = if let Some(id) = id_match {
                keyed.remove(id)
            } else if has_dom_keys
                && spec.spec().window_key.is_some()
                && let Some(old_handle) = spec
                    .spec()
                    .handle
                    .and_then(|handle| dom_pairing.and_then(|pairing| pairing.get(&handle)))
                    .copied()
                    .filter(|handle| dom_counts.get(handle) == Some(&(1, 1)))
            {
                dom_keyed.remove(&old_handle)
            } else {
                let c = positional_slice.get(unkeyed_pos).copied();
                unkeyed_pos += usize::from(c.is_some());
                c
            };
            match candidate {
                Some(child) if same_identity(spec.spec(), child, tree) => {
                    let own_entity = match spec {
                        SpecNode::Cached(spec) => {
                            spec.handle
                                .and_then(|handle| pairing.and_then(|pairing| pairing.get(&handle)))
                                .copied()
                                == dom_nodes.get(child).ok().map(|(dom, _)| **dom)
                        }
                        SpecNode::Fresh(_) => false,
                    };
                    match (spec, own_entity) {
                        // ADR 0021 C-2: a reused subtree's entities already
                        // match its specs. Only refresh DOM handles when the
                        // root's handle actually shifted.
                        (SpecNode::Cached(spec), true) => {
                            let moved =
                                spec.handle != dom_nodes.get(child).ok().map(|(dom, _)| dom.0);
                            if moved {
                                if let Some(handle) = spec.handle {
                                    // The window key moves with the handle (bug_0169).
                                    let key = spec.window_key;
                                    commands.entity(child).queue(
                                        move |mut entity: EntityWorldMut| {
                                            put(&mut entity, Some(DomNode(handle)));
                                            put(&mut entity, key.map(WindowKey));
                                        },
                                    );
                                }
                                refresh_cached_handles(commands, child, spec, tree);
                            }
                        }
                        (spec, _) => {
                            // ADR 0031: a windowed band's container children
                            // move as it scrolls, so replace count-mismatched
                            // containers. Text blocks reconcile their own
                            // `TextSpan` children inside `update_spec` (keeping
                            // the block entity and its `PseudoState`).
                            if windowed && spec.spec().text.is_none() {
                                let child_owned = tree
                                    .get(child)
                                    .ok()
                                    .and_then(|(children, ..)| children)
                                    .map_or(0, |children| {
                                        children
                                            .iter()
                                            .filter(|&grand| !is_kept_child(tree, grand))
                                            .count()
                                    });
                                if child_owned != spec.spec().children.len() {
                                    materialize(&mut in_place, idx, &mut desired, &mut kept);
                                    let id =
                                        spawn_spec(commands, parent, spec.spec(), root, connected);
                                    desired.push(id);
                                    spawned = true;
                                    continue;
                                }
                            }
                            let (spawned_spans, children) =
                                update_spec(commands, child, spec.spec(), tree);
                            spawned |= spawned_spans;
                            if let Some(children) = children {
                                work.push((child, children));
                            }
                        }
                    }
                    if in_place {
                        if owned_slice[idx] != child {
                            materialize(&mut in_place, idx, &mut desired, &mut kept);
                            kept.insert(child);
                            desired.push(child);
                        }
                    } else {
                        kept.insert(child);
                        desired.push(child);
                    }
                }
                _ => {
                    materialize(&mut in_place, idx, &mut desired, &mut kept);
                    let id = spawn_spec(commands, parent, spec.spec(), root, connected);
                    desired.push(id);
                    spawned = true;
                }
            }
        }
        if !in_place {
            levels.push(Pending {
                parent,
                owned,
                nested,
                current,
                kept,
                desired,
            });
        }
    }
    // The finalizations run deepest first.
    for Pending {
        parent,
        owned,
        nested,
        current,
        kept,
        mut desired,
    } in levels.into_iter().rev()
    {
        for &stale in owned.as_slice().iter().filter(|child| !kept.contains(*child)) {
            commands.entity(stale).despawn();
        }
        let order_changed = if nested.is_empty() {
            !desired
                .iter()
                .copied()
                .eq(current.iter().copied().filter(|child| kept.contains(child)))
        } else {
            let nested_set: HashSet<Entity> = nested.iter().copied().collect();
            desired.extend(nested);
            !desired.iter().copied().eq(current
                .iter()
                .copied()
                .filter(|child| kept.contains(child) || nested_set.contains(child)))
        };
        if order_changed {
            commands.entity(parent).replace_children(&desired);
        }
    }
    spawned
}

/// Refreshes a reused (skipped) subtree's `DomNode`s below its root.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn refresh_cached_handles(commands: &mut Commands, entity: Entity, spec: &NodeSpec, tree: &Tree) {
    let mut stack = vec![(entity, spec)];
    while let Some((entity, spec)) = stack.pop() {
        let Ok((children, .., (nested_ui, picture))) = tree.get(entity) else {
            continue;
        };
        if nested_ui || picture {
            continue;
        }
        let Some(children) = children else {
            continue;
        };
        if let Some(text) = &spec.text {
            // A text block's children are its spans, in order; only link
            // spans carry a `DomNode`.
            if children.len() != text.spans.len() {
                continue;
            }
            for (child, span) in children.iter().zip(&text.spans) {
                let Some(link) = &span.link else {
                    continue;
                };
                let handle = link.handle;
                commands
                    .entity(child)
                    .queue(move |mut entity: EntityWorldMut| {
                        put(&mut entity, Some(DomNode(handle)));
                    });
            }
            continue;
        }
        let owned: Vec<Entity> = children
            .iter()
            .filter(|&child| !is_kept_child(tree, child))
            .collect();
        if owned.len() != spec.children.len() {
            continue;
        }
        for (&child, child_spec) in owned.iter().zip(&spec.children) {
            let child_spec = child_spec.spec();
            let (handle, key, spacer) =
                (child_spec.handle, child_spec.window_key, child_spec.spacer);
            if handle.is_some() || key.is_some() || spacer.is_some() {
                commands
                    .entity(child)
                    .queue(move |mut entity: EntityWorldMut| {
                        if let Some(handle) = handle {
                            put(&mut entity, Some(DomNode(handle)));
                        }
                        if let Some(key) = key {
                            put(&mut entity, Some(WindowKey(key)));
                        }
                        if let Some(height) = spacer {
                            put(&mut entity, Some(WindowSpacer(height)));
                        }
                    });
            }
            stack.push((child, child_spec));
        }
    }
}

/// Applies `spec`'s CSS-owned components onto `entity`, resetting any that
/// CSS owned previously and no longer declares.
fn apply_css_owned_world(entity: &mut EntityWorldMut, spec: &NodeSpec, now: f32) {
    let owned = spec.css_owned();
    let before = entity.get::<CssOwned>().copied().unwrap_or_default();
    match spec.border_color {
        Some(color) => {
            if !transition_color(
                entity,
                &spec.transitions,
                TransitionProp::BorderColor,
                [color.top, color.right, color.bottom, color.left],
                now,
            ) {
                put(entity, Some(color));
            }
        }
        None if before.border_color => put(entity, Some(BorderColor::DEFAULT)),
        None => {}
    }
    match spec.z_index {
        Some(z) => put(entity, Some(z)),
        None if before.z_index => put(entity, Some(ZIndex::default())),
        None => {}
    }
    match spec.outline {
        Some(outline) => put(entity, Some(outline)),
        None if before.outline => put::<Outline>(entity, None),
        None => {}
    }
    if owned.pickable {
        put(entity, Some(Pickable::IGNORE));
    } else if before.pickable {
        put::<Pickable>(entity, None);
    }
    if owned.fixed || before.fixed {
        put_marker::<FixedNode>(entity, owned.fixed);
    }
    match spec.visibility {
        Some(visibility) => put(entity, Some(visibility)),
        // `Visibility` is a `Node` required component: reset to CSS's
        // initial `visible`, never removed.
        None if before.visibility => put(entity, Some(Visibility::Visible)),
        None => {}
    }
    put(entity, (owned != CssOwned::default()).then_some(owned));
}

/// Updates `entity` (matched by [`same_identity`]) to `spec` in place: the
/// entity and anything the app attached stay; components the spec no longer
/// has are removed. Returns whether elements were spawned below it.
fn update_spec<'a>(
    commands: &mut Commands,
    entity: Entity,
    spec: &'a Arc<NodeSpec>,
    tree: &Tree,
) -> (bool, Option<&'a [SpecNode]>) {
    let (children, has_frame) = tree
        .get(entity)
        .map(|(children, _, _, _, _, has_frame, _)| {
            (
                children.map_or_else(Vec::new, |children| children.to_vec()),
                has_frame,
            )
        })
        .unwrap_or_default();
    let mut target = commands.entity(entity);
    if !spec.signals.is_empty() || spec.submit {
        signals::observe_pointer_signals(&mut target);
    }
    let queued = Arc::clone(spec);
    target.queue(move |mut entity: EntityWorldMut| {
        put_ref(&mut entity, Some(&queued.node));
        // ADR 0031: the windowing key and spacer follow the spec.
        put(&mut entity, queued.window_key.map(WindowKey));
        put(&mut entity, queued.spacer.map(WindowSpacer));
        // ADR 0027: `overflow: auto` axes for BOTH containers and text blocks
        // (promotion system's marker; a restyle without the declaration takes
        // it back).
        put(
            &mut entity,
            (queued.auto_scroll[0] || queued.auto_scroll[1])
                .then_some(AutoScroll(queued.auto_scroll)),
        );
        if queued.text.is_none() && !queued.is_text_input() {
            put(&mut entity, Some(EmSize(queued.font_size)));
        }
        put(
            &mut entity,
            (!queued.calc.is_empty()).then(|| CalcSized {
                em: queued.font_size,
                exprs: queued.calc.clone(),
            }),
        );
        #[cfg(feature = "text-input")]
        if let Some(input) = &queued.text_input {
            put_ref(&mut entity, Some(&input.font));
            put(&mut entity, Some(TextColor(input.color)));
            let stored = entity.get::<InputValue>().map(|value| value.0.as_str());
            if stored != Some(input.initial.as_str()) {
                let mut text = EditableText::new(input.initial.clone());
                text.max_characters = input.max_characters;
                entity.insert((text, InputValue(input.initial.clone())));
            } else if entity.get::<EditableText>().map(|text| text.max_characters)
                != Some(input.max_characters)
            {
                if let Some(mut text) = entity.get_mut::<EditableText>() {
                    text.max_characters = input.max_characters;
                }
            }
            put(
                &mut entity,
                input.name.as_ref().map(|n| signals::InputName(n.clone())),
            );
        }
        if queued.element.is_some() {
            put_ref(&mut entity, queued.element.as_ref());
        }
        put(&mut entity, queued.handle.map(DomNode));
        put(&mut entity, queued.focus);
        put_ref(
            &mut entity,
            (!queued.signals.is_empty() || queued.submit)
                .then(|| ElementSignals(queued.signals.clone()))
                .as_ref(),
        );
        put_marker::<signals::FormSubmitButton>(&mut entity, queued.submit);
        let now = entity.world().resource::<Time>().elapsed_secs();
        match queued.background {
            Some(color) => {
                if !transition_color(
                    &mut entity,
                    &queued.transitions,
                    TransitionProp::BackgroundColor,
                    [color; 4],
                    now,
                ) {
                    put(&mut entity, Some(BackgroundColor(color)));
                }
            }
            None => put(&mut entity, None::<BackgroundColor>),
        }
        match &queued.image {
            Some(image) => {
                entity.insert((image.clone(), CssFrame));
            }
            None if has_frame => {
                entity.remove::<(ImageNode, CssFrame)>();
            }
            None => {}
        }
        apply_css_owned_world(&mut entity, &queued, now);
        if let Some(text) = &queued.text {
            put(&mut entity, Some(Text::new(text.prefix.clone())));
            put_ref(&mut entity, Some(&text.font));
            if !transition_color(
                &mut entity,
                &queued.transitions,
                TransitionProp::TextColor,
                [text.color; 4],
                now,
            ) {
                put(&mut entity, Some(TextColor(text.color)));
            }
            let layout = text.layout();
            // `TextLayout` has no `PartialEq`: compare its fields.
            let same = entity.get::<TextLayout>().is_some_and(|current| {
                current.justify == layout.justify && current.linebreak == layout.linebreak
            });
            if !same {
                entity.insert(layout);
            }
            put(&mut entity, Some(text.line_height));
            put(&mut entity, Some(text.letter_spacing));
        }
    });
    let Some(text) = &spec.text else {
        return (false, Some(&spec.children));
    };
    // Spans carry the block's `pointer-events: none`; an image span can't
    // become a `TextSpan` in place: any kind mismatch respawns every span.
    let kinds_match = children.len() == text.spans.len()
        && children.iter().zip(&text.spans).all(|(child, span)| {
            tree.get(*child)
                .is_ok_and(|(_, _, is_span, ..)| is_span == span.image.is_none())
        });
    if kinds_match {
        for (index, &span) in children.iter().enumerate() {
            if text.spans[index].link.is_some() {
                signals::observe_pointer_signals(&mut commands.entity(span));
            }
            let shared = Arc::clone(spec);
            commands
                .entity(span)
                .queue(move |mut span: EntityWorldMut| {
                    update_span_world(&mut span, &shared, index);
                });
        }
        (false, None)
    } else {
        for span in children {
            commands.entity(span).despawn();
        }
        commands.entity(entity).with_children(|spans| {
            spawn_spans(spans, text, spec.pickable);
        });
        // New span entities: the restyle's "everything was kept" promise no
        // longer holds — report a build so `HtmlUiBuilt` fires.
        (true, None)
    }
}

/// Applies `shared.text.spans[index]` onto an existing span entity in place.
fn update_span_world(span: &mut EntityWorldMut, shared: &NodeSpec, index: usize) {
    let Some(text) = shared.text.as_ref() else {
        return;
    };
    let (spec_line_height, spec_letter_spacing) = (text.line_height, text.letter_spacing);
    let spec = &text.spans[index];
    if let Some(image) = &spec.image {
        put(
            span,
            Some(InlineBox {
                kind: InlineBoxKind::InFlow,
                size: spec.box_size.unwrap_or_default(),
            }),
        );
        put(
            span,
            Some(InlineImage {
                image: image.image.clone(),
                width: image.width.and_then(ImageSize::px),
                height: image.height.and_then(ImageSize::px),
                ..default()
            }),
        );
        put(
            span,
            (image.width.is_some() || image.height.is_some()).then_some(InlineImageSized {
                width: image.width,
                height: image.height,
            }),
        );
    } else {
        let content = spec.text.as_str();
        // `TextSpan` has no `PartialEq`: compare the text.
        if span
            .get::<TextSpan>()
            .is_none_or(|current| **current != *content)
        {
            span.insert(TextSpan::new(content));
        }
        put_ref(span, Some(&spec.font));
        // A span that shared the block's color (the inherited case) follows
        // the block's color transition, so runs fade with their block.
        let old_color = span.get::<TextColor>().map(|color| color.0);
        let followed = span
            .get::<ChildOf>()
            .and_then(|child_of| span.world().get::<Transitions>(child_of.0))
            .and_then(|transitions| {
                transitions
                    .0
                    .iter()
                    .find(|entry| entry.property == TransitionProp::TextColor)
                    .cloned()
            });
        match followed {
            Some(entry) if old_color == Some(entry.from[0]) && entry.from[0] != entry.to[0] => {
                let mut active = span.get::<Transitions>().cloned().unwrap_or_default();
                active
                    .0
                    .retain(|entry| entry.property != TransitionProp::TextColor);
                active.0.push(ActiveTransition {
                    property: TransitionProp::TextColor,
                    from: [old_color.unwrap(); 4],
                    to: [spec.color; 4],
                    start: entry.start,
                    duration: entry.duration,
                    delay: entry.delay,
                    easing: entry.easing.clone(),
                });
                span.insert(active);
                put(span, Some(TextColor(old_color.unwrap())));
            }
            _ => put(span, Some(TextColor(spec.color))),
        }
        put(span, Some(spec_line_height));
        put(span, Some(spec_letter_spacing));
    }
    put_ref(span, spec.background.map(TextBackgroundColor).as_ref());
    put_marker::<Underline>(span, spec.underline);
    put_ref(span, spec.decoration_color.map(UnderlineColor).as_ref());
    put_marker::<Strikethrough>(span, spec.line_through);
    put(
        span,
        spec.line_through
            .then_some(spec.decoration_color)
            .flatten()
            .map(StrikethroughColor),
    );
    match &spec.link {
        Some(link) => {
            put(span, Some(ElementSignals(link.bindings.clone())));
            put_ref(span, Some(&link.element));
            put(span, Some(DomNode(link.handle)));
        }
        None => {
            put::<ElementSignals>(span, None);
            put::<HtmlElement>(span, None);
            put::<DomNode>(span, None);
        }
    }
    put(span, (!shared.pickable).then_some(Pickable::IGNORE));
}

/// The borrow-and-compare form of [`put`]: the value is only cloned when it
/// differs, so a shared spec's unchanged component costs one comparison.
pub(super) fn put_ref<
    C: Component<Mutability = bevy::ecs::component::Mutable> + PartialEq + Clone,
>(
    entity: &mut EntityWorldMut,
    value: Option<&C>,
) {
    match (value, entity.get_mut::<C>()) {
        (Some(value), Some(mut current)) => {
            if *current != *value {
                *current = C::clone(value);
            }
        }
        (Some(value), None) => {
            entity.insert(C::clone(value));
        }
        (None, Some(_)) => {
            entity.remove::<C>();
        }
        (None, None) => {}
    }
}

pub(super) fn put<C: Component<Mutability = bevy::ecs::component::Mutable> + PartialEq>(
    entity: &mut EntityWorldMut,
    value: Option<C>,
) {
    match (value, entity.get_mut::<C>()) {
        (Some(value), Some(mut current)) => {
            current.set_if_neq(value);
        }
        (Some(value), None) => {
            entity.insert(value);
        }
        (None, Some(_)) => {
            entity.remove::<C>();
        }
        (None, None) => {}
    }
}

/// Sets or removes a marker component: an unchanged marker keeps its change
/// tick. (Markers like `Underline` have no `PartialEq` for [`put`].)
pub(super) fn put_marker<C: Component + Default>(entity: &mut EntityWorldMut, set: bool) {
    if set == entity.contains::<C>() {
        return;
    }
    if set {
        entity.insert(C::default());
    } else {
        entity.remove::<C>();
    }
}
