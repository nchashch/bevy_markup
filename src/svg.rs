//! SVG images, behind the `svg` cargo feature (ADR 0038).
//!
//! With the feature on, [`BevyMarkupPlugin`](crate::BevyMarkupPlugin)
//! registers an asset loader that turns `.svg` files into ordinary Bevy
//! [`Image`]s, drawn on the CPU by [resvg](https://docs.rs/resvg). Anything
//! that loads an image by path accepts an SVG:
//!
//! ```html
//! <p>Gold <img src="icons/coin.svg"> 120</p>
//! ```
//!
//! ```css
//! .panel { border-image: url(frame.svg) 8 stretch; }
//! .hero  { background-image: url(banner.svg); }
//! ```
//!
//! The image is drawn at the document's intrinsic size: its `width` and
//! `height` in CSS px, else its `viewBox`. `border-image-slice` numbers are
//! in those px, as in a browser. [`SvgLoaderSettings::scale`] draws it larger
//! (`asset_server.load_with_settings::<Image, SvgLoaderSettings>(path, |s|
//! s.scale = 2.0)`); CSS-loaded images always use `1.0`.
//!
//! An `<img>` stays sharp at any size: once its box has been laid out, the
//! SVG is drawn again at the pixels it covers (the box × the scale factor,
//! `UiScale` included), off the main thread, and swapped in when ready.
//! One drawing per document and size is shared by every `<img>` showing
//! it. A CSS `border-image`/`background-image` SVG is drawn at the node's
//! scale factor (HiDPI, `UiScale`) with the same geometry: a frame's corners
//! and a background's tiles keep their logical size, a stretched background
//! is drawn at the node's pixels.
//!
//! # Inline `<svg>`
//!
//! An `<svg>` written in a template is one inline image, like an `<img>`:
//!
//! ```html
//! <p>Gold <svg class="icon" viewBox="0 0 24 24"><circle cx="12" cy="12"
//!   r="10" fill="currentColor"/></svg> 120</p>
//! ```
//!
//! ```css
//! .icon { width: 16px; color: gold; }
//! .icon:hover { color: white; }
//! ```
//!
//! - Its source text is the document, as the template rendered it. It
//!   must be well-formed XML (quoted attributes, closed or self-closed
//!   tags, no HTML-only entities like `&nbsp;`); one that isn't shows
//!   nothing. `xmlns` (and `xmlns:xlink`) may be left out, as in HTML.
//! - `currentColor` is the element's computed CSS `color`, so CSS
//!   recolors it (`:hover`, themes) like text. Other page CSS doesn't reach
//!   inside it; the SVG's own attributes and `style` declarations do.
//! - It's sized like an `<img>`: CSS `width`/`height`, else the document's
//!   own `width`/`height`, else its `viewBox` (not the browser's 300 × 150
//!   default or its stretch to the container).
//! - Each distinct text is drawn once; elements showing the same text
//!   share the image, and it's redrawn at its displayed size like an
//!   `<img>`. A small document is drawn during the build (a recolor shows
//!   no blank frame); a large or costly one on a background task.
//! - In Markdown, it's raw HTML: a blank line inside it ends the raw HTML
//!   block (CommonMark), so write it without blank lines.
//!
//! Static SVG only: no animation, no scripts.
//!
//! # The icon subset
//!
//! SVGs are drawn in an icon subset (ADR 0051): `svg`, `g`, `defs`,
//! `symbol`, `use`, `a`, `path`, `rect`, `circle`, `ellipse`, `line`,
//! `polyline`, `polygon`, `linearGradient`, `radialGradient`, `stop` and
//! `clipPath` (plus `title`, `desc` and `metadata`, which draw nothing),
//! with their presentation attributes and `style` declarations: fill and
//! stroke (colors, gradients, dashes), opacity, transforms, blend modes,
//! `currentColor`. Every document of seven popular icon and emoji sets
//! (Lucide, Tabler, Material Design Icons, game-icons.net, Font Awesome,
//! Twemoji, OpenMoji) fits it. A document with anything else — a filter
//! or `filter` property, a mask, pattern, marker, `<text>`, `<style>`
//! sheet, `<image>` or `<foreignObject>` — fails to load, with an error
//! naming it. Elements in an editor's own namespace (Inkscape's, say) are
//! ignored.
//!
//! # Limits
//!
//! SVG content may come from mods or players, so the loader treats every
//! file as untrusted:
//!
//! - **No external resources.** `<image>` is outside the subset, and even
//!   past it an `href` is never resolved: not file paths (usvg would read
//!   any file the process can), not `data:` URLs.
//! - **Size.** Neither side exceeds [`MAX_SVG_SIDE`] px; a larger document
//!   is drawn scaled down to fit, with a warning.
//! - **Render cost.** Clip paths and group opacity each draw offscreen
//!   layers, and dashed strokes cut paths into many pieces. Before drawing,
//!   the loader estimates the cost from the parsed document; one over
//!   [`MAX_SVG_COST`] fails to load, with an error naming the estimate.
//!   resvg can't stop a render once it starts, so the estimate is the only
//!   bound.
//! - **Conversion work.** Before the document is converted at all, the
//!   loader bounds what conversion would build: each `<use>` copies its
//!   target, an inherited gradient's stops are copied per shape, and an elliptical
//!   arc splits into more curves the larger its radius. A document whose
//!   estimate exceeds [`MAX_SVG_WORK`] (a few KB can describe millions of
//!   copies) fails to load, with an error naming the estimate.
//! - **Structure.** Nesting deeper than usvg's converter can recurse on a
//!   2 MB stack, and a reference cycle — including a gradient whose content
//!   inherits a `fill` or `stroke` naming it — fail to load. Entity expansion past usvg's limits fails
//!   in usvg's parser.
//!
//! # Another `.svg` loader in the app
//!
//! Bevy picks a loader for a *typed* load (`load::<Image>("x.svg")`) by the
//! asset type, so this loader and another crate's (bevy_resvg's
//! `SvgAsset`, say) coexist: each typed load reaches its own. An *untyped*
//! load, or a path with a `#label`, takes whichever loader was registered
//! last. bevy_markup makes only typed loads.

use std::fmt;

use bevy::asset::{AssetLoader, LoadContext, RenderAssetUsages, io::Reader};
use bevy::image::Image;
use bevy::prelude::*;
use bevy::ui::widget::NodeImageMode;
use resvg::{tiny_skia, usvg};
// usvg's own roxmltree: the document handed to `Tree::from_xmltree` is
// parsed by the parser usvg was built with, so the two can't be different
// versions. (The direct `roxmltree` dependency is only a version floor.)
use serde::{Deserialize, Serialize};
use usvg::roxmltree;

use crate::svg_bounds;

/// The largest width or height an SVG is drawn at, in px. A larger
/// document (or a larger [`SvgLoaderSettings::scale`]) is scaled down to fit,
/// keeping its aspect ratio. Also keeps the texture within every GPU's
/// default texture-size limit.
pub const MAX_SVG_SIDE: u32 = 4096;

/// The largest estimated render cost an SVG may have, in units of one
/// pixel drawn once. A plain 4096×4096 document costs about 17 million;
/// each offscreen layer (opacity, clip path, blend mode) adds its area
/// again. Calibrated in `docs/agents/performance/adr-0038-probe.md` §7: at
/// most ~3.8 ns of release-build drawing per unit (0.5 s at the limit).
pub const MAX_SVG_COST: u64 = 1 << 27;

/// The largest estimated work usvg's conversion of an SVG may take, before
/// it's drawn: element instances after `<use>` copies, markers (per path
/// vertex), patterns and gradients (per shape inheriting them), and each
/// instance's path segments (an elliptical arc splits into more cubics the
/// larger its radius). One element instance is 16 units, one segment 4, a
/// unit ~60 ns of release-build conversion (ADR 0040): ~0.5 s at the limit,
/// like [`MAX_SVG_COST`]'s drawing. A document of 50 000 elements and a
/// million path segments fits.
pub const MAX_SVG_WORK: u64 = 1 << 23;

/// The most memory the drawn SVG rasters may hold, in bytes (RGBA, 4 per
/// pixel), in each of two caches: the redraws of `<img>` and CSS-image
/// SVGs at their displayed size, and the inline `<svg>` images. One
/// drawing is bounded by [`MAX_SVG_SIDE`]; their number is the page's to
/// choose (bug_0209: sixteen `<img>`s of one icon at 1 500 px held 145 MB,
/// a hundred at 4 096 px would hold 6.4 GB). Past it, an `<img>` or a CSS
/// image keeps its 1× drawing, and an inline `<svg>` shows nothing until
/// others are dropped. 256 MiB: four full-size 4 096² drawings.
pub const MAX_SVG_RASTER_BYTES: u64 = 256 << 20;

/// An RGBA raster's bytes.
fn raster_bytes(size: UVec2) -> u64 {
    u64::from(size.x) * u64::from(size.y) * 4
}

/// The farthest any drawn path may reach from the image's origin, in the
/// drawn image's pixels (2¹⁹). Shapes may extend past the image, as they
/// often do (a background larger than the view, a map cropped by its
/// `viewBox`); this bounds how far. tiny-skia 0.12's rasterizer panics, in
/// release builds too, on paths far outside its canvas (UPSTREAM U24,
/// U27, U28): with anti-aliasing it shifts the path's unclipped rows left
/// by 2 in an `i32`, which wraps past 2²⁹, and it clips a cubic crossing
/// the canvas by a search whose 0.25 px tolerance f32 can't resolve past
/// ~2²¹. Measured on control points, with strokes padded by their width ×
/// miter limit; the smallest extent seen to panic is ~1.8·10⁶ px.
pub const MAX_SVG_EXTENT: f32 = 524_288.0;

/// The farthest a stroked path may reach from its own origin, in its own
/// coordinates, padded by its stroke (2¹⁶). Some of the work on a stroke's
/// outline is done in those coordinates, whatever the path is drawn at,
/// and it grows with them; up to this reach it grows as the square root
/// (`stroke_points`), and past it much faster. The 31,833 surveyed icons
/// (ADR 0051) reach at most 1,944.
pub const MAX_STROKE_REACH: f32 = 65_536.0;

/// Settings for loading an `.svg` as an [`Image`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SvgLoaderSettings {
    /// Pixels per CSS px: `2.0` draws a 24×24 icon into a 48×48 image.
    /// Finite and above zero; the result is still capped at
    /// [`MAX_SVG_SIDE`].
    pub scale: f32,
}

impl Default for SvgLoaderSettings {
    fn default() -> Self {
        Self { scale: 1.0 }
    }
}

/// Loads `.svg` files as [`Image`]s.
#[derive(Default, TypePath)]
pub(crate) struct SvgLoader;

impl AssetLoader for SvgLoader {
    type Asset = Image;
    type Settings = SvgLoaderSettings;
    type Error = BevyError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        settings: &SvgLoaderSettings,
        load_context: &mut LoadContext<'_>,
    ) -> Result<Image, BevyError> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let raster = rasterize(&bytes, settings.scale, Limits::DEFAULT)
            .map_err(|err| format!("svg {}: {err}", load_context.path()))?;
        debug!(
            "svg {}: {}x{}, estimated cost {} of {MAX_SVG_COST}",
            load_context.path(),
            raster.width,
            raster.height,
            raster.cost
        );
        if raster.downscaled {
            warn!(
                "svg {}: drawn at {}x{}, scaled down to fit {MAX_SVG_SIDE} px",
                load_context.path(),
                raster.width,
                raster.height
            );
        }
        Ok(raster.image)
    }

    fn extensions(&self) -> &[&str] {
        &["svg"]
    }
}

/// Why an SVG didn't load.
#[derive(Debug)]
pub(crate) enum SvgError {
    Parse(usvg::Error),
    Scale(f32),
    TooExpensive {
        estimate: u64,
        max: u64,
    },
    Allocation {
        width: u32,
        height: u32,
    },
    TooDeep {
        depth: u32,
        max: u32,
    },
    /// usvg's conversion would build too much ([`MAX_SVG_WORK`]).
    TooLarge {
        work: u64,
        max: u64,
    },
    ReferenceCycle,
    TooManyReferences {
        max: usize,
    },
    /// A `style` attribute longer than [`MAX_STYLE_BYTES`](crate::svg_bounds::MAX_STYLE_BYTES).
    StyleTooLong {
        len: usize,
        max: usize,
    },
    /// An `id` longer than [`MAX_ID_BYTES`](crate::svg_bounds::MAX_ID_BYTES).
    IdTooLong {
        len: usize,
        max: usize,
    },
    /// The DTD's entities could expand past [`MAX_SVG_ENTITY_EXPANSION`].
    EntityExpansion {
        bound: u64,
        max: u64,
    },
    /// A path reaches farther from the image than [`MAX_SVG_EXTENT`].
    TooFarOut {
        extent: f32,
        max: f32,
    },
    /// A stroked path reaches farther than [`MAX_STROKE_REACH`] in its own
    /// coordinates.
    StrokeTooFar {
        reach: f32,
        max: f32,
    },
    /// usvg or resvg panicked (caught by [`guarded`]).
    Panicked(String),
    /// Something outside the icon subset bevy_markup renders (ADR 0051): an
    /// element not in [`ALLOWED_ELEMENTS`], a `filter` property, or (should
    /// one get past those) a filter, mask, pattern, text or image in the
    /// converted tree. Names it (`<filter>`, `the filter property`).
    Unsupported(String),
}

impl fmt::Display for SvgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(err) => write!(f, "{err}"),
            Self::Scale(scale) => write!(f, "scale {scale} must be finite and above zero"),
            Self::TooExpensive { estimate, max } => write!(
                f,
                "too expensive to draw (estimated cost {estimate}, limit {max}): \
                 reduce its filters, masks, clip paths or group opacity, or its size"
            ),
            Self::Allocation { width, height } => {
                write!(f, "couldn't allocate a {width}x{height} image")
            }
            Self::TooDeep { depth, max } => write!(
                f,
                "nests too deeply (depth {depth}, limit {max}; nested elements count 1, \
                 nested <svg> 2, each followed url(#…)/href reference 6 more)"
            ),
            Self::TooLarge { work, max } => write!(
                f,
                "expands too far to convert (estimated work {work}, limit {max}): \
                 reduce its <use> copies, the shapes inheriting a gradient, its \
                 arcs' radii or its style attributes"
            ),
            Self::ReferenceCycle => {
                write!(
                    f,
                    "a url(#…)/href reference (or an inherited fill or stroke) leads \
                     back to an element it came from"
                )
            }
            Self::TooManyReferences { max } => {
                write!(f, "more than {max} url(#…)/href references")
            }
            Self::IdTooLong { len, max } => {
                write!(f, "an id is {len} bytes long (limit {max})")
            }
            Self::EntityExpansion { bound, max } => write!(
                f,
                "its DTD entities could expand to {bound} bytes (limit {max}): remove the \
                 entity declarations or their uses"
            ),
            Self::StyleTooLong { len, max } => write!(
                f,
                "a style attribute is {len} bytes long (limit {max}): move its \
                 declarations into presentation attributes"
            ),
            Self::TooFarOut { extent, max } => write!(
                f,
                "draws too far outside the image (a path reaches {extent:.0} px from it at \
                 this size, limit {max:.0}): reduce its coordinates, radii or stroke widths"
            ),
            Self::StrokeTooFar { reach, max } => write!(
                f,
                "a stroked path reaches {reach:.0} units from its origin, stroke included \
                 (limit {max:.0}): scale its coordinates down and its transform up, or \
                 reduce its stroke width"
            ),
            Self::Panicked(message) => write!(f, "the SVG renderer panicked: {message}"),
            Self::Unsupported(what) => write!(
                f,
                "{what} isn't in the SVG subset bevy_markup renders (shapes, paths, \
                 groups, use, gradients, clip paths)"
            ),
        }
    }
}

impl std::error::Error for SvgError {}

/// The bounds one rasterization works within.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub side: u32,
    pub cost: u64,
    /// The conversion budget when the bytes are parsed too.
    pub work: u64,
}

impl Limits {
    pub const DEFAULT: Limits = Limits {
        side: MAX_SVG_SIDE,
        cost: MAX_SVG_COST,
        work: MAX_SVG_WORK,
    };
}

/// A drawn SVG.
pub(crate) struct Raster {
    pub image: Image,
    pub width: u32,
    pub height: u32,
    /// The requested size exceeded [`Limits::side`].
    pub downscaled: bool,
    /// The cost estimate the draw was allowed on.
    pub cost: u64,
}

/// usvg options that resolve no `<image href>`: usvg's default resolver
/// reads any file path the process can (absolute, cwd-relative, `..`) and
/// embeds `data:` URLs (probe report §2).
fn options() -> usvg::Options<'static> {
    usvg::Options {
        resources_dir: None,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    }
}

/// Parses an SVG the way `usvg::Tree::from_data` does, with one step in
/// between: the XML is parsed once (roxmltree, configured as usvg's
/// `from_str` configures it), [`svg_bounds::bounds`] bounds how deeply usvg
/// would recurse and how much it would build, and only then does usvg
/// convert that same document (`Tree::from_xmltree`). One parse, so the
/// check and usvg can't disagree about the document's structure (a DTD
/// entity expanding into markup, say).
pub(crate) fn parse(bytes: &[u8]) -> Result<usvg::Tree, SvgError> {
    parse_within(bytes, MAX_SVG_WORK)
}

/// [`parse`] within a conversion budget other than [`MAX_SVG_WORK`].
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn parse_within(bytes: &[u8], max_work: u64) -> Result<usvg::Tree, SvgError> {
    guarded(|| parse_unguarded(bytes, max_work, u64::MAX).map(|tree| tree.expect("no deferral")))
}

/// [`parse`], unless its conversion work is over `sync_work`: then
/// `Ok(None)`, after only the XML parse and the bounds (an inline
/// document converts on a task then, bug_0208).
pub(crate) fn parse_unless_costly(
    bytes: &[u8],
    sync_work: u64,
) -> Result<Option<usvg::Tree>, SvgError> {
    guarded(|| parse_unguarded(bytes, MAX_SVG_WORK, sync_work))
}

/// Runs usvg or resvg work, turning a panic into [`SvgError::Panicked`].
/// Both still panic on some inputs where overflow checks are on (debug
/// builds, fuzzing): resvg 0.50's `feTurbulence` adds past `i32::MAX`
/// after enough octaves (resvg #1185, UPSTREAM U20). Bevy already turns a
/// panicking asset loader into a failed load (`AssetLoaderPanic`), but the
/// redraws of [`rasterize_svg_images`] run as `AsyncComputeTaskPool`
/// tasks, and polling a task that panicked re-raises the panic in the
/// poller: the app's main thread (checked with a probe, ADR 0038 probe
/// report §8). Here it's an error: the size isn't redrawn. (With `panic =
/// "abort"` nothing can catch it, but such builds normally have overflow
/// checks off, and the arithmetic wraps.)
fn guarded<T>(work: impl FnOnce() -> Result<T, SvgError>) -> Result<T, SvgError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|payload| {
        let message = payload
            .downcast_ref::<&str>()
            .map(|message| message.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "(no message)".to_string());
        Err(SvgError::Panicked(message))
    })
}

/// `Ok(None)` when the document is within `max_work` but its work is over
/// `defer_over`.
fn parse_unguarded(
    bytes: &[u8],
    max_work: u64,
    defer_over: u64,
) -> Result<Option<usvg::Tree>, SvgError> {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        return Err(SvgError::Parse(usvg::Error::SvgzFeatureNotEnabled));
    }
    let text =
        std::str::from_utf8(bytes).map_err(|_| SvgError::Parse(usvg::Error::NotAnUtf8Str))?;
    let document = parse_xml(text)?;
    check_subset(&document)?;
    let bounds = svg_bounds::bounds(&document, svg_bounds::MAX_REFERENCES)?;
    if bounds.depth > svg_bounds::MAX_DEPTH {
        return Err(SvgError::TooDeep {
            depth: bounds.depth,
            max: svg_bounds::MAX_DEPTH,
        });
    }
    if bounds.work > max_work {
        return Err(SvgError::TooLarge {
            work: bounds.work,
            max: max_work,
        });
    }
    if bounds.work > defer_over {
        return Ok(None);
    }
    let tree = usvg::Tree::from_xmltree(&document, &options()).map_err(SvgError::Parse)?;
    check_tree(tree.root())?;
    Ok(Some(tree))
}

/// The SVG elements bevy_markup renders (ADR 0051): shapes and paths,
/// groups, `defs`/`symbol`/`use`, gradients and clip paths, and the
/// elements usvg ignores (`title`, `desc`, `metadata`). Every document of
/// seven public icon and emoji sets (31,828 files: Lucide, Tabler,
/// Material Design Icons, game-icons.net, Font Awesome, Twemoji, OpenMoji)
/// uses only these. Filters, masks, patterns, markers, text, `<style>`
/// sheets and images are refused: they caused most of the SVG engine's
/// bugs and needed most of the guards (bug_0188–bug_0248).
pub(crate) const ALLOWED_ELEMENTS: [&str; 20] = [
    "svg",
    "g",
    "defs",
    "symbol",
    "use",
    "a",
    "path",
    "rect",
    "circle",
    "ellipse",
    "line",
    "polyline",
    "polygon",
    "linearGradient",
    "radialGradient",
    "stop",
    "clipPath",
    "title",
    "desc",
    "metadata",
];

/// The most text a document's DTD entities may expand to, as the loader
/// estimates it before parsing (4 MiB: a few milliseconds of XML parsing;
/// an editor's `ns_*` URI entities need kilobytes).
pub const MAX_SVG_ENTITY_EXPANSION: u64 = 1 << 22;

/// The most nodes the XML parse builds: past what any document within
/// [`MAX_SVG_WORK`] can hold (an element instance costs 16 units).
const MAX_XML_NODES: u32 = 1 << 20;

/// An upper bound on what `text`'s internal DTD entities can expand to:
/// every `&` taken as a reference, each expanding to at most 256 entity
/// values, each as long as the longest value declared. 0 without a
/// reference or an entity declaration.
///
/// Linear in the text: each declaration's value is the first quoted
/// string after it, and the searches for quotes only move forward (a
/// search per declaration from where it starts made a text of unquoted
/// declarations quadratic, bug_0273).
pub(crate) fn entity_expansion_bound(text: &str) -> u64 {
    const DECLARATION: &str = "<!ENTITY";
    let references = text.bytes().filter(|&b| b == b'&').count() as u64;
    if references == 0 || !text.contains(DECLARATION) {
        return 0;
    }
    let bytes = text.as_bytes();
    // The first position at or after `from` holding a byte `is` accepts
    // (the length if none). `found` keeps the last answer: `from` never
    // decreases between calls, so no byte is searched twice.
    let seek = |found: &mut Option<usize>, from: usize, is: &dyn Fn(u8) -> bool| -> usize {
        if let Some(at) = *found
            && at >= from
        {
            return at;
        }
        let at = bytes[from..]
            .iter()
            .position(|&b| is(b))
            .map_or(bytes.len(), |i| from + i);
        *found = Some(at);
        at
    };
    let (mut any_quote, mut double, mut single) = (None, None, None);
    let mut longest = 0;
    let mut start = 0;
    while let Some(at) = text[start..].find(DECLARATION) {
        start += at + DECLARATION.len();
        // The value is the first quoted string; unclosed, it runs to the
        // end (an over-estimate either way).
        let open = seek(&mut any_quote, start, &|b| b == b'"' || b == b'\'');
        let length = if open == bytes.len() {
            bytes.len() - start
        } else if bytes[open] == b'"' {
            seek(&mut double, open + 1, &|b| b == b'"') - (open + 1)
        } else {
            seek(&mut single, open + 1, &|b| b == b'\'') - (open + 1)
        };
        longest = longest.max(length);
    }
    references
        .saturating_mul(256)
        .saturating_mul(longest as u64)
}

/// Parses SVG text as XML, as usvg configures roxmltree (DTDs allowed), once
/// its entities' expansion is bounded ([`MAX_SVG_ENTITY_EXPANSION`]) and
/// with at most [`MAX_XML_NODES`] nodes.
pub(crate) fn parse_xml(text: &str) -> Result<roxmltree::Document<'_>, SvgError> {
    let bound = entity_expansion_bound(text);
    if bound > MAX_SVG_ENTITY_EXPANSION {
        return Err(SvgError::EntityExpansion {
            bound,
            max: MAX_SVG_ENTITY_EXPANSION,
        });
    }
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        nodes_limit: MAX_XML_NODES,
        ..roxmltree::ParsingOptions::default()
    };
    roxmltree::Document::parse_with_options(text, options)
        .map_err(|err| SvgError::Parse(usvg::Error::ParsingFailed(err)))
}

/// Refuses a document with an SVG element outside [`ALLOWED_ELEMENTS`], a
/// `style` attribute longer than [`svg_bounds::MAX_STYLE_BYTES`] (before
/// reading any), or a `filter` property other than `none` (as an attribute
/// or in `style`):
/// usvg turns CSS filter functions (`blur()`, `drop-shadow()`) into filters
/// with no `<filter>` element. Elements in other namespaces (an editor's
/// own, such as Inkscape's) are skipped: usvg ignores them — except a
/// `style` element, refused in any namespace: usvg reads style sheets by
/// local name. An element in no namespace is checked like an SVG one.
fn check_subset(document: &roxmltree::Document) -> Result<(), SvgError> {
    svg_bounds::check_style_lengths(document)?;
    let filter = || SvgError::Unsupported("the filter property".to_owned());
    for node in document.descendants().filter(roxmltree::Node::is_element) {
        let tag = node.tag_name();
        let svg = matches!(tag.namespace(), None | Some("http://www.w3.org/2000/svg"));
        if (svg && !ALLOWED_ELEMENTS.contains(&tag.name())) || tag.name() == "style" {
            return Err(SvgError::Unsupported(format!("<{}>", tag.name())));
        }
        for attribute in node.attributes() {
            match attribute.name() {
                "filter" if attribute.value().trim() != "none" => return Err(filter()),
                "style" => {
                    for declaration in simplecss::DeclarationTokenizer::from(attribute.value()) {
                        if declaration.name == "filter" && declaration.value.trim() != "none" {
                            return Err(filter());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Refuses a converted tree holding what [`check_subset`] keeps out of the
/// document — a filter, mask, pattern, text or image — should anything get
/// past it: the cost and extent models don't price them. Also refuses a
/// stroked path reaching past [`MAX_STROKE_REACH`], before anything asks
/// usvg for its stroke's bounding box. Iterative.
fn check_tree(root: &usvg::Group) -> Result<(), SvgError> {
    let unsupported = |what: &str| Err(SvgError::Unsupported(what.to_owned()));
    let mut groups = vec![root];
    while let Some(group) = groups.pop() {
        if !group.filters().is_empty() {
            return unsupported("a filter");
        }
        if group.mask().is_some() {
            return unsupported("a mask");
        }
        let mut clip = group.clip_path();
        while let Some(path) = clip {
            groups.push(path.root());
            clip = path.clip_path();
        }
        for child in group.children() {
            match child {
                usvg::Node::Group(child) => groups.push(child),
                usvg::Node::Path(path) => {
                    let fill = path.fill().map(|fill| fill.paint());
                    let stroke = path.stroke().map(|stroke| stroke.paint());
                    if fill
                        .into_iter()
                        .chain(stroke)
                        .any(|paint| matches!(paint, usvg::Paint::Pattern(_)))
                    {
                        return unsupported("a pattern");
                    }
                    if let Some(stroke) = path.stroke() {
                        let reach = stroke_reach(path, stroke);
                        // `!(<=)`: NaN is too far too.
                        if !(reach <= MAX_STROKE_REACH) {
                            return Err(SvgError::StrokeTooFar {
                                reach,
                                max: MAX_STROKE_REACH,
                            });
                        }
                    }
                }
                usvg::Node::Text(_) => return unsupported("text"),
                usvg::Node::Image(_) => return unsupported("an image"),
            }
        }
    }
    Ok(())
}

/// The pixel size to draw `tree` at: intrinsic size × `scale`, rounded up,
/// scaled down uniformly to fit `max_side`. `true` when it was scaled down.
pub(crate) fn raster_size(
    tree: &usvg::Tree,
    scale: f32,
    max_side: u32,
) -> Result<(u32, u32, bool), SvgError> {
    if !scale.is_finite() || scale <= 0.0 {
        return Err(SvgError::Scale(scale));
    }
    let size = tree.size();
    // f64: a huge intrinsic size times the scale stays finite.
    let width = f64::from(size.width()) * f64::from(scale);
    let height = f64::from(size.height()) * f64::from(scale);
    let max = f64::from(max_side.max(1));
    let fit = (max / width.max(height)).min(1.0);
    let side = |len: f64| ((len * fit).ceil() as u32).clamp(1, max_side.max(1));
    Ok((side(width), side(height), fit < 1.0))
}

/// Parses, budgets and draws an SVG.
pub(crate) fn rasterize(bytes: &[u8], scale: f32, limits: Limits) -> Result<Raster, SvgError> {
    let tree = parse_within(bytes, limits.work)?;
    let (width, height, downscaled) = raster_size(&tree, scale, limits.side)?;
    let (image, cost) = draw(&tree, width, height, limits)?;
    Ok(Raster {
        image,
        width,
        height,
        downscaled,
        cost,
    })
}

/// Budgets and draws a parsed SVG into a `width`×`height` image (both at
/// most `limits.side`); the image and the cost estimate it was allowed on.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn draw(
    tree: &usvg::Tree,
    width: u32,
    height: u32,
    limits: Limits,
) -> Result<(Image, u64), SvgError> {
    guarded(|| draw_unguarded(tree, width, height, limits, None))
}

/// [`draw`] with a cost estimate already computed by the caller (so
/// [`InlineSvgs::image`] doesn't walk the tree twice on the main thread).
fn draw_with_cost(
    tree: &usvg::Tree,
    width: u32,
    height: u32,
    limits: Limits,
    cost: u64,
) -> Result<(Image, u64), SvgError> {
    guarded(|| draw_unguarded(tree, width, height, limits, Some(cost)))
}

fn draw_unguarded(
    tree: &usvg::Tree,
    width: u32,
    height: u32,
    limits: Limits,
    precomputed_cost: Option<u64>,
) -> Result<(Image, u64), SvgError> {
    let (width, height) = (
        width.clamp(1, limits.side.max(1)),
        height.clamp(1, limits.side.max(1)),
    );
    let cost = precomputed_cost.unwrap_or_else(|| estimate_cost(tree, width, height, limits.cost));
    if cost > limits.cost {
        return Err(SvgError::TooExpensive {
            estimate: cost,
            max: limits.cost,
        });
    }
    let size = tree.size();
    let transform = tiny_skia::Transform::from_scale(
        width as f32 / size.width(),
        height as f32 / size.height(),
    );
    check_extent(tree, transform)?;
    // Checked before the allocation: tiny-skia aborts the process on a
    // failed one rather than returning `None` (probe §4).
    let mut pixmap =
        tiny_skia::Pixmap::new(width, height).ok_or(SvgError::Allocation { width, height })?;
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    // tiny-skia stores premultiplied alpha; Bevy UI blends straight alpha.
    // The channels are sRGB-encoded (tiny-skia blends in sRGB, as browsers
    // do), hence `Rgba8UnormSrgb`.
    let data = pixmap
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect();
    let image = Image::new(
        wgpu_types::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        wgpu_types::TextureDimension::D2,
        data,
        wgpu_types::TextureFormat::Rgba8UnormSrgb,
        // Kept in the main world too: `<img>` sizing and `%` border-image
        // slices read the image's size.
        RenderAssetUsages::default(),
    );
    Ok((image, cost))
}

/// A parsed `.svg`, for drawing it again at another size (ADR 0038 §3).
/// Its own asset type behind its own loader, loaded typed: a labeled
/// sub-asset of the `Image` load would be found by extension alone, and
/// another crate's `.svg` loader registered after ours would take it
/// (probe report §1).
#[derive(Asset, TypePath)]
pub(crate) struct SvgDocument {
    tree: std::sync::Arc<usvg::Tree>,
}

/// Loads `.svg` files as [`SvgDocument`]s, with the same checks as
/// [`SvgLoader`] (the depth bound, the refusing resolver).
#[derive(Default, TypePath)]
pub(crate) struct SvgDocumentLoader;

impl AssetLoader for SvgDocumentLoader {
    type Asset = SvgDocument;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &(),
        load_context: &mut LoadContext<'_>,
    ) -> Result<SvgDocument, BevyError> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let tree = parse(&bytes).map_err(|err| format!("svg {}: {err}", load_context.path()))?;
        Ok(SvgDocument {
            tree: std::sync::Arc::new(tree),
        })
    }

    fn extensions(&self) -> &[&str] {
        &["svg"]
    }
}

/// On an `<img>` span showing an SVG: what the build put there and what
/// is drawn instead (ADR 0038 §3). The build writes the 1× `source`
/// whenever it updates the span; [`rasterize_svg_images`] puts the raster
/// back in the same frame, before Bevy's UI systems read it.
#[derive(Component)]
pub(crate) struct SvgRaster {
    /// The 1× image the build writes (`Handle<Image>` of the `.svg`).
    source: Handle<Image>,
    document: Handle<SvgDocument>,
    /// The source's size: the SVG's intrinsic size in CSS px. `size_images`
    /// keeps the aspect ratio from this, not from the raster's rounded size.
    pub intrinsic: Vec2,
    /// The raster on screen and its pixel size.
    shown: Option<(UVec2, Handle<Image>)>,
    /// The size asked for last frame: a size is drawn once it holds for a
    /// frame, not on every step of a resize.
    wanted: Option<UVec2>,
}

/// Rasters of [`SvgDocument`]s by pixel size: drawn ones (shared by every
/// span showing that document at that size), draws in flight, and sizes
/// the budget refused. Entries no span uses are dropped each frame.
#[derive(Resource, Default)]
pub(crate) struct SvgRasters {
    ready: std::collections::HashMap<(AssetId<SvgDocument>, UVec2), Handle<Image>>,
    drawing: std::collections::HashMap<
        (AssetId<SvgDocument>, UVec2),
        bevy::tasks::Task<Result<Image, String>>,
    >,
    refused: std::collections::HashSet<(AssetId<SvgDocument>, UVec2)>,
}

impl SvgRasters {
    /// The bytes the ready and in-flight rasters hold.
    fn used_bytes(&self) -> u64 {
        self.ready
            .keys()
            .chain(self.drawing.keys())
            .map(|key| raster_bytes(key.1))
            .sum()
    }

    /// Collects completed background draw tasks into `ready` or `refused`.
    fn poll_finished(&mut self, images: &mut Assets<Image>) {
        let finished: Vec<_> = self
            .drawing
            .iter_mut()
            .filter_map(|(key, task)| {
                bevy::tasks::futures::check_ready(task).map(|result| (*key, result))
            })
            .collect();
        for (key, result) in finished {
            self.drawing.remove(&key);
            match result {
                Ok(image) => {
                    self.ready.insert(key, images.add(image));
                }
                Err(err) => {
                    debug!("svg: not redrawn at {}x{}: {err}", key.1.x, key.1.y);
                    self.refused.insert(key);
                }
            }
        }
    }

    /// Drops every cached, refused, or in-flight raster for reloaded documents.
    fn invalidate(&mut self, reloaded: &std::collections::HashSet<AssetId<SvgDocument>>) {
        if reloaded.is_empty() {
            return;
        }
        self.ready.retain(|key, _| !reloaded.contains(&key.0));
        self.refused.retain(|key| !reloaded.contains(&key.0));
        // A draw of the old tree would land in `ready` under the same key
        // (bug_0212); dropping its task cancels it.
        self.drawing.retain(|key, _| !reloaded.contains(&key.0));
    }

    /// Returns a ready raster for `key`, or spawns an async draw if the
    /// document is loaded and the memory budget allows it.
    fn request(
        &mut self,
        key: (AssetId<SvgDocument>, UVec2),
        document: &Handle<SvgDocument>,
        documents: &Assets<SvgDocument>,
        used: &mut u64,
    ) -> Option<Handle<Image>> {
        if let Some(handle) = self.ready.get(&key) {
            return Some(handle.clone());
        }
        let target = key.1;
        if !self.refused.contains(&key)
            && !self.drawing.contains_key(&key)
            && *used + raster_bytes(target) <= MAX_SVG_RASTER_BYTES
            && let Some(document) = documents.get(document)
        {
            *used += raster_bytes(target);
            let tree = document.tree.clone();
            let task = bevy::tasks::AsyncComputeTaskPool::get().spawn(async move {
                draw(&tree, target.x, target.y, Limits::DEFAULT)
                    .map(|(image, _)| image)
                    .map_err(|err| err.to_string())
            });
            self.drawing.insert(key, task);
        }
        None
    }
}

/// Inline `<svg>` documents (ADR 0038 §4), keyed by their prepared source
/// text ([`prepare_inline`]): each distinct text is parsed once and drawn
/// once at its intrinsic size; every element showing it shares the image.
/// The build asks for an image while it collects (`Styler::inline_svg_of`)
/// and gets a handle reserved in `Assets<Image>` plus the intrinsic size,
/// so the inline box is sized in that same build. A cheap document is
/// drawn right away and inserted by [`finish_inline_svgs`] in the same
/// frame (a `:hover` recolor shows no blank frame); a costly or large one
/// draws on the `AsyncComputeTaskPool`, and its insertion is a `Modified`
/// event, which restyles the UI as an `<img>` load does.
#[derive(Resource, Default)]
pub(crate) struct InlineSvgs {
    inner: std::sync::Mutex<InlineInner>,
    /// The bytes the entries' images hold or will hold (reserved before a
    /// drawing starts, also on a task; [`MAX_SVG_RASTER_BYTES`]).
    bytes: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

/// Reserves `bytes` in `used` if they fit [`MAX_SVG_RASTER_BYTES`].
fn reserve(used: &std::sync::atomic::AtomicU64, bytes: u64) -> bool {
    use std::sync::atomic::Ordering;
    // A compare-exchange loop: `fetch_update` is deprecated from Rust 1.99
    // (renamed `try_update`, which 1.98 lacks), and CI builds on the
    // latest stable with `-D warnings`.
    let mut held = used.load(Ordering::SeqCst);
    loop {
        let Some(total) = held
            .checked_add(bytes)
            .filter(|&total| total <= MAX_SVG_RASTER_BYTES)
        else {
            return false;
        };
        match used.compare_exchange_weak(held, total, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return true,
            Err(current) => held = current,
        }
    }
}

fn release(used: &std::sync::atomic::AtomicU64, bytes: u64) {
    used.fetch_sub(bytes, std::sync::atomic::Ordering::SeqCst);
}

#[derive(Default)]
struct InlineInner {
    entries: std::collections::HashMap<String, InlineEntry>,
    /// Texts refused during the build, by hash (bug_0208: refusals weren't
    /// remembered, so every build of the UI converted the text again, on
    /// the main thread). Cleared when it grows past
    /// [`INLINE_MAX_REFUSED`] or the fonts change.
    refused: std::collections::HashSet<u64>,
    /// Texts that didn't fit [`MAX_SVG_RASTER_BYTES`], by hash: retried
    /// once an entry is dropped.
    over_budget: std::collections::HashSet<u64>,
    hasher: std::hash::RandomState,
    /// The document behind each entry's image (bug_0211: the redraw
    /// scanned every entry per span per frame).
    documents: std::collections::HashMap<AssetId<Image>, Handle<SvgDocument>>,
    /// Drawn during the build, inserted by `finish_inline_svgs`.
    ready: Vec<(AssetId<Image>, Image)>,
    drawing: Vec<(
        String,
        bevy::tasks::Task<Result<(Image, std::sync::Arc<usvg::Tree>), InlineFailure>>,
    )>,
}

impl InlineInner {
    fn hash(&self, key: &str) -> u64 {
        use std::hash::BuildHasher;
        self.hasher.hash_one(key)
    }
}

/// Why an inline drawing task drew nothing.
enum InlineFailure {
    /// Its bytes didn't fit [`MAX_SVG_RASTER_BYTES`]: retried, like the
    /// build's own refusal, once an entry frees memory (bug_0237).
    OverBudget,
    Failed(String),
}

struct InlineEntry {
    image: Handle<Image>,
    /// `None` until a large document's task has parsed it.
    intrinsic: Option<Vec2>,
    tree: Option<std::sync::Arc<usvg::Tree>>,
    /// For the display-size redraw (`rasterize_svg_images`).
    document: Option<Handle<SvgDocument>>,
    /// Frames in a row no `InlineImage` showed it.
    unused: u32,
    /// Its image's bytes, reserved in [`InlineSvgs::bytes`].
    bytes: u64,
}

/// Inline source text up to this size is parsed during the build; larger
/// text is parsed on a task (the build doesn't stall on it).
const INLINE_SYNC_BYTES: usize = 64 * 1024;
/// A document estimated to cost up to this many units (~1–4 ms, probe
/// report §7) is drawn during the build; a costlier one on a task.
const INLINE_SYNC_COST: u64 = 1 << 20;
/// Inline text whose conversion work ([`svg_bounds::bounds`]) is over
/// this (~1 ms in release, ADR 0040's ~60 ns a unit) is converted on a
/// task even when it's short: the build doesn't stall on it (bug_0208: a
/// 1.2 KB `<use>` fan-out took 0.5 s on the main thread).
const INLINE_SYNC_WORK: u64 = 1 << 14;
/// Refused inline texts remembered at most (hashes; the set is cleared
/// past it).
const INLINE_MAX_REFUSED: usize = 4096;
/// Frames an unused inline image is kept (a restyle that re-collects the
/// element finds it again); then it's dropped.
const INLINE_KEEP_FRAMES: u32 = 120;

/// An inline `<svg>`'s source as an SVG document: the element's own text
/// (`raw`, as the template rendered it), with what HTML supplies and XML
/// needs added to its start tag: the SVG namespace (and `xlink`'s, when
/// the text uses `xlink:`), and `color` set to the element's computed CSS
/// color, so `currentColor` follows the cascade (`svg { color: … }`,
/// `:hover`, themes). Attributes the author wrote are kept; an author's
/// `color` attribute wins, as in a browser. `None` if `raw` doesn't start
/// with an `<svg` start tag.
pub(crate) fn prepare_inline(raw: &str, color: Option<[u8; 4]>) -> Option<String> {
    let rest = raw.strip_prefix("<svg")?;
    if !rest.starts_with(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/') {
        return None;
    }
    let names = attribute_names(rest)?;
    let has = |name: &str| names.contains(&name);
    let mut added = String::new();
    if !has("xmlns") {
        added += r#" xmlns="http://www.w3.org/2000/svg""#;
    }
    if raw.contains("xlink:") && !has("xmlns:xlink") {
        added += r#" xmlns:xlink="http://www.w3.org/1999/xlink""#;
    }
    if let Some([r, g, b, a]) = color
        && !has("color")
    {
        let alpha = f32::from(a) / 255.0;
        added += &format!(" color=\"rgba({r}, {g}, {b}, {alpha})\"");
    }
    Some(format!("<svg{added}{rest}"))
}

/// The attribute names of a start tag, from just after its name up to its
/// `>` (`None` if there's none). Quoted values are skipped whole, as HTML
/// reads them: a word inside `class="icon color"` is no attribute
/// (bug_0210).
fn attribute_names(tag: &str) -> Option<Vec<&str>> {
    let bytes = tag.as_bytes();
    let skip = |i: &mut usize, pred: fn(u8) -> bool| {
        while bytes.get(*i).is_some_and(|&byte| pred(byte)) {
            *i += 1;
        }
    };
    let mut names = Vec::new();
    let mut i = 0;
    loop {
        skip(&mut i, |b| b.is_ascii_whitespace() || b == b'/');
        if *bytes.get(i)? == b'>' {
            return Some(names);
        }
        let start = i;
        // An attribute name runs up to whitespace, `/`, `>` or `=` (a
        // leading `=` is part of it, as HTML's tokenizer has it).
        i += 1;
        skip(&mut i, |b| {
            !(b.is_ascii_whitespace() || matches!(b, b'/' | b'>' | b'='))
        });
        names.push(&tag[start..i]);
        skip(&mut i, |b| b.is_ascii_whitespace());
        if bytes.get(i) != Some(&b'=') {
            continue;
        }
        i += 1;
        skip(&mut i, |b| b.is_ascii_whitespace());
        match bytes.get(i) {
            Some(&quote @ (b'"' | b'\'')) => {
                i += 1;
                while *bytes.get(i)? != quote {
                    i += 1;
                }
                i += 1;
            }
            _ => skip(&mut i, |b| !(b.is_ascii_whitespace() || b == b'>')),
        }
    }
}

impl InlineSvgs {
    fn lock(&self) -> std::sync::MutexGuard<'_, InlineInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// The image for a prepared inline document and its intrinsic size
    /// (`None` while a large document parses). `None` if it doesn't parse
    /// or is refused (logged once per text at `debug`).
    #[cfg_attr(feature = "hotpath", hotpath::measure(impl_type = "InlineSvgs"))]
    pub(crate) fn image(
        &self,
        text: String,
        images: &Assets<Image>,
    ) -> Option<(Handle<Image>, Option<Vec2>)> {
        let mut inner = self.lock();
        if let Some(entry) = inner.entries.get_mut(&text) {
            entry.unused = 0;
            return Some((entry.image.clone(), entry.intrinsic));
        }
        let hash = inner.hash(&text);
        if inner.refused.contains(&hash) || inner.over_budget.contains(&hash) {
            return None;
        }
        let refuse = |inner: &mut InlineInner, err: &dyn std::fmt::Display| {
            debug!("inline svg skipped: {err}");
            if inner.refused.len() >= INLINE_MAX_REFUSED {
                inner.refused.clear();
            }
            inner.refused.insert(hash);
            None
        };
        let image = images.reserve_handle();
        let mut entry = InlineEntry {
            image: image.clone(),
            intrinsic: None,
            tree: None,
            document: None,
            unused: 0,
            bytes: 0,
        };
        let parsed = if text.len() <= INLINE_SYNC_BYTES {
            match parse_unless_costly(text.as_bytes(), INLINE_SYNC_WORK) {
                Ok(parsed) => parsed,
                Err(err) => return refuse(&mut inner, &err),
            }
        } else {
            None
        };
        if let Some(tree) = parsed {
            let tree = std::sync::Arc::new(tree);
            let (width, height, _) = match raster_size(&tree, 1.0, MAX_SVG_SIDE) {
                Ok(size) => size,
                Err(err) => return refuse(&mut inner, &err),
            };
            entry.intrinsic = Some(Vec2::new(width as f32, height as f32));
            // Over the hard budget: refused now, no task, no empty image
            // (the element shows nothing, as a refused `<img>` does).
            let cost = estimate_cost(&tree, width, height, MAX_SVG_COST);
            if cost > MAX_SVG_COST {
                let err = SvgError::TooExpensive {
                    estimate: cost,
                    max: MAX_SVG_COST,
                };
                return refuse(&mut inner, &err);
            }
            let bytes = raster_bytes(UVec2::new(width, height));
            if !reserve(&self.bytes, bytes) {
                debug!("inline svg not drawn: the drawn SVGs hold MAX_SVG_RASTER_BYTES");
                inner.over_budget.insert(hash);
                return None;
            }
            entry.bytes = bytes;
            if cost <= INLINE_SYNC_COST {
                match draw_with_cost(&tree, width, height, Limits::DEFAULT, cost) {
                    Ok((drawn, _)) => inner.ready.push((image.id(), drawn)),
                    Err(err) => {
                        release(&self.bytes, bytes);
                        return refuse(&mut inner, &err);
                    }
                }
            } else {
                let task_tree = tree.clone();
                let task = bevy::tasks::AsyncComputeTaskPool::get().spawn(async move {
                    draw_with_cost(&task_tree, width, height, Limits::DEFAULT, cost)
                        .map(|(image, _)| (image, task_tree))
                        .map_err(|err| InlineFailure::Failed(err.to_string()))
                });
                inner.drawing.push((text.clone(), task));
            }
            entry.tree = Some(tree);
        } else {
            let task_text = text.clone();
            let used = self.bytes.clone();
            let task = bevy::tasks::AsyncComputeTaskPool::get().spawn(async move {
                let failed = |err: SvgError| InlineFailure::Failed(err.to_string());
                let tree = parse(task_text.as_bytes()).map_err(failed)?;
                let (width, height, _) = raster_size(&tree, 1.0, MAX_SVG_SIDE).map_err(failed)?;
                // Reserved here (the size wasn't known before the parse);
                // `finish_inline_svgs` records it on the entry.
                let bytes = raster_bytes(UVec2::new(width, height));
                if !reserve(&used, bytes) {
                    return Err(InlineFailure::OverBudget);
                }
                let tree = std::sync::Arc::new(tree);
                draw(&tree, width, height, Limits::DEFAULT)
                    .map(|(image, _)| (image, tree))
                    .map_err(|err| {
                        release(&used, bytes);
                        failed(err)
                    })
            });
            inner.drawing.push((text.clone(), task));
        }
        let intrinsic = entry.intrinsic;
        inner.entries.insert(text, entry);
        Some((image, intrinsic))
    }

    /// The parsed document behind an inline image, for the redraw.
    pub(crate) fn document_of(&self, image: AssetId<Image>) -> Option<Handle<SvgDocument>> {
        self.lock().documents.get(&image).cloned()
    }
}

/// After the build: inserts the inline images it drew, finishes the drawing
/// tasks, gives each parsed inline document an [`SvgDocument`] (for the
/// display-size redraw), and drops entries no `InlineImage` has shown for
/// [`INLINE_KEEP_FRAMES`] frames.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn finish_inline_svgs(
    inline: Res<InlineSvgs>,
    mut images: ResMut<Assets<Image>>,
    mut documents: ResMut<Assets<SvgDocument>>,
    spans: Query<(&bevy::ui::widget::InlineImage, Option<&SvgRaster>)>,
) {
    let mut inner = inline.lock();
    for (id, image) in std::mem::take(&mut inner.ready) {
        let _ = images.insert(id, image);
    }
    let mut finished = Vec::new();
    let mut i = 0;
    while i < inner.drawing.len() {
        if let Some(result) = bevy::tasks::futures::check_ready(&mut inner.drawing[i].1) {
            let (text, _) = inner.drawing.swap_remove(i);
            finished.push((text, result));
        } else {
            i += 1;
        }
    }
    for (text, result) in finished {
        let Some(entry) = inner.entries.get_mut(&text) else {
            continue;
        };
        match result {
            Ok((image, tree)) => {
                let id = entry.image.id();
                entry.intrinsic = Some(image.size().as_vec2());
                // A large text's task reserved its bytes; a costly
                // document's were reserved during the build.
                if entry.bytes == 0 {
                    entry.bytes = raster_bytes(image.size());
                }
                entry.tree = Some(tree);
                let _ = images.insert(id, image);
                // `Modified`, which restyles the UI showing it (its box
                // size wasn't known when the build collected it).
                let _ = images.get_mut(id);
            }
            Err(InlineFailure::Failed(err)) => {
                debug!("inline svg not drawn: {err}");
                // A costly document's bytes were reserved during the build.
                release(&inline.bytes, std::mem::take(&mut entry.bytes));
            }
            Err(InlineFailure::OverBudget) => {
                debug!("inline svg not drawn: the drawn SVGs hold MAX_SVG_RASTER_BYTES");
                // Forgotten, and remembered as over the budget: the next
                // build after memory frees up draws it (bug_0237: the
                // imageless entry stayed and was shown blank for good).
                inner.entries.remove(&text);
                let hash = inner.hash(&text);
                inner.over_budget.insert(hash);
            }
        }
    }
    let shown: std::collections::HashSet<AssetId<Image>> = spans
        .iter()
        .flat_map(|(image, raster)| {
            [
                Some(image.image.id()),
                raster.map(|raster| raster.source.id()),
            ]
        })
        .flatten()
        .collect();
    let inner = &mut *inner;
    let drawing: std::collections::HashSet<&str> = inner
        .drawing
        .iter()
        .map(|(text, _)| text.as_str())
        .collect();
    for (text, entry) in inner.entries.iter_mut() {
        if entry.document.is_none()
            && let Some(tree) = &entry.tree
        {
            let document = documents.add(SvgDocument { tree: tree.clone() });
            inner.documents.insert(entry.image.id(), document.clone());
            entry.document = Some(document);
        }
        if shown.contains(&entry.image.id()) || drawing.contains(text.as_str()) {
            entry.unused = 0;
        } else {
            entry.unused += 1;
        }
    }
    let documents = &mut inner.documents;
    let mut freed = false;
    inner.entries.retain(|_, entry| {
        let keep = entry.unused <= INLINE_KEEP_FRAMES;
        if !keep {
            documents.remove(&entry.image.id());
            release(&inline.bytes, entry.bytes);
            freed |= entry.bytes > 0;
        }
        keep
    });
    if freed {
        inner.over_budget.clear();
    }
}

/// On an element whose CSS `border-image`/`background-image` is an SVG:
/// the 1× image and mode the build gave it, and the sharper raster shown
/// instead (ADR 0038 §7). Like [`SvgRaster`], put back the same frame the
/// build re-inserts the 1× `ImageNode`.
#[derive(Component)]
pub(crate) struct SvgFrame {
    source: Handle<Image>,
    document: Handle<SvgDocument>,
    mode: NodeImageMode,
    shown: Option<(UVec2, Handle<Image>)>,
    wanted: Option<UVec2>,
}

/// `mode` for an image `scale`× the size it was written for, drawn with the
/// same logical geometry. Bevy reads slice insets in image px both to cut
/// the texture and to size the corners on screen (× `min(node / image,
/// max_corner_scale)`), and tiles at image size × `stretch_value`: insets
/// × scale with the corner cap ÷ scale, and tile stretch ÷ scale, cut the
/// same regions and draw them at the same size.
pub(crate) fn scale_mode(mode: &NodeImageMode, scale: f32) -> NodeImageMode {
    let tile = |mode: SliceScaleMode| match mode {
        SliceScaleMode::Tile { stretch_value } => SliceScaleMode::Tile {
            stretch_value: stretch_value / scale,
        },
        stretch => stretch,
    };
    match mode {
        NodeImageMode::Sliced(slicer) => NodeImageMode::Sliced(TextureSlicer {
            border: BorderRect {
                min_inset: slicer.border.min_inset * scale,
                max_inset: slicer.border.max_inset * scale,
            },
            center_scale_mode: tile(slicer.center_scale_mode),
            sides_scale_mode: tile(slicer.sides_scale_mode),
            max_corner_scale: slicer.max_corner_scale / scale,
        }),
        NodeImageMode::Tiled {
            tile_x,
            tile_y,
            stretch_value,
        } => NodeImageMode::Tiled {
            tile_x: *tile_x,
            tile_y: *tile_y,
            stretch_value: stretch_value / scale,
        },
        other => other.clone(),
    }
}

fn is_svg_path(path: &bevy::asset::AssetPath<'_>) -> bool {
    path.path()
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
}

fn clamp_target(size: Vec2) -> UVec2 {
    UVec2::new(
        (size.x.ceil() as u32).clamp(1, MAX_SVG_SIDE),
        (size.y.ceil() as u32).clamp(1, MAX_SVG_SIDE),
    )
}

/// Draws each SVG `<img>` at the pixel size it's shown at (its inline
/// box × the target's scale factor, `UiScale` included), so it stays sharp
/// under HiDPI, `UiScale` and CSS sizes larger than its own. Draws run on
/// the `AsyncComputeTaskPool`; until one finishes the previous image stays.
/// The swapped image keeps the box's logical size in `InlineImage`'s
/// `width`/`height`, or Bevy would size the box from the raster's pixels.
/// Runs after the build and `size_images` and before `UiSystems::Prepare`,
/// so a build that writes the 1× source back is undone the same frame.
#[allow(clippy::type_complexity)]
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn rasterize_svg_images(
    mut commands: Commands,
    server: Res<AssetServer>,
    inline: Res<InlineSvgs>,
    mut images: ResMut<Assets<Image>>,
    documents: Res<Assets<SvgDocument>>,
    mut document_events: MessageReader<AssetEvent<SvgDocument>>,
    mut rasters: ResMut<SvgRasters>,
    mut spans: Query<(
        Entity,
        &ChildOf,
        &mut bevy::ui::widget::InlineImage,
        &bevy::text::InlineBox,
        Option<&mut SvgRaster>,
    )>,
    blocks: Query<&ComputedNode>,
    mut frames: Query<
        (
            Entity,
            &mut ImageNode,
            &ComputedNode,
            Option<&mut SvgFrame>,
            Option<&crate::build::CssRoot>,
            Has<crate::nine_slice::NineSliceFrame>,
        ),
        Or<(
            With<crate::build::CssFrame>,
            With<crate::build::CssRoot>,
            With<crate::nine_slice::NineSliceFrame>,
        )>,
    >,
) {
    rasters.poll_finished(&mut images);

    // A document reloaded (the file changed): its rasters are stale.
    let reloaded: std::collections::HashSet<AssetId<SvgDocument>> = document_events
        .read()
        .filter_map(|event| match event {
            AssetEvent::Modified { id } => Some(*id),
            _ => None,
        })
        .collect();
    rasters.invalidate(&reloaded);

    // Over the budget, a span keeps its 1× drawing (bug_0209); a raster
    // dropped below frees room for the next frame.
    let mut used = rasters.used_bytes();
    let mut in_use = std::collections::HashSet::new();
    for (entity, parent, mut image, inline_box, mut raster) in &mut spans {
        if let Some(raster) = raster.as_mut()
            && reloaded.contains(&raster.document.id())
            && raster.shown.is_some()
        {
            // Back to the (also reloaded) 1x image until the redraw.
            raster.shown = None;
            raster.wanted = None;
            image.image = raster.source.clone();
        }
        // What the build put there: the raster's source if the span still
        // shows (or was reset to) it, else whatever it holds now.
        let source = match &raster {
            Some(raster)
                if image.image == raster.source
                    || raster
                        .shown
                        .as_ref()
                        .is_some_and(|(_, shown)| image.image == *shown) =>
            {
                raster.source.clone()
            }
            _ => image.image.clone(),
        };
        let mut raster = match raster {
            // The raster already names its document (bug_0211: the inline
            // cache was searched for every span every frame).
            Some(raster) if raster.source == source => raster,
            raster => {
                // An `<img src="….svg">` (its document loads by the same
                // path), or an inline `<svg>` (its document is the cache's).
                let svg_path = source.path().filter(|path| is_svg_path(path));
                let inline_doc = source
                    .path()
                    .is_none()
                    .then(|| inline.document_of(source.id()))
                    .flatten();
                if svg_path.is_none() && inline_doc.is_none() {
                    if raster.is_some() {
                        commands.entity(entity).remove::<SvgRaster>();
                    }
                    continue;
                }
                let Some(intrinsic) = images.get(&source).map(|image| image.size().as_vec2())
                else {
                    continue;
                };
                // A new `<img>`, or its `src` changed: start over.
                let document = match (svg_path, inline_doc) {
                    (Some(path), _) => server.load(path.clone_owned()),
                    (None, Some(document)) => document,
                    (None, None) => unreachable!(),
                };
                commands.entity(entity).insert(SvgRaster {
                    source,
                    document,
                    intrinsic,
                    shown: None,
                    wanted: None,
                });
                continue;
            }
        };
        let Some(intrinsic) = images.get(&source).map(|image| image.size().as_vec2()) else {
            continue;
        };
        let logical = inline_box.size;
        if !(logical.cmpgt(Vec2::ZERO).all() && logical.is_finite()) {
            continue;
        }
        let inverse_scale = blocks
            .get(parent.parent())
            .map_or(1.0, |node| node.inverse_scale_factor())
            .max(f32::EPSILON);
        let target = clamp_target(logical / inverse_scale);
        let document = raster.document.id();
        // Put the shown raster back if the build reset the span.
        if let Some((size, shown)) = &raster.shown {
            in_use.insert((document, *size));
            let pinned = (Some(logical.x), Some(logical.y));
            if image.image != *shown || (image.width, image.height) != pinned {
                image.image = shown.clone();
                image.width = pinned.0;
                image.height = pinned.1;
            }
        }
        // Drawn at its own size already: the 1× image serves.
        if target == intrinsic.as_uvec2() && raster.shown.is_none() {
            continue;
        }
        if raster
            .shown
            .as_ref()
            .is_some_and(|(size, _)| *size == target)
        {
            continue;
        }
        let key = (document, target);
        in_use.insert(key);
        if raster.wanted != Some(target) {
            raster.wanted = Some(target);
            continue;
        }
        if let Some(handle) = rasters.request(key, &raster.document, &documents, &mut used) {
            image.image = handle.clone();
            image.width = Some(logical.x);
            image.height = Some(logical.y);
            raster.shown = Some((target, handle));
        }
    }
    // CSS `border-image`/`background-image` SVGs (ADR 0038 §7) and
    // `.slice.ron` frames (`NineSliceFrame`): drawn at their intrinsic size
    // × the node's scale factor (a sliced or tiled image keeps its logical
    // geometry: the mode's insets, corner cap and tile size are scaled to
    // match), or at the node's pixels when stretched over it.
    for (entity, mut node_image, node, mut frame, root, nine_slice) in &mut frames {
        if root.is_some_and(|root| !root.owns_image()) && !nine_slice {
            continue;
        }
        if let Some(frame) = frame.as_mut()
            && reloaded.contains(&frame.document.id())
            && frame.shown.is_some()
        {
            // Back to the (also reloaded) 1x image until the redraw.
            frame.shown = None;
            frame.wanted = None;
            node_image.image = frame.source.clone();
            node_image.image_mode = frame.mode.clone();
        }
        let shown_handle = frame
            .as_ref()
            .and_then(|frame| frame.shown.as_ref().map(|(_, handle)| handle.clone()));
        let (source, mode) = match &frame {
            Some(frame) if shown_handle.as_ref() == Some(&node_image.image) => {
                (frame.source.clone(), frame.mode.clone())
            }
            _ => (node_image.image.clone(), node_image.image_mode.clone()),
        };
        let Some(path) = source.path().filter(|path| is_svg_path(path)) else {
            if frame.is_some() {
                commands.entity(entity).remove::<SvgFrame>();
            }
            continue;
        };
        let Some(intrinsic) = images.get(&source).map(|image| image.size().as_vec2()) else {
            continue;
        };
        let mut frame = match frame {
            Some(frame) if frame.source == source => frame,
            _ => {
                commands.entity(entity).insert(SvgFrame {
                    document: server.load(path.clone_owned()),
                    source,
                    mode,
                    shown: None,
                    wanted: None,
                });
                continue;
            }
        };
        // The build re-inserts the 1x image on an update: keep its mode.
        if node_image.image == frame.source {
            frame.mode = mode.clone();
        }
        let scale = 1.0 / node.inverse_scale_factor().max(f32::EPSILON);
        let raw_target = match mode {
            NodeImageMode::Stretch | NodeImageMode::Auto => node.size(),
            _ => intrinsic * scale,
        };
        if !(raw_target.cmpgt(Vec2::ZERO).all() && raw_target.is_finite()) {
            if frame.shown.take().is_some() {
                node_image.image = frame.source.clone();
                node_image.image_mode = frame.mode.clone();
            }
            continue;
        }
        let target = clamp_target(raw_target);
        let document = frame.document.id();
        if target == intrinsic.as_uvec2() {
            if frame.shown.take().is_some() {
                node_image.image = frame.source.clone();
                node_image.image_mode = frame.mode.clone();
            }
            continue;
        }
        if let Some((size, shown)) = frame.shown.clone() {
            in_use.insert((document, size));
            let scaled = scale_mode(&frame.mode, size.x as f32 / intrinsic.x);
            if node_image.image != shown || node_image.image_mode != scaled {
                node_image.image = shown;
                node_image.image_mode = scaled;
            }
            if size == target {
                continue;
            }
        }
        let key = (document, target);
        in_use.insert(key);
        if frame.wanted != Some(target) {
            frame.wanted = Some(target);
            continue;
        }
        if let Some(handle) = rasters.request(key, &frame.document, &documents, &mut used) {
            node_image.image = handle.clone();
            node_image.image_mode = scale_mode(&frame.mode, target.x as f32 / intrinsic.x);
            frame.shown = Some((target, handle));
        }
    }

    rasters.ready.retain(|key, _| in_use.contains(key));
    rasters.refused.retain(|key| in_use.contains(key));
}

/// Cost of visiting one node (resvg's per-node setup), in pixel units. Also
/// bounds the walk: a document whose references multiply (a mask used twice
/// by the next one, and so on) adds at least this per visit, so the walk
/// stops after `max / NODE_COST` visits.
const NODE_COST: u64 = 64;
/// Cost of one path segment (tessellation; 10 million segments took 0.87 s,
/// probe §3).
const SEGMENT_COST: u64 = 24;
/// Cost of one dash of a dashed stroke: tiny-skia cuts the path into
/// dashes and strokes each as a path of its own (~65 ns a dash in
/// review_0007's K02 probe; charged at about twice that).
const DASH_COST: u64 = 32;
/// Cost of one point of a stroke outline ([`CostWalk::layer_strokes`]): 60–76 ns a point measured at
/// 32,768–65,536 units, charged at about 1.6 times that.
const STROKE_POINT_COST: u64 = 32;
/// Cost of one pixel row an edge walks: tiny-skia's anti-aliased fill
/// steps each active edge through four sub-rows per row, ~15 ns in
/// release (1,224 coincident edges over 256 rows: 5.8 ms; 2,448: 11.4 ms)
/// against ~1.3 ns per unit of covered area (the `svg` fuzz target's
/// references). Charged as 12 area units, so edge-bound drawings meet the
/// area's rate instead of running ~10× past their estimate.
const EDGE_ROW_COST: f64 = 12.0;
/// Pixel rows a stroke's cap adds per contour beyond its square: a round
/// cap is a few curves, each spanning the width (bug_0230: 10⁶ round-capped
/// dashes 40 px wide drew for 33 s on an estimate under half the budget).
const STROKE_CAP_EDGES: f64 = 4.0;
/// Cost of one pixel of a hairline stroke's length: an anti-aliased
/// stroke at most a device pixel wide is plotted pixel by pixel along its
/// major axis (tiny-skia's `stroke_hairline`), ~55–60 ns a pixel in
/// release against ~1 ns per unit of the loader's references (bug_0272:
/// 60 near-horizontal 256 px lines, 1 px wide, drew in 1.0 ms on an
/// estimate of 0.2 ms; 3 px wide, in 0.18 ms).
const HAIRLINE_COST: f64 = 64.0;
/// tiny-skia's `MAX_DASH_COUNT`: a path that would cut into more dashes
/// isn't dashed (nor drawn) at all.
const MAX_DASH_COUNT: f64 = 1_000_000.0;
/// Nesting deeper than this (groups and clip paths) is refused: resvg recurses
/// once per level.
const MAX_COST_DEPTH: u32 = 512;

/// Estimates the cost of drawing `tree` into a `width`×`height` image, in
/// units of one pixel drawn once, stopping early once it exceeds `max`
/// (the result is then some value above `max`).
///
/// The model follows resvg 0.50's renderer (`render.rs`, `clip.rs`): an
/// isolated group (opacity, clip path, blend mode) draws into a layer the
/// size of its bounding box, at most 5× the canvas on each side; a clip
/// path allocates another layer of the same size and draws its content
/// into it. The icon subset has no filters, masks, patterns or text
/// (ADR 0051; `check_tree` refuses a tree with any).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn estimate_cost(tree: &usvg::Tree, width: u32, height: u32, max: u64) -> u64 {
    let size = tree.size();
    let mut walk = CostWalk {
        total: 0,
        max,
        scale_x: f64::from(width) / f64::from(size.width()),
        scale_y: f64::from(height) / f64::from(size.height()),
        max_width: f64::from(width) * 5.0,
        max_height: f64::from(height) * 5.0,
    };
    // The canvas itself: cleared, drawn into, read back.
    let canvas = f64::from(width) * f64::from(height);
    if walk.add_area(canvas, 2.0).is_ok() && walk.layer_strokes(tree.root(), false, 0).is_ok() {
        let _ = walk.group(tree.root(), 0);
    }
    walk.total
}

/// Refuses a tree with a path reaching farther than [`MAX_SVG_EXTENT`]
/// pixels from the drawn image (tiny-skia panics on such paths).
fn check_extent(tree: &usvg::Tree, canvas: tiny_skia::Transform) -> Result<(), SvgError> {
    let mut walk = ExtentWalk { extent: 0.0 };
    walk.group(tree.root(), canvas, 0)
        .map_err(|Over| SvgError::TooFarOut {
            extent: walk.extent,
            max: MAX_SVG_EXTENT,
        })
}

/// Walks the tree as resvg draws it, composing each group's transform on
/// the way down, and records how far each path reaches in pixels.
struct ExtentWalk {
    extent: f32,
}

impl ExtentWalk {
    fn group(
        &mut self,
        group: &usvg::Group,
        parent: tiny_skia::Transform,
        depth: u32,
    ) -> Result<(), Over> {
        if depth > MAX_COST_DEPTH {
            self.extent = f32::INFINITY;
            return Err(Over);
        }
        let transform = parent.pre_concat(group.transform());
        // `clip::apply`: the clip's own transform on top; nested clips get
        // the group's.
        let mut clip = group.clip_path();
        while let Some(path) = clip {
            self.group(
                path.root(),
                transform.pre_concat(path.transform()),
                depth + 1,
            )?;
            clip = path.clip_path();
        }
        for child in group.children() {
            match child {
                usvg::Node::Group(child) => self.group(child, transform, depth + 1)?,
                usvg::Node::Path(path) => self.path(path, transform)?,
                // Refused by `check_tree`.
                usvg::Node::Text(_) | usvg::Node::Image(_) => {}
            }
        }
        Ok(())
    }

    fn path(&mut self, path: &usvg::Path, transform: tiny_skia::Transform) -> Result<(), Over> {
        let reach = padded_bounds(path)
            .and_then(|rect| rect.transform(transform))
            .map_or(f32::INFINITY, rect_reach);
        // `!(<=)`: NaN is too far too.
        if !(reach <= MAX_SVG_EXTENT) {
            self.extent = reach;
            return Err(Over);
        }
        self.extent = self.extent.max(reach);
        Ok(())
    }
}

/// `path`'s control bounds padded by its stroke's miter/cap reach.
fn padded_bounds(path: &usvg::Path) -> Option<tiny_skia::Rect> {
    let pad = path.stroke().map_or(0.0, stroke_pad);
    let bounds = path.data().bounds();
    tiny_skia::Rect::from_ltrb(
        bounds.left() - pad,
        bounds.top() - pad,
        bounds.right() + pad,
        bounds.bottom() + pad,
    )
}

/// Farthest coordinate magnitude of `rect` from the origin.
fn rect_reach(rect: tiny_skia::Rect) -> f32 {
    rect.left()
        .abs()
        .max(rect.top().abs())
        .max(rect.right().abs())
        .max(rect.bottom().abs())
}

/// How far `path`'s stroke reaches from the origin of the path's own
/// coordinates: its control bounds padded by half the width × the miter
/// limit (at least √2, the square cap's corner). An upper bound on the
/// stroke's outline, as [`ExtentWalk`] pads.
fn stroke_reach(path: &usvg::Path, stroke: &usvg::Stroke) -> f32 {
    stroke_pad(stroke) + rect_reach(path.data().bounds())
}

/// How far a stroke's outline reaches past its path: half the width × the
/// miter limit (at least √2, a square cap's corner).
fn stroke_pad(stroke: &usvg::Stroke) -> f32 {
    stroke.width().get() * 0.5 * stroke.miterlimit().get().max(std::f32::consts::SQRT_2)
}

/// An upper bound on the points tiny-skia 0.12's stroker makes per path
/// segment when stroking, in its own coordinates, a path whose stroke reaches `reach`
/// (≤ [`MAX_STROKE_REACH`]): 128 + 12·√reach. Fitted over 20,000 random
/// quads and cubics per scale, every cap and join, widths up to the
/// scale: the worst seen were 91 points at 8 units, 581 at 2,048 and
/// 2,061 at 65,536 (the bound gives 162, 671 and 3,200).
fn stroke_points(reach: f32) -> f64 {
    128.0 + 12.0 * f64::from(reach).max(0.0).sqrt()
}

/// Walks every control-polygon edge of `path`, mapping each point with `map`
/// once as it is visited.
fn walk_path_edges<P: Copy>(
    path: &usvg::Path,
    zero: P,
    map: impl Fn(tiny_skia::Point) -> P,
    mut on_subpath: impl FnMut(),
    mut on_edge: impl FnMut(P, P),
) {
    use tiny_skia::PathSegment;
    let (mut start, mut at) = (zero, zero);
    for segment in path.data().segments() {
        let points: &[tiny_skia::Point] = match &segment {
            PathSegment::MoveTo(point) => {
                let p = map(*point);
                (start, at) = (p, p);
                on_subpath();
                continue;
            }
            PathSegment::LineTo(point) => &[*point],
            PathSegment::QuadTo(a, point) => &[*a, *point],
            PathSegment::CubicTo(a, b, point) => &[*a, *b, *point],
            PathSegment::Close => {
                on_edge(at, start);
                at = start;
                continue;
            }
        };
        for &point in points {
            let next = map(point);
            on_edge(at, next);
            at = next;
        }
    }
}

/// How many dashes tiny-skia cuts `path`'s stroke into (bug_0205): the
/// path's length × the dash pairs ÷ the pattern's length, as
/// `tiny_skia_path::dash` counts them, at most [`MAX_DASH_COUNT`] (past
/// it the stroke isn't drawn). Dashing runs in the path's own
/// coordinates; the length is an upper bound, the control polygon's.
/// `None` for an undashed stroke.
fn dash_count(path: &usvg::Path, stroke: &usvg::Stroke) -> Option<u64> {
    let array = stroke.dasharray()?;
    let interval: f64 = array.iter().map(|&len| f64::from(len)).sum();
    let pairs = (array.len() / 2) as f64;
    let mut length = 0.0;
    walk_path_edges(
        path,
        tiny_skia::Point::zero(),
        |point| point,
        || {},
        |a, b| length += f64::from(b.x - a.x).hypot(f64::from(b.y - a.y)),
    );
    let dashes = length * pairs / interval;
    // A NaN count (infinite length over an infinite interval) counts as
    // the maximum; tiny-skia refuses a non-positive interval itself.
    let dashes = if dashes.is_nan() {
        MAX_DASH_COUNT
    } else {
        dashes.clamp(0.0, MAX_DASH_COUNT)
    };
    Some(dashes.ceil() as u64)
}

/// The walk stopped: the estimate is over the limit.
struct Over;

/// A path's control polygon in device pixels ([`CostWalk::measure`]).
#[derive(Default)]
struct PathShape {
    rows: f64,
    length: f64,
    subpaths: u64,
}

struct CostWalk {
    total: u64,
    max: u64,
    scale_x: f64,
    scale_y: f64,
    max_width: f64,
    max_height: f64,
}

impl CostWalk {
    fn check_depth(&mut self, depth: u32) -> Result<(), Over> {
        if depth > MAX_COST_DEPTH {
            self.total = self.max.saturating_add(1);
            Err(Over)
        } else {
            Ok(())
        }
    }

    fn add(&mut self, cost: u64) -> Result<(), Over> {
        self.total = self.total.saturating_add(cost);
        if self.total > self.max {
            Err(Over)
        } else {
            Ok(())
        }
    }

    fn add_area(&mut self, area: f64, weight: f64) -> Result<(), Over> {
        // Saturating: `as` maps NaN to 0 and anything past u64::MAX to it.
        self.add((area * weight).ceil() as u64)
    }

    /// `path`'s control polygon in device pixels: the rows its edges span
    /// (each edge clamped to a layer's height: the rasterizer clips), its
    /// length, and its subpaths. A Bézier curve travels no farther than
    /// its control polygon, so both are upper bounds.
    fn measure(&self, path: &usvg::Path) -> PathShape {
        let transform = path.abs_transform();
        let mut shape = PathShape::default();
        let max_rows = self.max_height.max(1.0);
        walk_path_edges(
            path,
            (0.0f64, 0.0f64),
            |mut point| {
                transform.map_point(&mut point);
                (
                    f64::from(point.x) * self.scale_x,
                    f64::from(point.y) * self.scale_y,
                )
            },
            || shape.subpaths += 1,
            |a, b| {
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                shape.rows += dy.abs().min(max_rows) + 1.0;
                shape.length += dx.hypot(dy);
            },
        );
        if !shape.rows.is_finite() || !shape.length.is_finite() {
            shape.rows = f64::MAX;
            shape.length = f64::MAX;
        }
        shape
    }

    /// The pixel area of a layer over `rect` (user space), clamped as resvg
    /// clamps layers.
    fn area(&self, width: f32, height: f32) -> f64 {
        let w = (f64::from(width) * self.scale_x).clamp(1.0, self.max_width.max(1.0));
        let h = (f64::from(height) * self.scale_y).clamp(1.0, self.max_height.max(1.0));
        w * h
    }

    /// The stroke outline work behind isolated layers' bounds: resvg sizes
    /// an isolated group's layer from the bounds of what it holds, which
    /// for each stroked path below it (and in its clip path) costs work
    /// growing with the path's own coordinates ([`MAX_STROKE_REACH`]).
    /// Charged before [`Self::group`] asks for those bounds; they are kept,
    /// so a path in nested isolated groups is charged once (a shared clip
    /// path once per use).
    fn layer_strokes(
        &mut self,
        group: &usvg::Group,
        isolated: bool,
        depth: u32,
    ) -> Result<(), Over> {
        self.check_depth(depth)?;
        let isolated = isolated || group.should_isolate();
        let mut clip = group.clip_path();
        while let Some(path) = clip {
            self.layer_strokes(path.root(), isolated, depth + 1)?;
            clip = path.clip_path();
        }
        for child in group.children() {
            match child {
                usvg::Node::Group(child) => self.layer_strokes(child, isolated, depth + 1)?,
                usvg::Node::Path(path) if isolated => {
                    if let Some(stroke) = path.stroke() {
                        let points = stroke_points(stroke_reach(path, stroke));
                        let segments = path.data().len() as f64;
                        self.add_area(segments * points, STROKE_POINT_COST as f64)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn group(&mut self, group: &usvg::Group, depth: u32) -> Result<(), Over> {
        self.check_depth(depth)?;
        self.add(NODE_COST)?;
        if group.should_isolate() {
            // usvg 0.50 has no box for an empty group: `area` charges its
            // minimum.
            let (width, height) = group
                .abs_layer_bounding_box()
                .map_or((0.0, 0.0), |bbox| (bbox.width(), bbox.height()));
            let layer = self.area(width, height);
            // Allocated, then composited onto its parent.
            self.add_area(layer, 2.0)?;
            if let Some(clip) = group.clip_path() {
                self.clip(clip, layer, depth + 1)?;
            }
        }
        for child in group.children() {
            match child {
                usvg::Node::Group(group) => self.group(group, depth + 1)?,
                usvg::Node::Path(path) => self.path(path)?,
                // Refused by `check_tree`.
                usvg::Node::Text(_) | usvg::Node::Image(_) => self.add(NODE_COST)?,
            }
        }
        Ok(())
    }

    fn path(&mut self, path: &usvg::Path) -> Result<(), Over> {
        self.add(NODE_COST)?;
        let segments = path.data().len() as u64;
        self.add(segments.saturating_mul(SEGMENT_COST))?;
        let dashes = path
            .stroke()
            .and_then(|stroke| dash_count(path, stroke))
            .unwrap_or(0);
        self.add(dashes.saturating_mul(DASH_COST))?;
        // What tiny-skia rasterizes beyond the bounding box (bug_0230):
        // every edge walks the rows it spans, and every contour of a
        // stroke — each subpath, each dash — is stroked with its own caps.
        let shape = self.measure(path);
        if path.fill().is_some() {
            self.add_area(shape.rows, EDGE_ROW_COST)?;
        }
        if let Some(stroke) = path.stroke() {
            let (sx, sy) = path.abs_transform().get_scale();
            let device = f64::from(stroke.width().get());
            let contours = (shape.subpaths + dashes) as f64;
            // tiny-skia plots an anti-aliased stroke whose device width is
            // at most a pixel as a hairline. The narrower scale decides
            // here, so a stroke that might be one is charged as one.
            let thinnest = device * f64::from(sx.min(sy)) * self.scale_x.min(self.scale_y);
            if path.rendering_mode().use_shape_antialiasing() && thinnest <= 1.0 {
                // Every pixel of its length (an upper bound on its major
                // axis), and a pixel of cap per contour (`DASH_COST`
                // charges cutting each dash).
                self.add_area(shape.length + contours, HAIRLINE_COST)?;
            } else {
                let width = (device * f64::from(sx.max(sy)) * self.scale_x.max(self.scale_y))
                    .clamp(1.0, self.max_width.max(self.max_height).max(1.0));
                // The band along the path, a cap's square per contour end
                // and its outline's edges (a round cap's few curves span
                // `width` rows each), then the outline's own edges.
                self.add_area(
                    width * (shape.length + contours * (width + STROKE_CAP_EDGES)),
                    1.0,
                )?;
                self.add_area(shape.rows, 2.0 * EDGE_ROW_COST)?;
            }
        }
        // The control bounds padded by the stroke, transformed: a
        // conservative box that costs nothing to compute.
        let (width, height) = padded_bounds(path)
            .and_then(|rect| rect.transform(path.abs_transform()))
            .map_or((0.0, 0.0), |rect| (rect.width(), rect.height()));
        let area = self.area(width, height);
        let paints = u8::from(path.fill().is_some()) + u8::from(path.stroke().is_some());
        self.add_area(area, f64::from(paints))
    }

    fn clip(&mut self, clip: &usvg::ClipPath, layer: f64, depth: u32) -> Result<(), Over> {
        self.check_depth(depth)?;
        // A layer-sized pixmap, filled, drawn into, applied.
        self.add_area(layer, 3.0)?;
        self.group(clip.root(), depth + 1)?;
        if let Some(inner) = clip.clip_path() {
            self.clip(inner, layer, depth + 1)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../testing/unit/svg.rs"]
mod tests;
