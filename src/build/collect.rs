//! DOM collection walk: turns a parsed `tl::VDom` + translations + styles into an `Item` tree.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;

use crate::cascade::{
    self, Ancestor, ElementState, GridNames, ListStyleSpec, Position, Pseudo, SiblingLink,
    SiblingList, WhiteSpaceSpec,
};
use crate::custom_elements::{self, CustomElement};
use crate::focus::{self, Focusable};
use crate::html::HtmlElement;
use crate::signals::{self, SignalBinding};
use crate::template::decode_attribute;
#[cfg(feature = "text-input")]
use crate::template::decode_text;

use super::skeleton::SkeletonPass;
use super::spec::{NodeSpec, item_shell_reactive};
#[cfg(feature = "text-input")]
use super::style::faded;
use super::style::{BoxStyle, Style, Styler, element_of};
use super::text::{Run, RunExtras, finish_runs, push_content_runs, push_runs};
use super::window::{
    CursorFrame, WindowCtx, children_are_opaque, coalesce_spacers, column_height, spec_has_spacer,
};

/// User content nested deeper than this is dropped with a warning. The
/// build's walks are iterative (an explicit work stack: the document's
/// depth costs heap, not stack), so this caps what's *downstream* of
/// them: Bevy's layout recurses per tree level (taffy), and pathological
/// fan-out (entities, spans, specs) stays bounded. Browsers parse far
/// deeper; this only bounds pathological documents.
pub(super) const MAX_DOM_DEPTH: usize = 100;

/// Elements that become column nodes holding their children's nodes (so CSS
/// box properties and `HtmlElements` reach them).
pub(super) const CONTAINERS: &[&str] = &[
    "div",
    "section",
    "article",
    "header",
    "footer",
    "main",
    "nav",
    "aside",
    "ul",
    "ol",
    "blockquote",
    "figure",
    "form",
    // ADR 0028: tables map onto the flex model — the table/sections are
    // columns, a row is a row, the cells are containers. Not CSS's table
    // layout (no col/row spans, no column sizing); a documented
    // approximation (the flex rows/columns).
    "table",
    "tbody",
    "thead",
    "tfoot",
    "caption",
    "tr",
    "td",
    "th",
    // ADR 0041: a replaced element — a leaf node (children never walked)
    // whose source the app binds by name (`canvas.rs`).
    "canvas",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum BlockKind {
    Heading,
    Paragraph,
    ListItem,
    Preformatted,
    /// `<button>`: a block carrying its bindings; `type="submit"` submits
    /// the enclosing form.
    Button,
}

#[derive(Clone)]
pub(super) struct Block {
    pub(super) kind: BlockKind,
    /// `<button type="submit">`: clicking submits the enclosing form.
    pub(super) submit: bool,
    /// `None` for anonymous loose text.
    pub(super) element: Option<HtmlElement>,
    /// The element's `data-on-*` hooks.
    pub(super) signals: Vec<SignalBinding>,
    /// Focusability from `tabindex` / `data-on-click` / `autofocus`.
    pub(super) focus: Option<Focusable>,
    /// The `is` definition to run on the spawned element.
    pub(super) custom: Option<CustomElement>,
    /// The DOM node, for `:hover`/`:active` restyles.
    pub(super) handle: Option<tl::NodeHandle>,
    /// ADR 0031: the windowing model's key (the element's or the raw
    /// text node's handle) — present even where `handle` is not
    /// (anonymous blocks carry no `DomNode`).
    pub(super) key: Option<tl::NodeHandle>,
    /// The element's computed (inherited) style: the children's inherited
    /// base (ADR 0029's scoping compares it with the cached spec's).
    pub(super) style: Style,
    /// ADR 0029: a pseudo-referencing selector could match this element
    /// or its content — an interaction flip on it or an ancestor may
    /// change its style.
    pub(super) pseudo_reactive: bool,
    /// ADR 0027: the `li`'s marker text (its own computed
    /// `list-style-type` with the parent's counter); `None` for non-list
    /// blocks.
    pub(super) marker: Option<String>,
    /// ADR 0028: the block's resolved `white-space` (the tag's UA default
    /// applied: the `pre` tag preserves and doesn't wrap).
    pub(super) white_space: WhiteSpaceSpec,
    pub(super) boxed: BoxStyle,
    pub(super) runs: Vec<Run>,
}

impl Block {
    /// An anonymous paragraph block (loose text, standalone `<img>`/`<svg>`,
    /// debug outline, or render error).
    pub(super) fn anonymous(
        style: Style,
        key: Option<tl::NodeHandle>,
        white_space: WhiteSpaceSpec,
        pseudo_reactive: bool,
        runs: Vec<Run>,
    ) -> Self {
        Self {
            kind: BlockKind::Paragraph,
            submit: false,
            element: None,
            signals: Vec::new(),
            focus: None,
            custom: None,
            handle: None,
            key,
            style,
            pseudo_reactive,
            marker: None,
            white_space,
            boxed: BoxStyle::default(),
            runs,
        }
    }

    /// A single-run anonymous plain-text paragraph (debug outline or render error).
    pub(super) fn plain_text(style: Style, text: String) -> Self {
        let run = Run {
            text,
            style: style.clone(),
            extras: RunExtras::default(),
            image: None,
        };
        Self::anonymous(style, None, WhiteSpaceSpec::Normal, false, vec![run])
    }
}

/// Shared element identity, styling, and reactivity metadata for containers
/// and text inputs.
#[derive(Clone)]
pub(super) struct ElementMeta {
    pub(super) element: HtmlElement,
    pub(super) handle: Option<tl::NodeHandle>,
    pub(super) signals: Vec<SignalBinding>,
    /// Focusability from `tabindex` / `data-on-click` / `autofocus`.
    pub(super) focus: Option<Focusable>,
    /// The `is` definition to run on the spawned element.
    pub(super) custom: Option<CustomElement>,
    /// Box properties, computed with the element's interaction state.
    pub(super) boxed: BoxStyle,
    /// The element's computed style: the children's inherited base
    /// (ADR 0029's scoping compares it with the cached spec's); also
    /// carries `pointer_events` and `size` (for `EmSize`).
    pub(super) style: Style,
    /// ADR 0029: a pseudo-referencing selector could match this element or
    /// something inside it.
    pub(super) pseudo_reactive: bool,
    /// ADR 0031: collected for a windowed build — its entity carries a
    /// `WindowKey` (only windowed UIs' entities are measured).
    pub(super) keyed: bool,
}

/// An editable text field (ADR 0016): the initial text plus the cascade's
/// text styling (the widget's `EditableText` requires `TextFont`/`TextColor`,
/// whose cascade values the field's text styles with).
#[cfg(feature = "text-input")]
#[derive(Clone)]
pub(super) struct TextInputSpec {
    pub(super) initial: String,
    pub(super) font: TextFont,
    pub(super) color: Color,
    /// The text cursor's color: `caret-color`, by default the text color.
    pub(super) caret: Color,
    /// The form identity: submissions collect the value under this name.
    pub(super) name: Option<String>,
    /// The `maxlength` attribute: the widget ignores edits past it (its
    /// own `set_text` still writes longer text — the app's value wins).
    pub(super) max_characters: Option<usize>,
    /// A `<textarea>`: Enter inserts a newline (Bevy's `allow_newlines`) and
    /// long lines soft-wrap at the field's width; an `<input>` is one line.
    pub(super) multiline: bool,
    /// The field's height in lines when CSS leaves it `auto`: a textarea's
    /// `rows` (HTML's default 2, clamped to [`MAX_TEXTAREA_ROWS`]), one for
    /// an input — Bevy's `visible_lines`.
    pub(super) rows: f32,
}

#[cfg(feature = "text-input")]
impl TextInputSpec {
    /// The widget's state for this field: the initial text, the cursor at
    /// its end, and the field's settings.
    pub(super) fn editable_text(&self) -> bevy::text::EditableText {
        let mut text = bevy::text::EditableText::new(self.initial.clone());
        text.max_characters = self.max_characters;
        text.allow_newlines = self.multiline;
        text.visible_lines = Some(self.rows);
        text
    }

    /// The cursor and selection look. Bevy draws a field's cursor and
    /// selection only when it has a `TextCursorStyle`, and nothing adds
    /// one by default; Bevy's own default cursor color is a dark slate.
    pub(super) fn cursor_style(&self) -> bevy::text::TextCursorStyle {
        bevy::text::TextCursorStyle {
            color: self.caret,
            ..default()
        }
    }
}

/// The most `rows` a `<textarea>` takes: the attribute is template input
/// (ADR 0044), and its lines become the field's height.
#[cfg(feature = "text-input")]
pub(super) const MAX_TEXTAREA_ROWS: f32 = 500.0;

/// A `<textarea>`'s initial value: its text content, character references
/// decoded, with the newline right after the start tag dropped (HTML's
/// rule, so `<textarea>\nText</textarea>` starts with "Text").
#[cfg(feature = "text-input")]
fn textarea_text(tag: &tl::HTMLTag, parser: &tl::Parser) -> String {
    let raw = tag.inner_text(parser);
    let text = decode_text(raw.as_ref());
    let text = text
        .strip_prefix("\r\n")
        .or_else(|| text.strip_prefix('\n'))
        .unwrap_or(&text);
    text.to_owned()
}

/// A node to spawn: a text block, a container of further items, a widget, a
/// windowing spacer, or a reused cached spec.
#[derive(Clone)]
pub(super) enum Item {
    Block(Block),
    /// ADR 0031: a culled subtree stands in as an invisible fixed height.
    Spacer {
        /// The subtree's last measured outer height (vertical margins +
        /// border box). Deliberately no model key: the coalesced run's
        /// height is a derived sum, never a member's.
        height: f32,
        /// How far below the run's top its members reach into a scroll
        /// range (`None`: not at all) — what the spacer node must reach
        /// too: taffy's scrollable overflow takes each child's border box
        /// or its visible overflow, never its margins, and nothing from an
        /// empty box. A spacer as tall as the run scrolled a trailing
        /// margin into the range, and one standing in for overflowing text
        /// cut it out (bug_0222).
        reach: Option<f32>,
        /// The containing column's row gap: coalescing k culled siblings
        /// into one spacer must keep the k − 1 gaps between them (one
        /// node gets one gap in the column, not k — bug_0151: the band
        /// rose by the dropped gaps and left the viewport).
        gap: f32,
    },
    Container {
        meta: Box<ElementMeta>,
        children: Vec<Item>,
    },
    /// A `<input type="text">` or a `<textarea>` (the `text-input` feature).
    #[cfg(feature = "text-input")]
    TextInput {
        meta: Box<ElementMeta>,
        value: TextInputSpec,
    },
    /// ADR 0021: a reused subtree — the previous build's spec, handed to
    /// the diff by refcount (its entities already match it).
    Cached(Arc<NodeSpec>),
}

/// Walk context shared by every node.
pub(super) struct Ctx<'a, 'p, 'buf> {
    pub(super) parser: &'p tl::Parser<'buf>,
    /// Translations by node of `parser`'s document (empty inside a
    /// translation: its markup isn't localized again).
    pub(super) localized: &'a HashMap<tl::NodeHandle, Result<String, String>>,
    /// The elements' `:hover`/`:active` state by DOM node (`None` inside a
    /// translation: fragment handles index the fragment, not the document).
    pub(super) states: Option<&'a HashMap<tl::NodeHandle, Pseudo>>,
    /// The translated fragments' element states, keyed by the translated
    /// element's own DOM handle: a fragment re-parses per build, so its
    /// spans' `DomNode` handles index the fragment, not the document.
    pub(super) fragments: Option<&'a HashMap<tl::NodeHandle, HashMap<tl::NodeHandle, Pseudo>>>,
    pub(super) styler: &'a Styler<'a>,
    /// Inside a translation: the source element's `data-l10n-name`
    /// descendants, each usable once (fluent-dom's named overlays).
    pub(super) named: Option<&'a RefCell<Vec<(String, HtmlElement)>>>,
    /// ADR 0021: the previous build's tree, when this build may reuse its
    /// clean subtrees. `None` inside a translation (fragments are rebuilt).
    pub(super) skeleton: Option<&'a SkeletonPass<'a>>,
    /// ADR 0028: the handles holding or containing the focus
    /// (`:focus-within`). Empty inside a translation.
    pub(super) focus_within: &'a HashSet<tl::NodeHandle>,
    /// The `var(--name)` names every parsed inline `style` references.
    /// Fragments collect into their own set and merge it into the parent's
    /// accumulator when `walk_translation` returns (review_0003 G30).
    /// Feeds the frame's vars hash: a context change must restyle elements
    /// whose *inline* styles use the variable.
    pub(super) inline_vars: RefCell<BTreeSet<String>>,
    /// ADR 0031: the windowing state — `None` inside a translation
    /// (translated subtrees are never culled; their items come from a
    /// per-build fragment whose heights aren't in the model).
    pub(super) window: Option<WindowCtx<'a>>,
}

impl Ctx<'_, '_, '_> {
    /// ADR 0031: cull `handle`'s subtree at `y` — only when its stored
    /// height still holds. A subtree whose content changed (not clean in
    /// the pairing) keeps its old height in the model until it
    /// materializes; culled by it, an above-band change left the spacer
    /// wrong and displaced every visible row (bug_0161, found by the
    /// windowing property). It builds for one frame instead, is measured,
    /// and the measurement's rebuild culls it again.
    /// The refused cull flags the band stale: the next frame rebuilds
    /// once (its document is unchanged, everything is clean) and culls
    /// it — a refused subtree whose height didn't change gives the
    /// measurement no news, and would otherwise stay built.
    fn cull(&self, win: &WindowCtx, frame: usize, y: f32, handle: tl::NodeHandle) -> Option<Item> {
        let spacer = win.culled(frame, y, handle)?;
        if let Some(skeleton) = self.skeleton
            && !skeleton
                .pairing
                .get(&handle)
                .is_some_and(|old| skeleton.clean.contains(old))
        {
            win.stale.set(true);
            return None;
        }
        Some(spacer)
    }

    /// The element `tag` is styled as. In a translation, a `data-l10n-name`
    /// element takes the source element of that name (tag, id, classes);
    /// `None` when there is no unused one of the same tag — its content is
    /// then plain text, as in fluent-dom.
    pub(super) fn element(&self, tag: &tl::HTMLTag) -> Option<HtmlElement> {
        let element = element_of(tag);
        let (Some(named), Some(name)) =
            (self.named, tag.attributes().get("data-l10n-name").flatten())
        else {
            return Some(element);
        };
        let name = decode_attribute(name.as_utf8_str());
        let mut named = named.borrow_mut();
        let index = named.iter().position(|(source, _)| *source == name)?;
        if named[index].1.tag != element.tag {
            return None;
        }
        Some(named.remove(index).1)
    }
}

/// The empty focus-within set for translation fragments (fragments don't
/// carry the document's focus handles).
static EMPTY_FOCUS_WITHIN: HashSet<tl::NodeHandle> = HashSet::new();

/// Walks the markup of `source`'s translation with `walk` (a fragment
/// context with `source`'s named elements), merging any inline `var()`
/// references from the fragment back into `ctx.inline_vars`. `false` when
/// `source` has no translation, or it doesn't parse: the caller walks the
/// own content.
pub(super) fn walk_translation(
    ctx: &Ctx,
    handle: tl::NodeHandle,
    source: &tl::HTMLTag,
    walk: impl FnOnce(&Ctx, &[tl::NodeHandle]),
) -> bool {
    let Some(Ok(translation)) = ctx.localized.get(&handle) else {
        return false;
    };
    // bug_0185: `<br/>` in a translation, as in a document.
    let translation = &*crate::template::normalize_self_closing(translation);
    let Ok(fragment) = tl::parse(translation, tl::ParserOptions::default()) else {
        return false;
    };
    let named: Vec<(String, HtmlElement)> = source
        .children()
        .all(ctx.parser)
        .iter()
        .filter_map(|node| {
            let tag = node.as_tag()?;
            let name = tag.attributes().get("data-l10n-name").flatten()?;
            Some((
                decode_attribute(name.as_utf8_str()).into_owned(),
                element_of(tag),
            ))
        })
        .collect();
    let named = RefCell::new(named);
    // Fragment handles index the fragment, not the source document — the
    // fragment gets its own states (collected per translated element by
    // `build_html_ui`), and no translations of its own.
    let unlocalized = HashMap::default();
    let fragment_ctx = Ctx {
        parser: fragment.parser(),
        localized: &unlocalized,
        states: ctx.fragments.and_then(|fragments| fragments.get(&handle)),
        fragments: None,
        styler: ctx.styler,
        named: Some(&named),
        focus_within: &EMPTY_FOCUS_WITHIN,
        skeleton: None,
        inline_vars: RefCell::default(),
        // Translated subtrees are never culled (their items come from a
        // per-build fragment the model doesn't track).
        window: None,
    };
    walk(&fragment_ctx, fragment.children());
    // The fragment's inline-var names feed the parent's accumulator
    // (review_0003 G30): translations rebuild only when a tracked change
    // fires, so an untracked change never restyled them.
    ctx.inline_vars
        .borrow_mut()
        .extend(fragment_ctx.inline_vars.into_inner());
    true
}

/// Whether `element` is a form whose `data-on-submit` names a signal. A
/// blank name binds nothing (`signal_bindings` skips it), so its buttons
/// must not become submit buttons — they swallowed the enclosing
/// wrapper's click and emitted nothing (review_0003 G12).
fn form_submits(element: &HtmlElement) -> bool {
    element.tag == "form"
        && element
            .data("on-submit")
            .is_some_and(|name| !name.trim().is_empty())
}

/// Whether a `<button>` submits its form: HTML's `type` is an enumerated
/// attribute whose missing *and* invalid value default is `submit`, so
/// every value but `button` and `reset` submits (review_0003 G16: a
/// misspelt `type="sbumit"` did nothing).
fn button_submits(tag: &tl::HTMLTag) -> bool {
    tag.attributes()
        .get("type")
        .flatten()
        .map(|kind| kind.as_utf8_str())
        .is_none_or(|kind| {
            !(kind.eq_ignore_ascii_case("button") || kind.eq_ignore_ascii_case("reset"))
        })
}

/// Whether an `<input>` is a text field: HTML's missing *and* invalid
/// `type` default is `text`, so only the other known types build no field
/// (review_0003 G36: `type=""` or a misspelt type built nothing).
#[cfg(feature = "text-input")]
fn input_is_text(tag: &tl::HTMLTag) -> bool {
    const OTHER_TYPES: [&str; 21] = [
        "hidden",
        "search",
        "tel",
        "url",
        "email",
        "password",
        "date",
        "month",
        "week",
        "time",
        "datetime-local",
        "number",
        "range",
        "color",
        "checkbox",
        "radio",
        "file",
        "submit",
        "image",
        "reset",
        "button",
    ];
    tag.attributes().get("type").flatten().is_none_or(|kind| {
        let kind = kind.as_utf8_str();
        !OTHER_TYPES
            .iter()
            .any(|other| kind.eq_ignore_ascii_case(other))
    })
}

/// Warns once per process when content is dropped for its depth.
fn warn_overdepth() {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        warn!("document nesting deeper than {MAX_DOM_DEPTH} elements: deeper content is dropped");
    }
}

#[cfg_attr(feature = "hotpath", hotpath::measure)]
#[allow(clippy::too_many_arguments)]
pub(super) fn collect_items(
    dom: &tl::VDom,
    localized: &HashMap<tl::NodeHandle, Result<String, String>>,
    states: Option<&HashMap<tl::NodeHandle, Pseudo>>,
    fragments: &HashMap<tl::NodeHandle, HashMap<tl::NodeHandle, Pseudo>>,
    focus_within: &HashSet<tl::NodeHandle>,
    styler: &Styler,
    root: Style,
    grid: Option<&GridNames>,
    skeleton: Option<&SkeletonPass>,
    window: Option<WindowCtx>,
) -> (Vec<Item>, Vec<String>) {
    let ctx = Ctx {
        parser: dom.parser(),
        localized,
        states,
        fragments: Some(fragments),
        styler,
        named: None,
        skeleton,
        inline_vars: RefCell::default(),
        focus_within,
        window,
    };
    let mut items = Vec::new();
    // The document's own top level: walked-through roots (`html`,
    // `body`, unknown tags) are collected like any element, so their style
    // and their place in selectors hold (an unwrap that skipped them lost
    // `body { … }` and `body > p` for every document — bug_0172). For the
    // window they pass the root cursor through to their children.
    let roots = dom.children();
    // ADR 0028: the top-level elements' positions (1-based, of all and
    // same-tag), computed only when the sheet's selectors read them.
    let positions = sibling_positions(roots, &ctx);
    let siblings_list = sibling_list(roots, &positions, &ctx);
    // ADR 0031: the document's cursor frame starts at the root's content
    // top (its own box is the root rule's, outside the walk).
    let root_frame = ctx.window.as_ref().map(|win| {
        win.frames.borrow_mut().push(CursorFrame {
            y: std::cell::Cell::new(0.0),
            gap: win.default_gap,
            valid: std::cell::Cell::new(true),
        });
        win.frames.borrow().len() - 1
    });
    // The roots advance the document cursor like any container's
    // children (an unknown height leaves the rest invalid).
    let mut cursor = 0.0;
    let root_estimate = ctx.window.as_ref().and_then(|win| win.estimate(roots));
    let empty_chain = Rc::new(Vec::new());
    for handle in roots {
        // Raw roots (a whitespace-only page's text, say) collect too —
        // with no position (they aren't elements to match).
        let position = positions.get(handle).copied().unwrap_or_default();
        let advance = ctx.window.as_ref().and_then(|win| {
            // The ROOT frame's gap: materialized containers push their
            // own frames, so `last()` was the previous row's `gap`, not
            // the document's (bug_0151).
            let gap = root_frame
                .and_then(|frame| win.frames.borrow().get(frame).map(|frame| frame.gap))
                .unwrap_or(0.0);
            column_height(&ctx, win, *handle, gap, 0)
                .or_else(|| win.estimate_for(*handle, root_estimate, gap))
        });
        collect_node(
            &ctx,
            *handle,
            &root,
            &mut items,
            Rc::clone(&empty_chain),
            grid,
            0,
            position,
            siblings_list.as_ref().map(Rc::clone),
            root_frame.map(|frame| (frame, cursor)),
        );
        match advance {
            Some(step) => cursor += step,
            // No height and no estimate (no measured sibling, or an
            // element the cursor can't place) invalidates the cursor.
            None => {
                if let Some(frame) = root_frame {
                    ctx.window.as_ref().unwrap().frames.borrow()[frame]
                        .valid
                        .set(false);
                }
            }
        }
    }
    (items, ctx.inline_vars.into_inner().into_iter().collect())
}

/// ADR 0028: an element's `Ancestor` (the sibling lists' entry): its
/// tag/id/classes, the submit marker, and its interaction state.
fn ancestor_of(
    handle: tl::NodeHandle,
    ctx: &Ctx,
    positions: &HashMap<tl::NodeHandle, Position>,
) -> Option<Ancestor> {
    match handle.get(ctx.parser) {
        Some(tl::Node::Tag(tag)) => {
            let element = element_of(tag);
            let state = ctx
                .states
                .and_then(|states| states.get(&handle))
                .copied()
                .unwrap_or_default();
            Some(ancestor_from(
                element,
                state,
                positions.get(&handle).copied().unwrap_or_default(),
            ))
        }
        _ => None,
    }
}

/// An element as an [`Ancestor`]: everything a compound in an ancestor
/// or sibling position reads (review_0005 I07: dataset and position
/// too).
pub(super) fn ancestor_from(element: HtmlElement, pseudo: Pseudo, position: Position) -> Ancestor {
    let submit = form_submits(&element);
    Ancestor {
        submit,
        tag: element.tag,
        id: element.id,
        classes: element.classes,
        pseudo,
        dataset: (!element.dataset.is_empty()).then(|| Rc::new(element.dataset)),
        position,
        link: SiblingLink::default(),
    }
}

/// The children's full structural states (positions and preceding
/// siblings): the inline run walk's input, where every child is matched
/// in place.
pub(super) fn sibling_states(
    handles: &[tl::NodeHandle],
    ctx: &Ctx,
) -> HashMap<tl::NodeHandle, ElementState> {
    if !ctx.styler.styles.reads().sibling_dependent() {
        return HashMap::default();
    }
    let positions = sibling_positions(handles, ctx);
    if positions.is_empty() {
        return HashMap::default();
    }
    let list = sibling_list(handles, &positions, ctx);
    let mut out = HashMap::with_capacity(positions.len());
    for (handle, position) in &positions {
        let state = ElementState {
            previous_siblings: list
                .as_ref()
                .map(|list| list.preceding(position.tag_index.saturating_sub(1))),
            ..ElementState::at(*position)
        };
        out.insert(*handle, state);
    }
    out
}

/// One parent's element children as a shared sibling list (ADR 0028:
/// the sibling combinators' input; each child views its prefix).
/// Skipped when the stylesheet has no `+`/`~` combinators.
fn sibling_list(
    handles: &[tl::NodeHandle],
    positions: &HashMap<tl::NodeHandle, Position>,
    ctx: &Ctx,
) -> Option<Rc<SiblingList>> {
    if !ctx.styler.styles.reads().siblings() || positions.is_empty() {
        return None;
    }
    Some(SiblingList::new(
        handles
            .iter()
            .filter_map(|handle| ancestor_of(*handle, ctx, positions))
            .collect(),
    ))
}

/// ADR 0028: each element child's structural position — its 1-based
/// index among the parent's element children (all, and of the same tag)
/// with both counts (the `:nth-child`/`:nth-of-type` inputs), whether it
/// holds the focus (`:focus-within`) and whether it is `:empty`. Only
/// element handles appear. Linear: the names are read once and the
/// total counted once (review_0005 I03: it was recounted per child).
/// Skipped when the stylesheet has no sibling or structural selectors.
fn sibling_positions(handles: &[tl::NodeHandle], ctx: &Ctx) -> HashMap<tl::NodeHandle, Position> {
    if !ctx.styler.styles.reads().sibling_dependent() {
        return HashMap::default();
    }
    let tags: Vec<(tl::NodeHandle, &tl::HTMLTag)> = handles
        .iter()
        .filter_map(|handle| match handle.get(ctx.parser) {
            Some(tl::Node::Tag(tag)) => Some((*handle, tag)),
            _ => None,
        })
        .collect();
    if tags.is_empty() {
        return HashMap::default();
    }
    let names: Vec<String> = tags
        .iter()
        .map(|(_, tag)| tag.name().as_utf8_str().to_ascii_lowercase())
        .collect();
    let mut totals: HashMap<&str, usize> = HashMap::default();
    for name in &names {
        *totals.entry(name.as_str()).or_default() += 1;
    }
    let mut seen: HashMap<&str, usize> = HashMap::default();
    let mut out = HashMap::with_capacity(tags.len());
    for (index, ((handle, tag), name)) in tags.iter().zip(&names).enumerate() {
        let type_index = {
            let seen = seen.entry(name.as_str()).or_default();
            *seen += 1;
            *seen
        };
        out.insert(
            *handle,
            Position {
                tag_index: index + 1,
                tag_count: tags.len(),
                type_index,
                type_count: totals[name.as_str()],
                focus_within: ctx.focus_within.contains(handle),
                // `:empty`: no children at all (comments don't count).
                empty: !tag
                    .children()
                    .top()
                    .iter()
                    .any(|child| !matches!(child.get(ctx.parser), Some(tl::Node::Comment(_)))),
            },
        );
    }
    out
}

/// Checks whether a clean element can reuse its cached spec from the
/// previous build (ADR 0021, ADR 0029, ADR 0031), pushing the cached item
/// and narrowing the windowing slack if so.
#[allow(clippy::too_many_arguments)]
fn try_reuse_cached(
    ctx: &Ctx,
    handle: tl::NodeHandle,
    inherited_changed: bool,
    ancestor_flipped: bool,
    culled_now: bool,
    window: Option<(usize, f32)>,
    items: &mut Vec<Item>,
) -> bool {
    let Some(skeleton) = ctx.skeleton else {
        return false;
    };
    if skeleton.full_style || inherited_changed || culled_now {
        return false;
    }
    let Some(&old) = skeleton.pairing.get(&handle) else {
        return false;
    };
    if !skeleton.clean.contains(&old) || skeleton.flipped.contains(&old) {
        return false;
    }
    let Some(cached) = skeleton.cached_spec(old) else {
        return false;
    };
    if ancestor_flipped && cached.pseudo_reactive {
        return false;
    }
    // ADR 0031: a coalesced spacer never reuses — its run's membership shifts
    // with the band, so its height would be stale. A full spec reuses only
    // while its subtree stays materialized.
    if cached.spacer.is_some() {
        return false;
    }
    // ADR 0031 (review_0006 J04): a cached subtree carries the culling of the
    // band it was built under. It reuses only when no descendant would cull
    // differently now: it has WindowKeys, holds no spacer, and lies wholly
    // inside the band.
    if let Some(win) = ctx.window.as_ref() {
        if cached.window_key.is_none()
            || spec_has_spacer(cached)
            || window.is_some_and(|(frame, y)| !win.inside(frame, y, handle))
        {
            return false;
        }
    }
    skeleton.reuse(cached, items);
    if let (Some(win), Some((frame, y))) = (ctx.window.as_ref(), window) {
        win.note_reused(frame, y, handle);
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn collect_node(
    ctx: &Ctx,
    handle: tl::NodeHandle,
    inherited: &Style,
    items: &mut Vec<Item>,
    chain: Rc<Vec<Ancestor>>,
    grid: Option<&GridNames>,
    depth: usize,
    position: Position,
    siblings: Option<Rc<SiblingList>>,
    window: Option<(usize, f32)>,
) {
    struct Open {
        meta: Box<ElementMeta>,
        start: usize,
    }
    enum Task {
        Node {
            handle: tl::NodeHandle,
            inherited: Style,
            chain: Rc<Vec<Ancestor>>,
            grid: Option<GridNames>,
            depth: usize,
            inherited_changed: bool,
            ancestor_flipped: bool,
            li_index: Option<usize>,
            position: Position,
            siblings: Option<Rc<SiblingList>>,
            list_kind: ListStyleSpec,
            window: Option<(usize, f32)>,
        },
        Complete(Open),
    }
    let mut stack = vec![Task::Node {
        handle,
        inherited: inherited.clone(),
        chain,
        grid: grid.cloned(),
        depth,
        // The root style's only inputs are the sheet, the fonts and the
        // inline images — every one of them a `full_style` signal — so a
        // build that reuses at all has an unchanged root base.
        inherited_changed: false,
        ancestor_flipped: false,
        li_index: None,
        list_kind: ListStyleSpec::Disc,
        position,
        siblings,
        window,
    }];
    while let Some(task) = stack.pop() {
        let Task::Node {
            handle,
            inherited,
            chain,
            grid,
            depth,
            inherited_changed,
            ancestor_flipped,
            li_index,
            list_kind,
            position,
            siblings,
            window,
        } = task
        else {
            let Task::Complete(Open { mut meta, start }) = task else {
                unreachable!();
            };
            // ADR 0031: consecutive culled children = one spacer.
            let children = coalesce_spacers(items.drain(start..).collect());
            // The container re-cascades on a flip when its own rules or
            // anything inside it could react (ADR 0029).
            meta.pseudo_reactive = meta.pseudo_reactive || children.iter().any(item_shell_reactive);
            items.push(Item::Container { meta, children });
            continue;
        };
        if depth >= MAX_DOM_DEPTH {
            warn_overdepth();
            continue;
        }
        let Some(node) = handle.get(ctx.parser) else {
            continue;
        };
        let tag = match node {
            tl::Node::Tag(tag) => tag,
            tl::Node::Raw(_) => {
                // Anonymous block: inherits the container's style — its
                // `white-space` decides collapsing (ADR 0028).
                let white_space = inherited.white_space.unwrap_or(WhiteSpaceSpec::Normal);

                // ADR 0031: an anonymous block outside the band = its
                // measured height (keyed by the raw text node's handle).
                if let (Some(win), Some((frame, y))) = (ctx.window.as_ref(), window)
                    && let Some(spacer) = ctx.cull(win, frame, y, handle)
                {
                    items.push(spacer);
                    continue;
                }
                let mut runs = Vec::new();
                let mut reactive = false;
                push_runs(
                    ctx,
                    handle,
                    &inherited,
                    RunExtras::default(),
                    &mut runs,
                    Rc::clone(&chain),
                    &mut reactive,
                    ElementState::default(),
                );
                let runs = finish_runs(runs, white_space);
                if !runs.is_empty() {
                    items.push(Item::Block(Block::anonymous(
                        inherited,
                        ctx.window.is_some().then_some(handle),
                        white_space,
                        reactive,
                        runs,
                    )));
                }
                continue;
            }
            tl::Node::Comment(_) => continue,
        };

        let culled_now = ctx
            .window
            .as_ref()
            .zip(window)
            .and_then(|(win, (frame, y))| ctx.cull(win, frame, y, handle));

        if try_reuse_cached(
            ctx,
            handle,
            inherited_changed,
            ancestor_flipped,
            culled_now.is_some(),
            window,
            items,
        ) {
            continue;
        }

        if let Some(spacer) = culled_now {
            items.push(spacer);
            continue;
        }

        let signals = signals::signal_bindings(tag);
        let mut focus = focus::focusable(tag, &signals, false);
        let custom = custom_elements::custom_element(tag);
        let state = ctx
            .states
            .and_then(|states| states.get(&handle))
            .copied()
            .unwrap_or_default();
        let Some(element) = ctx.element(tag) else {
            // Unmatched `data-l10n-name` in a translation: content only.
            for child in tag.children().top().as_slice().iter().copied().rev() {
                stack.push(Task::Node {
                    handle: child,
                    inherited: inherited.clone(),
                    chain: Rc::clone(&chain),
                    grid: None,
                    depth: depth + 1,
                    inherited_changed,
                    ancestor_flipped,
                    li_index: None,
                    list_kind: ListStyleSpec::Disc,
                    position: Position::default(),
                    siblings: None,
                    window: None,
                });
            }
            continue;
        };
        let inline = cascade::inline_style(tag);
        if let Some(inline) = &inline {
            // The parsed tokens' names (non-ASCII and escapes included).
            for name in inline.var_names() {
                ctx.inline_vars.borrow_mut().insert(name);
            }
        }
        // ADR 0028: the parent's siblings list, up to this element (the
        // sibling combinators' input; the parent's task state carries it)
        // — a view, not a copy (review_0005 I03).
        let previous_siblings = siblings
            .as_ref()
            .map(|list| list.preceding(position.tag_index.saturating_sub(1)));
        // This element becomes the nearest ancestor for everything inside
        // it, with its place in the sibling list (ADR 0034: the selector
        // engine counts an ancestor's siblings for its positions).
        let own = Ancestor {
            link: SiblingLink(previous_siblings.clone()),
            ..ancestor_from(element.clone(), state, position)
        };
        // The child chain is shared with every child task (an Rc clone is
        // O(1); a per-child Vec copy made attribute-heavy pages cost
        // O(children x depth) memory, review_0003 G05).
        let child_chain = {
            let mut child_chain = Vec::with_capacity(chain.len() + 1);
            child_chain.push(own);
            child_chain.extend(chain.iter().cloned());
            Rc::new(child_chain)
        };
        // The `<html>` element is what the root style was computed from:
        // re-applying it would square its `opacity`.
        let element_state = ElementState {
            previous_siblings,
            ..ElementState::at(position)
        };
        // Resolve declared CSS properties once and derive both text style and
        // box style from them (avoids querying the cascade twice per element).
        let declared =
            ctx.styler
                .declared(&element, state, inline.as_ref(), &chain, &element_state);
        let style = if element.tag == "html" {
            inherited.clone()
        } else {
            ctx.styler
                .style_from_declared(&element, &inherited, &declared)
        };
        // ADR 0029: the children's inherited base is this element's fresh
        // computed style; it changed when it differs from the cached
        // spec's (the one being replaced — a node without one has no
        // cached children either, so the flag's value is moot).
        let children_inherited_changed = match ctx.skeleton {
            Some(skeleton) => skeleton
                .pairing
                .get(&handle)
                .and_then(|&old| skeleton.cached_spec(old))
                .is_none_or(|cached| cached.style != style),
            None => true,
        };
        // A flipped element makes its whole subtree re-decide from their
        // cached `pseudo_reactive`.
        let child_ancestor_flipped = ancestor_flipped
            || ctx
                .skeleton
                .is_some_and(|skeleton| !skeleton.full_style && skeleton.flipped.contains(&handle));
        let own_reactive = ctx.styler.pseudo_reactive(&element, &chain, &element_state);
        let mut boxed = ctx.styler.box_from_declared(&declared);
        // ADR 0028: the tables' UA-sheet defaults — a `tr` lays its cells
        // out in a row (a declaration wins: `flex-direction` already
        // applies); a `th`'s text is bold.
        if element.tag == "tr" && boxed.layout.flex_direction.is_none() {
            boxed.layout.flex_direction = Some(FlexDirection::Row);
        }
        // ADR 0027: the tag's list-marker default for this element's
        // *children*, before `element` moves into the container's `Open`.
        let child_list_kind = style.list_style.unwrap_or(match element.tag.as_str() {
            "ol" => ListStyleSpec::Decimal,
            _ => ListStyleSpec::Disc,
        });
        // This element's own placement resolves against its parent's grid
        // (named lines and areas); its own template then backs its children's.
        boxed.layout.resolve_names(grid.as_ref());
        let grid_of_own = boxed.layout.grid_names();
        boxed.drawn_outline = boxed.outline(style.color);
        boxed.fade(style.opacity);

        #[cfg(feature = "text-input")]
        if (element.tag == "input" && input_is_text(tag)) || element.tag == "textarea" {
            // An editable text field (ADR 0016): a block with the widget's
            // components; its content is the field's state, not walked markup
            // (a textarea's text is its initial value). HTML inputs are
            // focusable unless `tabindex="-1"`.
            let multiline = element.tag == "textarea";
            focus = focus::focusable(tag, &signals, true);
            let attr = |key: &str| {
                tag.attributes()
                    .get(key)
                    .flatten()
                    .map(|value| decode_attribute(value.as_utf8_str()).into_owned())
            };
            let font = ctx.styler.text_font(&style);
            let color = faded(style.color, style.opacity);
            let caret = faded(style.caret_color.unwrap_or(style.color), style.opacity);
            items.push(Item::TextInput {
                meta: Box::new(ElementMeta {
                    element,
                    handle: Some(handle),
                    signals,
                    focus,
                    custom,
                    boxed,
                    style,
                    pseudo_reactive: own_reactive,
                    keyed: ctx.window.is_some(),
                }),
                value: TextInputSpec {
                    initial: if multiline {
                        textarea_text(tag, ctx.parser)
                    } else {
                        attr("value").unwrap_or_default()
                    },
                    font,
                    color,
                    caret,
                    name: attr("name"),
                    max_characters: tag
                        .attributes()
                        .get("maxlength")
                        .flatten()
                        .and_then(|max| max.as_utf8_str().parse().ok()),
                    multiline,
                    rows: if multiline {
                        attr("rows")
                            .and_then(|rows| rows.trim().parse::<f32>().ok())
                            .filter(|rows| rows.is_finite() && *rows >= 1.0)
                            .map_or(2.0, |rows| rows.floor().min(MAX_TEXTAREA_ROWS))
                    } else {
                        1.0
                    },
                },
            });
            continue;
        }

        // An `<img>` (or inline `<svg>`) directly in a container (raw HTML or
        // Markdown): an anonymous block carrying its image run. (Already
        // checked against `culled_now` above.)
        if element.tag == "img" || (cfg!(feature = "svg") && element.tag == "svg") {
            let mut runs = Vec::new();
            let mut reactive = own_reactive;
            push_runs(
                ctx,
                handle,
                &inherited,
                RunExtras::default(),
                &mut runs,
                child_chain,
                &mut reactive,
                element_state,
            );
            if !runs.is_empty() {
                let white_space = inherited.white_space.unwrap_or(WhiteSpaceSpec::Normal);
                items.push(Item::Block(Block::anonymous(
                    inherited,
                    ctx.window.is_some().then_some(handle),
                    white_space,
                    reactive,
                    runs,
                )));
            }
            continue;
        }

        let is_button = element.tag == "button";
        let kind = match element.tag.as_str() {
            "button" => {
                // HTML buttons are focusable without `data-on-click`.
                focus = focus::focusable(tag, &signals, true);
                BlockKind::Button
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => BlockKind::Heading,
            "p" => BlockKind::Paragraph,
            "li" => BlockKind::ListItem,
            "pre" => BlockKind::Preformatted,
            "head" | "script" | "style" => continue,
            // Containers hold their children's nodes; other elements outside a
            // block (`html`, `body`, unknown tags) are walked through, no node.
            // Either way a translation replaces the children.
            name => {
                let container = CONTAINERS.contains(&name);
                if !container && !signals.is_empty() {
                    debug!(
                        "html signals: <{name}> has data-on-* hooks, but only blocks and \
                         containers become nodes; skipped"
                    );
                }
                if !container && custom.is_some() {
                    debug!(
                        "html custom elements: <{name}> has an is attribute, but only blocks \
                         and containers become nodes; skipped"
                    );
                }
                let start = items.len();
                let is_canvas = name == "canvas";
                // ADR 0041: the attributes' intrinsic size, under CSS.
                if is_canvas {
                    crate::canvas::intrinsic_size(tag, &mut boxed.layout);
                }
                let child_window = if container {
                    ctx.window
                        .as_ref()
                        .zip(window)
                        .and_then(|(win, (parent_frame, own_y))| {
                            // The `Node` this container gets (a column under
                            // its declared layout), decided now (bug_0171).
                            let mut probe = Node {
                                flex_direction: FlexDirection::Column,
                                ..default()
                            };
                            boxed.layout.apply_to(&mut probe);
                            let opaque = children_are_opaque(&probe);
                            let &(margin_top, _, _) = win.model.heights.get(&handle)?;
                            let gap = boxed.row_gap.unwrap_or(win.default_gap);
                            let top = own_y
                                + margin_top
                                + boxed.border[0].unwrap_or(0.0)
                                + boxed.padding[0].unwrap_or(0.0);
                            win.frame_for(parent_frame, top, gap, opaque)
                                .map(|frame| (frame, own_y))
                        })
                } else {
                    window
                };
                if container {
                    stack.push(Task::Complete(Open {
                        meta: Box::new(ElementMeta {
                            element,
                            handle: Some(handle),
                            signals,
                            focus,
                            custom,
                            boxed,
                            style: style.clone(),
                            pseudo_reactive: own_reactive,
                            keyed: ctx.window.is_some(),
                        }),
                        start,
                    }));
                }
                // ADR 0041: a canvas's content is fallback for browsers
                // without canvas support, which never applies here.
                if is_canvas {
                    continue;
                }
                let translated = walk_translation(ctx, handle, tag, |fragment, nodes| {
                    let positions = sibling_positions(nodes, fragment);
                    let fragment_siblings = sibling_list(nodes, &positions, fragment);
                    for &node in nodes {
                        let position = positions.get(&node).copied().unwrap_or_default();
                        collect_node(
                            fragment,
                            node,
                            &style,
                            items,
                            Rc::clone(&child_chain),
                            grid_of_own.as_ref(),
                            depth + 1,
                            position,
                            fragment_siblings.as_ref().map(Rc::clone),
                            None,
                        );
                    }
                });
                if !translated {
                    let children = tag.children();
                    let children = children.top().as_slice();
                    let positions = sibling_positions(children, ctx);
                    let child_siblings = sibling_list(children, &positions, ctx);
                    let mut li_count = children
                        .iter()
                        .filter(|child| {
                            matches!(
                                child.get(ctx.parser),
                                Some(tl::Node::Tag(tag)) if tag.name().as_utf8_str() == *"li"
                            )
                        })
                        .count();
                    let ys: Vec<f32> = child_window
                        .as_ref()
                        .zip(ctx.window.as_ref())
                        .map(|((frame_idx, own_y), win)| {
                            let frames = win.frames.borrow();
                            let frame = frames.get(*frame_idx).expect("own frame");
                            let mut ys = Vec::with_capacity(children.len());
                            let mut cursor = if container { frame.y.get() } else { *own_y };
                            let estimate = win.estimate(children);
                            for &child in children {
                                ys.push(cursor);
                                match column_height(ctx, win, child, frame.gap, depth + 1)
                                    .or_else(|| win.estimate_for(child, estimate, frame.gap))
                                {
                                    Some(step) => cursor += step,
                                    None => frame.valid.set(false),
                                }
                            }
                            ys
                        })
                        .unwrap_or_default();
                    for (idx, &child) in children.iter().enumerate().rev() {
                        let index = if li_count > 0
                            && matches!(
                                child.get(ctx.parser),
                                Some(tl::Node::Tag(tag)) if tag.name().as_utf8_str() == *"li"
                            ) {
                            let current = li_count;
                            li_count -= 1;
                            Some(current)
                        } else {
                            None
                        };
                        let y = ys.get(idx).copied().unwrap_or(f32::NAN);
                        stack.push(Task::Node {
                            handle: child,
                            inherited: style.clone(),
                            chain: Rc::clone(&child_chain),
                            grid: grid_of_own.clone(),
                            depth: depth + 1,
                            inherited_changed: children_inherited_changed,
                            ancestor_flipped: child_ancestor_flipped,
                            li_index: index,
                            list_kind: child_list_kind,
                            position: positions.get(&child).copied().unwrap_or_default(),
                            siblings: child_siblings.as_ref().map(Rc::clone),
                            window: child_window.as_ref().map(|(frame, _)| (*frame, y)),
                        });
                    }
                }
                continue;
            }
        };
        // Only a submit button *of a form with a submit hook* carries the
        // marker: any button is a submit button in HTML, but outside such
        // a form it has no submit semantics — and `covered_by_deeper`
        // counts the button as bound, which would swallow the enclosing
        // wrapper's click.
        let submit =
            is_button && button_submits(tag) && chain.iter().any(|ancestor| ancestor.submit);
        let mut runs = Vec::new();
        let mut reactive = own_reactive;
        push_content_runs(
            ctx,
            handle,
            tag,
            &style,
            RunExtras::default(),
            &mut runs,
            child_chain,
            &mut reactive,
        );
        // ADR 0028: the block's `white-space` — a declaration beats the
        // `pre` tag's UA default (preserve, no wrap).
        let white_space = style.white_space.unwrap_or(match kind {
            BlockKind::Preformatted => WhiteSpaceSpec::Preserve,
            _ => WhiteSpaceSpec::Normal,
        });
        // ADR 0027: the `li`'s marker — its own computed `list-style-type`,
        // numbered by the parent list's counter.
        let marker = (kind == BlockKind::ListItem).then(|| {
            let list_style = style.list_style.unwrap_or(list_kind);
            match list_style {
                ListStyleSpec::Disc => "• ".to_owned(),
                ListStyleSpec::Circle => "◦ ".to_owned(),
                ListStyleSpec::Square => "▪ ".to_owned(),
                ListStyleSpec::Decimal => li_index.map_or(String::new(), |n| format!("{n}. ")),
                ListStyleSpec::None => String::new(),
            }
        });
        items.push(Item::Block(Block {
            kind,
            element: Some(element),
            handle: Some(handle),
            key: ctx.window.is_some().then_some(handle),
            signals,
            focus,
            custom,
            style,
            pseudo_reactive: reactive,
            marker,
            white_space,
            submit,
            boxed,
            runs: finish_runs(runs, white_space),
        }));
    }
}

#[cfg(test)]
#[path = "../../testing/unit/build/collect.rs"]
mod tests;
