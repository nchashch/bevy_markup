//! Computed text/box style, font resolution, root styling, and CSS variable hashing.

use std::cell::RefCell;
use std::rc::Rc;

use bevy::asset::AssetPath;
use bevy::prelude::*;

use crate::cascade::{
    self, Ancestor, CalcExpr, CalcProp, CssPosition, ElementState, ElementStyle, HtmlStyles,
    InlineStyle, LayoutDecl, LetterSpacingSpec, LineHeightSpec, ListStyleSpec, OutlineDecl, Pseudo,
    SliceValue, TextAlignSpec, TextTransformSpec, TransitionDecl, WhiteSpaceSpec, node_field,
    node_field_mut,
};
use crate::custom_elements;
use crate::fonts::{FontFamilies, FontSizeBudget};
use crate::html::{HtmlElement, TemplateContext};
use crate::style::Stylesheet;
use crate::template::decode_attribute;

use super::layout_passes::CalcSized;
use super::text::{ImageRun, ImageSize, RunExtras};

/// Values when no stylesheet rule applies (white suits the dark UIs Bevy
/// apps usually draw on; 16px is the CSS initial size).
pub(super) const DEFAULT_COLOR: Color = Color::WHITE;
pub(super) const DEFAULT_FONT_SIZE: f32 = 16.0;

/// Computed (inherited) text style.
#[derive(Clone, PartialEq)]
pub(crate) struct Style {
    pub(crate) color: Color,
    /// The CSS `font-family` chain resolved to registered family indexes
    /// (ADR 0015): the text font composes the chain into Bevy 0.20's
    /// fallback list per weight/style. `None` = Bevy's default font.
    pub(crate) family: Option<Vec<usize>>,
    pub(crate) size: f32,
    pub(crate) bold: bool,
    pub(crate) italic: bool,
    /// `pointer-events: auto` (`false` = `none`); inherited, as in CSS.
    pub(crate) pointer_events: bool,
    /// The product of the element's and its ancestors' `opacity`: CSS group
    /// opacity, applied by fading every color of the subtree ([`faded`]).
    pub(crate) opacity: f32,
    /// `text-align` (ADR 0027): the block's line alignment, inherited.
    pub(crate) align: TextAlignSpec,
    /// `line-height` (ADR 0027), inherited per kind (a multiplier stays
    /// relative to each element's own size).
    pub(crate) line_height: LineHeightSpec,
    /// `letter-spacing` (ADR 0027), resolved to pixels, inherited.
    pub(crate) letter_spacing: f32,
    /// `list-style-type` (ADR 0027), inherited; `None` = nothing on the
    /// chain declared it (the tag's UA-sheet default applies at the
    /// marker). Inert outside list items.
    pub(crate) list_style: Option<ListStyleSpec>,
    /// `text-transform` (ADR 0028), inherited.
    pub(crate) text_transform: TextTransformSpec,
    /// `white-space` (ADR 0028), inherited; `None` = nothing on the chain
    /// declared it (the `pre` tag's UA default applies at the block).
    pub(crate) white_space: Option<WhiteSpaceSpec>,
    /// `caret-color`, inherited; `None` = `auto` (the text color).
    pub(crate) caret_color: Option<Color>,
}

impl Default for Style {
    fn default() -> Self {
        Self {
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
        }
    }
}

/// `color` with its alpha scaled by `opacity`.
pub(crate) fn faded(color: Color, opacity: f32) -> Color {
    if opacity >= 1.0 {
        color
    } else {
        color.with_alpha(color.alpha() * opacity)
    }
}

/// Resolved box properties of an element: `border-width`, `padding`,
/// `background-color`, `border-image`, plus layout (flex, sizes, margins).
#[derive(Default, Clone)]
pub(crate) struct BoxStyle {
    pub(crate) border: [Option<f32>; 4],
    pub(crate) border_color: [Option<Color>; 4],
    pub(crate) padding: [Option<f32>; 4],
    pub(crate) background: Option<Color>,
    pub(crate) image: Option<(Handle<Image>, TextureSlicer)>,
    /// ADR 0028: the resolved `background-image` (the sheet's handle by
    /// URL, the tiling mode, the clip's box).
    pub(crate) background_image: Option<ImageNode>,
    /// `row-gap` for containers (not part of `is_empty`: blocks ignore it).
    pub(crate) row_gap: Option<f32>,
    /// `z-index` (`None` for `auto`/undeclared).
    pub(crate) z_index: Option<i32>,
    /// Declared `outline`; resolved against the text color by
    /// [`BoxStyle::outline`].
    pub(crate) outline: OutlineDecl,
    /// The `outline` to draw, resolved with the element's text color while
    /// collecting (`collect_node`).
    pub(crate) drawn_outline: Option<Outline>,
    /// Not part of `is_empty`: a `Text` node takes these itself.
    pub(crate) layout: LayoutDecl,
    /// The `calc()`-valued properties (the layout pass resolves them
    /// per frame; the fields keep their placeholders until then).
    pub(crate) calc: Vec<(CalcProp, CalcExpr)>,
    /// Declared `transition` (the shorthand): what `update_spec`'s color
    /// writes animate.
    pub(crate) transitions: Vec<TransitionDecl>,
    /// The `border-image` frame's tint alpha (`opacity`); `None` = opaque.
    pub(crate) image_alpha: Option<f32>,
}

impl BoxStyle {
    /// Applies the element's effective `opacity` to its box colors (the
    /// resolved outline included, so call after [`BoxStyle::outline`]).
    pub(crate) fn fade(&mut self, opacity: f32) {
        if opacity >= 1.0 {
            return;
        }
        if let Some(background) = &mut self.background {
            *background = faded(*background, opacity);
        }
        for color in self.border_color.iter_mut().flatten() {
            *color = faded(*color, opacity);
        }
        if let Some(outline) = &mut self.drawn_outline {
            outline.color = faded(outline.color, opacity);
        }
        self.image_alpha = Some(opacity);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.border.iter().all(Option::is_none)
            && self.padding.iter().all(Option::is_none)
            && self.background.is_none()
            && self.image.is_none()
            && self.background_image.is_none()
    }

    /// The node's `ImageNode`: the `border-image`'s frame when declared,
    /// else the `background-image` (ADR 0028).
    pub(super) fn node_image(&self) -> Option<ImageNode> {
        self.sliced_image()
            .or_else(|| self.background_image.clone())
    }

    fn sliced_image(&self) -> Option<ImageNode> {
        let (image, slicer) = self.image.as_ref()?;
        Some(ImageNode {
            visual_box: VisualBox::BorderBox,
            color: Color::WHITE.with_alpha(self.image_alpha.unwrap_or(1.0)),
            ..ImageNode::new(image.clone()).with_mode(NodeImageMode::Sliced(slicer.clone()))
        })
    }

    /// The `outline` to draw, if its style is a visible one. `currentColor`
    /// (and an undeclared color) is the element's text `color`.
    pub(super) fn outline(&self, text_color: Color) -> Option<Outline> {
        let decl = self.outline;
        if decl.visible != Some(true) {
            return None;
        }
        let width = decl.width.unwrap_or(3.0);
        (width > 0.0).then(|| Outline {
            width: Val::Px(width),
            offset: Val::Px(decl.offset.unwrap_or(0.0)),
            color: decl.color.flatten().unwrap_or(text_color),
        })
    }

    /// The declared border colors (undeclared sides transparent), if any.
    pub(super) fn border_color(&self) -> Option<BorderColor> {
        if self.border_color.iter().all(Option::is_none) {
            return None;
        }
        let side = |color: Option<Color>| color.unwrap_or(Color::NONE);
        Some(BorderColor {
            top: side(self.border_color[0]),
            right: side(self.border_color[1]),
            bottom: side(self.border_color[2]),
            left: side(self.border_color[3]),
        })
    }
}

/// Marks an element whose `ImageNode` is its CSS `border-image` frame, i.e.
/// owned by the pipeline. `update_spec` removes a frame only when it carries
/// this marker, so an `ImageNode` the app inserted on a built element (an
/// icon, say) is app state like any other component: updates keep it.
#[derive(Component, PartialEq)]
pub(crate) struct CssFrame;

/// What the root rule (the `html` rule, or the document's own `<html>`
/// element with its `id`/`class`) set on an `HtmlUi` entity, and the app's
/// values it replaced, so a later stylesheet or document that stops
/// declaring something gives it back. Fields and components the rule never
/// declared stay the app's (an app may move its UI every frame).
#[derive(Component)]
pub(crate) struct CssRoot {
    /// The `Node` before CSS: the declared fields hold the app's values.
    pub(super) base: Node,
    layout: LayoutDecl,
    border: [Option<f32>; 4],
    padding: [Option<f32>; 4],
    pub(super) row_gap: Option<f32>,
    calc: Vec<CalcProp>,
    owned: RootOwned,
}

impl CssRoot {
    /// Whether the root rule owns the root's `ImageNode` (its
    /// `border-image`/`background-image`), as opposed to the app.
    #[cfg(feature = "svg")]
    pub(crate) fn owns_image(&self) -> bool {
        self.owned.image.is_some()
    }
}

/// Components the root rule set: `Some(app's)` while CSS owns one (`None`
/// inside = the app had none, so giving it back removes it).
#[derive(Default)]
struct RootOwned {
    background: Option<Option<BackgroundColor>>,
    border_color: Option<Option<BorderColor>>,
    z_index: Option<Option<ZIndex>>,
    pickable: Option<Option<Pickable>>,
    image: Option<Option<ImageNode>>,
    fixed: Option<Option<FixedNode>>,
}

/// Computes styles from declared CSS + registered fonts.
pub(crate) struct Styler<'a> {
    pub(crate) styles: &'a HtmlStyles<'a>,
    pub(crate) fonts: &'a FontFamilies,
    /// Root font size, for `rem`.
    pub(crate) root_size: f32,
    /// For `border-image` sources.
    pub(crate) sheet: Option<&'a Stylesheet>,
    pub(crate) images: &'a Assets<Image>,
    /// For `<img src>` loads. `None` where assets can't load (the fuzzing
    /// harness): `<img>` runs are then skipped.
    pub(crate) server: Option<&'a AssetServer>,
    /// The template's asset path: `<img src="…">` resolves against it.
    pub(crate) template: Option<AssetPath<'static>>,
    /// Inline `<svg>` documents (ADR 0038 §4). `None` where images can't
    /// be added (the fuzzing harness): inline `<svg>` is then skipped.
    #[cfg(feature = "svg")]
    pub(crate) inline_svgs: Option<&'a crate::svg::InlineSvgs>,
    /// The app's font size budget (`HtmlFontLimits`); `None` where there's
    /// no app (unit tests): sizes are then only clamped by the cascade.
    pub(crate) font_sizes: Option<&'a RefCell<FontSizeBudget>>,
}

impl Styler<'_> {
    /// Whether some pseudo-referencing selector could match `element`
    /// given its chain (ADR 0029's reactivity record): only such an
    /// element's style can change when an interaction state flips.
    pub(crate) fn pseudo_reactive(
        &self,
        element: &HtmlElement,
        ancestors: &[Ancestor],
        element_state: &ElementState,
    ) -> bool {
        self.styles
            .pseudo_reactive(element, ancestors, element_state)
    }

    /// Resolves `element`'s declared CSS properties once so callers can derive
    /// text style, box style, run extras, and image sizes without querying the
    /// cascade multiple times for the same element.
    pub(crate) fn declared(
        &self,
        element: &HtmlElement,
        pseudo: Pseudo,
        inline: Option<&InlineStyle>,
        ancestors: &[Ancestor],
        element_state: &ElementState,
    ) -> Rc<ElementStyle> {
        self.styles
            .get_with_rc(element, pseudo, inline, ancestors, element_state)
    }

    /// `element`'s computed style from an already-resolved `declared` style.
    #[cfg_attr(feature = "hotpath", hotpath::measure(impl_type = "Styler"))]
    pub(crate) fn style_from_declared(
        &self,
        element: &HtmlElement,
        inherited: &Style,
        declared: &ElementStyle,
    ) -> Style {
        let bold = declared
            .bold
            .unwrap_or(inherited.bold || element.tag == "th");

        let italic = declared.italic.unwrap_or(inherited.italic);
        let size = declared.font_size.map_or(inherited.size, |size| {
            size.resolve(inherited.size, self.root_size)
        });
        // bug_0250: Bevy keeps an atlas per size forever; the budget bounds
        // the sizes (and their maximum) the app's text uses.
        let size = match self.font_sizes {
            Some(budget) => budget.borrow_mut().admit(size),
            None => size,
        };
        let letter_spacing = declared
            .letter_spacing
            .map_or(inherited.letter_spacing, |spec| match spec {
                LetterSpacingSpec::Normal => 0.0,
                LetterSpacingSpec::Px(px) => px,
                // `em` is against the element's own computed font size.
                LetterSpacingSpec::Em(em) => em * size,
                LetterSpacingSpec::Rem(rem) => rem * self.root_size,
            });
        Style {
            color: declared.color.unwrap_or(inherited.color),
            // A declared list with no registered family falls back to the
            // default font (as in browsers), not to the inherited family.
            // The whole chain resolves (not just the first hit): Bevy 0.20
            // composes it into a per-glyph fallback list (ADR 0015).
            family: match declared.font_family.as_deref() {
                Some(list) => Some(self.fonts.resolve_chain(list)),
                None => inherited.family.clone(),
            },
            size,
            bold,
            italic,
            pointer_events: declared.pointer_events.unwrap_or(inherited.pointer_events),
            opacity: inherited.opacity * declared.opacity.unwrap_or(1.0),
            // ADR 0027: the inherited text properties. `line-height`'s
            // `rem` computes to an absolute length at the element (CSS:
            // the computed value inherits); a multiplier stays relative
            // and re-multiplies per element.
            align: declared.text_align.unwrap_or(inherited.align),
            line_height: match declared.line_height.unwrap_or(inherited.line_height) {
                LineHeightSpec::Rem(rem) => LineHeightSpec::Px(rem * self.root_size),
                spec => spec,
            },
            letter_spacing,
            list_style: declared.list_style.or(inherited.list_style),
            text_transform: declared.text_transform.unwrap_or(inherited.text_transform),
            white_space: declared.white_space.or(inherited.white_space),
            caret_color: declared.caret_color.unwrap_or(inherited.caret_color),
        }
    }

    /// `element`'s computed style: its declared values (with its `style`
    /// attribute, `inline`) over `inherited`. `pseudo` is the element's
    /// interaction state (`:hover`/`:active`).
    pub(crate) fn style_of(
        &self,
        element: &HtmlElement,
        inherited: &Style,
        pseudo: Pseudo,
        inline: Option<&InlineStyle>,
        ancestors: &[Ancestor],
        element_state: &ElementState,
    ) -> Style {
        let declared = self.declared(element, pseudo, inline, ancestors, element_state);
        self.style_from_declared(element, inherited, &declared)
    }

    /// The inline element's run-level properties (`background-color`,
    /// `text-decoration`) from an already-resolved `declared` style.
    pub(super) fn run_extras_from_declared(&self, declared: &ElementStyle) -> Option<RunExtras> {
        if declared.background.is_none() && declared.text_decoration.is_none() {
            return None;
        }
        Some(RunExtras {
            background: declared.background,
            decoration: declared.text_decoration.unwrap_or_default(),
            link: None,
        })
    }

    /// An `<img>`'s handle and CSS `width`/`height` from an already-resolved
    /// `declared` style.
    pub(super) fn image_of_declared(
        &self,
        tag: &tl::HTMLTag,
        declared: &ElementStyle,
    ) -> Option<ImageRun> {
        let src = tag
            .attributes()
            .get("src")
            .flatten()
            .map(|src| decode_attribute(src.as_utf8_str()))?;
        let template = match &self.template {
            Some(template) => template,
            None => {
                debug!("html img: {src} skipped (no template path)");
                return None;
            }
        };
        if src.contains("://") || src.starts_with("data:") {
            debug!("html img: {src} — only asset paths are supported; skipped");
            return None;
        }
        let resolved = template
            .resolve_embed_str(&src)
            .inspect_err(|error| {
                debug!("html img: {src} skipped ({error})");
            })
            .ok()?;
        let (width, height) = self.image_size_from_declared(declared);
        Some(ImageRun {
            image: self.server?.load(resolved),
            width,
            height,
            intrinsic: None,
        })
    }

    /// An `<img>`'s or inline `<svg>`'s CSS `width`/`height` (px, `%`;
    /// other units skipped).
    fn image_size_from_declared(
        &self,
        declared: &ElementStyle,
    ) -> (Option<ImageSize>, Option<ImageSize>) {
        let size = |val: Option<Val>, name: &str| {
            val.and_then(|val| match val {
                Val::Px(px) => Some(ImageSize::Px(px)),
                Val::Percent(fraction) => Some(ImageSize::Percent(fraction / 100.0_f32)),
                val => {
                    debug!("html img: {name}: {val:?} — unsupported for images; skipped");
                    None
                }
            })
        };
        (
            size(declared.layout.width, "width"),
            size(declared.layout.height, "height"),
        )
    }

    /// An inline `<svg>` (ADR 0038 §4) from an already-resolved `declared`
    /// style.
    #[cfg(feature = "svg")]
    pub(super) fn inline_svg_of_declared(
        &self,
        tag: &tl::HTMLTag,
        color: Color,
        declared: &ElementStyle,
    ) -> Option<ImageRun> {
        let inline_svgs = self.inline_svgs?;
        let raw = tag.raw().as_utf8_str();
        let text = crate::svg::prepare_inline(&raw, Some(color.to_srgba().to_u8_array()))?;
        let (image, intrinsic) = inline_svgs.image(text, self.images)?;
        let (width, height) = self.image_size_from_declared(declared);
        Some(ImageRun {
            image,
            width,
            height,
            intrinsic,
        })
    }

    pub(super) fn text_font(&self, style: &Style) -> TextFont {
        // The chain composes per weight/style: each family's face for the
        // request, in CSS order — one face stays a single source, several
        // become Bevy 0.20's fallback list (fontique picks per glyph).
        let font = match &style.family {
            Some(chain) => {
                let faces: Vec<FontSource> = chain
                    .iter()
                    .filter_map(|index| self.fonts.faces(*index))
                    .map(|faces| faces.face(style.bold, style.italic))
                    .collect();
                match faces.len() {
                    0 => FontSource::default(),
                    1 => faces.into_iter().next().unwrap(),
                    _ => FontSource::list(faces),
                }
            }
            None => FontSource::default(),
        };
        let mut text_font = TextFont::default().with_font_size(style.size);
        // A file is one face (its weight and style are baked in); a system
        // family is many, and the system picks by the requested weight/style.
        if !matches!(font, FontSource::Handle(_)) {
            if style.bold {
                text_font.weight = FontWeight::BOLD;
            }
            if style.italic {
                text_font.style = FontStyle::Italic;
            }
        }
        text_font.font = font;
        text_font
    }

    /// `element`'s box properties from an already-resolved `declared` style.
    pub(crate) fn box_from_declared(&self, declared: &ElementStyle) -> BoxStyle {
        let image = declared.border_image.as_ref().and_then(|decl| {
            let url = decl.source.as_ref()?.as_ref()?;
            let handle = self.sheet?.image(url)?;
            let (offsets, fill) = decl
                .slice
                .unwrap_or(([SliceValue::Fraction(1.0); 4], false));
            if !fill {
                debug!("html css: border-image without `fill` still draws the center in Bevy");
            }
            let size = self.images.get(handle).map(Image::size_f32);
            // [top, right, bottom, left]; % is of the height for top/bottom.
            let mut px = [0.0; 4];
            for (index, offset) in offsets.iter().enumerate() {
                px[index] = match offset {
                    SliceValue::Px(px) => *px,
                    SliceValue::Fraction(fraction) => {
                        let size = size?;
                        fraction * if index % 2 == 0 { size.y } else { size.x }
                    }
                };
            }
            let mode = if decl.tile.unwrap_or(false) {
                SliceScaleMode::Tile { stretch_value: 1.0 }
            } else {
                SliceScaleMode::Stretch
            };
            Some((
                handle.clone(),
                TextureSlicer {
                    border: BorderRect {
                        min_inset: Vec2::new(px[3], px[0]),
                        max_inset: Vec2::new(px[1], px[2]),
                    },
                    center_scale_mode: mode,
                    sides_scale_mode: mode,
                    max_corner_scale: 1.0,
                },
            ))
        });
        let background_image = declared.background_image.as_ref().and_then(|decl| {
            let handle = self.sheet?.image(&decl.url)?;
            let mode = if decl.tiled.0 || decl.tiled.1 {
                // 1.0 = tiles at the image's intrinsic size (bevy divides
                // the node's extent by image size x stretch_value; 0.0
                // would divide by zero).
                NodeImageMode::Tiled {
                    tile_x: decl.tiled.0,
                    tile_y: decl.tiled.1,
                    stretch_value: 1.0,
                }
            } else {
                NodeImageMode::Stretch
            };
            Some(ImageNode {
                visual_box: decl.clip,
                color: Color::WHITE,
                ..ImageNode::new(handle.clone()).with_mode(mode)
            })
        });
        BoxStyle {
            border: declared.border_width,
            border_color: declared.border_color,
            padding: declared.padding,
            background: declared.background,
            image,
            background_image,
            row_gap: declared.row_gap,
            z_index: declared.z_index.flatten(),
            outline: declared.outline,
            drawn_outline: None,
            layout: declared.layout.clone(),
            calc: declared.calc.clone(),
            transitions: declared.transitions.clone(),
            image_alpha: None,
        }
    }

    /// `element`'s box properties. A `border-image` whose `%` slices need the
    /// image size is skipped until the image has loaded (its load rebuilds).
    #[cfg(feature = "fuzzing")]
    pub(crate) fn box_of(
        &self,
        element: &HtmlElement,
        pseudo: Pseudo,
        inline: Option<&InlineStyle>,
        ancestors: &[Ancestor],
        element_state: &ElementState,
    ) -> BoxStyle {
        let declared = self.declared(element, pseudo, inline, ancestors, element_state);
        self.box_from_declared(&declared)
    }
}

/// The root rule's values (`root`: the document's `<html>` element, or a
/// bare `html` for fragments without one), over the defaults.
#[cfg(feature = "fuzzing")]
pub(crate) fn root_style(
    styles: &HtmlStyles,
    fonts: &FontFamilies,
    images: &Assets<Image>,
    server: Option<&AssetServer>,
    root: &HtmlElement,
    inline: Option<&InlineStyle>,
    font_sizes: Option<&RefCell<FontSizeBudget>>,
) -> Style {
    Styler {
        styles,
        fonts,
        root_size: DEFAULT_FONT_SIZE,
        sheet: None,
        images,
        server,
        template: None,
        #[cfg(feature = "svg")]
        inline_svgs: None,
        font_sizes,
    }
    .style_of(
        root,
        &Style::default(),
        Pseudo::default(),
        inline,
        &[],
        &ElementState::default(),
    )
}

/// The element the `HtmlUi` node itself is styled as, with its `style`
/// attribute: the document's top-level `<html>` (with its `id`/`class`), or
/// a bare `html` for fragments.
pub(crate) fn root_element(dom: &tl::VDom) -> (HtmlElement, Option<InlineStyle>) {
    dom.children()
        .iter()
        .filter_map(|handle| handle.get(dom.parser())?.as_tag())
        .find(|tag| tag.name().as_utf8_str().eq_ignore_ascii_case("html"))
        .map_or_else(
            || (element_tag("html"), None),
            |tag| (element_of(tag), cascade::inline_style(tag)),
        )
}

/// Tag name (lowercase), `id` and `class` of an element.
pub(super) fn element_of(tag: &tl::HTMLTag) -> HtmlElement {
    let attributes = tag.attributes();
    let id = attributes
        .id()
        .map(|value| decode_attribute(value.as_utf8_str()).into_owned());
    let classes = attributes
        .class()
        .map(|value| {
            let raw = value.as_utf8_str();
            let decoded = decode_attribute(raw.as_ref());
            decoded.split_whitespace().map(str::to_owned).collect()
        })
        .unwrap_or_default();
    HtmlElement {
        tag: tag.name().as_utf8_str().to_ascii_lowercase(),
        id,
        classes,
        dataset: custom_elements::dataset(tag),
    }
}

/// An element known only by its tag (`html` root, `pre` for outlines).
pub(crate) fn element_tag(tag: &str) -> HtmlElement {
    HtmlElement {
        tag: tag.to_owned(),
        ..default()
    }
}

/// `[top, right, bottom, left]` px values over `base`.
pub(super) fn rect_over(base: UiRect, sides: [Option<f32>; 4]) -> UiRect {
    let side = |value: Option<f32>, base: Val| value.map_or(base, Val::Px);
    UiRect {
        top: side(sides[0], base.top),
        right: side(sides[1], base.right),
        bottom: side(sides[2], base.bottom),
        left: side(sides[3], base.left),
    }
}

/// The hash of the context's values for the sheet's `var()` names (as
/// collected transitively at load): the seed input that invalidates
/// collection fingerprints when a variable changes, and the `Frame`'s
/// `vars_changed` signal.
pub(super) fn context_vars_hash(
    sheet: Option<&Stylesheet>,
    context: Option<&TemplateContext>,
    inline_names: &[String],
) -> u64 {
    use std::hash::{BuildHasher, Hash, Hasher};
    let mut hasher = bevy::platform::hash::FixedHasher.build_hasher();
    let sheet_names = sheet.map_or(&[][..], |sheet| &sheet.var_names[..]);
    for name in sheet_names.iter().chain(inline_names) {
        name.hash(&mut hasher);
        match context.and_then(|context| context.get(name)) {
            Some(value) => hash_css_value(value, &mut hasher),
            None => 0u8.hash(&mut hasher),
        }
    }
    hasher.finish()
}

/// Hashes what `css_value` would make of `value`, without building the
/// string: this runs per tracked name, per UI, per frame (it cloned a
/// `String` each time, review_0003 G22). Distinct `css_value` results hash
/// apart; the hash only signals change.
fn hash_css_value(value: &crate::tpl::TemplateValue, hasher: &mut impl std::hash::Hasher) {
    use crate::tpl::TemplateValue;
    use std::hash::Hash;
    match value {
        TemplateValue::Str(text) => (1u8, text.as_str()).hash(hasher),
        TemplateValue::Int(number) => (2u8, *number).hash(hasher),
        TemplateValue::Float(number) => (4u8, number.to_bits()).hash(hasher),
        TemplateValue::Bool(flag) => (5u8, *flag).hash(hasher),
        // Arrays, objects, `null`: unresolvable, like a missing value.
        TemplateValue::Null | TemplateValue::List(_) | TemplateValue::Map(_) => 0u8.hash(hasher),
    }
}

/// A `TemplateContext` value as a CSS `var()` replacement: strings as
/// written, numbers and bools as their CSS spelling, anything else (arrays,
/// objects, `null`) unresolvable.
pub(super) fn css_value(value: &crate::tpl::TemplateValue) -> Option<String> {
    use crate::tpl::TemplateValue;
    match value {
        TemplateValue::Str(text) => Some(text.clone()),
        TemplateValue::Int(number) => Some(number.to_string()),
        TemplateValue::Float(number) => Some(format!("{number}")),
        TemplateValue::Bool(flag) => Some(flag.to_string()),
        TemplateValue::Null | TemplateValue::List(_) | TemplateValue::Map(_) => None,
    }
}

/// Applies the root rule to the `HtmlUi` entity itself: its box
/// (`border-image`, `border-width`, `padding`, `gap`), layout (flex/grid,
/// sizes, margins, `position` and insets, `border-radius`) on the `Node`,
/// and `background-color`, `border-color`, `z-index` (`ZIndex`: among
/// sibling roots too, as Bevy sorts roots by `GlobalZIndex` then `ZIndex`)
/// and `pointer-events: none` as components. What it no longer declares goes
/// back to the app's value ([`CssRoot`]).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(super) fn apply_root(
    entity: &mut EntityWorldMut,
    boxed: BoxStyle,
    pointer_events: bool,
    root_size: f32,
) {
    let state = entity.take::<CssRoot>();
    let Some(current) = entity.get::<Node>().cloned() else {
        return;
    };
    // Back to the app's values, then the new declarations over them.
    let mut base = current.clone();
    if let Some(state) = &state {
        state.layout.restore_from(&state.base, &mut base);
        restore_sides(&mut base.border, state.base.border, state.border);
        restore_sides(&mut base.padding, state.base.padding, state.padding);
        if state.row_gap.is_some() {
            base.row_gap = state.base.row_gap;
        }
        // A calc()'d property's field holds the last resolution, not a
        // declaration: when the new style drops the calc, restore the
        // app's own value.
        for &prop in &state.calc {
            *node_field_mut(&mut base, prop) = node_field(&state.base, prop);
        }
    }
    let mut node = base.clone();
    boxed.layout.apply_to(&mut node);
    // CSS: `min-width`/`min-height: auto` compute to zero for the root (the
    // automatic minimum is a flex-*item* rule) — content overflows the
    // root, it doesn't size it. Taffy 0.9 applies the content minimum to
    // root nodes too, which would grow the root to its content instead of
    // letting the window clip it (a Bevy 0.19 → 0.20 behavior change; the
    // scrolling-panel recipe depends on it). Zero it unless the root rule
    // declares a minimum.
    if boxed.layout.min_width.is_none() {
        node.min_width = Val::Px(0.0);
    }
    if boxed.layout.min_height.is_none() {
        node.min_height = Val::Px(0.0);
    }
    node.border = rect_over(node.border, boxed.border);
    node.padding = rect_over(node.padding, boxed.padding);
    if let Some(gap) = boxed.row_gap {
        node.row_gap = Val::Px(gap);
    }
    if node != current {
        entity.insert(node);
    }
    // The root's font-size in concrete form: CSS `em` lengths on the root
    // resolve against it. (The root has no `TextFont`, so Bevy wouldn't
    // derive one.)
    entity.insert(EmSize(root_size));

    let mut owned = state.map(|state| state.owned).unwrap_or_default();
    claim(
        entity,
        boxed.background.map(BackgroundColor),
        &mut owned.background,
    );
    claim(entity, boxed.border_color(), &mut owned.border_color);
    claim(entity, boxed.z_index.map(ZIndex), &mut owned.z_index);
    claim(
        entity,
        (!pointer_events).then_some(Pickable::IGNORE),
        &mut owned.pickable,
    );
    claim(
        entity,
        (boxed.layout.position == Some(CssPosition::Fixed)).then_some(FixedNode),
        &mut owned.fixed,
    );
    claim(entity, boxed.node_image(), &mut owned.image);

    let declares_node = boxed
        .border
        .iter()
        .chain(&boxed.padding)
        .any(Option::is_some)
        || boxed.row_gap.is_some()
        || !boxed.calc.is_empty()
        || boxed.layout != LayoutDecl::default();
    let owns_component = owned.background.is_some()
        || owned.border_color.is_some()
        || owned.z_index.is_some()
        || owned.pickable.is_some()
        || owned.fixed.is_some()
        || owned.image.is_some();
    if declares_node || owns_component {
        entity.insert(CssRoot {
            base,
            layout: boxed.layout,
            border: boxed.border,
            padding: boxed.padding,
            row_gap: boxed.row_gap,
            calc: boxed.calc.iter().map(|&(prop, _)| prop).collect(),
            owned,
        });
    }
    // The root's own calc()'d properties: the pass resolves them per frame.
    if !boxed.calc.is_empty() {
        entity.insert(CalcSized {
            em: root_size,
            exprs: boxed.calc,
        });
    } else {
        // The declaration went: the old calc must stop resolving.
        entity.remove::<CalcSized>();
    }
}

/// Undoes [`rect_over`]: the `declared` sides of `rect` back to `base`'s.
fn restore_sides(rect: &mut UiRect, base: UiRect, declared: [Option<f32>; 4]) {
    let sides = [
        (&mut rect.top, base.top),
        (&mut rect.right, base.right),
        (&mut rect.bottom, base.bottom),
        (&mut rect.left, base.left),
    ];
    for ((side, base), declared) in sides.into_iter().zip(declared) {
        if declared.is_some() {
            *side = base;
        }
    }
}

/// Sets `css` on `entity` while declared, remembering the app's value in
/// `owned` the first time; when no longer declared, gives the app's value
/// back (or removes the component if the app had none).
fn claim<C: Component<Mutability = bevy::ecs::component::Mutable> + Clone>(
    entity: &mut EntityWorldMut,
    css: Option<C>,
    owned: &mut Option<Option<C>>,
) {
    match css {
        Some(value) => {
            if owned.is_none() {
                *owned = Some(entity.get::<C>().cloned());
            }
            entity.insert(value);
        }
        None => match owned.take() {
            Some(Some(app)) => {
                entity.insert(app);
            }
            Some(None) => {
                entity.remove::<C>();
            }
            None => {}
        },
    }
}
