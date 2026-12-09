//! Skeleton reuse cache (ADR 0021, ADR 0029): DOM pairing, handle remapping, and adaptive gate.

use std::cell::Cell;
use std::sync::Arc;

use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;

use crate::cascade::SelectorReads;
use crate::template::HtmlDocument;

use super::collect::{Item, MAX_DOM_DEPTH};
use super::spec::{NodeSpec, SpecNode};

/// Compact index from DOM handle to its path in `Skeleton::specs`: all path
/// indices live in one contiguous `pool` (2 allocations total instead of one
/// `Vec<usize>` per DOM node).
#[derive(Default)]
pub(super) struct SpecTable {
    entries: HashMap<tl::NodeHandle, (u32, u16)>,
    pool: Vec<usize>,
}

impl SpecTable {
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    fn get(&self, handle: &tl::NodeHandle) -> Option<&[usize]> {
        let &(start, len) = self.entries.get(handle)?;
        let start = start as usize;
        Some(&self.pool[start..start + len as usize])
    }
}

/// ADR 0021: the previous build's item tree and the document it was built
/// from. A content change pairs the fresh DOM with it (pair_trees); every
/// subtree whose tag, attributes and text are unchanged reuses the cached
/// items verbatim (handles remapped to the fresh document), skipping the
/// cascade and the run construction for it. Style-side inputs (stylesheet,
/// fonts, `:hover`/`:active`, `var()` values) invalidate the whole reuse
/// for that build, and translated elements are always rebuilt (their
/// content comes from per-build fragments).
#[doc(hidden)]
#[derive(Component, Default)]
pub struct Skeleton {
    /// The document the specs were built from (shared with `RenderedHtml` via
    /// `Arc` — no re-parse on update).
    pub(super) document: Option<HtmlDocument>,
    /// The previous build's spec tree. Clean subtrees are handed to the
    /// diff through `Arc` clones (refcount bumps, no copies); the handles
    /// in it are kept current by the per-build remap below.
    pub(super) specs: Vec<SpecNode>,
    /// A node that produced a spec → its position in `specs` (a path of
    /// container-child indices, packed into a single `Vec`).
    pub(super) table: SpecTable,
    /// The last reuse run saved at least half the specs; an all-dirty
    /// frame (a `rebuilding` workload) turns the walk off until a retry.
    pub(super) useful: bool,
    /// Builds since the last reuse attempt, for the retry cadence.
    pub(super) since_try: u32,
    /// Consecutive useless retries: the retry interval doubles per strike
    /// (16, then 32, 64, 128, capped at 256 with `min(4)`) so a
    /// permanently all-dirty workload pays almost nothing while one that
    /// becomes reusable is still found.
    pub(super) strike: u8,
    /// The last content build's `(reused subtrees, collected specs)`:
    /// `(0, total)` when it ran without a pairing walk. `None` before any.
    pub(super) last_reuse: Option<(usize, usize)>,
}

impl Skeleton {
    /// The source the skeleton's specs were built from. Exposed for the
    /// skeleton-reuse guards (a gate-skipped build must have replaced the
    /// skeleton, document included); not covered by semver.
    #[doc(hidden)]
    pub fn document_source(&self) -> Option<&str> {
        self.document.as_ref().map(|document| document.source())
    }

    /// The adaptive-retry state as `(useful, strike)`: a restyle pass must
    /// preserve it (a full-page restyle's zero reuse says nothing about
    /// content-pairing utility — ADR 0029). Exposed for the guards; not
    /// covered by semver.
    #[doc(hidden)]
    pub fn pairing_health(&self) -> (bool, u8) {
        (self.useful, self.strike)
    }

    /// The last content build's `(reused subtrees, collected specs)` —
    /// `(0, total)` when it ran without a pairing walk, `None` before the
    /// first content update. `pairing_health` starts at `(true, 0)`, so it
    /// can't tell "reuse works" from "reuse never ran" (the testbench's
    /// reuse check passed with bug_0150 put back); this can. Exposed for
    /// the guards and the testbench; not covered by semver.
    #[doc(hidden)]
    pub fn last_reuse(&self) -> Option<(usize, usize)> {
        self.last_reuse
    }
}

/// The per-build pairing state: where the fresh DOM meets the previous
/// one, and which old subtrees are unchanged.
pub(super) struct SkeletonPass<'a> {
    /// Fresh handle → the paired node of the previous document.
    pub(super) pairing: &'a HashMap<tl::NodeHandle, tl::NodeHandle>,
    /// Old handles whose whole subtree content matches.
    pub(super) clean: &'a HashSet<tl::NodeHandle>,
    pub(super) specs: &'a [SpecNode],
    pub(super) table: &'a SpecTable,
    /// How many specs the build reused.
    pub(super) reused: Cell<usize>,
    /// ADR 0029: a style-side change that scopes to nothing (a sheet,
    /// font, image or `var()` change): no cached subtree's style is known
    /// unchanged, so nothing reuses and every element re-cascades.
    pub(super) full_style: bool,
    /// ADR 0029: old-document handles whose `PseudoState` changed this
    /// build — each flipped element, its ancestors up to the UI root, and
    /// its descendants. A flip restyles exactly the flipped element's
    /// subtree (no `:has`), so a node in that set must not reuse;
    /// everything else's style is unchanged.
    pub(super) flipped: HashSet<tl::NodeHandle>,
    /// ADR 0031: old → fresh, for the windowing model's re-key (the
    /// heights transfer through content changes — a changed subtree's
    /// height is its last measured one until it materializes again).
    pub(super) reverse: &'a HashMap<tl::NodeHandle, tl::NodeHandle>,
}

/// Queues the skeleton cache update after a build (ADR 0021): inserts a
/// fresh [`Skeleton`] when absent, or updates the existing one's specs,
/// index table, adaptive gate state, and stored document (sharing the
/// already-parsed `HtmlDocument` via `Arc` without re-parsing).
#[allow(clippy::too_many_arguments)]
pub(super) fn queue_skeleton_update(
    commands: &mut Commands,
    entity: Entity,
    current_document: Option<HtmlDocument>,
    specs: Vec<SpecNode>,
    prev_table_len: usize,
    useful: bool,
    since_try: u32,
    strike: u8,
    reuse: Option<(usize, usize)>,
) {
    let table = spec_table(&specs, prev_table_len);
    commands.queue(move |world: &mut World| {
        let Some(mut skeleton) = world.get_mut::<Skeleton>(entity) else {
            world.entity_mut(entity).insert(Skeleton {
                document: current_document,
                specs,
                table,
                useful,
                since_try,
                strike,
                last_reuse: reuse,
            });
            return;
        };
        skeleton.specs = specs;
        skeleton.table = table;
        let unchanged = match (&skeleton.document, &current_document) {
            (Some(old), Some(new)) => old.ptr_eq(new),
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            skeleton.document = current_document;
        }
        skeleton.useful = useful;
        skeleton.since_try = since_try;
        skeleton.strike = strike;
        if reuse.is_some() {
            skeleton.last_reuse = reuse;
        }
    });
}

/// Pairs the two documents' trees and records which old subtrees are
/// unchanged (tag, attributes, own text, recursively — translations are
/// excluded: their content is re-parsed per build).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
#[allow(clippy::too_many_arguments)]
pub(super) fn pair_trees_into(
    old: &tl::VDom,
    fresh: &tl::VDom,
    has_l10n: bool,
    pairing: &mut HashMap<tl::NodeHandle, tl::NodeHandle>,
    reverse: &mut HashMap<tl::NodeHandle, tl::NodeHandle>,
    clean: &mut HashSet<tl::NodeHandle>,
    reads: SelectorReads,
) {
    let mut scratch = PairScratch::default();
    let old_children = old.children();
    let fresh_children = fresh.children();
    if old_children.len() == fresh_children.len() {
        for (&old_child, &fresh_child) in old_children.iter().zip(fresh_children.iter()) {
            pair_node(
                old.parser(),
                old_child,
                fresh.parser(),
                fresh_child,
                has_l10n,
                pairing,
                reverse,
                clean,
                0,
                reads,
                &mut scratch,
            );
        }
    } else {
        let mut shifted = Vec::new();
        let pairs = align_siblings(
            old.parser(),
            old_children,
            fresh.parser(),
            fresh_children,
            &mut shifted,
        );
        for (old_child, fresh_child) in pairs {
            pair_node(
                old.parser(),
                old_child,
                fresh.parser(),
                fresh_child,
                has_l10n,
                pairing,
                reverse,
                clean,
                0,
                reads,
                &mut scratch,
            );
        }
        for handle in shifted {
            clean.remove(&handle);
        }
    }
    if reads.sibling_dependent() {
        let change = sibling_change(
            old.parser(),
            old_children,
            fresh.parser(),
            fresh_children,
        );
        unclean_siblings(old.parser(), old_children, &change, clean, reads);
    }
}

/// How a sibling list changed, as a selector sees it (review_0005 I05).
#[derive(Clone, Default)]
enum SiblingChange {
    /// The same length, node kinds, tags and attributes (a text change
    /// elsewhere leaves a list alike).
    #[default]
    Same,
    /// The same shape, but these children's attributes (class, id,
    /// `data-*`, …) changed: only what a sibling combinator reads.
    Attributes(Vec<usize>),
    /// The length, a node kind (element or not) or a tag name changed:
    /// positions may have moved.
    Shape,
}

fn sibling_change(
    old_parser: &tl::Parser,
    old: &[tl::NodeHandle],
    fresh_parser: &tl::Parser,
    fresh: &[tl::NodeHandle],
) -> SiblingChange {
    if old.len() != fresh.len() {
        return SiblingChange::Shape;
    }
    let mut changed = Vec::new();
    for (index, (old, fresh)) in old.iter().zip(fresh).enumerate() {
        match (old.get(old_parser), fresh.get(fresh_parser)) {
            (Some(tl::Node::Tag(old)), Some(tl::Node::Tag(fresh))) => {
                if !old
                    .name()
                    .as_utf8_str()
                    .eq_ignore_ascii_case(&fresh.name().as_utf8_str())
                {
                    return SiblingChange::Shape;
                }
                if !tag_equal(old, fresh) {
                    changed.push(index);
                }
            }
            (Some(tl::Node::Tag(_)), _) | (_, Some(tl::Node::Tag(_))) => {
                return SiblingChange::Shape;
            }
            _ => {}
        }
    }
    if changed.is_empty() {
        SiblingChange::Same
    } else {
        SiblingChange::Attributes(changed)
    }
}

/// A sibling list changed (review_0005 I05): when the sheet's matches can
/// depend on siblings, an unchanged child's cached spec may hold a stale
/// `+`/`~`/structural match, so the affected children leave the clean
/// set and re-collect. A shape change moves positions: every child goes
/// (and, when an ancestor compound reads a position — `li:first-child p`
/// — its whole subtree). An attribute change only matters to sibling
/// combinators, which look back: the next child after each changed one
/// for `+`, every child after the first changed one for `~`. A
/// re-collected child's descendants still reuse where their inherited
/// style is unchanged.
fn unclean_siblings(
    old_parser: &tl::Parser,
    children: &[tl::NodeHandle],
    change: &SiblingChange,
    clean: &mut HashSet<tl::NodeHandle>,
    reads: SelectorReads,
) {
    let roots: Vec<tl::NodeHandle> = match change {
        SiblingChange::Same => return,
        SiblingChange::Shape if reads.sibling_dependent() => children.to_vec(),
        SiblingChange::Shape => return,
        SiblingChange::Attributes(changed) => {
            let mut roots = Vec::new();
            if reads.general_siblings
                && let Some(first) = changed.first()
            {
                roots.extend(&children[first + 1..]);
            } else if reads.adjacent_siblings {
                // The next element after each changed one (text nodes in
                // between don't count as siblings for `+`).
                for index in changed {
                    let next = children[index + 1..]
                        .iter()
                        .find(|child| matches!(child.get(old_parser), Some(tl::Node::Tag(_))));
                    roots.extend(next);
                }
            }
            roots
        }
    };
    let deep = reads.context_position && matches!(change, SiblingChange::Shape);
    let mut stack = roots;
    while let Some(handle) = stack.pop() {
        clean.remove(&handle);
        if deep && let Some(tl::Node::Tag(tag)) = handle.get(old_parser) {
            stack.extend(tag.children().top().iter().copied());
        }
    }
}

struct PairParent {
    old: tl::NodeHandle,
    fresh: tl::NodeHandle,
    all: bool,
    siblings: SiblingChange,
}

enum PairTask {
    Pair {
        old: tl::NodeHandle,
        fresh: tl::NodeHandle,
        depth: usize,
        parent: Option<usize>,
    },
    Complete {
        parent: usize,
        grandparent: Option<usize>,
    },
}

#[derive(Default)]
struct PairScratch {
    id_stack: Vec<(tl::NodeHandle, tl::NodeHandle, usize)>,
    id_pairs: Vec<(tl::NodeHandle, tl::NodeHandle)>,
    parents: Vec<PairParent>,
    shifted: Vec<tl::NodeHandle>,
    stack: Vec<PairTask>,
}

/// Fast lockstep pairing for a subtree whose outer HTML bytes are identical
/// and the documents contain no `data-l10n-id`. Returns `true` if the whole
/// subtree stayed within `MAX_DOM_DEPTH` and had isomorphic nodes (so all
/// nodes were inserted into `pairing`/`reverse`/`clean`); returns `false`
/// without corrupting the caller if depth limit or parser mismatch is hit.
#[allow(clippy::too_many_arguments)]
fn pair_identical_subtree(
    old_parser: &tl::Parser,
    old_root: tl::NodeHandle,
    fresh_parser: &tl::Parser,
    fresh_root: tl::NodeHandle,
    root_depth: usize,
    pairing: &mut HashMap<tl::NodeHandle, tl::NodeHandle>,
    reverse: &mut HashMap<tl::NodeHandle, tl::NodeHandle>,
    clean: &mut HashSet<tl::NodeHandle>,
    scratch: &mut PairScratch,
) -> bool {
    scratch.id_stack.clear();
    scratch.id_pairs.clear();
    scratch.id_stack.push((old_root, fresh_root, root_depth));
    while let Some((old, fresh, depth)) = scratch.id_stack.pop() {
        match (old.get(old_parser), fresh.get(fresh_parser)) {
            (Some(tl::Node::Tag(old_tag)), Some(tl::Node::Tag(fresh_tag))) => {
                if depth + 1 >= MAX_DOM_DEPTH {
                    return false;
                }
                let (oc, fc) = (old_tag.children(), fresh_tag.children());
                let (oc, fc) = (oc.top().as_slice(), fc.top().as_slice());
                if oc.len() != fc.len() {
                    return false;
                }
                scratch.id_pairs.push((old, fresh));
                for (&o, &f) in oc.iter().zip(fc.iter()) {
                    scratch.id_stack.push((o, f, depth + 1));
                }
            }
            (Some(tl::Node::Raw(_)), Some(tl::Node::Raw(_))) => {
                scratch.id_pairs.push((old, fresh));
            }
            (Some(tl::Node::Comment(_)), Some(tl::Node::Comment(_))) => {}
            _ => return false,
        }
    }
    for &(old, fresh) in &scratch.id_pairs {
        reverse.insert(old, fresh);
        pairing.insert(fresh, old);
        clean.insert(old);
    }
    true
}

/// Pairs the two nodes; returns whether their whole subtrees match.
/// Iterative (an explicit task stack): a tag is clean when every child
/// pair matched, so its completion runs after its children (post-order).
/// Trees deeper than [`MAX_DOM_DEPTH`] never match (the fresh collect
/// caps them, so a cached spec could not describe them anyway).
#[allow(clippy::too_many_arguments)]
fn pair_node(
    old_parser: &tl::Parser,
    old: tl::NodeHandle,
    fresh_parser: &tl::Parser,
    fresh: tl::NodeHandle,
    has_l10n: bool,
    pairing: &mut HashMap<tl::NodeHandle, tl::NodeHandle>,
    reverse: &mut HashMap<tl::NodeHandle, tl::NodeHandle>,
    clean: &mut HashSet<tl::NodeHandle>,
    depth: usize,
    reads: SelectorReads,
    scratch: &mut PairScratch,
) -> bool {
    let mut all = true;
    scratch.parents.clear();
    scratch.shifted.clear();
    scratch.stack.clear();
    scratch.stack.push(PairTask::Pair {
        old,
        fresh,
        depth,
        parent: None,
    });
    while let Some(task) = scratch.stack.pop() {
        match task {
            PairTask::Pair {
                old,
                fresh,
                depth,
                parent,
            } => {
                let ok = 'pair: {
                    let (Some(old_node), Some(fresh_node)) =
                        (old.get(old_parser), fresh.get(fresh_parser))
                    else {
                        break 'pair false;
                    };
                    let (old_tag, fresh_tag) = match (old_node, fresh_node) {
                        (tl::Node::Tag(old_tag), tl::Node::Tag(fresh_tag)) => (old_tag, fresh_tag),
                        // Raw text has no item of its own (anonymous
                        // blocks are keyed by their element); its equality
                        // counts toward the parent's.
                        (tl::Node::Raw(old_text), tl::Node::Raw(fresh_text)) => {
                            // ADR 0031: a raw text node keys its anonymous
                            // block's height (and a cached spec's
                            // `window_key`): map it like an element, or a
                            // content change drops the height and the
                            // cursor stops culling there (bug_0160).
                            // An unchanged text is clean: its stored height
                            // still holds, so it may cull by it.
                            reverse.insert(old, fresh);
                            pairing.insert(fresh, old);
                            let same = old_text.as_bytes() == fresh_text.as_bytes();
                            if same {
                                clean.insert(old);
                            }
                            break 'pair same;
                        }
                        (tl::Node::Comment(_), tl::Node::Comment(_)) => break 'pair true,
                        _ => break 'pair false,
                    };
                    // Fast path: identical outer HTML bytes in unlocalized
                    // documents cannot differ anywhere in their subtree.
                    if !has_l10n
                        && old_tag.raw().as_bytes() == fresh_tag.raw().as_bytes()
                        && pair_identical_subtree(
                            old_parser,
                            old,
                            fresh_parser,
                            fresh,
                            depth,
                            pairing,
                            reverse,
                            clean,
                            scratch,
                        )
                    {
                        break 'pair true;
                    }
                    // A translated element's item comes from its per-build
                    // fragment, never from this DOM subtree: exclude it
                    // (and its descendants, whose items are fragment-based
                    // too) before any attribute work — an all-translated
                    // document exits the walk at the top.
                    if has_l10n {
                        let translated = |tag: &tl::HTMLTag| {
                            tag.attributes().get("data-l10n-id").flatten().is_some()
                        };
                        if translated(old_tag) || translated(fresh_tag) {
                            break 'pair false;
                        }
                    }
                    if !tag_equal(old_tag, fresh_tag) {
                        break 'pair false;
                    }
                    let (old_children, fresh_children) = (old_tag.children(), fresh_tag.children());
                    let (old_children, fresh_children) =
                        (old_children.top().as_slice(), fresh_children.top().as_slice());
                    if depth + 1 >= MAX_DOM_DEPTH {
                        break 'pair false;
                    }
                    // A changed child count still pairs the tag and its
                    // aligned children (bug_0168): unpaired, the whole
                    // subtree lost its reuse and its window heights.
                    let same_count = old_children.len() == fresh_children.len();
                    let index = scratch.parents.len();
                    scratch.parents.push(PairParent {
                        old,
                        fresh,
                        all: same_count,
                        siblings: if reads.sibling_dependent() {
                            sibling_change(old_parser, old_children, fresh_parser, fresh_children)
                        } else {
                            SiblingChange::Same
                        },
                    });
                    // The tag completes after its children: the completion
                    // task sits below theirs on the stack.
                    scratch.stack.push(PairTask::Complete {
                        parent: index,
                        grandparent: parent,
                    });
                    if same_count {
                        for (&old_child, &fresh_child) in
                            old_children.iter().zip(fresh_children.iter())
                        {
                            scratch.stack.push(PairTask::Pair {
                                old: old_child,
                                fresh: fresh_child,
                                depth: depth + 1,
                                parent: Some(index),
                            });
                        }
                    } else {
                        let pairs = align_siblings(
                            old_parser,
                            old_children,
                            fresh_parser,
                            fresh_children,
                            &mut scratch.shifted,
                        );
                        for (old_child, fresh_child) in pairs {
                            scratch.stack.push(PairTask::Pair {
                                old: old_child,
                                fresh: fresh_child,
                                depth: depth + 1,
                                parent: Some(index),
                            });
                        }
                    }
                    true
                };
                match parent {
                    Some(parent) => scratch.parents[parent].all &= ok,
                    None => all &= ok,
                }
            }
            PairTask::Complete {
                parent,
                grandparent,
            } => {
                let (old, fresh, children_all) = (
                    scratch.parents[parent].old,
                    scratch.parents[parent].fresh,
                    scratch.parents[parent].all,
                );
                let siblings = std::mem::take(&mut scratch.parents[parent].siblings);
                if let Some(tl::Node::Tag(tag)) = old.get(old_parser) {
                    unclean_siblings(
                        old_parser,
                        tag.children().top().as_slice(),
                        &siblings,
                        clean,
                        reads,
                    );
                }
                // Paired whether or not its subtree is clean: a changed
                // container's cached spec still carries the inherited style
                // its unchanged children were built under, and without the
                // pairing every child of a changed container re-collected
                // (ADR 0029's inherited-style gate found no cached spec)
                // — content reuse worked only at the document's top level
                // (bug_0150). `clean` alone gates reuse.
                pairing.insert(fresh, old);
                reverse.insert(old, fresh);
                if children_all {
                    clean.insert(old);
                }
                match grandparent {
                    Some(grandparent) => scratch.parents[grandparent].all &= children_all,
                    None => all &= children_all,
                }
            }
        }
    }
    for handle in scratch.shifted.drain(..) {
        clean.remove(&handle);
    }
    all
}

/// Which old child pairs with which fresh one. Equal counts pair by
/// position. A changed count (an insertion or removal: bug_0168) pairs the
/// common head and the common tail — children whose source is identical,
/// scanned from each end — and the rest of the middle by position, so one
/// inserted row no longer pairs every row after it with its neighbour
/// (each unclean, re-collected, and in a windowed UI built). Pairing never
/// claims cleanness: `pair_node` decides that per pair. An `li` moved to
/// another index changed its marker number, so it goes into `shifted`
/// (removed from the clean set once the pairing completes).
fn align_siblings(
    old_parser: &tl::Parser,
    old: &[tl::NodeHandle],
    fresh_parser: &tl::Parser,
    fresh: &[tl::NodeHandle],
    shifted: &mut Vec<tl::NodeHandle>,
) -> Vec<(tl::NodeHandle, tl::NodeHandle)> {
    if old.len() == fresh.len() {
        return old.iter().copied().zip(fresh.iter().copied()).collect();
    }
    let same = |old: tl::NodeHandle, fresh: tl::NodeHandle| {
        same_source(old_parser, old, fresh_parser, fresh)
    };
    let shorter = old.len().min(fresh.len());
    let head = (0..shorter).take_while(|&i| same(old[i], fresh[i])).count();
    let tail = (0..shorter - head)
        .take_while(|&i| same(old[old.len() - 1 - i], fresh[fresh.len() - 1 - i]))
        .count();
    let mut pairs = Vec::with_capacity(shorter);
    pairs.extend((0..head).map(|i| (old[i], fresh[i])));
    let (old_middle, fresh_middle) = (
        &old[head..old.len() - tail],
        &fresh[head..fresh.len() - tail],
    );
    pairs.extend(old_middle.iter().copied().zip(fresh_middle.iter().copied()));
    let tail_pairs = (0..tail).map(|i| (old[old.len() - tail + i], fresh[fresh.len() - tail + i]));
    pairs.extend(tail_pairs);
    // Index-dependent content: an `li`'s marker counts the `li`s before it.
    let ordinals =
        |parser: &tl::Parser, list: &[tl::NodeHandle]| -> HashMap<tl::NodeHandle, usize> {
            let mut count = 0;
            list.iter()
                .filter(|child| is_li(parser, **child))
                .map(|child| {
                    count += 1;
                    (*child, count)
                })
                .collect()
        };
    let (old_ordinals, fresh_ordinals) = (ordinals(old_parser, old), ordinals(fresh_parser, fresh));
    for &(old_child, fresh_child) in &pairs {
        if old_ordinals
            .get(&old_child)
            .is_some_and(|ordinal| fresh_ordinals.get(&fresh_child) != Some(ordinal))
        {
            shifted.push(old_child);
        }
    }
    pairs
}

fn is_li(parser: &tl::Parser, handle: tl::NodeHandle) -> bool {
    matches!(handle.get(parser), Some(tl::Node::Tag(tag)) if tag.name().as_utf8_str().eq_ignore_ascii_case("li"))
}

/// The two nodes' source text is identical (a tag's covers its whole
/// subtree): their content can't differ.
fn same_source(
    old_parser: &tl::Parser,
    old: tl::NodeHandle,
    fresh_parser: &tl::Parser,
    fresh: tl::NodeHandle,
) -> bool {
    match (old.get(old_parser), fresh.get(fresh_parser)) {
        (Some(tl::Node::Tag(old)), Some(tl::Node::Tag(fresh))) => {
            old.raw().as_bytes() == fresh.raw().as_bytes()
        }
        (Some(tl::Node::Raw(old)), Some(tl::Node::Raw(fresh))) => {
            old.as_bytes() == fresh.as_bytes()
        }
        (Some(tl::Node::Comment(old)), Some(tl::Node::Comment(fresh))) => {
            old.as_bytes() == fresh.as_bytes()
        }
        _ => false,
    }
}

/// Same tag name (case-insensitive) and the same attributes by name and
/// raw value (attribute order is not semantic in HTML).
fn tag_equal(old: &tl::HTMLTag, fresh: &tl::HTMLTag) -> bool {
    if old.raw().as_bytes() == fresh.raw().as_bytes() {
        return true;
    }
    if !old
        .name()
        .as_utf8_str()
        .eq_ignore_ascii_case(&fresh.name().as_utf8_str())
    {
        return false;
    }
    let (old_attributes, fresh_attributes) = (old.attributes(), fresh.attributes());
    if old_attributes.iter().count() != fresh_attributes.iter().count() {
        return false;
    }
    old_attributes
        .iter()
        .all(|(name, value)| match fresh_attributes.get(name.as_ref()) {
            Some(Some(bytes)) => value.as_ref().is_some_and(|cow| *bytes == **cow),
            Some(None) => value.is_none(),
            None => false,
        })
}

/// How much collection work the tree represents: a fresh spec counts
/// itself plus its children; a reused (cached) subtree counts once — its
/// nodes were neither cascaded nor re-collected.
pub(super) fn spec_count(specs: &[SpecNode]) -> usize {
    let mut count = 0;
    let mut stack = vec![specs];
    while let Some(level) = stack.pop() {
        for node in level {
            count += 1;
            if let SpecNode::Fresh(spec) = node {
                stack.push(&spec.children);
            }
        }
    }
    count
}

/// A node that produced a spec → its position in `specs`, packed into one
/// flat [`SpecTable`] without per-node `Vec<usize>` allocations.
pub(super) fn spec_table(specs: &[SpecNode], capacity_hint: usize) -> SpecTable {
    let mut entries = HashMap::with_capacity(capacity_hint);
    let mut pool = Vec::with_capacity(capacity_hint.saturating_mul(2));
    let mut prefix: Vec<usize> = Vec::with_capacity(16);
    // Iterative DFS with an explicit (slice, next_index) stack reusing one
    // `prefix` buffer across the entire tree.
    let mut stack: Vec<(&[SpecNode], usize)> = vec![(specs, 0)];
    while let Some((level, next)) = stack.last_mut() {
        let index = *next;
        if index >= level.len() {
            stack.pop();
            prefix.pop();
            continue;
        }
        *next += 1;
        let spec = level[index].spec();
        prefix.push(index);
        if let Some(handle) = spec.handle
            && let (Ok(start), Ok(len)) = (u32::try_from(pool.len()), u16::try_from(prefix.len()))
        {
            pool.extend_from_slice(&prefix);
            entries.insert(handle, (start, len));
        }
        if !spec.children.is_empty() {
            stack.push((&spec.children, 0));
        } else {
            prefix.pop();
        }
    }
    SpecTable { entries, pool }
}

impl SkeletonPass<'_> {
    /// The cached spec of the paired old node. The handles inside it point
    /// into the previous document; the build remaps them up front (see
    /// [`remap_spec_handles`]), so the `Arc` is handed on as is.
    pub(super) fn reuse(&self, spec: &Arc<NodeSpec>, items: &mut Vec<Item>) {
        self.reused.set(self.reused.get() + 1);
        items.push(Item::Cached(Arc::clone(spec)));
    }

    /// The cached spec of a paired old node, without reusing it: ADR
    /// 0029's scoping reads its stored inherited style to decide whether
    /// a re-collected element's children must re-cascade.
    pub(super) fn cached_spec(&self, old: tl::NodeHandle) -> Option<&Arc<NodeSpec>> {
        let path = self.table.get(&old)?;
        spec_rc_at(self.specs, path)
    }
}

/// The spec at `path`: the first index addresses a top-level spec, each
/// following index a container's child.
fn spec_rc_at<'a>(specs: &'a [SpecNode], path: &[usize]) -> Option<&'a Arc<NodeSpec>> {
    let (first, rest) = path.split_first()?;
    let mut current = specs.get(*first)?.spec();
    for &index in rest {
        current = current.children.get(index)?.spec();
    }
    Some(current)
}

/// Rewrites every DOM handle in the cached specs to the fresh document's
/// counterpart (a clean subtree's nodes are all paired, so every lookup
/// succeeds). Runs up front, when the skeleton's `Arc`s are exclusively
/// held: the reused specs are then handed on with current handles, and the
/// entities' `DomNode`s never go stale.
pub(super) fn remap_spec_handles(
    specs: &mut [SpecNode],
    reverse: &HashMap<tl::NodeHandle, tl::NodeHandle>,
) {
    let remapped = |handle: &mut Option<tl::NodeHandle>| {
        if let Some(handle) = handle.as_mut()
            && let Some(new) = reverse.get(handle)
        {
            *handle = *new;
        }
    };
    let mut stack = vec![specs];
    while let Some(level) = stack.pop() {
        for node in level {
            let spec = match node {
                SpecNode::Fresh(spec) | SpecNode::Cached(spec) => spec,
            };
            let Some(spec) = Arc::get_mut(spec) else {
                // Shared with a previous frame's items (impossible: they
                // are dropped with the build); leave the handle stale.
                continue;
            };
            remapped(&mut spec.handle);
            remapped(&mut spec.window_key);
            for run in spec.text.iter_mut().flat_map(|text| &mut text.spans) {
                if let Some(link) = &mut run.link {
                    let mut handle = Some(link.handle);
                    remapped(&mut handle);
                    link.handle = handle.unwrap_or(link.handle);
                }
            }
            stack.push(&mut spec.children);
        }
    }
}
