//! What usvg 0.50 will do with an SVG document, bounded from its XML before
//! usvg runs (ADR 0038 §5, ADR 0040): how deeply its converter recurses
//! (`depth`, against a stack overflow) and how much it builds (`work`,
//! against a conversion that takes seconds or never ends).
//!
//! The document holds only the icon subset (ADR 0051,
//! [`ALLOWED_ELEMENTS`](crate::svg::ALLOWED_ELEMENTS)): no filters, masks,
//! patterns, markers, text or `<style>` sheets reach this model.
//!
//! Both come from one graph over the document's elements. Its edges are
//! parent → child, element → element it references (`url(#id)`, `#id`
//! hrefs, in attributes and `style`), and shape → gradient it *inherits*
//! (`fill`, `stroke` set on an ancestor or a `<use>` it is copied under).
//! usvg converts a reference's target once per reference (`<use>` content
//! is copied, a clip path with `objectBoundingBox` units is converted per
//! element, a gradient's stops are copied per shape), and splits each
//! elliptical arc into cubics by its radius (kurbo, at an absolute
//! tolerance of 0.1 user units): an element's count of instances is the
//! number of paths to it from the root, each edge weighted by how many
//! times it instantiates its target. The work is that count times the
//! element's own cost (its conversion and its path segments), summed. It
//! over-approximates (a cached gradient counts per use, an inherited
//! `fill` counts even where the shape overrides it) and never misses a
//! reference usvg follows.

use std::collections::HashMap;

use resvg::usvg;
use usvg::roxmltree;

use crate::svg::SvgError;

/// The deepest recursion [`bounds`] lets through, in its units of roughly 3
/// KB of debug-build stack (about 1 KB in release): at most ~800 KB, inside
/// the 2 MB of the threads Bevy loads assets on, with room for the caller's
/// frames. Measured per construct in the probe report §6;
/// `accepted_depths_fit_a_two_megabyte_stack` checks it.
pub(crate) const MAX_DEPTH: u32 = 256;
/// Weight of one nested element (usvg's converter: ~3.0 KB per `<g>` level
/// in debug).
const DEPTH_ELEMENT: u32 = 1;
/// Weight of one nested `<svg>` (a new viewport: ~5.7 KB in debug).
const DEPTH_SVG: u32 = 2;
/// Weight of following one reference into its target (gradients, clip
/// paths, `<use>`: up to ~18.5 KB per hop in debug, counting the elements
/// the hop passes through).
const DEPTH_REFERENCE: u32 = 6;
/// More reference edges than this (attributes and `style` declarations,
/// plus inherited gradients × the shapes inheriting them) fail the load:
/// the graph's memory stays bounded.
pub(crate) const MAX_REFERENCES: usize = 1 << 20;

/// Work of converting one element instance (a group, a shape):
/// ~0.86 µs in release (a `<use>` fan-out of 10⁵ rects: 0.69 s). One unit
/// of work is ~60 ns (ADR 0040's calibration).
const ELEMENT_WORK: u64 = 16;
/// Work of one path segment usvg builds (and bounds, transforms, copies):
/// ~0.24 µs for a parsed line, ~0.08 µs for a circle's cubic.
const SEGMENT_WORK: u64 = 4;
/// Work per (cubics of one path arc)²: svgtypes splits an arc into a buffer
/// of all its cubics, then hands them out with `Vec::remove(0)`, each
/// moving the rest (UPSTREAM U22): ~0.18 ns per square, a fifth of this.
const ARC_SQUARE_WORK: f64 = 1.0 / 64.0;
/// The longest `id` a document may hold (a longer one fails the load):
/// reference candidates longer than the longest id can't name an element,
/// so this bounds the text the check compares per candidate.
pub(crate) const MAX_ID_BYTES: usize = 1024;
/// The longest `style` attribute a document may hold (a longer one fails
/// the load before any of it is read): an icon's is tens of bytes, an
/// editor's a few hundred. [`bounds`] reads every declaration the way usvg
/// does, before it knows the work, so this keeps the check itself cheap.
pub(crate) const MAX_STYLE_BYTES: usize = 2048;
/// Work per (byte of a `style` attribute)², per instance: usvg reads an
/// element's `style` again for every instance, and in the worst case
/// measured (a value of unitless numbers) that costs ~11 ms per copy of
/// 8 KB in release, ~1/350 unit per byte².
const STYLE_SQUARE_WORK: f64 = 1.0 / 256.0;
/// Work of one gradient stop instance (~2 ns in release when an inherited
/// gradient's stops are copied per shape; one unit, generously).
const STOP_WORK: u64 = 1;
/// usvg's default `font-size` (`Options::font_size`), the base of `em`.
const DEFAULT_FONT_SIZE: f64 = 12.0;
/// usvg's viewport when the root has no size: 100 × 100.
const DEFAULT_VIEWPORT: f64 = 100.0;
/// usvg's resolution for absolute units (`Options::dpi`).
const DPI: f64 = 96.0;

/// What [`bounds`] found.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Bounds {
    /// The longest weighted path through the graph, in units of
    /// [`DEPTH_ELEMENT`].
    pub depth: u32,
    /// The conversion's work, in units of ~60 ns of release-build conversion
    /// (an element instance is [`ELEMENT_WORK`]); saturating.
    pub work: u64,
    /// The part of `work` that is reading `style` attributes (for the fuzz
    /// target's timing).
    #[cfg_attr(not(any(test, feature = "fuzzing")), allow(dead_code))]
    pub style_work: u64,
}

/// Bounds the recursion depth and the work of usvg's conversion of
/// `document`, in time linear in its elements and references. Iterative
/// throughout (Kahn's algorithm), so the check itself can't overflow. A
/// reference cycle (direct, or through an inherited gradient) is an error: usvg expands some cycles until its depth limit,
/// past the stack, and recurses through others without end.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn bounds(
    document: &roxmltree::Document,
    max_references: usize,
) -> Result<Bounds, SvgError> {
    check_style_lengths(document)?;
    let mut graph = Graph::new(document, max_references)?;
    let order = graph.order().ok_or(SvgError::ReferenceCycle)?;
    graph.inherit(&order, max_references)?;
    graph.measure()
}

/// Refuses a `style` attribute longer than [`MAX_STYLE_BYTES`] anywhere in
/// `document`, reading only lengths: run before any declaration is read,
/// so a refusal costs no declaration tokenizing.
pub(crate) fn check_style_lengths(document: &roxmltree::Document) -> Result<(), SvgError> {
    for node in document.descendants().filter(roxmltree::Node::is_element) {
        for attribute in node.attributes() {
            if attribute.name() == "style" && attribute.value().len() > MAX_STYLE_BYTES {
                return Err(SvgError::StyleTooLong {
                    len: attribute.value().len(),
                    max: MAX_STYLE_BYTES,
                });
            }
        }
    }
    Ok(())
}

/// The work of reading every `style` attribute in `document` once: what
/// the checks spend on it even when they refuse the document (the fuzz
/// target's prediction for a refusal).
#[cfg(feature = "fuzzing")]
pub(crate) fn style_read_work(document: &roxmltree::Document) -> u64 {
    document
        .descendants()
        .filter(roxmltree::Node::is_element)
        .map(|element| style_work(&element))
        .fold(0u64, u64::saturating_add)
}

/// The work of reading `element`'s `style` attributes once.
fn style_work(element: &roxmltree::Node) -> u64 {
    element
        .attributes()
        .filter(|attribute| attribute.name() == "style")
        .map(|attribute| {
            let len = attribute.value().len() as f64;
            (len * len * STYLE_SQUARE_WORK).ceil() as u64
        })
        .fold(0u64, u64::saturating_add)
}

/// What an element is, for the work model.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Path,
    Polyline,
    Line,
    Rect,
    Circle,
    Ellipse,
    /// A gradient: its stops are copied per shape whose `fill`/`stroke`
    /// names it.
    PaintServer,
    /// `<svg>` starts a viewport and adds [`DEPTH_SVG`] recursion depth.
    Svg,
    /// `<symbol>` starts a viewport with regular element depth.
    Symbol,
    /// A gradient stop: copied per shape the gradient paints, which is a
    /// copy of a small struct, not a conversion.
    Stop,
    Use,
    Other,
}

impl Kind {
    fn of(element: &roxmltree::Node) -> Kind {
        match element.tag_name().name() {
            "path" => Kind::Path,
            "polyline" | "polygon" => Kind::Polyline,
            "line" => Kind::Line,
            "rect" => Kind::Rect,
            "circle" => Kind::Circle,
            "ellipse" => Kind::Ellipse,
            "linearGradient" | "radialGradient" => Kind::PaintServer,
            "svg" => Kind::Svg,
            "symbol" => Kind::Symbol,
            "stop" => Kind::Stop,
            "use" => Kind::Use,
            _ => Kind::Other,
        }
    }

    fn is_shape(self) -> bool {
        matches!(
            self,
            Kind::Path | Kind::Polyline | Kind::Line | Kind::Rect | Kind::Circle | Kind::Ellipse
        )
    }

    fn is_viewport(self) -> bool {
        matches!(self, Kind::Svg | Kind::Symbol)
    }

    fn depth_weight(self) -> u32 {
        if self == Kind::Svg {
            DEPTH_SVG
        } else {
            DEPTH_ELEMENT
        }
    }
}

#[derive(Clone, Copy)]
struct Edge {
    to: u32,
    /// Depth added by following it.
    depth: u32,
    /// Instances of the target per instance of the source.
    times: u64,
    /// The target inherits the source's properties: a child, or a `<use>`'s
    /// referenced content (usvg copies it under the `<use>`).
    inherits: bool,
}

struct Graph<'a, 'input> {
    elements: Vec<roxmltree::Node<'a, 'input>>,
    kinds: Vec<Kind>,
    /// Every declaration that applies to the element: its attributes and
    /// its `style` attribute's declarations.
    declarations: Vec<Vec<(&'a str, &'a str)>>,
    /// The gradients the element names itself.
    own_targets: Vec<Vec<u32>>,
    edges: Vec<Vec<Edge>>,
    edge_count: usize,
    /// Per element, filled by [`Graph::inherit`]: the work of one instance.
    work: Vec<u64>,
}

impl<'a, 'input> Graph<'a, 'input> {
    fn new(
        document: &'a roxmltree::Document<'input>,
        max_references: usize,
    ) -> Result<Self, SvgError> {
        let elements: Vec<roxmltree::Node> = document
            .descendants()
            .filter(|node| node.is_element())
            .collect();
        let mut index = vec![
            u32::MAX;
            elements
                .iter()
                .map(|node| node.id().get_usize() + 1)
                .max()
                .unwrap_or(0)
        ];
        let mut ids: HashMap<&str, Vec<u32>> = HashMap::new();
        let mut longest_id = 0;
        for (i, element) in elements.iter().enumerate() {
            index[element.id().get_usize()] = i as u32;
            if let Some(id) = element.attribute("id") {
                if id.len() > MAX_ID_BYTES {
                    return Err(SvgError::IdTooLong {
                        len: id.len(),
                        max: MAX_ID_BYTES,
                    });
                }
                longest_id = longest_id.max(id.len());
                ids.entry(id).or_default().push(i as u32);
            }
        }
        let kinds: Vec<Kind> = elements.iter().map(Kind::of).collect();
        let mut graph = Graph {
            declarations: vec![Vec::new(); elements.len()],
            own_targets: vec![Vec::new(); elements.len()],
            edges: vec![Vec::new(); elements.len()],
            work: vec![0; elements.len()],
            edge_count: 0,
            kinds,
            elements,
        };
        let mut targets = Vec::new();
        for i in 0..graph.elements.len() {
            let element = graph.elements[i];
            let mut declarations: Vec<(&'a str, &'a str)> = Vec::new();
            for attribute in element.attributes() {
                declarations.push((attribute.name(), attribute.value()));
                if attribute.name() == "style" {
                    for declaration in simplecss::DeclarationTokenizer::from(attribute.value()) {
                        declarations.push((declaration.name, declaration.value));
                    }
                }
            }

            for child in element.children().filter(|child| child.is_element()) {
                let to = index[child.id().get_usize()];
                graph.edges[i].push(Edge {
                    to,
                    depth: graph.kinds[to as usize].depth_weight(),
                    times: 1,
                    inherits: true,
                });
            }
            targets.clear();
            let mut hrefs = Vec::new();
            for &(name, value) in &declarations {
                let before = targets.len();
                reference_targets(value, longest_id, &mut targets);
                if graph.kinds[i] == Kind::Use && name == "href" {
                    hrefs.extend_from_slice(&targets[before..]);
                }
            }
            targets.sort_unstable();
            targets.dedup();
            for target in &targets {
                for &to in ids.get(target).into_iter().flatten() {
                    let kind = graph.kinds[to as usize];
                    graph.edges[i].push(Edge {
                        to,
                        depth: DEPTH_REFERENCE + kind.depth_weight(),
                        times: 1,
                        inherits: hrefs.contains(target),
                    });
                    if kind == Kind::PaintServer {
                        graph.own_targets[i].push(to);
                    }
                }
            }
            graph.own_targets[i].sort_unstable();
            graph.own_targets[i].dedup();
            graph.edge_count += graph.edges[i].len() + declarations.len();
            if graph.edge_count > max_references {
                return Err(SvgError::TooManyReferences {
                    max: max_references,
                });
            }
            graph.declarations[i] = declarations;
        }
        Ok(graph)
    }

    /// A topological order (Kahn's algorithm), or `None` on a cycle.
    fn order(&self) -> Option<Vec<u32>> {
        let mut incoming = vec![0u32; self.elements.len()];
        for list in &self.edges {
            for edge in list {
                incoming[edge.to as usize] += 1;
            }
        }
        let mut ready: Vec<u32> = (0..self.elements.len() as u32)
            .filter(|&i| incoming[i as usize] == 0)
            .collect();
        let mut order = Vec::with_capacity(self.elements.len());
        while let Some(from) = ready.pop() {
            order.push(from);
            for edge in &self.edges[from as usize] {
                let to = edge.to as usize;
                incoming[to] -= 1;
                if incoming[to] == 0 {
                    ready.push(to as u32);
                }
            }
        }
        (order.len() == self.elements.len()).then_some(order)
    }

    /// Walks `order` (parents and `<use>`s before what inherits from them),
    /// carrying the inherited `font-size`, viewport size and gradients
    /// down; fills each element's own work and adds the edges from shapes
    /// to the gradients they inherit.
    ///
    /// A gradient is converted once and cached; a shape it paints copies
    /// its stops: its edge carries no instances (it is there for the depth
    /// and the cycle check), and the shape's own work gains the gradient's
    /// content, as many times as it has paints.
    fn inherit(&mut self, order: &[u32], max_references: usize) -> Result<(), SvgError> {
        let len = self.elements.len();
        let mut font = vec![DEFAULT_FONT_SIZE; len];
        let mut view = vec![DEFAULT_VIEWPORT; len];
        let mut inherited: Vec<Vec<u32>> = vec![Vec::new(); len];
        let mut painted: Vec<(u32, u32)> = Vec::new();
        let mut entries = 0usize;
        for &i in order {
            let i = i as usize;
            let declarations = &self.declarations[i];
            let parent_font = font[i];
            for &(name, value) in declarations {
                let size = match name {
                    "font-size" => font_size(value, parent_font),
                    "font" => svgtypes::FontShorthand::from_str(value)
                        .map_or(0.0, |font| font_size(font.font_size, parent_font)),
                    _ => continue,
                };
                font[i] = font[i].max(size);
            }
            if self.kinds[i].is_viewport() {
                for &(name, value) in declarations {
                    let size = match name {
                        "viewBox" => value
                            .parse::<svgtypes::ViewBox>()
                            .map_or(0.0, |vb| vb.w.abs().max(vb.h.abs())),
                        "width" | "height" => length(value, font[i], view[i]),
                        _ => continue,
                    };
                    view[i] = view[i].max(size);
                }
            }

            let mut context = std::mem::take(&mut inherited[i]);
            context.extend_from_slice(&self.own_targets[i]);
            context.sort_unstable();
            context.dedup();

            let kind = self.kinds[i];
            self.work[i] = self.shape_work(i, font[i], view[i]);
            if kind.is_shape() {
                for &to in &context {
                    let target = self.kinds[to as usize];
                    painted.push((i as u32, to));
                    self.edges[i].push(Edge {
                        to,
                        depth: DEPTH_REFERENCE + target.depth_weight(),
                        times: 0,
                        inherits: false,
                    });
                    self.edge_count += 1;
                }
            }
            for edge in &self.edges[i] {
                if !edge.inherits {
                    continue;
                }
                let to = edge.to as usize;
                font[to] = font[to].max(font[i]);
                view[to] = view[to].max(view[i]);
                if !context.is_empty() {
                    let into = &mut inherited[to];
                    entries += context.len();
                    into.extend_from_slice(&context);
                    into.sort_unstable();
                    into.dedup();
                }
            }
            if self.edge_count + entries > max_references {
                return Err(SvgError::TooManyReferences {
                    max: max_references,
                });
            }
        }
        // A gradient's content: its subtree through children and
        // `<use>` copies (what a clone copies), deepest first.
        let mut content = self.work.clone();
        for &i in order.iter().rev() {
            let i = i as usize;
            for edge in &self.edges[i] {
                if edge.inherits {
                    content[i] = content[i].saturating_add(content[edge.to as usize]);
                }
            }
        }
        for (shape, server) in painted {
            // Fill and stroke.
            let clones = content[server as usize].saturating_mul(2);
            self.work[shape as usize] = self.work[shape as usize].saturating_add(clones);
        }
        Ok(())
    }

    /// The work of one instance of element `i`: its conversion, its
    /// `style` attributes and, for a shape, its path segments.
    fn shape_work(&self, i: usize, font: f64, view: f64) -> u64 {
        let element = &self.elements[i];
        let largest = |names: &[&str]| {
            self.declarations[i]
                .iter()
                .filter(|(name, _)| names.contains(name))
                .map(|&(_, value)| length(value, font, view))
                .fold(0.0, f64::max)
        };
        let (segments, squares) = match self.kinds[i] {
            Kind::Path => element.attribute("d").map_or((0.0, 0.0), path_segments),
            Kind::Polyline => {
                let points = element
                    .attribute("points")
                    .map_or(0, |points| svgtypes::PointsParser::from(points).count());
                (points as f64 + 1.0, 0.0)
            }
            Kind::Line => (2.0, 0.0),
            // Four quarter arcs, built with tiny-skia's `PathBuilder` (no
            // svgtypes buffer): linear in the curves.
            Kind::Rect => (5.0 + 4.0 * quarter_arc(largest(&["rx", "ry"])), 0.0),
            Kind::Circle => (4.0 * quarter_arc(largest(&["r"])), 0.0),
            Kind::Ellipse => (4.0 * quarter_arc(largest(&["rx", "ry"])), 0.0),
            _ => (0.0, 0.0),
        };
        // `as` saturates (and maps NaN to 0, which the arcs never produce:
        // `quarter_arc` and `arc_curves` turn NaN into infinity).
        let segments = segments.ceil() as u64;
        let style = style_work(element);
        if self.kinds[i] == Kind::Stop {
            return STOP_WORK.saturating_add(style);
        }
        ELEMENT_WORK
            .saturating_add(segments.saturating_mul(SEGMENT_WORK))
            .saturating_add((squares * ARC_SQUARE_WORK).ceil() as u64)
            .saturating_add(style)
    }

    /// The longest weighted path and the total work, over a topological
    /// order of the graph with the inherited edges.
    fn measure(&self) -> Result<Bounds, SvgError> {
        let order = self.order().ok_or(SvgError::ReferenceCycle)?;
        let len = self.elements.len();
        let mut has_incoming = vec![false; len];
        for list in &self.edges {
            for edge in list {
                has_incoming[edge.to as usize] = true;
            }
        }
        let mut depth: Vec<u32> = self.kinds.iter().map(|kind| kind.depth_weight()).collect();
        let mut instances: Vec<u64> = has_incoming.iter().map(|&inc| u64::from(!inc)).collect();
        let mut deepest = 0;
        let mut work = 0u64;
        let mut style = 0u64;
        for from in order {
            let from = from as usize;
            deepest = deepest.max(depth[from]);
            work = work.saturating_add(instances[from].saturating_mul(self.work[from]));
            style = style
                .saturating_add(instances[from].saturating_mul(style_work(&self.elements[from])));
            for edge in &self.edges[from] {
                let to = edge.to as usize;
                depth[to] = depth[to].max(depth[from].saturating_add(edge.depth));
                instances[to] =
                    instances[to].saturating_add(instances[from].saturating_mul(edge.times));
            }
        }
        Ok(Bounds {
            depth: deepest,
            work,
            style_work: style,
        })
    }
}

/// A length's magnitude in px, as usvg converts it (`units.rs`): `em`/`ex`
/// against `font`, `%` against `view` (the larger viewport side bounds
/// every `%` base usvg uses). Anything unparsable is 0 (usvg uses the
/// default, which is never larger).
fn length(value: &str, font: f64, view: f64) -> f64 {
    use svgtypes::LengthUnit;
    let Ok(length) = value.trim().parse::<svgtypes::Length>() else {
        return 0.0;
    };
    let factor = match length.unit {
        LengthUnit::None | LengthUnit::Px => 1.0,
        LengthUnit::Em => font,
        LengthUnit::Ex => font / 2.0,
        LengthUnit::In => DPI,
        LengthUnit::Cm => DPI / 2.54,
        LengthUnit::Mm => DPI / 25.4,
        LengthUnit::Pt => DPI / 72.0,
        LengthUnit::Pc => DPI / 6.0,
        LengthUnit::Percent => view / 100.0,
    };
    (length.number * factor).abs()
}

/// A `font-size` value's magnitude, against the parent's (usvg's
/// `resolve_font_size`; keywords scale the parent or the default by at
/// most 1.2³).
fn font_size(value: &str, parent: f64) -> f64 {
    let value = value.trim();
    match value {
        "xx-small" | "x-small" | "small" | "medium" | "large" | "x-large" | "xx-large"
        | "smaller" | "larger" => parent.max(DEFAULT_FONT_SIZE) * 1.728,
        _ => length(value, parent, parent),
    }
}

/// The most closes in a row a path may hold (`Z Z Z …`); one more and its
/// work is unbounded: refused. A repeated close draws nothing, and real
/// paths don't repeat one.
const MAX_CLOSE_RUN: usize = 64;

/// kurbo's subdivisions of a whole ellipse of radius `radius` at usvg's
/// tolerance 0.1 (`Arc::append_iter`): an arc of sweep `s` gets
/// `ceil(n × s / 2π)` cubics. Infinite for a non-finite radius.
fn subdivisions(radius: f64) -> f64 {
    let n = (1.1163 * (radius / 0.1)).powf(1.0 / 6.0).max(3.999_999);
    if n.is_finite() { n } else { f64::INFINITY }
}

/// The cubics of one quarter arc of `radius` (rounded rects, circles,
/// ellipses: four each). None for a radius kurbo draws as a line (a rect
/// without `rx`/`ry` has square corners).
fn quarter_arc(radius: f64) -> f64 {
    if radius <= 1e-5 {
        return 0.0;
    }
    whole(subdivisions(radius) * 0.25)
}

/// The segments svgtypes' `SimplifyingPathParser` makes of path data `d`
/// (what usvg's `convert_path` builds), and the sum of each arc's cubics
/// squared. Walks the raw segments, tracking the current point as the
/// simplifier does, and counts each arc's cubics with kurbo's own formula
/// instead of generating them (an arc can make millions).
///
/// The simplifier's point is where kurbo's last cubic ended, which after an
/// arc of a huge radius can be far from the exact point tracked here (an
/// arc of radius 2·10¹⁷ ended 3.5·10¹⁵ away): `drift` bounds that distance.
/// It is 0 until such an arc ([`arc_curves`]), and an absolute coordinate
/// puts it back to 0 (the simplifier then stands on the exact point too).
fn path_segments(d: &str) -> (f64, f64) {
    let (mut x, mut y) = (0.0f64, 0.0f64);
    let (mut start_x, mut start_y) = (0.0f64, 0.0f64);
    let (mut drift, mut start_drift) = (0.0f64, 0.0f64);
    let mut closes = 0usize;
    let mut segments = 0.0f64;
    let mut squares = 0.0f64;
    for segment in svgtypes::PathParser::from(d) {
        // usvg stops at the first error.
        let Ok(segment) = segment else { break };
        use svgtypes::PathSegment as S;
        if matches!(segment, S::ClosePath { .. }) {
            closes += 1;
            if closes > MAX_CLOSE_RUN {
                return (f64::INFINITY, f64::INFINITY);
            }
        } else {
            closes = 0;
        }
        let to = |abs: bool, to_x: f64, to_y: f64| {
            if abs {
                (to_x, to_y)
            } else {
                (x + to_x, y + to_y)
            }
        };
        match segment {
            S::MoveTo {
                abs,
                x: to_x,
                y: to_y,
            } => {
                (x, y) = to(abs, to_x, to_y);
                (start_x, start_y) = (x, y);
                if abs {
                    drift = 0.0;
                }
                start_drift = drift;
                segments += 1.0;
            }
            S::LineTo {
                abs,
                x: to_x,
                y: to_y,
            }
            | S::CurveTo {
                abs,
                x: to_x,
                y: to_y,
                ..
            }
            | S::SmoothCurveTo {
                abs,
                x: to_x,
                y: to_y,
                ..
            }
            | S::Quadratic {
                abs,
                x: to_x,
                y: to_y,
                ..
            }
            | S::SmoothQuadratic {
                abs,
                x: to_x,
                y: to_y,
            } => {
                (x, y) = to(abs, to_x, to_y);
                if abs {
                    drift = 0.0;
                }
                segments += 1.0;
            }
            S::HorizontalLineTo { abs, x: to_x } => {
                x = if abs { to_x } else { x + to_x };
                segments += 1.0;
            }
            S::VerticalLineTo { abs, y: to_y } => {
                y = if abs { to_y } else { y + to_y };
                segments += 1.0;
            }
            S::ClosePath { .. } => {
                (x, y) = (start_x, start_y);
                drift = start_drift;
                // The close, and the move the simplifier inserts before a
                // segment that follows it.
                segments += 2.0;
            }
            S::EllipticalArc {
                abs,
                rx,
                ry,
                x_axis_rotation,
                large_arc,
                sweep,
                x: to_x,
                y: to_y,
            } => {
                let (end_x, end_y) = to(abs, to_x, to_y);
                let (curves, end_drift) = arc_curves(
                    (x, y),
                    (end_x, end_y),
                    (rx, ry),
                    x_axis_rotation.to_radians(),
                    large_arc,
                    sweep,
                    drift,
                );
                // An arc drawn as a line ends where a line would.
                drift = match end_drift {
                    Some(end_drift) => end_drift,
                    None if abs => 0.0,
                    None => drift,
                };
                segments += curves.max(1.0);
                squares += curves * curves;
                (x, y) = (end_x, end_y);
            }
        }
        if !segments.is_finite() || segments > 1e18 {
            return (f64::INFINITY, f64::INFINITY);
        }
    }
    (segments, squares)
}

/// The cubics kurbo 0.13 makes of an SVG arc (`Arc::from_svg_arc`, then
/// `to_cubic_beziers(0.1, …)`): the same arithmetic, without generating
/// them, rounded up. 0 for an arc kurbo draws as a line; infinite where
/// kurbo's count isn't finite (it would loop). With it, how far from `to`
/// the simplifier's point can end up (`None` for a line: where a line
/// ends), given that it starts within `drift` of `from`.
///
/// The simplifier starts each segment where kurbo's last cubic ended, a
/// rounding error away from the exact endpoint tracked here: an arc whose
/// endpoints coincide here may be a whole turn there, so it counts as one,
/// and a count a hair under a whole number counts the next one.
fn arc_curves(
    from: (f64, f64),
    to: (f64, f64),
    radii: (f64, f64),
    x_rotation: f64,
    large_arc: bool,
    sweep: bool,
    drift: f64,
) -> (f64, Option<f64>) {
    use std::f64::consts::PI;
    // `SvgArc::is_straight_line`.
    if radii.0.abs() <= 1e-5 || radii.1.abs() <= 1e-5 {
        return (0.0, None);
    }
    let (min_r, max_r) = (
        radii.0.abs().min(radii.1.abs()),
        radii.0.abs().max(radii.1.abs()),
    );
    let chord = (from.0 - to.0).hypot(from.1 - to.1);
    // Off the exact point, the chord is unknown within `drift`, and kurbo
    // scales the radii up to reach it: by at most (chord / 2) / min_r.
    // The sweep is unknown too, so this counts a whole turn of the largest
    // radius the chord allows. The arc ends on its ellipse: within twice
    // that radius of where it started, so within 2·radius + chord + drift
    // of `to`.
    if drift != 0.0 {
        let chord = chord + drift;
        let reach = max_r * (chord / (2.0 * min_r)).max(1.0);
        if reach.is_nan() {
            return (f64::INFINITY, Some(f64::INFINITY));
        }
        return (whole(subdivisions(reach)), Some(2.0 * reach + chord));
    }
    if from == to {
        let full = subdivisions(max_r);
        let end_drift = if full <= EXACT_SWEEP_SUBDIVISIONS {
            0.0
        } else {
            2.0 * max_r + chord
        };
        return (whole(full), Some(end_drift));
    }
    // The simplifier starts the arc where kurbo's previous cubic ended, a
    // rounding error from `from`. The sweep angle below is computed from
    // the exact point, and a radius large against the chord amplifies that
    // error into any sweep up to a full turn: `A1e92 1e9 0 1 1 0 0` after
    // an arc ending at `(1e9, 0)` is one cubic from the exact point and
    // 3·10¹⁵ from the simplifier's (`(1e9 + 5e-6, -2.9e-6)`). So a radius
    // (as kurbo scales it to the chord) past `EXACT_SWEEP_SUBDIVISIONS`
    // counts the full turn, which bounds every sweep. Below it, a
    // misjudged sweep is off by at most that many cubics: like a few line
    // segments.
    let (mut rx, mut ry) = (radii.0.abs(), radii.1.abs());
    let xr = x_rotation % (2.0 * PI);
    let (sin_phi, cos_phi) = xr.sin_cos();
    let hd_x = (from.0 - to.0) * 0.5;
    let hd_y = (from.1 - to.1) * 0.5;
    let p_x = cos_phi * hd_x + sin_phi * hd_y;
    let p_y = -sin_phi * hd_x + cos_phi * hd_y;
    let rf = p_x * p_x / (rx * rx) + p_y * p_y / (ry * ry);
    if rf > 1.0 {
        let scale = rf.sqrt();
        rx *= scale;
        ry *= scale;
    }
    let scaled_max = rx.max(ry);
    let full_turn = subdivisions(scaled_max);
    if !(full_turn <= EXACT_SWEEP_SUBDIVISIONS) {
        return (whole(full_turn), Some(2.0 * scaled_max + chord));
    }
    let rxry = rx * ry;
    let rxpy = rx * p_y;
    let rypx = ry * p_x;
    let sum_of_sq = rxpy * rxpy + rypx * rypx;
    let sign_coe = if large_arc == sweep { -1.0 } else { 1.0 };
    let coe = sign_coe * ((rxry * rxry - sum_of_sq) / sum_of_sq).abs().sqrt();
    let transformed_cx = coe * rxpy / ry;
    let transformed_cy = -coe * rypx / rx;
    let start = ((p_y - transformed_cy) / ry).atan2((p_x - transformed_cx) / rx);
    let end = ((-p_y - transformed_cy) / ry).atan2((-p_x - transformed_cx) / rx);
    let mut sweep_angle = (end - start) % (2.0 * PI);
    if sweep && sweep_angle < 0.0 {
        sweep_angle += 2.0 * PI;
    } else if !sweep && sweep_angle > 0.0 {
        sweep_angle -= 2.0 * PI;
    }
    // `Arc::append_iter`.
    let n = full_turn * sweep_angle.abs() * (1.0 / (2.0 * PI));
    if n.is_nan() {
        // `as usize` makes NaN 0 cubics.
        (0.0, Some(0.0))
    } else {
        (whole(n), Some(0.0))
    }
}

/// The largest full-turn subdivision count for which [`arc_curves`]
/// trusts the exact sweep angle (a radius up to about 1.5·10⁶).
const EXACT_SWEEP_SUBDIVISIONS: f64 = 16.0;

/// `n` rounded up, with a margin for the simplifier's rounding (see
/// [`arc_curves`]); infinite past any count usvg could finish.
fn whole(n: f64) -> f64 {
    let n = (n + 1e-6 * n.max(1.0)).ceil();
    if n.is_finite() { n } else { f64::INFINITY }
}

/// Adds the ids `value` may reference: a value that is `#id` (an `href`),
/// and every `url(#id)` in it (quoted or not; `url(` in any case), each
/// running to the next `)`, quote or whitespace — and an `href`'s id also
/// to the next space, as usvg reads it (bug_0277). Candidates longer than
/// `longest_id` (the document's longest `id`) can name no element and are
/// left out. Linear in `value` (bug_0269): occurrences between the same
/// two terminators share one search for the terminator.
pub(crate) fn reference_targets<'a>(value: &'a str, longest_id: usize, targets: &mut Vec<&'a str>) {
    let is_end = |b: u8| b == b')' || b == b'"' || b == b'\'' || b.is_ascii_whitespace();
    let bytes = value.as_bytes();
    // The last terminator found and where its search started: every
    // position between them has it as its next terminator.
    let mut searched: Option<(usize, usize)> = None;
    let mut push = |start: usize, targets: &mut Vec<&'a str>| {
        let end = match searched {
            Some((from, end)) if from <= start && start <= end => end,
            _ => {
                let end = bytes[start..]
                    .iter()
                    .position(|&b| is_end(b))
                    .map_or(bytes.len(), |at| start + at);
                searched = Some((start, end));
                end
            }
        };
        if end - start <= longest_id {
            targets.push(&value[start..end]);
        }
    };
    let leading = value.len() - value.trim_start().len();
    if bytes.get(leading) == Some(&b'#') {
        push(leading + 1, targets);
        // usvg resolves an `href` with svgtypes' IRI, whose id runs to the
        // next space: quotes, `)` and other whitespace belong to it
        // (bug_0277). Both candidates are kept: an extra one only adds an
        // edge.
        let start = leading + 1;
        let end = bytes[start..]
            .iter()
            .position(|&b| b == b' ')
            .map_or(bytes.len(), |at| start + at);
        let exact = &value[start..end];
        if !exact.is_empty() && exact.len() <= longest_id && targets.last() != Some(&exact) {
            targets.push(exact);
        }
    }
    let mut at = 0;
    while let Some(found) = bytes[at..]
        .windows(4)
        .position(|window| window.eq_ignore_ascii_case(b"url("))
    {
        let mut start = at + found + 4;
        while bytes
            .get(start)
            .is_some_and(|&b| b.is_ascii_whitespace() || b == b'"' || b == b'\'')
        {
            start += 1;
        }
        if bytes.get(start) == Some(&b'#') {
            push(start + 1, targets);
        }
        at += found + 4;
    }
}

#[cfg(test)]
#[path = "../testing/unit/svg_bounds.rs"]
mod tests;
