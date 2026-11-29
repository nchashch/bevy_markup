//! Spec tree construction (`Item` → `NodeSpec`/`TextSpec`/`SpanSpec`) and entity-marker types.

use std::sync::Arc;

use bevy::prelude::*;
use bevy::text::{LetterSpacing, LineHeight};

use crate::cascade::{
    CalcExpr, CalcProp, CssPosition, LayoutDecl, LineHeightSpec, OverflowAxisDecl, TextAlignSpec,
    TransitionDecl, WhiteSpaceSpec,
};
use crate::custom_elements::CustomElement;
use crate::focus::Focusable;
use crate::html::HtmlElement;
use crate::signals::SignalBinding;

#[cfg(feature = "text-input")]
use super::collect::TextInputSpec;
use super::collect::{Block, BlockKind, ElementMeta, Item};
use super::style::{BoxStyle, DEFAULT_FONT_SIZE, Style, Styler, faded, rect_over};
use super::text::{ImageRun, LinkRun};

/// The entity's DOM node: lets a restyle look up the element's
/// `:hover`/`:active` state.
#[derive(Component, Clone, Copy, Debug, Deref, PartialEq)]
pub(crate) struct DomNode(pub tl::NodeHandle);

/// The `value` attribute the field's text was last set from: the field's
/// text is app state (the user types into `EditableText`), so a re-render
/// sets it only when the attribute changed.
#[cfg(feature = "text-input")]
#[derive(Component, Debug, Default, Clone, PartialEq)]
pub(super) struct InputValue(pub(super) String);

/// Which of an element's components its stylesheet set (and may therefore
/// take back on a restyle): `BorderColor`, `ZIndex`, `Outline`, `Pickable`
/// and `FixedNode` are also things an app sets itself, so a restyle without
/// the declaration resets only what CSS set. `BorderColor`/`ZIndex` are
/// `Node`'s required components: taking them back means resetting them to
/// their defaults.
#[derive(Component, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CssOwned {
    pub(super) border_color: bool,
    pub(super) z_index: bool,
    pub(super) outline: bool,
    pub(super) pickable: bool,
    pub(super) fixed: bool,
    pub(super) visibility: bool,
}

/// A spec shared into the diff: built this frame (the entity tree must be
/// synced to it), or reused from the previous build (the entities already
/// match it — the diff skips them; see ADR 0021's C-2).
#[derive(Clone)]
pub(super) enum SpecNode {
    Fresh(Arc<NodeSpec>),
    Cached(Arc<NodeSpec>),
}

impl SpecNode {
    pub(super) fn spec(&self) -> &Arc<NodeSpec> {
        match self {
            SpecNode::Fresh(spec) | SpecNode::Cached(spec) => spec,
        }
    }
}

/// What one UI node should be, computed from the item tree, then spawned
/// (`spawn_spec`) or applied onto a matching existing entity (`update_spec`):
/// one description for builds, updates and restyles.
pub(super) struct NodeSpec {
    pub(super) node: Node,
    pub(super) element: Option<HtmlElement>,
    /// The element's `data-on-*` hooks.
    pub(super) signals: Vec<SignalBinding>,
    /// Focusability from `tabindex` / `data-on-click` / `autofocus`.
    pub(super) focus: Option<Focusable>,
    /// The `is` definition to run once spawned (not on restyles).
    pub(super) custom: Option<CustomElement>,
    /// The DOM node, for `:hover`/`:active` restyles.
    pub(super) handle: Option<tl::NodeHandle>,
    /// The element's computed (inherited) style: what its subtree's
    /// inheritance base was at collection (ADR 0029's scoping compares a
    /// re-collected element's fresh style with this to decide whether its
    /// children must re-cascade).
    pub(super) style: Style,
    /// ADR 0029: a pseudo-referencing selector could match this element
    /// or its content (the runs' inline elements included) — an
    /// interaction flip on it or an ancestor may change its style.
    pub(super) pseudo_reactive: bool,
    /// ADR 0027: the node's `overflow: auto` axes (which the promotion
    /// system watches).
    pub(super) auto_scroll: [bool; 2],
    pub(super) background: Option<Color>,
    pub(super) image: Option<ImageNode>,
    pub(super) border_color: Option<BorderColor>,
    pub(super) z_index: Option<ZIndex>,
    pub(super) outline: Option<Outline>,
    /// `false` for `pointer-events: none` (`Pickable::IGNORE`).
    pub(super) pickable: bool,
    /// `position: fixed` (`FixedNode` component).
    pub(super) fixed: bool,
    /// `visibility: hidden` → `Visibility::Hidden` (subtree-hide: Bevy's
    /// visibility propagates to descendants; layout keeps the space).
    pub(super) visibility: Option<Visibility>,
    /// The element's computed font-size (CSS `em` resolves against it via
    /// Bevy's `EmSize`; `rem` against the synced `RemSize`).
    pub(super) font_size: f32,
    /// `<button type="submit">`: clicking emits the enclosing form's
    /// `Submit` signal.
    pub(super) submit: bool,
    /// `<input type="text">` (the `text-input` feature): an editable text
    /// field. `Some` = initial text and the cascade's font/color.
    #[cfg(feature = "text-input")]
    pub(super) text_input: Option<TextInputSpec>,
    /// The `<img>` handles this subtree's blocks use (aggregated up for the
    /// UI's `InlineImages`).
    pub(super) images: Vec<Handle<Image>>,
    /// `Text` nodes hold spans, never child nodes.
    pub(super) text: Option<TextSpec>,
    pub(super) children: Vec<SpecNode>,
    /// ADR 0031: the DOM node the windowing model keys this subtree by —
    /// the element's handle, or a raw text node's for its anonymous block.
    /// Carries into a `WindowKey` component so the measurement can map
    /// entities back to the model without exposing `DomNode` semantics.
    pub(super) window_key: Option<tl::NodeHandle>,
    /// ADR 0031: a windowing spacer — the entity is an invisible fixed
    /// height standing in for a culled subtree.
    pub(super) spacer: Option<f32>,
    /// The `calc()`-valued layout properties: the layout pass resolves
    /// them per frame against the measured basis.
    pub(super) calc: Vec<(CalcProp, CalcExpr)>,
    /// Declared `transition`: which color writes `update_spec` animates.
    pub(super) transitions: Vec<TransitionDecl>,
}

pub(super) struct TextSpec {
    /// Before the spans, in the block's own style (the `li` marker).
    pub(super) prefix: String,
    pub(super) font: TextFont,
    pub(super) color: Color,
    pub(super) no_wrap: bool,
    /// ADR 0027: the block's line alignment (`text-align`).
    pub(super) justify: Justify,
    /// ADR 0027: the block's line height (`line-height`).
    pub(super) line_height: LineHeight,
    /// ADR 0027: the block's letter spacing (`letter-spacing`), in px.
    pub(super) letter_spacing: LetterSpacing,
    pub(super) spans: Vec<SpanSpec>,
}

impl TextSpec {
    pub(super) fn layout(&self) -> TextLayout {
        let base = if self.no_wrap {
            TextLayout::no_wrap()
        } else {
            TextLayout::default()
        };
        base.with_justify(self.justify)
    }
}

/// One inline child of the block's `Text`: a styled run, or an `<img>`
/// (`image.is_some()`; its `text` is empty).
pub(super) struct SpanSpec {
    pub(super) text: String,
    pub(super) font: TextFont,
    pub(super) color: Color,
    /// The owning inline element's `background-color` → `TextBackgroundColor`.
    pub(super) background: Option<Color>,
    /// `text-decoration` → `Underline`/`Strikethrough`.
    pub(super) underline: bool,
    pub(super) line_through: bool,
    pub(super) decoration_color: Option<Color>,
    pub(super) image: Option<ImageRun>,
    /// The `<img>`'s inline box size (see [`ImageRun::box_size`]).
    pub(super) box_size: Option<Vec2>,
    /// The link this span belongs to (`<a href>`): the span becomes a
    /// picked entity carrying the bindings (ADR: links emit the `open`
    /// signal).
    pub(super) link: Option<LinkRun>,
}

impl NodeSpec {
    pub(super) fn new(node: Node) -> Self {
        Self {
            node,
            element: None,
            signals: Vec::new(),
            focus: None,
            custom: None,
            handle: None,
            style: Style::default(),
            pseudo_reactive: false,
            auto_scroll: [false; 2],
            background: None,
            image: None,
            border_color: None,
            z_index: None,
            outline: None,
            pickable: true,
            fixed: false,
            visibility: None,
            submit: false,
            font_size: DEFAULT_FONT_SIZE,
            #[cfg(feature = "text-input")]
            text_input: None,
            images: Vec::new(),
            calc: Vec::new(),
            transitions: Vec::new(),
            text: None,
            children: Vec::new(),
            window_key: None,
            spacer: None,
        }
    }

    /// Populates a spec from its resolved box, style, and reactivity.
    /// `include_bg` is `false` for unboxed text blocks (their box is empty).
    fn from_box(
        mut node: Node,
        boxed: BoxStyle,
        style: Style,
        pseudo_reactive: bool,
        include_bg: bool,
    ) -> Self {
        boxed.layout.apply_to(&mut node);
        let border_color = boxed.border_color();
        let image = include_bg.then(|| boxed.node_image()).flatten();
        let background = include_bg.then_some(boxed.background).flatten();
        let visibility = boxed.layout.visibility.map(|visible| {
            if visible {
                Visibility::Visible
            } else {
                Visibility::Hidden
            }
        });
        Self {
            background,
            image,
            border_color,
            outline: boxed.drawn_outline,
            z_index: boxed.z_index.map(ZIndex),
            pickable: style.pointer_events,
            fixed: boxed.layout.position == Some(CssPosition::Fixed),
            visibility,
            font_size: style.size,
            style,
            pseudo_reactive,
            auto_scroll: auto_axes(&boxed.layout),
            calc: boxed.calc,
            transitions: boxed.transitions,
            ..Self::new(node)
        }
    }

    pub(super) fn is_text_input(&self) -> bool {
        #[cfg(feature = "text-input")]
        {
            self.text_input.is_some()
        }
        #[cfg(not(feature = "text-input"))]
        {
            false
        }
    }

    pub(super) fn css_owned(&self) -> CssOwned {
        CssOwned {
            border_color: self.border_color.is_some(),
            z_index: self.z_index.is_some(),
            outline: self.outline.is_some(),
            pickable: !self.pickable,
            fixed: self.fixed,
            visibility: self.visibility.is_some(),
        }
    }
}

/// ADR 0027: which of the layout declaration's overflow axes are `auto`.
fn auto_axes(layout: &LayoutDecl) -> [bool; 2] {
    [
        matches!(layout.overflow[0], Some(OverflowAxisDecl::Auto)),
        matches!(layout.overflow[1], Some(OverflowAxisDecl::Auto)),
    ]
}

/// ADR 0029: the item's own reactivity (its subtree's is folded in at
/// its construction; a cached item carries its spec's).
pub(super) fn item_shell_reactive(item: &Item) -> bool {
    match item {
        Item::Spacer { .. } => false,
        Item::Block(block) => block.pseudo_reactive,
        Item::Container { meta, .. } => meta.pseudo_reactive,
        #[cfg(feature = "text-input")]
        Item::TextInput { meta, .. } => meta.pseudo_reactive,
        Item::Cached(spec) => spec.pseudo_reactive,
    }
}

/// The spec of an item and everything below it. Iterative (a frame per
/// open container: its partial spec, its remaining child items, the
/// child specs built so far), so the item tree's depth costs heap, not
/// stack. Takes ownership of `item` so strings, vecs, and styles move
/// directly into `NodeSpec` without cloning.
pub(super) fn item_spec(styler: &Styler, item: Item, default_gap: Val) -> NodeSpec {
    struct Frame {
        spec: NodeSpec,
        items: std::vec::IntoIter<Item>,
        children: Vec<SpecNode>,
    }
    impl Frame {
        fn new(spec: NodeSpec, items: Vec<Item>) -> Self {
            let cap = items.len();
            Self {
                spec,
                items: items.into_iter(),
                children: Vec::with_capacity(cap),
            }
        }
    }
    let (spec, items) = item_shell(styler, item, default_gap);
    let Some(items) = items else {
        return spec;
    };
    let mut stack = vec![Frame::new(spec, items)];
    loop {
        let top = stack.last_mut().expect("the root frame is popped last");
        match top.items.next() {
            Some(Item::Cached(spec)) => top.children.push(SpecNode::Cached(spec)),
            Some(child) => match item_shell(styler, child, default_gap) {
                (spec, None) => top.children.push(SpecNode::Fresh(Arc::new(spec))),
                (spec, Some(items)) => stack.push(Frame::new(spec, items)),
            },
            None => {
                let Frame {
                    mut spec, children, ..
                } = stack.pop().expect("non-empty");
                spec.images = children
                    .iter()
                    .flat_map(|child| child.spec().images.iter().cloned())
                    .collect();
                spec.children = children;
                match stack.last_mut() {
                    Some(parent) => parent.children.push(SpecNode::Fresh(Arc::new(spec))),
                    None => return spec,
                }
            }
        }
    }
}

/// Builds a `NodeSpec` from an [`ElementMeta`] and its base `Node`.
fn meta_spec(node: Node, meta: ElementMeta) -> NodeSpec {
    let mut spec = NodeSpec::from_box(node, meta.boxed, meta.style, meta.pseudo_reactive, true);
    spec.element = Some(meta.element);
    spec.signals = meta.signals;
    spec.focus = meta.focus;
    spec.custom = meta.custom;
    spec.handle = meta.handle;
    spec.window_key = meta.handle.filter(|_| meta.keyed);
    spec
}

/// One item's own spec, without its children: a container's comes back
/// with its child items for [`item_spec`] to build (and its `children`
/// and `images` still empty).
fn item_shell(styler: &Styler, item: Item, default_gap: Val) -> (NodeSpec, Option<Vec<Item>>) {
    match item {
        // A reused subtree's spec comes out by refcount in the caller;
        // this path only builds fresh items.
        Item::Cached(_) => unreachable!("a cached item never reaches item_spec"),
        Item::Spacer { height, reach, .. } => {
            // ADR 0031: an invisible fixed height in place of a culled
            // subtree. Its box ends where the run's reach does and the
            // margin makes up the rest (negative under overflow), so it takes
            // the run's space and adds the run's scroll range (bug_0222).
            let reach = reach.unwrap_or(0.0);
            let node = Node {
                flex_shrink: 0.0,
                height: Val::Px(reach),
                margin: UiRect::bottom(Val::Px(height - reach)),
                ..default()
            };
            (
                NodeSpec {
                    spacer: Some(height),
                    pickable: false,
                    ..NodeSpec::new(node)
                },
                None,
            )
        }
        Item::Block(block) => (block_spec(styler, block), None),
        #[cfg(feature = "text-input")]
        Item::TextInput { meta, value } => {
            let meta = *meta;
            let node = Node {
                flex_direction: FlexDirection::Column,
                flex_shrink: 0.0,
                box_sizing: BoxSizing::ContentBox,
                border: rect_over(UiRect::DEFAULT, meta.boxed.border),
                padding: rect_over(UiRect::DEFAULT, meta.boxed.padding),
                ..default()
            };
            let mut spec = meta_spec(node, meta);
            spec.text_input = Some(value);
            (spec, None)
        }
        Item::Container { meta, children } => {
            let meta = *meta;
            let node = Node {
                flex_direction: FlexDirection::Column,
                flex_shrink: 0.0,
                // CSS sizes the content box; Bevy defaults to the border box.
                box_sizing: BoxSizing::ContentBox,
                row_gap: meta.boxed.row_gap.map_or(default_gap, Val::Px),
                border: rect_over(UiRect::DEFAULT, meta.boxed.border),
                padding: rect_over(UiRect::DEFAULT, meta.boxed.padding),
                ..default()
            };
            (meta_spec(node, meta), Some(children))
        }
    }
}

fn block_spec(styler: &Styler, block: Block) -> NodeSpec {
    let indent = match block.kind {
        BlockKind::ListItem => UiRect::left(Val::Px(12.0)),
        _ => UiRect::DEFAULT,
    };
    // `pre`'s default padding; CSS padding replaces it per side.
    let padding = rect_over(
        match block.kind {
            BlockKind::Preformatted => UiRect::all(Val::Px(8.0)),
            _ => UiRect::DEFAULT,
        },
        block.boxed.padding,
    );
    // Blocks keep their height (`flex_shrink: 0`) so a scrolling parent
    // overflows instead of squashing them.
    let text_node = Node {
        flex_shrink: 0.0,
        box_sizing: BoxSizing::ContentBox,
        overflow: match block.kind {
            BlockKind::Preformatted => Overflow::clip_x(),
            _ => Overflow::DEFAULT,
        },
        ..default()
    };
    let text = TextSpec {
        prefix: block.marker.unwrap_or_default(),
        font: styler.text_font(&block.style),
        color: faded(block.style.color, block.style.opacity),
        no_wrap: matches!(
            block.white_space,
            WhiteSpaceSpec::Preserve | WhiteSpaceSpec::NoWrap
        ),
        justify: match block.style.align {
            TextAlignSpec::Left => Justify::Left,
            TextAlignSpec::Right => Justify::Right,
            TextAlignSpec::Center => Justify::Center,
            TextAlignSpec::Justify => Justify::Justified,
        },
        line_height: match block.style.line_height {
            LineHeightSpec::Normal => LineHeight::RelativeToFont(1.2),
            LineHeightSpec::Relative(factor) => LineHeight::RelativeToFont(factor),
            LineHeightSpec::Px(px) => LineHeight::Px(px),
            LineHeightSpec::Rem(_) => {
                unreachable!("rem resolves at compute time (style_of)")
            }
        },
        letter_spacing: LetterSpacing::Px(block.style.letter_spacing),
        spans: block
            .runs
            .into_iter()
            .map(|run| {
                let color = faded(run.style.color, run.style.opacity);
                match run.image {
                    Some(image) => SpanSpec {
                        text: String::new(),
                        font: TextFont::default(),
                        color,
                        background: None,
                        underline: false,
                        line_through: false,
                        decoration_color: None,
                        box_size: image.box_size(styler.images),
                        image: Some(image),
                        // An image inside a link is part of it: its span
                        // emits the link's signals too.
                        link: run.extras.link,
                    },
                    None => SpanSpec {
                        text: run.text,
                        font: styler.text_font(&run.style),
                        color,
                        background: run.extras.background,
                        underline: run.extras.decoration.underline,
                        line_through: run.extras.decoration.line_through,
                        decoration_color: run.extras.decoration.color,
                        image: None,
                        box_size: None,
                        link: run.extras.link,
                    },
                }
            })
            .collect(),
    };
    // For the UI's `InlineImages`: their loads restyle the UI (sizing the
    // inline boxes).
    let images: Vec<Handle<Image>> = text
        .spans
        .iter()
        .filter_map(|span| span.image.as_ref())
        .map(|image| image.image.clone())
        .collect();

    let empty_box = block.boxed.is_empty();
    let node = if empty_box {
        Node {
            margin: indent,
            padding,
            ..text_node.clone()
        }
    } else {
        // Box properties go on a wrapper node: a node can't be both `Text` and
        // `ImageNode` (both size it from content). It's a column so the text
        // stretches to the content box and wraps there, like a CSS block.
        Node {
            flex_direction: FlexDirection::Column,
            flex_shrink: 0.0,
            box_sizing: BoxSizing::ContentBox,
            margin: indent,
            border: rect_over(UiRect::DEFAULT, block.boxed.border),
            padding,
            ..default()
        }
    };
    let inner_style = (!empty_box).then(|| block.style.clone());
    let mut spec = NodeSpec::from_box(
        node,
        block.boxed,
        block.style,
        block.pseudo_reactive,
        !empty_box,
    );
    spec.element = block.element;
    spec.signals = block.signals;
    spec.focus = block.focus;
    spec.custom = block.custom;
    spec.handle = block.handle;
    spec.window_key = block.key;
    spec.submit = block.submit;
    spec.images = images;
    if empty_box {
        spec.text = Some(text);
    } else {
        let style = inner_style.unwrap();
        spec.children = vec![SpecNode::Fresh(Arc::new(NodeSpec {
            pickable: style.pointer_events,
            // The inner text node's inherited base is the block's: its
            // runs styled from it, and it reacts when the block does
            // (ADR 0029's scoping reads both).
            style,
            pseudo_reactive: block.pseudo_reactive,
            text: Some(text),
            ..NodeSpec::new(text_node)
        }))];
    }
    spec
}
