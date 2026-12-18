//! Stylesheet → declared style per element (the subset documented in
//! [`crate::style`]): compound selectors, joined by descendant/child
//! combinators against the element's ancestor chain, matched against
//! tag, id, classes and pseudo-state.

mod selector;

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::collections::HashSet;
use std::hash::{BuildHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use crate::css::grid::{
    GridAutoFlow as CssGridAutoFlow, GridLine, GridTemplateAreas, RepeatCount, TrackBreadth,
    TrackList, TrackListItem, TrackSize, TrackSizing,
};
use crate::css::property::{Decl, Easing, Length};
use crate::css::sheet::{Declaration, Declarations, Raw, Sheet};
use crate::css::value::{ValUnit, split_val};
use bevy::platform::collections::{Equivalent, HashMap};
use bevy::platform::hash::FixedHasher;
use bevy::prelude::*;
use bevy::ui::{GridTrackRepetition, MaxTrackSizingFunction, MinTrackSizingFunction};
use selector::{Selector, SubjectKey};

#[inline]
fn fast_hasher() -> <FixedHasher as BuildHasher>::Hasher {
    FixedHasher.build_hasher()
}

use crate::fonts::FamilyRef;
use crate::html::HtmlElement;

/// The largest computed font size, in px. Above it, swash and zeno's glyph
/// rasterization overflow their `u32` bitmap arithmetic and panic (a
/// 2·10⁵ px glyph did; UPSTREAM U54), so a larger size is clamped to it.
pub(crate) const MAX_FONT_SIZE: f32 = 8192.0;

/// A declared `font-size`, resolved against inherited/root sizes later.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum FontSizeSpec {
    Px(f32),
    /// Multiple of the inherited size (`em`, `%`, `smaller`/`larger`).
    Inherited(f32),
    /// Multiple of the root (`html`) size.
    Root(f32),
}

impl FontSizeSpec {
    /// The size in px, clamped to [0, [`MAX_FONT_SIZE`]]: relative sizes
    /// multiply down the tree (ten levels of `1000em` pass `f32::MAX`), and
    /// glyph rasterization overflows far below that (UPSTREAM U54).
    pub fn resolve(self, inherited: f32, root: f32) -> f32 {
        let size = match self {
            Self::Px(px) => px,
            Self::Inherited(factor) => inherited * factor,
            Self::Root(factor) => root * factor,
        };
        if size.is_nan() {
            return 0.0;
        }
        size.clamp(0.0, MAX_FONT_SIZE)
    }
}

/// One `border-image-slice` offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SliceValue {
    /// Image pixels (a plain number).
    Px(f32),
    /// Fraction of the image's width (left/right) or height (top/bottom).
    Fraction(f32),
}

/// Declared `border-image` (shorthand and/or longhands; each part optional so
/// longhands override parts of an earlier shorthand).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct BorderImageDecl {
    /// The `url(...)` as written; `Some(None)` = `none`.
    pub source: Option<Option<String>>,
    /// `[top, right, bottom, left]` and `fill`.
    pub slice: Option<([SliceValue; 4], bool)>,
    /// `repeat`/`round`/`space` (tiled) vs `stretch`.
    pub tile: Option<bool>,
}

/// One side (start or end) of a declared `grid-row`/`grid-column`
/// placement. Named lines and areas resolve to line numbers against the
/// parent grid's template ([`GridNames`]) at collection time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GridLineDecl {
    Auto,
    /// A line number (negative counts from the end).
    Line(i16),
    Span(u16),
    /// A named line or area, optionally with an occurrence index (as in
    /// CSS's `2 main-start`; 1-based, negative from the end). Areas
    /// resolve to their region's start/end lines per side.
    Named {
        name: String,
        index: Option<i16>,
    },
}

/// A grid template's named lines and areas, for resolving a child's
/// named placement to line numbers. Built from a container's
/// `grid-template-columns`/`-rows` (their `[name]` line names) and
/// `grid-template-areas`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct GridNames {
    /// Line indices by name, per axis, in document order: a line `i`
    /// (1-based from the start, `L` lines total) registers as `i` and
    /// `i - L - 1` (negative, from the end).
    rows: HashMap<String, Vec<i16>>,
    columns: HashMap<String, Vec<i16>>,
    /// Named areas: `[row start, row end, column start, column end]`
    /// (1-based lines).
    areas: HashMap<String, [i16; 4]>,
    /// The explicit rows/columns `grid-template-areas` implies (sized
    /// `auto`; declared templates win over them).
    implied_rows: u16,
    implied_columns: u16,
}

impl GridNames {
    /// Resolves one placement side's named line or area: an area name
    /// resolves to its region's line for that side; a line name to its
    /// occurrence (`index`: 1-based, negative from the end, as in CSS's
    /// `2 main-start`).
    fn line(&self, axis: Axis, side: Side, name: &str, index: Option<i16>) -> Option<GridLineDecl> {
        if let Some(area) = self.areas.get(name) {
            if index.is_some_and(|index| index != 1) {
                return None;
            }
            let [start, end] = match axis {
                Axis::Row => [area[0], area[1]],
                Axis::Column => [area[2], area[3]],
            };
            return Some(GridLineDecl::Line(match side {
                Side::Start => start,
                Side::End => end,
            }));
        }
        let lines = match axis {
            Axis::Row => &self.rows,
            Axis::Column => &self.columns,
        };
        // The registrations per name are pairs (the 1-based line and its
        // negative spelling), in document order: the negative spellings
        // grow with the lines, so `-k from the end` is the `k`th entry
        // counted backwards.
        let occurrences = lines.get(name)?;
        let index = index.unwrap_or(1);
        let line = if index > 0 {
            occurrences
                .iter()
                .copied()
                .filter(|&line| line > 0)
                .nth(index as usize - 1)?
        } else if index < 0 {
            occurrences
                .iter()
                .copied()
                .filter(|&line| line < 0)
                .rev()
                .nth(index.unsigned_abs() as usize - 1)?
        } else {
            return None;
        };
        Some(GridLineDecl::Line(line))
    }
}

/// Which axis a line name is looked up on.
#[derive(Clone, Copy, Debug)]
enum Axis {
    Row,
    Column,
}

/// Which side (`[start, end]`) of a placement is being resolved.
#[derive(Clone, Copy, Debug)]
enum Side {
    Start,
    End,
}

/// A calc() expression, as `css::value` folds it (numbers folded into
/// the terms, same-unit terms combined): sums,
/// products by a number, min()/max()/clamp(), and leaves in the units
/// `Val` carries. Anything else (round()/mod()/abs()/…, bare constants in
/// sums) is skipped at parse with a debug log.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CalcExpr {
    Val(Val),
    Sum(Box<CalcExpr>, Box<CalcExpr>),
    /// A product: the expression times a number (`/ n` is `× 1/n`).
    Product(f32, Box<CalcExpr>),
    Min(Vec<CalcExpr>),
    Max(Vec<CalcExpr>),
}

/// Which layout property a calc() expression feeds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CalcProp {
    Width,
    Height,
    MinWidth,
    MinHeight,
    MaxWidth,
    MaxHeight,
    FlexBasis,
    MarginTop,
    MarginRight,
    MarginBottom,
    MarginLeft,
    Left,
    Top,
    Right,
    Bottom,
}

impl CalcProp {
    /// The axis its percentages resolve against: the containing block's
    /// inline (width) axis for sizes and the inline-relative properties,
    /// the block (height) axis for the vertical insets — per CSS.
    pub(crate) fn horizontal(self) -> bool {
        !matches!(
            self,
            CalcProp::Height
                | CalcProp::MinHeight
                | CalcProp::MaxHeight
                | CalcProp::Top
                | CalcProp::Bottom
        )
    }

    /// Whether CSS forbids negative used values on this property, so
    /// negative `calc()` results clamp to `0px` (CSS Values 4, bug_0261).
    pub(crate) fn non_negative(self) -> bool {
        matches!(
            self,
            CalcProp::Width
                | CalcProp::Height
                | CalcProp::MinWidth
                | CalcProp::MinHeight
                | CalcProp::MaxWidth
                | CalcProp::MaxHeight
                | CalcProp::FlexBasis
        )
    }
}

/// The context a calc() resolves against at layout time.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CalcBasis {
    /// The element's own font size (`em`).
    pub em: f32,
    /// The root rule's font size (`rem`).
    pub rem: f32,
    /// The viewport: the UI root's size.
    pub viewport: Vec2,
    /// The containing block's used content box.
    pub content: Vec2,
}

impl CalcExpr {
    /// Collapses to a single `Val` when every leaf shares one unit;
    /// `None` for mixed units (those wait for the layout pass).
    pub fn collapse(&self) -> Option<Val> {
        match self {
            CalcExpr::Val(val) => Some(*val),
            CalcExpr::Sum(a, b) => {
                let (ua, a) = split_val(a.collapse()?)?;
                let (ub, b) = split_val(b.collapse()?)?;
                (ua == ub).then(|| ua.val(a + b))
            }
            CalcExpr::Product(k, expr) => {
                let (unit, value) = split_val(expr.collapse()?)?;
                Some(unit.val(value * k))
            }
            CalcExpr::Min(args) => collapse_min_max(args, f32::min),
            CalcExpr::Max(args) => collapse_min_max(args, f32::max),
        }
    }

    /// The value, resolved against the basis: percentages against
    /// `basis.content`'s axis (per the property), `em`/`rem` against the
    /// font sizes, viewport units against the viewport.
    /// `None` also when the result isn't finite: the terms are bounded
    /// (`css::value::MAX_CSS_MAGNITUDE`), but a mixed-unit sum is only added
    /// up here, and an infinite or NaN size panics in bevy_ui and parley
    /// (UPSTREAM U52, U53). A finite result is clamped to the same bound.
    pub fn resolve(&self, basis: &CalcBasis, horizontal: bool) -> Option<f32> {
        self.resolve_raw(basis, horizontal)
            .filter(|value| value.is_finite())
            .map(crate::css::value::bounded)
    }

    fn resolve_raw(&self, basis: &CalcBasis, horizontal: bool) -> Option<f32> {
        match self {
            CalcExpr::Val(Val::Px(px)) => Some(*px),
            CalcExpr::Val(Val::Em(f)) => Some(f * basis.em),
            CalcExpr::Val(Val::Rem(f)) => Some(f * basis.rem),
            CalcExpr::Val(Val::Percent(f)) => Some(
                f / 100.0
                    * if horizontal {
                        basis.content.x
                    } else {
                        basis.content.y
                    },
            ),
            CalcExpr::Val(Val::Vw(f)) => Some(f / 100.0 * basis.viewport.x),
            CalcExpr::Val(Val::Vh(f)) => Some(f / 100.0 * basis.viewport.y),
            CalcExpr::Val(Val::VMin(f)) => Some(f / 100.0 * basis.viewport.x.min(basis.viewport.y)),
            CalcExpr::Val(Val::VMax(f)) => Some(f / 100.0 * basis.viewport.x.max(basis.viewport.y)),
            CalcExpr::Val(_) => None,
            CalcExpr::Sum(a, b) => {
                Some(a.resolve_raw(basis, horizontal)? + b.resolve_raw(basis, horizontal)?)
            }
            CalcExpr::Product(k, expr) => Some(k * expr.resolve_raw(basis, horizontal)?),
            CalcExpr::Min(args) => args
                .iter()
                .map(|arg| arg.resolve_raw(basis, horizontal))
                .try_fold(f32::INFINITY, |acc, value| Some(acc.min(value?)))
                .filter(|value| value.is_finite()),
            CalcExpr::Max(args) => args
                .iter()
                .map(|arg| arg.resolve_raw(basis, horizontal))
                .try_fold(f32::NEG_INFINITY, |acc, value| Some(acc.max(value?)))
                .filter(|value| value.is_finite()),
        }
    }
}

/// Collapses min()/max() when every argument shares one unit; comparing
/// values of different units depends on the resolution basis, so mixed
/// units go to the layout pass (`None`).
fn collapse_min_max(args: &[CalcExpr], pick: fn(f32, f32) -> f32) -> Option<Val> {
    let mut best: Option<(ValUnit, f32)> = None;
    for arg in args {
        let (unit, amount) = split_val(arg.collapse()?)?;
        best = Some(match best {
            Some((best_unit, best_amount)) if best_unit == unit => {
                (best_unit, pick(best_amount, amount))
            }
            Some(_) => return None,
            None => (unit, amount),
        });
    }
    best.map(|(unit, value)| unit.val(value))
}

/// Declared flex, grid, size and margin properties of a container or block,
/// as Bevy values (`None` = not declared).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LayoutDecl {
    pub display: Option<Display>,
    pub visibility: Option<bool>,
    pub flex_direction: Option<FlexDirection>,
    pub flex_wrap: Option<FlexWrap>,
    pub justify_content: Option<JustifyContent>,
    pub align_items: Option<AlignItems>,
    pub align_content: Option<AlignContent>,
    pub align_self: Option<AlignSelf>,
    pub justify_items: Option<JustifyItems>,
    pub justify_self: Option<JustifySelf>,
    pub flex_grow: Option<f32>,
    pub flex_shrink: Option<f32>,
    pub flex_basis: Option<Val>,
    pub width: Option<Val>,
    pub height: Option<Val>,
    pub min_width: Option<Val>,
    pub min_height: Option<Val>,
    pub max_width: Option<Val>,
    pub max_height: Option<Val>,
    /// Width ÷ height, kept when one size is auto. No CSS property sets it
    /// (`aspect-ratio` isn't mapped): a `<canvas>` with one declared side
    /// keeps its attributes' ratio (ADR 0041).
    pub aspect_ratio: Option<f32>,
    /// `[top, right, bottom, left]`.
    pub margin: [Option<Val>; 4],
    /// `column-gap` (or `gap`'s column part) in px.
    pub column_gap: Option<f32>,
    /// `box-sizing` (bevy_markup's nodes default to CSS's `content-box`).
    pub box_sizing: Option<BoxSizing>,
    pub grid_template_rows: Option<Vec<RepeatedGridTrack>>,
    pub grid_template_columns: Option<Vec<RepeatedGridTrack>>,
    pub grid_auto_rows: Option<Vec<GridTrack>>,
    pub grid_auto_columns: Option<Vec<GridTrack>>,
    pub grid_auto_flow: Option<GridAutoFlow>,
    /// The template's named lines (from `[name]`s in the track lists) and
    /// `grid-template-areas` (`Some` whenever either is declared).
    pub grid_names: Option<GridNames>,
    /// `[start, end]` of `grid-row`.
    pub grid_row: [Option<GridLineDecl>; 2],
    /// `[start, end]` of `grid-column`.
    pub grid_column: [Option<GridLineDecl>; 2],
    /// `position`.
    pub position: Option<CssPosition>,
    /// `top`/`right`/`bottom`/`left` (`[top, right, bottom, left]`); they
    /// only apply to a `relative`/`absolute`/`fixed` element, as in CSS.
    pub inset: [Option<Val>; 4],
    /// `[top-left, top-right, bottom-right, bottom-left]` radii as
    /// `[x, y]` pairs (CSS `border-radius: h / v`).
    pub border_radius: [Option<(Val, Val)>; 4],
    /// `overflow-x`, `overflow-y` (and the `overflow` shorthand).
    pub overflow: [Option<OverflowAxisDecl>; 2],
}

/// A declared `overflow` axis. `Auto` scrolls if needed: the build clips
/// (CSS's hidden) and the promotion system watches the laid-out content
/// (ADR 0027).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OverflowAxisDecl {
    Visible,
    Hidden,
    Clip,
    Scroll,
    Auto,
}

/// A declared `position`. `static` is CSS's initial value: Bevy's
/// `PositionType::Relative` with the insets ignored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CssPosition {
    Static,
    Relative,
    Absolute,
    /// Bevy's `FixedNode`: positioned against the viewport like CSS's
    /// `position: fixed`, not the parent; no inherited clipping.
    Fixed,
}

impl LayoutDecl {
    /// Overrides `node`'s fields with the declared ones.
    /// Resolves the placement's named lines and areas against the parent
    /// grid's template; a name the template doesn't have (or one inside an
    /// `auto-fill`/`auto-fit` repeat, whose count is only known at layout)
    /// becomes `auto`, logged. Runs once per element, at collection.
    pub fn resolve_names(&mut self, grid: Option<&GridNames>) {
        for (axis, sides) in [
            (Axis::Row, &mut self.grid_row),
            (Axis::Column, &mut self.grid_column),
        ] {
            for (side, side_decl) in sides.iter_mut().enumerate() {
                let Some(GridLineDecl::Named { name, index }) = side_decl.clone() else {
                    continue;
                };
                let side = if side == 0 { Side::Start } else { Side::End };
                let resolved = grid.and_then(|grid| grid.line(axis, side, &name, index));
                *side_decl = Some(resolved.unwrap_or_else(|| {
                    debug!(
                        "html css: grid line name `{name}` doesn't resolve against the \
                             parent grid; treated as auto"
                    );
                    GridLineDecl::Auto
                }));
            }
        }
    }

    /// The grid this element's own template defines for its children's
    /// placement: named lines and areas. `None` without grid templates or
    /// areas (the element isn't a grid container, or it declares none of
    /// the names).
    pub fn grid_names(&self) -> Option<GridNames> {
        self.grid_names.clone()
    }

    pub fn apply_to(&self, node: &mut Node) {
        fn set<T: Clone>(target: &mut T, value: &Option<T>) {
            if let Some(value) = value {
                *target = value.clone();
            }
        }
        macro_rules! apply_field {
            ($field:ident) => {
                set(&mut node.$field, &self.$field);
            };
        }
        // `grid-template-areas` implies the explicit rows and columns it
        // names (sized `auto`); declared templates win over them.
        if let Some(names) = &self.grid_names {
            let auto: RepeatedGridTrack = GridTrack::auto();
            if self.grid_template_rows.is_none() && names.implied_rows > 0 {
                node.grid_template_rows = vec![auto.clone(); names.implied_rows as usize];
            }
            if self.grid_template_columns.is_none() && names.implied_columns > 0 {
                node.grid_template_columns = vec![auto.clone(); names.implied_columns as usize];
            }
        }
        for_direct_layout_fields!(apply_field);
        if let Some(ratio) = self.aspect_ratio {
            node.aspect_ratio = Some(ratio);
        }
        set(&mut node.margin.top, &self.margin[0]);
        set(&mut node.margin.right, &self.margin[1]);
        set(&mut node.margin.bottom, &self.margin[2]);
        set(&mut node.margin.left, &self.margin[3]);
        set(&mut node.column_gap, &self.column_gap.map(Val::Px));
        set(&mut node.grid_row, &grid_placement(&self.grid_row));
        set(&mut node.grid_column, &grid_placement(&self.grid_column));
        let corners = &mut node.border_radius;
        set(
            &mut corners.top_left,
            &self.border_radius[0].map(CornerRadius::from),
        );
        set(
            &mut corners.top_right,
            &self.border_radius[1].map(CornerRadius::from),
        );
        set(
            &mut corners.bottom_right,
            &self.border_radius[2].map(CornerRadius::from),
        );
        set(
            &mut corners.bottom_left,
            &self.border_radius[3].map(CornerRadius::from),
        );
        set(&mut node.overflow.x, &self.overflow[0].map(bevy_overflow));
        set(&mut node.overflow.y, &self.overflow[1].map(bevy_overflow));
        let position_type = match self.position {
            // `fixed` positions against the viewport (via the `FixedNode`
            // component, added by the build), with absolute-style insets.
            Some(CssPosition::Absolute | CssPosition::Fixed) => PositionType::Absolute,
            Some(CssPosition::Relative) => PositionType::Relative,
            // Static: insets are ignored (CSS), so they stay `auto`.
            Some(CssPosition::Static) | None => return,
        };
        node.position_type = position_type;
        set(&mut node.top, &self.inset[0]);
        set(&mut node.right, &self.inset[1]);
        set(&mut node.bottom, &self.inset[2]);
        set(&mut node.left, &self.inset[3]);
    }

    /// Undoes [`apply_to`](Self::apply_to): copies every field this
    /// declaration sets from `base` into `node`, leaving the rest alone.
    pub fn restore_from(&self, base: &Node, node: &mut Node) {
        fn put<T: Clone, D>(target: &mut T, base: &T, declared: &Option<D>) {
            if declared.is_some() {
                *target = base.clone();
            }
        }
        macro_rules! restore_field {
            ($field:ident) => {
                put(&mut node.$field, &base.$field, &self.$field);
            };
        }
        for_direct_layout_fields!(restore_field);
        put(
            &mut node.aspect_ratio,
            &base.aspect_ratio,
            &self.aspect_ratio,
        );
        put(&mut node.margin.top, &base.margin.top, &self.margin[0]);
        put(&mut node.margin.right, &base.margin.right, &self.margin[1]);
        put(
            &mut node.margin.bottom,
            &base.margin.bottom,
            &self.margin[2],
        );
        put(&mut node.margin.left, &base.margin.left, &self.margin[3]);
        put(&mut node.column_gap, &base.column_gap, &self.column_gap);
        put(
            &mut node.grid_row,
            &base.grid_row,
            &grid_placement(&self.grid_row),
        );
        put(
            &mut node.grid_column,
            &base.grid_column,
            &grid_placement(&self.grid_column),
        );
        let (corners, base_corners) = (&mut node.border_radius, &base.border_radius);
        put(
            &mut corners.top_left,
            &base_corners.top_left,
            &self.border_radius[0],
        );
        put(
            &mut corners.top_right,
            &base_corners.top_right,
            &self.border_radius[1],
        );
        put(
            &mut corners.bottom_right,
            &base_corners.bottom_right,
            &self.border_radius[2],
        );
        put(
            &mut corners.bottom_left,
            &base_corners.bottom_left,
            &self.border_radius[3],
        );
        put(&mut node.overflow.x, &base.overflow.x, &self.overflow[0]);
        put(&mut node.overflow.y, &base.overflow.y, &self.overflow[1]);
        // `apply_to` sets the position and insets for every non-`static`
        // position (`fixed` resolves against the viewport through the
        // `FixedNode` component, but the insets and the position type are
        // the node's).
        if matches!(
            self.position,
            Some(CssPosition::Absolute | CssPosition::Relative | CssPosition::Fixed)
        ) {
            node.position_type = base.position_type;
            put(&mut node.top, &base.top, &self.inset[0]);
            put(&mut node.right, &base.right, &self.inset[1]);
            put(&mut node.bottom, &base.bottom, &self.inset[2]);
            put(&mut node.left, &base.left, &self.inset[3]);
        }
        // `grid-template-areas` implies `auto` tracks when the template
        // fields are undeclared (apply_to writes them); a later sheet
        // without the areas must take them back.
        if let Some(names) = &self.grid_names {
            if self.grid_template_rows.is_none() && names.implied_rows > 0 {
                node.grid_template_rows = base.grid_template_rows.clone();
            }
            if self.grid_template_columns.is_none() && names.implied_columns > 0 {
                node.grid_template_columns = base.grid_template_columns.clone();
            }
        }
    }
}

/// The direct 1:1 `LayoutDecl` ↔ `Node` fields synced by `apply_to` and `restore_from`.
macro_rules! for_direct_layout_fields {
    ($macro:ident) => {
        $macro!(display);
        $macro!(flex_direction);
        $macro!(flex_wrap);
        $macro!(justify_content);
        $macro!(align_items);
        $macro!(align_content);
        $macro!(align_self);
        $macro!(justify_items);
        $macro!(justify_self);
        $macro!(flex_grow);
        $macro!(flex_shrink);
        $macro!(flex_basis);
        $macro!(width);
        $macro!(height);
        $macro!(min_width);
        $macro!(min_height);
        $macro!(max_width);
        $macro!(max_height);
        $macro!(box_sizing);
        $macro!(grid_template_rows);
        $macro!(grid_template_columns);
        $macro!(grid_auto_rows);
        $macro!(grid_auto_columns);
        $macro!(grid_auto_flow);
    };
}
use for_direct_layout_fields;

/// A declared `[start, end]` pair as a Bevy placement, resolved as CSS
/// grid placement does: two spans keep the start's; a line with a span
/// spans from (or back to) the line. `None` when neither side is declared.
fn grid_placement(sides: &[Option<GridLineDecl>; 2]) -> Option<GridPlacement> {
    use GridLineDecl::{Auto, Line, Span};
    // `resolve_names` runs at collection, before this; a surviving `Named`
    // means the parent grid didn't have the name.
    let resolve = |side: &Option<GridLineDecl>| match side.as_ref() {
        Some(Line(n)) => Line(*n),
        Some(Span(n)) => Span(*n),
        Some(GridLineDecl::Named { .. }) => {
            debug!("html css: unresolved grid line name; treated as auto");
            Auto
        }
        Some(Auto) | None => Auto,
    };
    let [start, end] = [resolve(&sides[0]), resolve(&sides[1])];
    match (start, end) {
        (Auto, Auto) => None,
        (Line(start), Auto) => Some(GridPlacement::start(start)),
        (Auto, Line(end)) => Some(GridPlacement::end(end)),
        (Line(start), Line(end)) => Some(GridPlacement::start_end(start, end)),
        (Span(span), Auto | Span(_)) | (Auto, Span(span)) => Some(GridPlacement::span(span)),
        (Line(start), Span(span)) => Some(GridPlacement::start_span(start, span)),
        (Span(span), Line(end)) => Some(GridPlacement::end_span(end, span)),
        // `resolve_names` handled named lines at collection (or turned
        // them into `Auto` above); this is unreachable.
        (GridLineDecl::Named { .. }, _) | (_, GridLineDecl::Named { .. }) => None,
    }
}

/// Declared (not computed) style for one element type.
#[derive(Clone, Default, Debug)]
pub(crate) struct ElementStyle {
    pub color: Option<Color>,
    pub background: Option<Color>,
    /// The `font-family` list as written.
    pub font_family: Option<Vec<FamilyRef>>,
    pub font_size: Option<FontSizeSpec>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub border_image: Option<BorderImageDecl>,
    /// `[top, right, bottom, left]` in px.
    pub border_width: [Option<f32>; 4],
    /// `[top, right, bottom, left]` border colors. Undeclared sides stay
    /// transparent (CSS's initial `currentColor` would draw a border around
    /// every `border-image` frame).
    pub border_color: [Option<Color>; 4],
    /// `[top, right, bottom, left]` in px.
    pub padding: [Option<f32>; 4],
    /// `row-gap` (or `gap`'s row part) in px, for containers.
    pub row_gap: Option<f32>,
    /// `z-index`: `Some(None)` is `auto`.
    pub z_index: Option<Option<i32>>,
    /// `pointer-events` (inherited): `true` for `auto`, `false` for `none`.
    pub pointer_events: Option<bool>,
    /// `opacity`, clamped to `0..=1` (group opacity: multiplies down the
    /// subtree).
    pub opacity: Option<f32>,
    /// `text-align` (inherited, ADR 0027).
    pub text_align: Option<TextAlignSpec>,
    /// `line-height` (inherited, ADR 0027).
    pub line_height: Option<LineHeightSpec>,
    /// `letter-spacing` (inherited, ADR 0027); `None` = `normal`.
    pub letter_spacing: Option<LetterSpacingSpec>,
    /// `list-style-type` (inherited, ADR 0027).
    pub list_style: Option<ListStyleSpec>,
    /// `text-transform` (inherited, ADR 0028).
    pub text_transform: Option<TextTransformSpec>,
    /// `white-space` (inherited, ADR 0028).
    pub white_space: Option<WhiteSpaceSpec>,
    /// `caret-color` (inherited): `Some(None)` = `auto`/`currentColor`
    /// declared, the text color.
    pub caret_color: Option<Option<Color>>,
    /// `background-image` (ADR 0028).
    pub background_image: Option<BackgroundImageDecl>,
    /// `outline` (shorthand and longhands, `outline-offset`).
    pub outline: OutlineDecl,
    /// `text-decoration` (`underline`/`line-through` and its color;
    /// `overline`, `blink` and the thickness/style are skipped).
    pub text_decoration: Option<DecorationDecl>,
    /// Flex, size and margin properties (containers and blocks).
    pub layout: LayoutDecl,
    /// The `calc()`-valued properties: resolved at layout time (the
    /// property's field keeps its placeholder until then).
    pub calc: Vec<(CalcProp, CalcExpr)>,
    /// Declared `transition` (the shorthand), for the properties the crate
    /// animates; a repeated property keeps the last declaration.
    pub transitions: Vec<TransitionDecl>,
}

/// Declared `text-decoration` of an inline element.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct DecorationDecl {
    pub underline: bool,
    pub line_through: bool,
    /// `text-decoration-color`; `None` = `currentColor` (the text color).
    pub color: Option<Color>,
}

/// Computed `text-align` (ADR 0027): a block's line alignment, inherited.
/// `Start`/`End` map to `Left`/`Right` (the crate's text is LTR; there is
/// no `direction` support).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TextAlignSpec {
    #[default]
    Left,
    Right,
    Center,
    Justify,
}

/// Computed `line-height` (ADR 0027), inherited per kind exactly as CSS
/// computes it: a multiplier (`normal`, a unitless number, `%`, `em`)
/// inherits re-multiplied per element; an absolute length (`px`) inherits
/// as pixels; `rem` computes to pixels at the element (the root size is
/// a compute-time input).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum LineHeightSpec {
    Normal,
    /// A multiplier of the element's own font size (also `em` and `%`).
    Relative(f32),
    Px(f32),
    /// A multiplier of the root size (`rem`), resolved to pixels at
    /// compute time.
    Rem(f32),
}

/// Declared `letter-spacing` (ADR 0027), resolved to pixels at compute
/// time (`em` against the element's font size, `rem` against the root).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum LetterSpacingSpec {
    Normal,
    Px(f32),
    Em(f32),
    Rem(f32),
}

/// A declared `background-image` (ADR 0028): the URL as written (the
/// loader resolves it against the sheet), the tiling from
/// `background-repeat`, and the box from `background-clip`. Sizes other
/// than the box's (`cover`/`contain`/a length) are unsupported — bevy's
/// `ImageNode` has no crop — and drop the declaration.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BackgroundImageDecl {
    pub url: String,
    /// `background-repeat`'s two axes (bevy's `Tiled` mode).
    pub tiled: (bool, bool),
    pub clip: VisualBox,
}

/// ADR 0028: an element's structural position, for the structural
/// pseudo-classes (`:nth-child` and friends): the 1-based index among the
/// parent's element children and the count (of all, and of the same
/// tag), plus whether the element or a descendant holds the focus
/// (`:focus-within`).
#[derive(Clone, Debug, Default)]
pub(crate) struct ElementState {
    pub tag_index: usize,
    pub tag_count: usize,
    pub type_index: usize,
    pub type_count: usize,
    pub focus_within: bool,
    /// No content at all (no element or text children; comments don't
    /// count): `:empty`.
    pub empty: bool,
    /// ADR 0028: the element's PRECEDING element siblings in DOM order
    /// (farthest first; the LAST entry is the immediately preceding
    /// one) — the sibling combinators' input: a view into the list its
    /// parent shares among all its children (review_0005 I03: a copy per
    /// element was O(n²) per container).
    pub previous_siblings: Option<Siblings>,
}

impl ElementState {
    /// The state at `position`, with no sibling list.
    pub(crate) fn at(position: Position) -> Self {
        Self {
            tag_index: position.tag_index,
            tag_count: position.tag_count,
            type_index: position.type_index,
            type_count: position.type_count,
            focus_within: position.focus_within,
            empty: position.empty,
            previous_siblings: None,
        }
    }

    /// The structural part (what an [`Ancestor`] or sibling carries).
    pub(crate) fn position(&self) -> Position {
        Position {
            tag_index: self.tag_index,
            tag_count: self.tag_count,
            type_index: self.type_index,
            type_count: self.type_count,
            focus_within: self.focus_within,
            empty: self.empty,
        }
    }
}

/// An element's structural position (ADR 0028), carried by ancestors and
/// siblings too, so a structural pseudo-class matches in any compound
/// (review_0005 I07).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Position {
    pub tag_index: usize,
    pub tag_count: usize,
    pub type_index: usize,
    pub type_count: usize,
    pub focus_within: bool,
    pub empty: bool,
}

/// One parent's element children as [`Ancestor`]s, shared by all of
/// them, with a rolling hash per prefix (the style cache keys an
/// element on its preceding siblings in O(1) — review_0005 I06).
#[derive(Debug)]
pub(crate) struct SiblingList {
    list: Vec<Ancestor>,
    /// `prefix[k]`: the hash of `list[..k]` (`prefix[0]` = 0).
    prefix: Vec<u64>,
    /// `X ~ subject` scans by (selector id, either-way mode): how far the
    /// list was scanned and the first entry matching `X` (the entries are
    /// fixed snapshots, so a scan stays valid for the list's life).
    later: std::cell::RefCell<HashMap<(u64, bool), LaterScan>>,
}

/// A [`SiblingList::any_before`] scan's progress.
#[derive(Clone, Copy, Debug, Default)]
struct LaterScan {
    scanned: usize,
    first: Option<usize>,
}

impl SiblingList {
    pub(crate) fn new(list: Vec<Ancestor>) -> std::rc::Rc<Self> {
        let mut prefix = Vec::with_capacity(list.len() + 1);
        prefix.push(0u64);
        for sibling in &list {
            let last = *prefix.last().expect("seeded");
            prefix.push(
                last.wrapping_mul(1_000_003)
                    .wrapping_add(sibling.identity_hash()),
            );
        }
        std::rc::Rc::new(Self {
            list,
            prefix,
            later: Default::default(),
        })
    }

    /// Whether an entry before `count` satisfies `matches` (the `X` of an
    /// `X ~ subject` selector, identified by `key`). The scan only moves
    /// forward and stops at the first match, so a whole list costs O(n)
    /// per selector instead of a walk back per element.
    fn any_before(
        &self,
        count: usize,
        key: (u64, bool),
        mut matches: impl FnMut(usize) -> bool,
    ) -> bool {
        let mut scans = self.later.borrow_mut();
        let scan = scans.entry(key).or_default();
        if let Some(first) = scan.first {
            return first < count;
        }
        while scan.scanned < count {
            let index = scan.scanned;
            scan.scanned += 1;
            if matches(index) {
                scan.first = Some(index);
                return true;
            }
        }
        false
    }

    /// The first `count` entries: the preceding siblings of the element
    /// at 1-based index `count + 1`.
    pub(crate) fn preceding(self: &std::rc::Rc<Self>, count: usize) -> Siblings {
        Siblings {
            list: self.clone(),
            count: count.min(self.list.len()),
        }
    }
}

/// A view of a [`SiblingList`]'s first `count` entries (no copy).
#[derive(Clone, Debug)]
pub(crate) struct Siblings {
    list: std::rc::Rc<SiblingList>,
    count: usize,
}

impl Siblings {
    /// A standalone list (tests, the fuzz harness).
    #[cfg(any(test, feature = "fuzzing"))]
    pub(crate) fn of(list: Vec<Ancestor>) -> Self {
        let count = list.len();
        SiblingList::new(list).preceding(count)
    }

    /// The hash of the viewed prefix (the cache key's sibling part).
    fn hash(&self) -> u64 {
        self.list.prefix[self.count]
    }
}

impl std::ops::Deref for Siblings {
    type Target = [Ancestor];
    fn deref(&self) -> &[Ancestor] {
        &self.list.list[..self.count]
    }
}

/// Computed `text-transform` (ADR 0028), inherited; applied to the run
/// text at collection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TextTransformSpec {
    #[default]
    None,
    Uppercase,
    Lowercase,
    /// Each word's first cased character uppercased (an approximation of
    /// CSS's titlecase: a cased character after any non-alphanumeric).
    Capitalize,
}

/// Computed `white-space` (ADR 0028), inherited: how a block's text
/// collapses and wraps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WhiteSpaceSpec {
    #[default]
    Normal,
    NoWrap,
    /// White space is preserved (and no wrapping: CSS's `pre`).
    Preserve,
    /// White space is preserved, wrapping allowed.
    PreserveWrap,
}

/// Computed `list-style-type` (ADR 0027), inherited from the list to its
/// items. The default is CSS's `disc` — inert outside list items.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ListStyleSpec {
    #[default]
    Disc,
    Circle,
    Square,
    Decimal,
    None,
}

/// A property the `transition` shorthand names and the crate animates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransitionProp {
    TextColor,
    BackgroundColor,
    BorderColor,
}

/// One entry of a declared `transition` (shorthand). Longhands are skipped.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TransitionDecl {
    pub property: TransitionProp,
    /// Seconds.
    pub duration: f32,
    /// Seconds, before the animation starts.
    pub delay: f32,
    /// The easing curve (`linear`, the named curves, `cubic-bezier()`,
    /// `steps()`).
    pub easing: Easing,
}

/// Declared `outline` parts (each optional so longhands override parts of
/// an earlier shorthand). Drawn only when the style is a visible one, as in
/// CSS (the initial style is `none`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct OutlineDecl {
    /// `true` for a drawn style (`solid`, `auto`, …), `false` for `none`.
    pub visible: Option<bool>,
    /// In px; CSS's initial `medium` is 3px.
    pub width: Option<f32>,
    /// `Some(None)` = `currentColor` (the element's text color).
    pub color: Option<Option<Color>>,
    /// `outline-offset` in px.
    pub offset: Option<f32>,
}

/// Every `border-image-source` and background URL in `sheet`, as written.
pub(crate) fn image_urls(sheet: &Sheet) -> Vec<String> {
    let mut urls = Vec::new();
    for rule in &sheet.rules {
        for declaration in rule.declarations.iter() {
            // ADR 0028: a background image is a sheet dependency like a
            // border-image's (a schemed URL is skipped by the loader, so
            // the rest of the sheet applies).
            let url = match declaration {
                Declaration::Value(Decl::BorderImage(border_image)) => {
                    border_image.source.clone().flatten()
                }
                Declaration::Value(
                    Decl::BorderImageSource(url)
                    | Decl::BackgroundImage(url)
                    | Decl::Background { image: url, .. },
                ) => url.clone(),
                _ => None,
            };
            if let Some(url) = url
                && !urls.contains(&url)
            {
                urls.push(url);
            }
        }
    }
    urls
}

/// Every `url()` in the sheet's own `--` declarations: a `var()`-loaded
/// `border-image` resolves through a custom property, so its image is a
/// dependency of the sheet. These URLs can be anything (`data:` URIs, a
/// scheme the resolver rejects) — the loader skips the unresolvable ones
/// instead of failing the sheet (the `var()` consumer drops the
/// declaration then, like any unresolvable reference).
pub(crate) fn custom_image_urls(sheet: &Sheet) -> Vec<String> {
    let mut urls = Vec::new();
    for rule in &sheet.rules {
        for declaration in rule.declarations.iter() {
            let Declaration::Custom { value, .. } = declaration else {
                continue;
            };
            for url in crate::css::sheet::urls(&value.0) {
                if !urls.contains(&url) {
                    urls.push(url);
                }
            }
        }
    }
    urls
}

/// Every `var()` name the sheet's supported declarations reference,
/// sorted: the names whose context values a change restyles
/// (`Frame::vars_changed`). Transitively: a `--a: var(--brand)`
/// declaration contributes `--brand` when `--a` is itself referenced.
/// A name a sheet-level `--` declaration references but nothing reads is
/// not tracked. Computed once at load (cached on `Stylesheet`).
pub(crate) fn var_names(sheet: &Sheet) -> Vec<String> {
    let mut names = BTreeSet::new();
    // The sheet's `--` declarations: name → the `var()` names their
    // values reference (joined into the set by the fixpoint below).
    let mut declarations: Vec<(String, Vec<String>)> = Vec::new();
    for rule in &sheet.rules {
        for declaration in rule.declarations.iter() {
            match declaration {
                Declaration::Var { refs, .. } => names.extend(refs.iter().cloned()),
                Declaration::Custom { name, refs, .. } => {
                    if !refs.is_empty() {
                        declarations.push((name.clone(), refs.clone()));
                    }
                }
                _ => {}
            }
        }
    }
    // The transitive closure, as a worklist (linear: every name enters
    // once — the fixpoint loop re-scanned every declaration per round,
    // quadratic in the chain length).
    let by_name: HashMap<String, Vec<String>> = declarations.into_iter().collect();
    let mut work: Vec<String> = names.iter().cloned().collect();
    while let Some(active) = work.pop() {
        if let Some(refs) = by_name.get(&active) {
            for r in refs {
                if names.insert(r.clone()) {
                    work.push(r.clone());
                }
            }
        }
    }
    names.into_iter().collect()
}

/// Interaction pseudo-classes a compound selector requires: the rule only
/// matches elements whose [`PseudoState`](crate::signals::PseudoState) has
/// these set. Specificity counts them like classes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Pseudo {
    pub hover: bool,
    pub active: bool,
    /// `:focus`: the element holds `InputFocus`.
    pub focus: bool,
    /// `:focus-visible`: focused, and the focus should be shown
    /// (`InputFocusVisible`: set by keyboard/gamepad navigation, cleared by
    /// a pointer press — the browser heuristic).
    pub focus_visible: bool,
}

/// An ancestor for selector matching: its identity plus its interaction
/// state (for pseudo-classes in a compound selector), nearest first.
/// Also a sibling list's entry (ADR 0028), so it compares by content.
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct Ancestor {
    /// The tag/id/classes a compound selector reads.
    pub tag: String,
    pub id: Option<String>,
    pub classes: Vec<String>,
    /// Whether this element is a form whose `data-on-submit` names a
    /// signal (the build's submit-button check reads it).
    pub submit: bool,
    pub pseudo: Pseudo,
    /// The `data-*` attributes (attribute selectors in an ancestor or
    /// sibling compound, review_0005 I07). Shared, not copied: chains are
    /// rebuilt per child, and a copied dataset blew memory up on
    /// attribute-heavy pages (review_0003 G05). `None` when empty.
    pub dataset: Option<std::rc::Rc<std::collections::BTreeMap<String, String>>>,
    /// The structural position (structural pseudo-classes in an ancestor
    /// or sibling compound).
    pub position: Position,
    /// This ancestor's place in its parent's sibling list (ADR 0034: the
    /// selector engine walks an ancestor's siblings for its positional
    /// pseudo-classes). Not part of its identity.
    pub link: SiblingLink,
}

/// A view of the parent's sibling list, up to the element (its index),
/// carried by an [`Ancestor`]. Compares equal always: identity is the
/// ancestor's own fields.
#[derive(Clone, Debug, Default)]
pub(crate) struct SiblingLink(pub Option<Siblings>);

impl PartialEq for SiblingLink {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Ancestor {
    /// Everything a compound can read, hashed (the style cache's key).
    fn identity_hash(&self) -> u64 {
        let mut hasher = fast_hasher();
        self.tag.hash(&mut hasher);
        self.id.hash(&mut hasher);
        self.classes.hash(&mut hasher);
        self.pseudo.hash(&mut hasher);
        self.dataset.as_deref().hash(&mut hasher);
        self.position.hash(&mut hasher);
        hasher.finish()
    }
}

/// An element's `style` attribute, parsed: declarations that apply to that
/// element only, after every normal rule and — for `!important` ones — after
/// every rule.
#[derive(Debug)]
pub(crate) struct InlineStyle(Declarations);

impl InlineStyle {
    /// The `var(--name)` names the declarations reference, read from
    /// cssparser's tokens (a raw text scan missed non-ASCII names
    /// (`--café`) and escapes, review_0003 G30).
    pub(crate) fn var_names(&self) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for declaration in self.0.iter() {
            if let Declaration::Var { refs, .. } | Declaration::Custom { refs, .. } = declaration {
                names.extend(refs.iter().cloned());
            }
        }
        names
    }
}

/// `tag`'s `style` attribute, if it has declarations.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn inline_style(tag: &tl::HTMLTag) -> Option<InlineStyle> {
    let text =
        crate::template::decode_attribute(tag.attributes().get("style").flatten()?.as_utf8_str());
    if nesting_over_limit(&text) {
        debug!("html css: style attribute nests too deeply: {text:?}");
        return None;
    }
    match crate::css::sheet::parse_declarations(&text) {
        Ok(block) => (!block.is_empty()).then_some(InlineStyle(block)),
        Err(error) => {
            debug!("html css: invalid style attribute ({error}): {text:?}");
            None
        }
    }
}

/// One selector of a style rule with one importance level's declarations.
struct CompiledRule {
    selector: Selector,
    /// Sort key: importance, then specificity, then source order.
    rank: (bool, (u32, u32, u32), usize),
    declarations: Arc<[Declaration]>,
}

/// What a sheet's selectors read beyond tag/id/classes/pseudo-state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SelectorReads {
    /// An attribute selector anywhere (the `data-*` dataset).
    pub dataset: bool,
    /// A `+` combinator: the immediately preceding sibling.
    pub adjacent_siblings: bool,
    /// A `~` combinator: every preceding sibling.
    pub general_siblings: bool,
    /// A structural pseudo-class on the subject compound: the element's
    /// own position among its siblings.
    pub subject_position: bool,
    /// A structural pseudo-class in an ancestor or sibling compound: an
    /// ancestor's position decides a descendant's match.
    pub context_position: bool,
}

impl SelectorReads {
    fn with(self, selector: &Selector) -> Self {
        let other = selector.reads();
        Self {
            dataset: self.dataset | other.dataset,
            adjacent_siblings: self.adjacent_siblings | other.adjacent_siblings,
            general_siblings: self.general_siblings | other.general_siblings,
            subject_position: self.subject_position | other.subject_position,
            context_position: self.context_position | other.context_position,
        }
    }

    /// A sibling combinator of either kind.
    pub(crate) fn siblings(&self) -> bool {
        self.adjacent_siblings || self.general_siblings
    }

    /// Whether a match can depend on the element's siblings at all (a
    /// combinator, or a position).
    pub(crate) fn sibling_dependent(&self) -> bool {
        self.siblings() || self.subject_position || self.context_position
    }
}

/// Precompiled stylesheet rule table and subject-selector buckets, built once
/// at asset load time and borrowed by every [`HtmlStyles`] cascade pass.
#[derive(Default)]
pub(crate) struct CompiledSheet {
    rules: Vec<CompiledRule>,
    /// Index of the first `!important` rule in `rules`.
    important_start: usize,
    /// The sheet's custom properties (`--x: …`, any top-level rule; last
    /// declaration wins): what `var(--x)` falls back to after the UI's
    /// [`TemplateContext`](crate::html::TemplateContext).
    variables: HashMap<String, Raw>,
    /// Indices into `rules` of the rules whose selector tests a
    /// pseudo-class (ADR 0029's reactivity record: only these can change
    /// a style when an interaction state flips).
    pseudo_rules: Vec<usize>,
    /// What the sheet's selectors read beyond tag/id/classes/pseudo
    /// (known at load): the cache key folds in exactly that, so a sheet
    /// without such selectors keeps its cache hits (review_0005 I06).
    reads: SelectorReads,
    /// Whether any rule uses a descendant or child combinator (if false, the
    /// ancestor chain does not affect matching and need not be hashed).
    reads_ancestors: bool,
    /// Whether any rule tests `:focus-within` (driven by `PseudoState::focused`).
    reads_focus_within: bool,
    /// Rule indices bucketed by the subject compound's most-selective key
    /// (`#id` > `.class` > `tag` > universal). Every rule appears in exactly
    /// one bucket, in ascending `rank` order.
    by_id: HashMap<String, Vec<usize>>,
    by_class: HashMap<String, Vec<usize>>,
    by_tag: HashMap<String, Vec<usize>>,
    universal: Vec<usize>,
}

static EMPTY_COMPILED_SHEET: LazyLock<CompiledSheet> = LazyLock::new(CompiledSheet::default);

impl CompiledSheet {
    pub(crate) fn from_sheet(sheet: &Sheet) -> Self {
        let mut rules = Vec::new();
        let mut variables: HashMap<String, Raw> = HashMap::default();
        let mut combinator_arguments = 0;
        let mut over_combinator_budget = false;
        for (order, rule) in sheet.rules.iter().enumerate() {
            // Custom properties (`--x: …`) are sheet-level here, whatever
            // rule they sit in (last wins): this cascade has no
            // per-element custom-property inheritance. Collected before
            // selector filtering, so a rule with an unsupported selector
            // still registers its variables.
            for declaration in rule.declarations.iter() {
                if let Declaration::Custom { name, value, .. } = declaration {
                    variables.insert(name.clone(), value.clone());
                }
            }
            let normal: Option<Arc<[Declaration]>> = (!rule.declarations.normal.is_empty())
                .then(|| Arc::from(rule.declarations.normal.as_slice()));
            let important: Option<Arc<[Declaration]>> = (!rule.declarations.important.is_empty())
                .then(|| Arc::from(rule.declarations.important.as_slice()));
            for selector in rule.selectors.0.iter() {
                let Some(selector) = Selector::from_parsed(selector) else {
                    debug!("html css: skipping unsupported selector `{selector}`",);
                    continue;
                };
                // bug_0235: combinators inside `:is()` & co. cost depth²
                // per element each; the sheet gets a budget of them.
                if selector.combinator_arguments() > 0 {
                    combinator_arguments += selector.combinator_arguments();
                    if combinator_arguments > selector::MAX_COMBINATOR_ARGUMENTS {
                        if !over_combinator_budget {
                            debug!(
                                "html css: more than MAX_COMBINATOR_ARGUMENTS ({}) combinators \
                                 inside :is()/:where()/:not() in one stylesheet; skipping the \
                                 rules past it",
                                selector::MAX_COMBINATOR_ARGUMENTS
                            );
                        }
                        over_combinator_budget = true;
                        continue;
                    }
                }
                let specificity = selector.specificity();
                if let Some(declarations) = &normal {
                    rules.push(CompiledRule {
                        selector: selector.clone(),
                        rank: (false, specificity, order),
                        declarations: Arc::clone(declarations),
                    });
                }
                if let Some(declarations) = &important {
                    rules.push(CompiledRule {
                        selector,
                        rank: (true, specificity, order),
                        declarations: Arc::clone(declarations),
                    });
                }
            }
        }
        // Apply in ascending rank: later application wins.
        rules.sort_by_key(|rule| rule.rank);
        let important_start = rules.partition_point(|rule| !rule.rank.0);
        // After the sort, so the indices address the sorted order.
        let mut pseudo_rules = Vec::new();
        let mut reads = SelectorReads::default();
        let mut reads_ancestors = false;
        let mut reads_focus_within = false;
        let mut by_id: HashMap<String, Vec<usize>> = HashMap::default();
        let mut by_class: HashMap<String, Vec<usize>> = HashMap::default();
        let mut by_tag: HashMap<String, Vec<usize>> = HashMap::default();
        let mut universal = Vec::new();
        for (index, rule) in rules.iter().enumerate() {
            if rule.selector.has_pseudo() {
                pseudo_rules.push(index);
            }
            reads = reads.with(&rule.selector);
            reads_ancestors |= rule.selector.reads_ancestors();
            reads_focus_within |= rule.selector.reads_focus_within();
            match rule.selector.subject_key() {
                SubjectKey::Id(id) => by_id.entry(id.to_owned()).or_default().push(index),
                SubjectKey::Class(class) => {
                    by_class.entry(class.to_owned()).or_default().push(index)
                }
                SubjectKey::Tag(tag) => by_tag.entry(tag.to_owned()).or_default().push(index),
                SubjectKey::Universal => universal.push(index),
            }
        }
        Self {
            rules,
            important_start,
            variables,
            pseudo_rules,
            reads,
            reads_ancestors,
            reads_focus_within,
            by_id,
            by_class,
            by_tag,
            universal,
        }
    }

    /// Whether any rule in this stylesheet depends on `PseudoState`
    /// (`:hover`, `:active`, `:focus`, `:focus-visible`, or `:focus-within`).
    pub(crate) fn has_pseudo_state_rules(&self) -> bool {
        !self.pseudo_rules.is_empty() || self.reads_focus_within
    }

    /// What this stylesheet's selectors read beyond tag/id/classes/pseudo.
    pub(crate) fn reads(&self) -> SelectorReads {
        self.reads
    }

    /// Appends every rule index whose subject bucket matches `element` into
    /// `out` in ascending cascade order.
    fn collect_candidates(&self, element: &HtmlElement, out: &mut Vec<usize>) {
        out.clear();
        let mut buckets = 0usize;
        if let Some(id) = element.id.as_deref()
            && let Some(list) = self.by_id.get(id)
        {
            out.extend_from_slice(list);
            buckets += 1;
        }
        for (idx, class) in element.classes.iter().enumerate() {
            if element.classes[..idx].iter().any(|prev| prev == class) {
                continue;
            }
            if let Some(list) = self.by_class.get(class.as_str()) {
                out.extend_from_slice(list);
                buckets += 1;
            }
        }
        if let Some(list) = self.by_tag.get(element.tag.as_str()) {
            out.extend_from_slice(list);
            buckets += 1;
        }
        if !self.universal.is_empty() {
            out.extend_from_slice(&self.universal);
            buckets += 1;
        }
        if buckets > 1 {
            out.sort_unstable();
        }
    }
}

enum SheetRef<'a> {
    Borrowed(&'a CompiledSheet),
    #[cfg(test)]
    Owned(CompiledSheet),
}

impl std::ops::Deref for SheetRef<'_> {
    type Target = CompiledSheet;
    fn deref(&self) -> &CompiledSheet {
        match self {
            Self::Borrowed(sheet) => sheet,
            #[cfg(test)]
            Self::Owned(sheet) => sheet,
        }
    }
}

#[derive(PartialEq, Eq, Hash)]
struct StyleCacheKey {
    tag: String,
    id: Option<String>,
    classes: Vec<String>,
    pseudo: Pseudo,
    ancestors_hash: u64,
    state_hash: u64,
}

struct StyleCacheLookup<'a> {
    tag: &'a str,
    id: Option<&'a str>,
    classes: &'a [String],
    pseudo: Pseudo,
    ancestors_hash: u64,
    state_hash: u64,
}

impl Hash for StyleCacheLookup<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.tag.hash(state);
        self.id.hash(state);
        self.classes.hash(state);
        self.pseudo.hash(state);
        self.ancestors_hash.hash(state);
        self.state_hash.hash(state);
    }
}

impl Equivalent<StyleCacheKey> for StyleCacheLookup<'_> {
    fn equivalent(&self, key: &StyleCacheKey) -> bool {
        self.ancestors_hash == key.ancestors_hash
            && self.state_hash == key.state_hash
            && self.pseudo == key.pseudo
            && self.tag == key.tag
            && self.id == key.id.as_deref()
            && self.classes == key.classes.as_slice()
    }
}

struct VarKeyLookup<'a>(&'a str, &'a str);

impl Hash for VarKeyLookup<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
        self.1.hash(state);
    }
}

impl Equivalent<(String, String)> for VarKeyLookup<'_> {
    fn equivalent(&self, key: &(String, String)) -> bool {
        self.0 == key.0 && self.1 == key.1
    }
}

/// A stylesheet's rules, matched per element (cached by everything the
/// selectors read — [`SelectorReads`]).
pub(crate) struct HtmlStyles<'a> {
    sheet: SheetRef<'a>,
    /// The context's values by name, per UI (per build). Looked up before
    /// `variables`; values interpolate as written (strings raw, numbers
    /// and bools as their CSS spelling). `None` = no context.
    context: Option<&'a dyn Fn(&str) -> Option<String>>,
    /// The per-element results, keyed by everything the selectors read.
    cache: RefCell<HashMap<StyleCacheKey, Rc<ElementStyle>>>,
    /// Each `var()` declaration's result by property and raw value: it
    /// depends only on them, `variables` and `context`, so it is resolved
    /// once per cascade rather than per element (`None`: dropped).
    resolved: RefCell<HashMap<(String, String), Option<Decl>>>,
    /// Reusable scratch buffer for candidate rule indices per lookup.
    candidates: RefCell<Vec<usize>>,
}

impl Default for HtmlStyles<'_> {
    fn default() -> Self {
        Self::from_compiled(&EMPTY_COMPILED_SHEET)
    }
}

impl<'a> HtmlStyles<'a> {
    /// Looks `var(--name)` up in `context` (the UI's `TemplateContext`,
    /// stringified) before the sheet's own custom properties.
    pub fn with_context(mut self, context: &'a dyn Fn(&str) -> Option<String>) -> Self {
        self.context = Some(context);
        self.resolved.get_mut().clear();
        self
    }

    /// Borrows a precompiled [`CompiledSheet`] (loaded once in `StylesheetLoader`).
    pub(crate) fn from_compiled(sheet: &'a CompiledSheet) -> Self {
        Self {
            sheet: SheetRef::Borrowed(sheet),
            context: None,
            cache: RefCell::default(),
            resolved: RefCell::default(),
            candidates: RefCell::default(),
        }
    }

    #[cfg(test)]
    pub fn from_sheet(sheet: &Sheet) -> Self {
        Self {
            sheet: SheetRef::Owned(CompiledSheet::from_sheet(sheet)),
            context: None,
            cache: RefCell::default(),
            resolved: RefCell::default(),
            candidates: RefCell::default(),
        }
    }

    /// What the sheet's selectors read (the skeleton's reuse rule needs
    /// it too: a position-dependent match can't reuse across a sibling
    /// change — review_0005 I05).
    pub(crate) fn reads(&self) -> SelectorReads {
        self.sheet.reads
    }

    /// The declared style for `element` in the given interaction state,
    /// shared via [`Rc`] so cache hits avoid cloning `ElementStyle`.
    pub(crate) fn get_rc(
        &self,
        element: &HtmlElement,
        pseudo: Pseudo,
        ancestors: &[Ancestor],
        state: &ElementState,
    ) -> Rc<ElementStyle> {
        let reads = self.sheet.reads;
        let ancestors_hash = if !self.sheet.reads_ancestors || ancestors.is_empty() {
            0u64
        } else {
            let mut hasher = fast_hasher();
            ancestors.len().hash(&mut hasher);
            for ancestor in ancestors {
                ancestor.tag.hash(&mut hasher);
                ancestor.id.hash(&mut hasher);
                ancestor.classes.hash(&mut hasher);
                ancestor.pseudo.hash(&mut hasher);
                if reads.dataset {
                    ancestor.dataset.as_deref().hash(&mut hasher);
                }
                if reads.context_position {
                    ancestor.position.hash(&mut hasher);
                }
            }
            hasher.finish()
        };
        let state_hash = if !reads.subject_position && !reads.dataset && !reads.siblings() {
            0u64
        } else {
            let mut hasher = fast_hasher();
            if reads.subject_position {
                state.position().hash(&mut hasher);
            }
            if reads.dataset {
                element.dataset.hash(&mut hasher);
            }
            if reads.siblings() {
                state
                    .previous_siblings
                    .as_ref()
                    .map(Siblings::hash)
                    .hash(&mut hasher);
            }
            hasher.finish()
        };
        let lookup = StyleCacheLookup {
            tag: &element.tag,
            id: element.id.as_deref(),
            classes: &element.classes,
            pseudo,
            ancestors_hash,
            state_hash,
        };
        if let Some(style) = self.cache.borrow().get(&lookup) {
            return Rc::clone(style);
        }
        let mut style = ElementStyle::default();
        {
            let mut candidates = self.candidates.borrow_mut();
            self.sheet.collect_candidates(element, &mut candidates);
            for &index in candidates.iter() {
                let rule = &self.sheet.rules[index];
                if rule.selector.matches(element, pseudo, ancestors, state) {
                    for declaration in rule.declarations.iter() {
                        self.apply_resolved(&mut style, declaration);
                    }
                }
            }
        }
        let style = Rc::new(style);
        let key = StyleCacheKey {
            tag: element.tag.clone(),
            id: element.id.clone(),
            classes: element.classes.clone(),
            pseudo,
            ancestors_hash,
            state_hash,
        };
        self.cache.borrow_mut().insert(key, Rc::clone(&style));
        style
    }

    /// The declared style for `element` in the given interaction state:
    /// every matching rule's declarations, applied in cascade order.
    #[cfg(test)]
    pub fn get(
        &self,
        element: &HtmlElement,
        pseudo: Pseudo,
        ancestors: &[Ancestor],
        state: &ElementState,
    ) -> ElementStyle {
        (*self.get_rc(element, pseudo, ancestors, state)).clone()
    }

    /// Whether some pseudo-referencing selector could match `element` if
    /// every pseudo test went either way: the element's (or its runs')
    /// style may change when an interaction state flips anywhere on its
    /// chain — ADR 0029's reactivity record. Cheap when the sheet has no
    /// pseudo rules (the common case is an empty list). The structural
    /// parts evaluate normally: their outcome doesn't depend on
    /// interaction.
    pub fn pseudo_reactive(
        &self,
        element: &HtmlElement,
        ancestors: &[Ancestor],
        state: &ElementState,
    ) -> bool {
        self.sheet.pseudo_rules.iter().any(|&index| {
            self.sheet.rules[index]
                .selector
                .matches_ignoring_pseudo(element, ancestors, state)
        })
    }

    /// [`get_rc`](Self::get_rc) with the element's `style` attribute: normal
    /// rules, then its normal declarations, then `!important` rules, then its
    /// `!important` declarations (CSS's order). Not cached: the attribute
    /// belongs to one element.
    #[cfg_attr(feature = "hotpath", hotpath::measure(impl_type = "HtmlStyles"))]
    pub(crate) fn get_with_rc(
        &self,
        element: &HtmlElement,
        pseudo: Pseudo,
        inline: Option<&InlineStyle>,
        ancestors: &[Ancestor],
        state: &ElementState,
    ) -> Rc<ElementStyle> {
        let Some(InlineStyle(block)) = inline else {
            return self.get_rc(element, pseudo, ancestors, state);
        };
        let mut style = ElementStyle::default();
        let mut candidates = self.candidates.borrow_mut();
        self.sheet.collect_candidates(element, &mut candidates);
        let split = candidates.partition_point(|&index| index < self.sheet.important_start);
        for &index in &candidates[..split] {
            let rule = &self.sheet.rules[index];
            if rule.selector.matches(element, pseudo, ancestors, state) {
                for declaration in rule.declarations.iter() {
                    self.apply_resolved(&mut style, declaration);
                }
            }
        }
        for declaration in &block.normal {
            self.apply_resolved(&mut style, declaration);
        }
        for &index in &candidates[split..] {
            let rule = &self.sheet.rules[index];
            if rule.selector.matches(element, pseudo, ancestors, state) {
                for declaration in rule.declarations.iter() {
                    self.apply_resolved(&mut style, declaration);
                }
            }
        }
        for declaration in &block.important {
            self.apply_resolved(&mut style, declaration);
        }
        Rc::new(style)
    }
}

/// The declaration's Bevy counterpart: `auto` clips (the promotion system
/// promotes to scrolling when the laid-out content overflows).
fn bevy_overflow(axis: OverflowAxisDecl) -> OverflowAxis {
    match axis {
        OverflowAxisDecl::Visible => OverflowAxis::Visible,
        OverflowAxisDecl::Hidden | OverflowAxisDecl::Auto => OverflowAxis::Hidden,
        OverflowAxisDecl::Clip => OverflowAxis::Clip,
        OverflowAxisDecl::Scroll => OverflowAxis::Scroll,
    }
}

impl ElementStyle {
    /// Sets `prop` to a plain value (dropping any calc for it), or — when
    /// the declaration was a `calc()` — collapses it or records the
    /// expression (the property's field clears until the layout pass). An
    /// unsupported value leaves the earlier declaration standing.
    fn set_length(&mut self, prop: CalcProp, length: &Length) {
        match length {
            Length::Unsupported => {}
            Length::Val(value) => {
                self.calc.retain(|(p, _)| *p != prop);
                self.layout.set_field(prop, Some(*value));
            }
            Length::Calc(expr) => {
                self.calc.retain(|(p, _)| *p != prop);
                match expr.collapse() {
                    Some(value) => self.layout.set_field(prop, Some(value)),
                    None => {
                        // Mixed units: the layout pass resolves per frame; the
                        // field stays cleared until (and unless) it does.
                        self.layout.set_field(prop, None);
                        self.calc.push((prop, expr.clone()));
                    }
                }
            }
        }
    }
}

impl LayoutDecl {
    /// Sets or clears the property's field. A `calc()`-valued declaration
    /// clears it: the concrete value arrives from the layout pass, and a
    /// stale earlier declaration must not show through.
    fn set_field(&mut self, prop: CalcProp, value: Option<Val>) {
        match prop {
            CalcProp::Width => self.width = value,
            CalcProp::Height => self.height = value,
            CalcProp::MinWidth => self.min_width = value,
            CalcProp::MinHeight => self.min_height = value,
            CalcProp::MaxWidth => self.max_width = value,
            CalcProp::MaxHeight => self.max_height = value,
            CalcProp::FlexBasis => self.flex_basis = value,
            CalcProp::MarginTop => self.margin[0] = value,
            CalcProp::MarginRight => self.margin[1] = value,
            CalcProp::MarginBottom => self.margin[2] = value,
            CalcProp::MarginLeft => self.margin[3] = value,
            CalcProp::Left => self.inset[3] = value,
            CalcProp::Top => self.inset[0] = value,
            CalcProp::Right => self.inset[1] = value,
            CalcProp::Bottom => self.inset[2] = value,
        }
    }
}

/// The `Val`-carrying `Node` field for a calc-able property (the layout
/// pass writes it; the root's restore reads it back).
pub(crate) fn node_field_mut(node: &mut Node, prop: CalcProp) -> &mut Val {
    match prop {
        CalcProp::Width => &mut node.width,
        CalcProp::Height => &mut node.height,
        CalcProp::MinWidth => &mut node.min_width,
        CalcProp::MinHeight => &mut node.min_height,
        CalcProp::MaxWidth => &mut node.max_width,
        CalcProp::MaxHeight => &mut node.max_height,
        CalcProp::FlexBasis => &mut node.flex_basis,
        CalcProp::MarginTop => &mut node.margin.top,
        CalcProp::MarginRight => &mut node.margin.right,
        CalcProp::MarginBottom => &mut node.margin.bottom,
        CalcProp::MarginLeft => &mut node.margin.left,
        CalcProp::Left => &mut node.left,
        CalcProp::Top => &mut node.top,
        CalcProp::Right => &mut node.right,
        CalcProp::Bottom => &mut node.bottom,
    }
}

/// Read-only counterpart of [`node_field_mut`].
pub(crate) fn node_field(node: &Node, prop: CalcProp) -> Val {
    match prop {
        CalcProp::Width => node.width,
        CalcProp::Height => node.height,
        CalcProp::MinWidth => node.min_width,
        CalcProp::MinHeight => node.min_height,
        CalcProp::MaxWidth => node.max_width,
        CalcProp::MaxHeight => node.max_height,
        CalcProp::FlexBasis => node.flex_basis,
        CalcProp::MarginTop => node.margin.top,
        CalcProp::MarginRight => node.margin.right,
        CalcProp::MarginBottom => node.margin.bottom,
        CalcProp::MarginLeft => node.margin.left,
        CalcProp::Left => node.left,
        CalcProp::Top => node.top,
        CalcProp::Right => node.right,
        CalcProp::Bottom => node.bottom,
    }
}

impl HtmlStyles<'_> {
    /// Applies `declaration`, resolving its `var()` references first: from
    /// the UI's context (`context`, a `TemplateContext` lookup), then the
    /// sheet's own `--` properties (`variables`). An unresolvable reference
    /// without a fallback drops the declaration (CSS: invalid at
    /// computed-value time, the declaration is unset; we skip it entirely —
    /// an earlier rule's value may show through). Resolved once per
    /// cascade ([`Self::resolved`]).
    fn apply_resolved(&self, style: &mut ElementStyle, declaration: &Declaration) {
        let (name, value) = match declaration {
            Declaration::Value(decl) => return apply(style, decl),
            // `initial`/`inherit`/`unset`/`revert`: the field returns to its
            // initial value (the cascade has no parent computed style, so
            // `inherit`/`unset` on inherited properties resolve to it too —
            // documented deviation).
            Declaration::Keyword(name) => return apply_keyword(style, name),
            // A custom declaration is never substituted on its own: the
            // consumers resolve against the raw sheet values (a 2000-link
            // consumed chain cost 3.45 s per element, review_0003 G29).
            Declaration::Custom { .. } => return,
            Declaration::Var { name, value, .. } => (name, value),
        };
        let lookup = VarKeyLookup(name, &value.0);
        if let Some(decl) = self.resolved.borrow().get(&lookup) {
            if let Some(decl) = decl {
                apply(style, decl);
            }
            return;
        }
        let decl = resolve(name, value, &self.sheet.variables, self.context);
        if let Some(decl) = &decl {
            apply(style, decl);
        }
        self.resolved
            .borrow_mut()
            .insert((name.clone(), value.0.clone()), decl);
    }
}

/// A `var()` declaration's value with its references substituted, parsed
/// for its property; `None` drops the declaration.
fn resolve(
    name: &str,
    value: &Raw,
    variables: &HashMap<String, Raw>,
    context: Option<&dyn Fn(&str) -> Option<String>>,
) -> Option<Decl> {
    let mut substitution = Substitution {
        variables,
        context: &context.unwrap_or(&|_| None),
        resolved: HashMap::new(),
        resolving: Vec::new(),
        budget: VAR_BUDGET,
        cyclic: HashSet::new(),
        depth: 0,
        depth_failure: false,
    };
    let Some(text) = substitution.substitute(&value.0) else {
        debug!("html css: `var()` substitution failed");
        return None;
    };
    if nesting_over_limit(&text) {
        debug!("html css: substituted value nests too deeply: {text:?}");
        return None;
    }
    let decl = crate::css::property::parse(name, &text);
    if decl.is_none() {
        debug!("html css: `var()` substitution produced an invalid value: {text:?}");
    }
    decl
}

/// The total work one declaration's substitution may do, in bytes: what
/// it reads and what it writes. A `var()` graph can be exponential (a
/// doubling reference chain), and a fallback is read twice (cut out of
/// its `var()`, then substituted), at every level of nesting; the budget
/// bounds both. Beyond it the declaration is dropped, like an
/// unresolvable one.
const VAR_BUDGET: usize = 64 * 1024;

/// How deep one `var()` resolution may chain (`--v1` referencing
/// `--v0`, transitively). The memoized substitution bounds repeat work
/// and output size, but a plain linear chain recurses once per link —
/// deeper than this, the name is unresolvable (the declaration is
/// dropped), like a cycle. Well past any authored CSS; pathological
/// sheets must not abort the render thread.
const MAX_VAR_DEPTH: usize = 64;
/// The nesting pre-scan's bound (see `nesting_over_limit`): far beyond
/// any authored CSS (a nested rule inside `@media` inside `@supports`
/// with a `calc(min(…))` value is ~6), but a few thousand blocks are
/// rejected before the parsers, which recurse once per block, see them.
pub(crate) const MAX_CSS_NESTING: usize = 32;
/// The pre-scan's bound on `(…)` blocks alone (functions included):
/// authored values nest ~4 (`calc(var(--a) * clamp(1px, calc(…), 3px))`).
/// lightningcss, the parser before ADR 0048, re-parsed some functions'
/// arguments on failure, so its parse time doubled per level (bug_0179);
/// the bound stays as a cap on every parser's recursion.
pub(crate) const MAX_CSS_PAREN_NESTING: usize = 8;

/// Whether `text` nests blocks — `(…)` (functions included), `[…]` and
/// `{…}` (nested style rules) — deeper than `MAX_CSS_NESTING`, or `(…)`
/// blocks alone deeper than `MAX_CSS_PAREN_NESTING`. The CSS parsers
/// (`crate::css`) recurse once per nested block, so sheet sources,
/// `style=` attributes and substituted `var()` values are scanned before
/// them (review_0003 G08, review_0004 H02; under lightningcss, a few KB
/// of `((((` aborted the app and nested functions took hours, bug_0179).
///
/// The blocks are cssparser's own: the scan walks the tokens of the
/// tokenizer the parsers read (the same cssparser), so
/// strings, comments, escapes, names and `url(…)` tokens hide or count
/// exactly what they do for the parser. A hand-written scan of the same
/// tokens disagreed with it twice (bug_0183, bug_0184). Recursion is
/// bounded by the limits: the walk enters a block only while both counts
/// are within them, and cssparser skips an unentered block iteratively.
/// A rejected text is dropped — the sheet fails, the attribute or
/// declaration is dropped — the same outcome as unparseable CSS.
pub(crate) fn nesting_over_limit(text: &str) -> bool {
    if nesting_fast_safe(text) {
        return false;
    }
    nesting_over_limit_cssparser(text)
}

/// Fast single-pass byte pre-scan that returns `true` only when `text` is
/// mathematically guaranteed to stay within `MAX_CSS_PAREN_NESTING` and
/// `MAX_CSS_NESTING` under `cssparser`. Any escape, unclosed string/comment,
/// ambiguous `url(...)`, mismatched closer, or depth above either limit bails
/// out (`false`) to the exact `cssparser` walk (`nesting_over_limit_cssparser`).
fn nesting_fast_safe(text: &str) -> bool {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut stack = [0u8; MAX_CSS_NESTING];
    let mut blocks = 0usize;
    let mut parens = 0usize;
    let mut i = 0usize;
    while i < len {
        match bytes[i] {
            b'\\' => return false,
            quote @ (b'"' | b'\'') => {
                i += 1;
                loop {
                    if i >= len {
                        return false;
                    }
                    match bytes[i] {
                        b if b == quote => {
                            i += 1;
                            break;
                        }
                        b'\\' | b'\n' | b'\r' | 0x0c => return false,
                        _ => i += 1,
                    }
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                let mut closed = false;
                while i + 1 < len {
                    if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        i += 2;
                        closed = true;
                        break;
                    }
                    i += 1;
                }
                if !closed {
                    return false;
                }
            }
            b'(' => {
                // Unquoted `url(...)` does not treat `/*` or quotes like
                // normal tokens: check it explicitly and bail on anything
                // ambiguous.
                if i >= 3 && bytes[i - 3..i].eq_ignore_ascii_case(b"url") {
                    let mut j = i + 1;
                    while j < len && matches!(bytes[j], b' ' | b'\t' | b'\n' | b'\r' | 0x0c) {
                        j += 1;
                    }
                    if j >= len {
                        return false;
                    }
                    if bytes[j] != b'"' && bytes[j] != b'\'' {
                        if parens + 1 > MAX_CSS_PAREN_NESTING || blocks + 1 > MAX_CSS_NESTING {
                            return false;
                        }
                        loop {
                            if j >= len {
                                return false;
                            }
                            match bytes[j] {
                                b')' => {
                                    i = j + 1;
                                    break;
                                }
                                b'"' | b'\'' | b'\\' | b'(' | b'[' | b'{' | b']' | b'}' => {
                                    return false;
                                }
                                b'/' if bytes.get(j + 1) == Some(&b'*') => return false,
                                _ => j += 1,
                            }
                        }
                        continue;
                    }
                }
                if parens >= MAX_CSS_PAREN_NESTING || blocks >= MAX_CSS_NESTING {
                    return false;
                }
                stack[blocks] = b')';
                blocks += 1;
                parens += 1;
                i += 1;
            }
            b'[' => {
                if blocks >= MAX_CSS_NESTING {
                    return false;
                }
                stack[blocks] = b']';
                blocks += 1;
                i += 1;
            }
            b'{' => {
                if blocks >= MAX_CSS_NESTING {
                    return false;
                }
                stack[blocks] = b'}';
                blocks += 1;
                i += 1;
            }
            close @ (b')' | b']' | b'}') => {
                if blocks == 0 || stack[blocks - 1] != close {
                    return false;
                }
                blocks -= 1;
                if close == b')' {
                    parens -= 1;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    true
}

fn nesting_over_limit_cssparser(text: &str) -> bool {
    use cssparser::{ParseError, Parser, ParserInput, Token};
    /// The rest of this block level: `true` once a count passes its
    /// limit. `parens`/`blocks`: the blocks open around this level.
    fn over(input: &mut Parser, parens: usize, blocks: usize) -> bool {
        loop {
            let paren = match input.next_including_whitespace_and_comments() {
                Err(_) => return false,
                Ok(Token::Function(_) | Token::ParenthesisBlock) => true,
                Ok(Token::SquareBracketBlock | Token::CurlyBracketBlock) => false,
                Ok(_) => continue,
            };
            let (parens, blocks) = (parens + usize::from(paren), blocks + 1);
            if parens > MAX_CSS_PAREN_NESTING || blocks > MAX_CSS_NESTING {
                return true;
            }
            let mut inner_over = false;
            let _ = input.parse_nested_block(|inner| {
                inner_over = over(inner, parens, blocks);
                Ok::<_, ParseError<()>>(())
            });
            if inner_over {
                return true;
            }
        }
    }
    let mut input = ParserInput::new(text);
    over(&mut Parser::new(&mut input), 0, 0)
}

/// The total recursion bound of one declaration's `var()` substitution
/// (`substitute` → function arguments / fallbacks → `var`): every level
/// of nesting is a stack frame, and content can nest ~500 levels per
/// declaration × `MAX_VAR_DEPTH` var links — a few KB of CSS aborted
/// the process (review_0003 G08). 256 frames is far beyond any authored
/// value; past it the declaration is dropped.
const MAX_SUBSTITUTE_DEPTH: usize = 256;

/// One declaration's `var()` substitution: each custom property is
/// resolved at most once (memoized), a name in the current chain is
/// unresolvable (a cycle is invalid at computed-value time), and the
/// output is budget-capped. Linear in the sheet, where the naive
/// depth-bounded recursion was exponential.
struct Substitution<'a> {
    variables: &'a HashMap<String, Raw>,
    context: &'a dyn Fn(&str) -> Option<String>,
    /// Resolved values by name; `None` = unresolvable (memoized). Keys
    /// are owned: the names borrow the tokens being substituted.
    resolved: HashMap<String, Option<String>>,
    /// Names on the current resolution chain, outermost first:
    /// re-entering one closes a cycle.
    resolving: Vec<String>,
    budget: usize,
    /// Every name on a dependency cycle: invalid at computed-value time
    /// *whatever its fallbacks* (CSS Variables 1 §2.3) — the whole cycle,
    /// not only the reference that closes it (`--a: var(--b, 1px);
    /// --b: var(--a, 2px)` made `--a` resolve to `1px`, review_0002
    /// F25). A reference to a member from outside the cycle still takes
    /// its own fallback.
    cyclic: HashSet<String>,
    /// Recursion depth of `substitute`, against `MAX_SUBSTITUTE_DEPTH`.
    depth: usize,
    /// A failure was caused by the depth cap (not by the value): such a
    /// failure is not memoized, so a reference reached from a shallower
    /// depth can still resolve (results don't depend on reference order).
    depth_failure: bool,
}

impl<'a> Substitution<'a> {
    /// The value for one `var()` reference: the context first, then the
    /// sheet's custom properties (resolved once, cycles fail), then —
    /// handled by the caller — the reference's fallback.
    fn var(&mut self, name: &str) -> Option<String> {
        if let Some(value) = self.resolved.get(name) {
            return value.clone();
        }
        if let Some(at) = self.resolving.iter().position(|open| open == name) {
            // A cycle: every name from the re-entered one to the current
            // one is on it.
            self.cyclic.extend(self.resolving[at..].iter().cloned());
            return None;
        }
        if self.resolving.len() >= MAX_VAR_DEPTH {
            // Deeper than any authored chain: unresolvable. Not memoized
            // (a depth-caused failure): a sibling reference reached from
            // a shallower depth must still resolve, so the result does
            // not depend on reference order.
            self.depth_failure = true;
            return None;
        }
        let value = if let Some(value) = (self.context)(name) {
            Some(value)
        } else {
            self.resolving.push(name.to_owned());
            let value = self
                .variables
                .get(name)
                .and_then(|raw| self.substitute(&raw.0));
            self.resolving.pop();
            // A cycle member is invalid even when a fallback rescued its
            // own text.
            value.filter(|_| !self.cyclic.contains(name))
        };
        // Memoize even the failures: a name that doesn't resolve stays
        // unresolvable for this declaration — except a failure caused by
        // the depth caps (a retry from a shallower depth can resolve).
        if value.is_some() || !self.depth_failure {
            self.resolved.insert(name.to_owned(), value.clone());
        }
        value
    }

    /// `text` with every `var()` replaced, else `None` (unresolvable,
    /// over budget, or past the recursion bound). All recursion (nested
    /// blocks, fallbacks, chained `var()`) funnels through here, so one
    /// counter bounds the stack.
    fn substitute(&mut self, text: &str) -> Option<String> {
        let mut input = cssparser::ParserInput::new(text);
        let mut parser = cssparser::Parser::new(&mut input);
        self.substitute_tokens(&mut parser)
    }

    fn substitute_tokens(&mut self, input: &mut cssparser::Parser<'_, '_>) -> Option<String> {
        if self.depth >= MAX_SUBSTITUTE_DEPTH {
            self.depth_failure = true;
            return None;
        }
        self.depth += 1;
        let result = self.substitute_inner(input);
        self.depth -= 1;
        result
    }

    fn substitute_inner(&mut self, input: &mut cssparser::Parser<'_, '_>) -> Option<String> {
        use cssparser::{ParseError, Token};
        let mut out = String::new();
        loop {
            let start = input.position();
            let Ok(token) = input.next_including_whitespace_and_comments().cloned() else {
                break;
            };
            // What was read: the token's own text (a block's opening; its
            // content is charged as the nested call reads it, a `var()`'s
            // arguments below).
            self.budget = self.budget.checked_sub(input.slice_from(start).len())?;
            let piece = match token {
                Token::Function(function) if function.eq_ignore_ascii_case("var") => {
                    let (name, fallback) = input
                        .parse_nested_block(|args| {
                            let name = args.expect_ident()?.as_ref().to_owned();
                            let fallback = if args.try_parse(|a| a.expect_comma()).is_ok() {
                                let from = args.position();
                                while args.next_including_whitespace_and_comments().is_ok() {}
                                Some(args.slice_from(from).trim().to_owned())
                            } else {
                                args.expect_exhausted()?;
                                None
                            };
                            Ok::<_, ParseError<()>>((name, fallback))
                        })
                        .ok()?;
                    // Its arguments, read to cut the fallback out (which is
                    // read again if substituted).
                    self.budget = self.budget.checked_sub(input.slice_from(start).len())?;
                    if !name.starts_with("--") {
                        return None;
                    }
                    let value = match self.var(&name) {
                        Some(value) => value,
                        // Inside a cycle member, nothing rescues the value
                        // (it is discarded): skip the fallback.
                        None if self
                            .resolving
                            .last()
                            .is_some_and(|current| self.cyclic.contains(current)) =>
                        {
                            return None;
                        }
                        None => self.substitute(&fallback?)?,
                    };
                    // A substituted value is its own tokens: the comments
                    // keep it from merging with its neighbours (`1` and
                    // `px` stay two tokens), and every parser skips them.
                    format!("/**/{value}/**/")
                }
                Token::Function(_)
                | Token::ParenthesisBlock
                | Token::SquareBracketBlock
                | Token::CurlyBracketBlock => {
                    let open = input.slice_from(start).to_owned();
                    let close = match token {
                        Token::SquareBracketBlock => ']',
                        Token::CurlyBracketBlock => '}',
                        _ => ')',
                    };
                    let inner = input
                        .parse_nested_block(|inner| {
                            Ok::<_, ParseError<()>>(self.substitute_tokens(inner))
                        })
                        .ok()??;
                    format!("{open}{inner}{close}")
                }
                Token::Comment(_) => continue,
                Token::WhiteSpace(_) => " ".to_owned(),
                _ => input.slice_from(start).to_owned(),
            };
            self.budget = self.budget.checked_sub(piece.len())?;
            out.push_str(&piece);
        }
        Some(out.trim().to_owned())
    }
}

/// The calc-able properties a property name owns: a CSS-wide keyword
/// drops the entries (the field and its calc reset together).
fn calc_props(name: &str) -> &'static [CalcProp] {
    use CalcProp::*;
    match name {
        "width" => &[Width],
        "height" => &[Height],
        "min-width" => &[MinWidth],
        "min-height" => &[MinHeight],
        "max-width" => &[MaxWidth],
        "max-height" => &[MaxHeight],
        "flex-basis" | "flex" => &[FlexBasis],
        // The shorthands own their own sides only: mapping both shorthands
        // to all eight made `margin: initial` drop `left: calc(…)`'s
        // entry and `inset: initial` drop the margins' (review_0003 G31).
        "margin" => &[MarginTop, MarginRight, MarginBottom, MarginLeft],
        "inset" => &[Left, Top, Right, Bottom],
        "margin-top" => &[MarginTop],
        "margin-right" => &[MarginRight],
        "margin-bottom" => &[MarginBottom],
        "margin-left" => &[MarginLeft],
        "top" => &[Top],
        "right" => &[Right],
        "bottom" => &[Bottom],
        "left" => &[Left],
        _ => &[],
    }
}

/// `initial`/`inherit`/`unset`/`revert` for one property: its field(s)
/// return to the initial value (the `ElementStyle` default — the build's
/// defaults). `inherit` and `unset`-on-inherited also resolve here: the
/// cascade keeps no parent computed style to inherit from (a documented
/// deviation; the earlier rule's value no longer shows through either
/// way). Unknown properties are ignored.
fn apply_keyword(style: &mut ElementStyle, name: &str) {
    match name {
        "color" => style.color = None,
        "caret-color" => style.caret_color = None,
        "background" => {
            style.background = None;
            style.background_image = None;
        }
        "background-color" => style.background = None,
        "background-image" => style.background_image = None,
        "background-repeat" => {
            if let Some(image) = &mut style.background_image {
                image.tiled = (true, true);
            }
        }
        "background-clip" => {
            if let Some(image) = &mut style.background_image {
                image.clip = VisualBox::BorderBox;
            }
        }
        "opacity" => style.opacity = None,
        "z-index" => style.z_index = None,
        "font-family" => style.font_family = None,
        "font-size" => style.font_size = None,
        "font-weight" => style.bold = None,
        "font-style" => style.italic = None,
        "text-decoration" | "text-decoration-line" => style.text_decoration = None,
        "text-decoration-color" => {
            if let Some(decoration) = &mut style.text_decoration {
                decoration.color = None;
            }
        }
        "outline" => style.outline = OutlineDecl::default(),
        "outline-width" => style.outline.width = None,
        "outline-color" => style.outline.color = None,
        "outline-style" => style.outline.visible = None,
        "outline-offset" => style.outline.offset = None,
        "pointer-events" => style.pointer_events = None,
        "border-image" | "border-image-source" | "border-image-slice" | "border-image-repeat" => {
            style.border_image = None;
        }
        "border-width" => style.border_width = [None; 4],
        "border-top-width" => style.border_width[0] = None,
        "border-right-width" => style.border_width[1] = None,
        "border-bottom-width" => style.border_width[2] = None,
        "border-left-width" => style.border_width[3] = None,
        "border-color" => style.border_color = [None; 4],
        "border-top-color" => style.border_color[0] = None,
        "border-right-color" => style.border_color[1] = None,
        "border-bottom-color" => style.border_color[2] = None,
        "border-left-color" => style.border_color[3] = None,
        "border-radius" => style.layout.border_radius = [None; 4],
        // A per-corner keyword resets its corner only (the shorthand
        // resets all four).
        "border-top-left-radius" => style.layout.border_radius[0] = None,
        "border-top-right-radius" => style.layout.border_radius[1] = None,
        "border-bottom-right-radius" => style.layout.border_radius[2] = None,
        "border-bottom-left-radius" => style.layout.border_radius[3] = None,
        "padding" => style.padding = [None; 4],
        "padding-top" => style.padding[0] = None,
        "padding-right" => style.padding[1] = None,
        "padding-bottom" => style.padding[2] = None,
        "padding-left" => style.padding[3] = None,
        "row-gap" | "grid-row-gap" => style.row_gap = None,
        "column-gap" | "grid-column-gap" => style.layout.column_gap = None,
        "gap" | "grid-gap" => {
            style.row_gap = None;
            style.layout.column_gap = None;
        }
        "display" => style.layout.display = None,
        "visibility" => style.layout.visibility = None,
        "flex-direction" => style.layout.flex_direction = None,
        "flex-wrap" => style.layout.flex_wrap = None,
        "flex-flow" => {
            style.layout.flex_direction = None;
            style.layout.flex_wrap = None;
        }
        "flex-grow" => style.layout.flex_grow = None,
        "flex-shrink" => style.layout.flex_shrink = None,
        "flex" => {
            style.layout.flex_grow = None;
            style.layout.flex_shrink = None;
        }
        "overflow" => style.layout.overflow = [None, None],
        "overflow-x" => style.layout.overflow[0] = None,
        "overflow-y" => style.layout.overflow[1] = None,
        "justify-content" => style.layout.justify_content = None,
        "align-items" => style.layout.align_items = None,
        "align-content" => style.layout.align_content = None,
        "align-self" => style.layout.align_self = None,
        "justify-items" => style.layout.justify_items = None,
        "justify-self" => style.layout.justify_self = None,
        "box-sizing" => style.layout.box_sizing = None,
        "grid-template-rows" => style.layout.grid_template_rows = None,
        "grid-template-columns" => style.layout.grid_template_columns = None,
        "grid-template" => {
            style.layout.grid_template_rows = None;
            style.layout.grid_template_columns = None;
            style.layout.grid_names = None;
        }
        "grid-auto-rows" => style.layout.grid_auto_rows = None,
        "grid-auto-columns" => style.layout.grid_auto_columns = None,
        "grid-auto-flow" => style.layout.grid_auto_flow = None,
        "grid" => {
            style.layout.grid_template_rows = None;
            style.layout.grid_template_columns = None;
            style.layout.grid_auto_rows = None;
            style.layout.grid_auto_columns = None;
            style.layout.grid_auto_flow = None;
            style.layout.grid_names = None;
        }
        "grid-template-areas" => {
            // The names table also carries the track names; dropping the
            // areas takes the whole table.
            style.layout.grid_names = None;
        }
        "grid-row" => style.layout.grid_row = [None, None],
        "grid-row-start" => style.layout.grid_row[0] = None,
        "grid-row-end" => style.layout.grid_row[1] = None,
        "grid-column" => style.layout.grid_column = [None, None],
        "grid-column-start" => style.layout.grid_column[0] = None,
        "grid-column-end" => style.layout.grid_column[1] = None,
        "grid-area" => {
            style.layout.grid_row = [None, None];
            style.layout.grid_column = [None, None];
        }
        "position" => style.layout.position = None,
        "transition" => style.transitions.clear(),
        "text-align" => style.text_align = None,
        "line-height" => style.line_height = None,
        "letter-spacing" => style.letter_spacing = None,
        "list-style-type" | "list-style" => style.list_style = None,
        "text-transform" => style.text_transform = None,
        "white-space" => style.white_space = None,
        _ => {}
    }
    // Every calc-able property resets its layout field and its `calc()`
    // entries together (`width: initial` after `width: calc(50% + 10px)`
    // used to keep resolving the calc).
    for &prop in calc_props(name) {
        style.layout.set_field(prop, None);
        style.calc.retain(|(p, _)| *p != prop);
    }
}

fn apply(style: &mut ElementStyle, declaration: &Decl) {
    fn set_if_some<T: Copy>(target: &mut Option<T>, value: &Option<T>) {
        if let Some(value) = value {
            *target = Some(*value);
        }
    }
    match declaration {
        Decl::Opacity(alpha) => style.opacity = Some(alpha.clamp(0.0, 1.0)),
        Decl::Color(color) => set_if_some(&mut style.color, color),
        Decl::BackgroundColor(color) => set_if_some(&mut style.background, color),
        Decl::BackgroundImage(url) => {
            style.background_image = url.clone().map(background_image);
        }
        Decl::Background { color, image } => {
            // The shorthand resets `background-repeat` and `background-clip`
            // to their initials (CSS reset semantics); its first layer's
            // color and image apply when supported.
            set_if_some(&mut style.background, color);
            style.background_image = image.clone().map(background_image);
        }
        Decl::BackgroundRepeat(tiled) => {
            if let Some(image) = &mut style.background_image {
                image.tiled = *tiled;
            }
        }
        Decl::BackgroundClip(clip) => {
            if let (Some(image), Some(clip)) = (&mut style.background_image, clip) {
                image.clip = *clip;
            }
        }
        Decl::TextDecoration(decoration) => style.text_decoration = Some(decoration.clone()),
        Decl::TextAlign(spec) => set_if_some(&mut style.text_align, spec),
        Decl::LineHeight(spec) => set_if_some(&mut style.line_height, spec),
        Decl::LetterSpacing(spec) => set_if_some(&mut style.letter_spacing, spec),
        Decl::TextTransform(spec) => set_if_some(&mut style.text_transform, spec),
        Decl::WhiteSpace(spec) => set_if_some(&mut style.white_space, spec),
        Decl::ListStyle(spec) => set_if_some(&mut style.list_style, spec),
        Decl::TextDecorationLine {
            underline,
            line_through,
        } => {
            let declared = style.text_decoration.get_or_insert_default();
            declared.underline = *underline;
            declared.line_through = *line_through;
        }
        Decl::TextDecorationColor(color) => {
            style.text_decoration.get_or_insert_default().color = *color;
        }
        Decl::CaretColor(color) => style.caret_color = Some(*color),
        Decl::FontFamily(list) => {
            if !list.is_empty() {
                style.font_family = Some(list.clone());
            }
        }
        Decl::FontSize(size) => set_if_some(&mut style.font_size, size),
        Decl::Bold(bold) => style.bold = Some(*bold),
        Decl::Italic(italic) => style.italic = Some(*italic),
        Decl::BorderImage(border_image) => style.border_image = Some(border_image.clone()),
        Decl::BorderImageSource(url) => {
            style.border_image.get_or_insert_default().source = Some(url.clone());
        }
        Decl::BorderImageSlice(slice) => {
            style.border_image.get_or_insert_default().slice = Some(*slice);
        }
        Decl::BorderImageRepeat(tile) => {
            style.border_image.get_or_insert_default().tile = Some(*tile);
        }
        Decl::BorderImageIgnored => {
            debug!("html css: border-image-width/-outset unsupported (corners draw at image size)");
        }
        Decl::BorderWidth(sides) => {
            // An unsupported value on one side drops the declaration.
            if sides.iter().all(Option::is_some) {
                style.border_width = *sides;
            }
        }
        Decl::BorderSideWidth(side, width) => set_if_some(&mut style.border_width[*side], width),
        Decl::Padding(sides) => {
            if sides.iter().all(Option::is_some) {
                style.padding = *sides;
            }
        }
        Decl::PaddingSide(side, value) => set_if_some(&mut style.padding[*side], value),
        // An unsupported value (`%` gap) drops the declaration: the
        // earlier value stands.
        Decl::RowGap(gap) => set_if_some(&mut style.row_gap, gap),
        Decl::ColumnGap(gap) => set_if_some(&mut style.layout.column_gap, gap),
        Decl::Gap(row, column) => {
            set_if_some(&mut style.row_gap, row);
            set_if_some(&mut style.layout.column_gap, column);
        }
        Decl::Display(display) => set_if_some(&mut style.layout.display, display),
        Decl::Visibility(visible) => {
            // `subtree-hide` semantics: `hidden` maps to Bevy's propagating
            // `Visibility::Hidden`; `collapse` (table-specific) is skipped
            // and the earlier value stands.
            match visible {
                Some(_) => style.layout.visibility = *visible,
                None => debug!("html css: unsupported visibility: collapse"),
            }
        }
        Decl::Transition(entries) => style.transitions = entries.clone(),
        Decl::TransitionLonghand => {
            let _: Option<()> =
                unsupported("transition longhands (declare the `transition` shorthand)");
        }
        Decl::FlexDirection(direction) => style.layout.flex_direction = Some(*direction),
        Decl::FlexWrap(wrap) => style.layout.flex_wrap = Some(*wrap),
        Decl::FlexFlow(direction, wrap) => {
            style.layout.flex_direction = Some(*direction);
            style.layout.flex_wrap = Some(*wrap);
        }
        Decl::FlexGrow(grow) => style.layout.flex_grow = Some(*grow),
        Decl::FlexShrink(shrink) => style.layout.flex_shrink = Some(*shrink),
        Decl::Flex {
            grow,
            shrink,
            basis,
        } => {
            style.layout.flex_grow = Some(*grow);
            style.layout.flex_shrink = Some(*shrink);
            style.set_length(CalcProp::FlexBasis, basis);
        }
        Decl::Overflow([x, y]) => style.layout.overflow = [Some(*x), Some(*y)],
        Decl::OverflowX(x) => style.layout.overflow[0] = Some(*x),
        Decl::OverflowY(y) => style.layout.overflow[1] = Some(*y),
        Decl::Length(prop, length) => style.set_length(*prop, length),
        Decl::FourLengths(lengths) => {
            for (prop, length) in lengths {
                style.set_length(*prop, length);
            }
        }
        Decl::JustifyContent(value) => set_if_some(&mut style.layout.justify_content, value),
        Decl::AlignItems(value) => set_if_some(&mut style.layout.align_items, value),
        Decl::AlignContent(value) => set_if_some(&mut style.layout.align_content, value),
        Decl::AlignSelf(value) => set_if_some(&mut style.layout.align_self, value),
        Decl::JustifyItems(value) => set_if_some(&mut style.layout.justify_items, value),
        Decl::JustifySelf(value) => set_if_some(&mut style.layout.justify_self, value),
        Decl::BoxSizing(sizing) => style.layout.box_sizing = Some(*sizing),
        Decl::GridTemplateRows(rows) => {
            let (tracks, names) = track_sizing(rows, Axis::Row);
            // One unsupported track drops the declaration: the earlier
            // track list (and names) stand.
            if let Some(tracks) = tracks {
                style.layout.grid_template_rows = Some(tracks);
                // A nameless later declaration takes the earlier rule's
                // row names back.
                let table = style.layout.grid_names.get_or_insert_default();
                table.rows = names.map(|names| names.rows).unwrap_or_default();
            }
        }
        Decl::GridTemplateColumns(columns) => {
            let (tracks, names) = track_sizing(columns, Axis::Column);
            if let Some(tracks) = tracks {
                style.layout.grid_template_columns = Some(tracks);
                let table = style.layout.grid_names.get_or_insert_default();
                table.columns = names.map(|names| names.columns).unwrap_or_default();
            }
        }
        Decl::GridTemplate(template) => {
            apply_grid_template(style, &template.rows, &template.columns, &template.areas);
        }
        Decl::GridAutoRows(tracks) => {
            if let Some(tracks) = track_size_list(tracks) {
                style.layout.grid_auto_rows = Some(tracks);
            }
        }
        Decl::GridAutoColumns(tracks) => {
            if let Some(tracks) = track_size_list(tracks) {
                style.layout.grid_auto_columns = Some(tracks);
            }
        }
        Decl::GridAutoFlow(flow) => style.layout.grid_auto_flow = Some(grid_auto_flow(*flow)),
        Decl::Grid(grid) => {
            let (Some(auto_rows), Some(auto_columns)) = (
                track_size_list(&grid.auto_rows),
                track_size_list(&grid.auto_columns),
            ) else {
                return;
            };
            if apply_grid_template(style, &grid.rows, &grid.columns, &grid.areas) {
                style.layout.grid_auto_rows = Some(auto_rows);
                style.layout.grid_auto_columns = Some(auto_columns);
                style.layout.grid_auto_flow = Some(grid_auto_flow(grid.auto_flow));
            }
        }
        Decl::GridTemplateAreas(areas) => {
            // A later declaration replaces the areas and the tracks they
            // implied; `none` takes them back.
            let names = style.layout.grid_names.get_or_insert_default();
            if let Some(areas) = parse_areas(areas) {
                names.areas = areas.areas;
                names.implied_rows = areas.implied_rows;
                names.implied_columns = areas.implied_columns;
            } else {
                names.areas.clear();
                names.implied_rows = 0;
                names.implied_columns = 0;
            }
        }
        // An unsupported line drops the declaration: the earlier side
        // keeps its value.
        Decl::GridRowStart(line) => {
            style.layout.grid_row[0] = grid_line(line).or(style.layout.grid_row[0].take())
        }
        Decl::GridRowEnd(line) => {
            style.layout.grid_row[1] = grid_line(line).or(style.layout.grid_row[1].take())
        }
        Decl::GridColumnStart(line) => {
            style.layout.grid_column[0] = grid_line(line).or(style.layout.grid_column[0].take())
        }
        Decl::GridColumnEnd(line) => {
            style.layout.grid_column[1] = grid_line(line).or(style.layout.grid_column[1].take())
        }
        // A shorthand applies only if EVERY side parses (`span x` is
        // unsupported): a per-side `.or(take)` half-applied —
        // `2 / 3` then `span x / 5` gave [2, 5], neither rule's
        // value (review_0003 G33).
        Decl::GridRow(row) => {
            if let [Some(start), Some(end)] = [grid_line(&row[0]), grid_line(&row[1])] {
                style.layout.grid_row = [Some(start), Some(end)];
            }
        }
        Decl::GridColumn(column) => {
            if let [Some(start), Some(end)] = [grid_line(&column[0]), grid_line(&column[1])] {
                style.layout.grid_column = [Some(start), Some(end)];
            }
        }
        Decl::GridArea(area) => {
            if let [Some(r0), Some(r1), Some(c0), Some(c1)] = area.each_ref().map(grid_line) {
                style.layout.grid_row = [Some(r0), Some(r1)];
                style.layout.grid_column = [Some(c0), Some(c1)];
            }
        }
        Decl::Position(position) => style.layout.position = *position,
        Decl::ZIndex(z) => style.z_index = Some(*z),
        Decl::BorderColor(colors) => style.border_color = *colors,
        Decl::BorderSideColor(side, color) => style.border_color[*side] = *color,
        Decl::BorderRadius(corners) => {
            // An unsupported corner drops the whole declaration (the
            // earlier corners keep their values); a per-side `.or(take)`
            // half-applied — `8px` then `calc(10% + 2px) 4px` gave
            // [8, 4, 8, 4], neither rule's value (review_0003 G33).
            if corners.iter().all(Option::is_some) {
                style.layout.border_radius = *corners;
            }
        }
        // An unsupported value drops the declaration: the earlier
        // corner keeps its value.
        Decl::CornerRadius(corner, radius) => {
            set_if_some(&mut style.layout.border_radius[*corner], radius);
        }
        Decl::Outline {
            visible,
            width,
            color,
        } => {
            style.outline = OutlineDecl {
                visible: Some(*visible),
                width: *width,
                color: Some(*color),
                offset: style.outline.offset,
            };
        }
        Decl::OutlineStyle(visible) => style.outline.visible = Some(*visible),
        Decl::OutlineWidth(width) => set_if_some(&mut style.outline.width, width),
        Decl::OutlineColor(color) => style.outline.color = Some(*color),
        Decl::OutlineOffset(offset) => set_if_some(&mut style.outline.offset, offset),
        Decl::PointerEvents(pointer_events) => {
            set_if_some(&mut style.pointer_events, pointer_events);
        }
    }
}

/// Applies the `rows`/`columns`/`areas` portion of `grid-template` or `grid`,
/// resetting the whole name table. Returns `false` if any track is unsupported
/// (leaving the earlier declarations intact).
fn apply_grid_template(
    style: &mut ElementStyle,
    rows: &TrackSizing,
    columns: &TrackSizing,
    areas: &GridTemplateAreas,
) -> bool {
    let (rows, row_lines) = track_sizing(rows, Axis::Row);
    let (columns, column_lines) = track_sizing(columns, Axis::Column);
    let (Some(rows), Some(columns)) = (rows, columns) else {
        return false;
    };
    style.layout.grid_template_rows = Some(rows);
    style.layout.grid_template_columns = Some(columns);
    // The shorthand resets the whole name table: an earlier rule's names
    // don't survive a new `grid-template` / `grid`.
    let mut names = GridNames::default();
    if let Some(lines) = row_lines {
        names.rows = lines.rows;
    }
    if let Some(lines) = column_lines {
        names.columns = lines.columns;
    }
    if let Some(areas) = parse_areas(areas) {
        names.areas = areas.areas;
        names.implied_rows = areas.implied_rows;
        names.implied_columns = areas.implied_columns;
    }
    style.layout.grid_names = Some(names);
    true
}

/// ADR 0028: a background image's declaration — `background-repeat`
/// defaults to tiling both axes (CSS's initial) and the clip to the
/// border box. `background-size` is unsupported (bevy's `ImageNode` has
/// no crop: `cover`/`contain`/a length would need it).
fn background_image(url: String) -> BackgroundImageDecl {
    BackgroundImageDecl {
        url,
        tiled: (true, true),
        clip: VisualBox::BorderBox,
    }
}

/// The most tracks one axis may declare: beyond it the declaration drops
/// (line numbers are `i16` — a `repeat(40000, …)` overflowed the
/// arithmetic and a 32 767-row `grid-template-areas` overflowed the area
/// bounds — and no authored grid needs a pathological count anyway).
const MAX_GRID_TRACKS: usize = 1000;

/// `grid-template-rows`/`-columns`: `none` (no explicit tracks) or a track
/// list; the `[name]` line names register on the container's name table
/// (placements resolve against them). One unsupported track drops the
/// whole declaration, as an invalid value would.
fn track_sizing(
    sizing: &TrackSizing,
    axis: Axis,
) -> (Option<Vec<RepeatedGridTrack>>, Option<GridNames>) {
    let list = match sizing {
        TrackSizing::None => return (Some(Vec::new()), None),
        TrackSizing::TrackList(list) => list,
    };
    let total = total_lines(list);
    if total > MAX_GRID_TRACKS {
        return (None, None);
    }
    let has_names = list.line_names.iter().any(|names| !names.is_empty())
        || list.items.iter().any(|item| {
            matches!(item, TrackListItem::TrackRepeat(repeat) if repeat.line_names.iter().any(|names| !names.is_empty()))
        });
    let auto_count = list.items.iter().any(|item| {
        matches!(item, TrackListItem::TrackRepeat(repeat) if matches!(repeat.count, RepeatCount::AutoFill | RepeatCount::AutoFit))
    });
    let mut table = GridNames::default();
    let map = match axis {
        Axis::Row => &mut table.rows,
        Axis::Column => &mut table.columns,
    };
    // Registers a 0-based line index under its names: as the 1-based line
    // and its negative (from the end).
    let register = |line: usize, names: &[String], map: &mut HashMap<String, Vec<i16>>| {
        for name in names {
            let lower = (line + 1) as i16;
            let entries = map.entry(name.clone()).or_default();
            // A merged repeat boundary is one line: the same name on it
            // registers once (a duplicate occurrence made `3 a` resolve
            // to the first occurrence instead of the third). Lines
            // register in increasing order, so a duplicate is the last
            // pair — `contains` scanned every entry per registration,
            // which was quadratic in the name count (a
            // repeat(1000, [a0 … a999]) took seconds per element style,
            // review_0003 G28).
            if entries.len() >= 2 && entries[entries.len() - 2] == lower {
                continue;
            }
            entries.push(lower);
            // CSS: line `i` of `L` lines is also `i - L - 1` (line 1 of 4
            // is -4); `total` counts tracks, so `L` is tracks + 1.
            entries.push(lower - total as i16 - 2);
        }
    };
    if has_names && !auto_count {
        let mut line = 0usize;
        for (index, item) in list.items.iter().enumerate() {
            for name in &list.line_names[index] {
                register(line, std::slice::from_ref(name), map);
            }
            match item {
                TrackListItem::TrackSize(_) => line += 1,
                TrackListItem::TrackRepeat(repeat) => {
                    let tracks = repeat.track_sizes.len();
                    let count = match &repeat.count {
                        RepeatCount::Number(n) => *n as usize,
                        _ => 1,
                    };
                    // The repeat's internal boundaries, once per
                    // repetition. The end boundary of repetition k is the
                    // SAME line as repetition k+1's start (adjacent
                    // repetitions merge): registering it every repetition
                    // puts both names on that line.
                    for repetition in 0..count {
                        for (j, boundary) in repeat.line_names.iter().enumerate() {
                            if j <= tracks {
                                register(line + repetition * tracks + j, boundary, map);
                            }
                        }
                    }
                    line += tracks * count;
                }
            }
        }
        for name in &list.line_names[list.items.len()] {
            register(line, std::slice::from_ref(name), map);
        }
    } else if has_names {
        // An auto-fill/auto-fit repeat's count is layout-dependent: the
        // names around it keep what is knowable — boundaries before the
        // first repeat resolve as positive lines, the list's final
        // boundary (the grid's last line) resolves from the end. Names
        // inside or after (before the last line) stay unresolved.
        let first_repeat = list
            .items
            .iter()
            .position(|item| !matches!(item, TrackListItem::TrackSize(_)));
        let mut line = 0usize;
        for (index, item) in list.items.iter().enumerate() {
            // Boundary `index` precedes item `index`: boundaries up to and
            // including the first repeat's own start are knowable (their
            // line doesn't depend on the repeat count); everything after
            // the repeat starts is not.
            let before_or_at_first_repeat = first_repeat.is_none_or(|first| index <= first);
            for name in &list.line_names[index] {
                if before_or_at_first_repeat {
                    // Positive spelling only: the negative spelling
                    // depends on the (layout-dependent) total line count.
                    let entries = map.entry(name.clone()).or_default();
                    entries.push((line + 1) as i16);
                }
            }
            match item {
                TrackListItem::TrackSize(_) => line += 1,
                TrackListItem::TrackRepeat(repeat) => {
                    line += repeat.track_sizes.len();
                }
            }
        }
        let last = list.items.len();
        for name in &list.line_names[last] {
            let entries = map.entry(name.clone()).or_default();
            entries.push(-1);
        }
    }
    let tracks: Option<Vec<RepeatedGridTrack>> = list
        .items
        .iter()
        .map(|item| match item {
            TrackListItem::TrackSize(size) => grid_track(size).map(RepeatedGridTrack::from),
            TrackListItem::TrackRepeat(repeat) => {
                let count = match repeat.count {
                    RepeatCount::Number(n) => GridTrackRepetition::Count(u16::try_from(n).ok()?),
                    RepeatCount::AutoFill => GridTrackRepetition::AutoFill,
                    RepeatCount::AutoFit => GridTrackRepetition::AutoFit,
                };
                let tracks: Option<Vec<GridTrack>> =
                    repeat.track_sizes.iter().map(grid_track).collect();
                Some(RepeatedGridTrack::repeat_many(count, tracks?))
            }
        })
        .collect();
    let Some(tracks) = tracks else {
        return (None, None);
    };
    (Some(tracks), has_names.then_some(table))
}

/// The total track count of a track list (repeats expanded); `auto-fill`/
/// `auto-fit` repeats count as one track (their count is layout-dependent).
/// Saturating: the caller caps the total at `MAX_GRID_TRACKS`, and a
/// wrapped product on a 32-bit target (wasm32: `repeat(1431655766, 1px
/// 1px 1px)` is 2³² + 2) slipped under that cap (review_0003 G38).
fn total_lines(list: &TrackList) -> usize {
    list.items
        .iter()
        .map(|item| match item {
            TrackListItem::TrackSize(_) => 1,
            TrackListItem::TrackRepeat(repeat) => {
                let count = match &repeat.count {
                    RepeatCount::Number(n) => usize::try_from(*n).unwrap_or(usize::MAX),
                    _ => 1,
                };
                repeat.track_sizes.len().saturating_mul(count)
            }
        })
        .fold(0, usize::saturating_add)
}

/// `grid-auto-rows`/`-columns`.
fn track_size_list(list: &[TrackSize]) -> Option<Vec<GridTrack>> {
    list.iter().map(grid_track).collect()
}

/// One track size: a breadth (`<length>`, `%`, viewport units, `fr`,
/// `auto`, `min-content`, `max-content`), `minmax()` or `fit-content()`.
fn grid_track(size: &TrackSize) -> Option<GridTrack> {
    match size {
        // A bare `fr` track is `minmax(auto, <fr>)`.
        TrackSize::TrackBreadth(TrackBreadth::Flex(fr)) => Some(GridTrack::fr(*fr)),
        TrackSize::TrackBreadth(breadth) => Some(GridTrack::minmax(
            min_breadth(breadth)?,
            max_breadth(breadth)?,
        )),
        TrackSize::MinMax { min, max } => {
            Some(GridTrack::minmax(min_breadth(min)?, max_breadth(max)?))
        }
        TrackSize::FitContent(limit) => match limit.val()? {
            Val::Px(px) => Some(GridTrack::fit_content_px(px)),
            Val::Percent(percent) => Some(GridTrack::fit_content_percent(percent)),
            _ => unsupported("fit-content() limit"),
        },
    }
}

/// A track's minimum: never `fr` (invalid CSS there).
fn min_breadth(breadth: &TrackBreadth) -> Option<MinTrackSizingFunction> {
    Some(match breadth {
        TrackBreadth::Length(length) => match length.val()? {
            Val::Px(v) => MinTrackSizingFunction::Px(v),
            Val::Percent(v) => MinTrackSizingFunction::Percent(v),
            Val::Vw(v) => MinTrackSizingFunction::Vw(v),
            Val::Vh(v) => MinTrackSizingFunction::Vh(v),
            Val::VMin(v) => MinTrackSizingFunction::VMin(v),
            Val::VMax(v) => MinTrackSizingFunction::VMax(v),
            Val::Auto => MinTrackSizingFunction::Auto,
            Val::Em(v) => MinTrackSizingFunction::Em(v),
            Val::Rem(v) => MinTrackSizingFunction::Rem(v),
        },
        TrackBreadth::Auto => MinTrackSizingFunction::Auto,
        TrackBreadth::MinContent => MinTrackSizingFunction::MinContent,
        TrackBreadth::MaxContent => MinTrackSizingFunction::MaxContent,
        TrackBreadth::Flex(_) => return unsupported("fr as a track minimum"),
    })
}

fn max_breadth(breadth: &TrackBreadth) -> Option<MaxTrackSizingFunction> {
    Some(match breadth {
        TrackBreadth::Length(length) => match length.val()? {
            Val::Px(v) => MaxTrackSizingFunction::Px(v),
            Val::Percent(v) => MaxTrackSizingFunction::Percent(v),
            Val::Vw(v) => MaxTrackSizingFunction::Vw(v),
            Val::Vh(v) => MaxTrackSizingFunction::Vh(v),
            Val::VMin(v) => MaxTrackSizingFunction::VMin(v),
            Val::VMax(v) => MaxTrackSizingFunction::VMax(v),
            Val::Auto => MaxTrackSizingFunction::Auto,
            Val::Em(v) => MaxTrackSizingFunction::Em(v),
            Val::Rem(v) => MaxTrackSizingFunction::Rem(v),
        },
        TrackBreadth::Flex(fr) => MaxTrackSizingFunction::Fraction(*fr),
        TrackBreadth::Auto => MaxTrackSizingFunction::Auto,
        TrackBreadth::MinContent => MaxTrackSizingFunction::MinContent,
        TrackBreadth::MaxContent => MaxTrackSizingFunction::MaxContent,
    })
}

fn grid_auto_flow(flow: CssGridAutoFlow) -> GridAutoFlow {
    match (flow.column, flow.dense) {
        (false, false) => GridAutoFlow::Row,
        (true, false) => GridAutoFlow::Column,
        (false, true) => GridAutoFlow::RowDense,
        (true, true) => GridAutoFlow::ColumnDense,
    }
}

/// One placement side: `auto`, a line number, a named line or area (resolved
/// against the parent grid's `GridNames` at collection — see
/// `LayoutDecl::resolve_names`) or a span.
fn grid_line(line: &GridLine) -> Option<GridLineDecl> {
    match line {
        GridLine::Auto => Some(GridLineDecl::Auto),
        // A named grid area (the plain name): resolved against the parent
        // grid.
        GridLine::Area { name } => Some(GridLineDecl::Named {
            name: name.clone(),
            index: None,
        }),
        GridLine::Line { index, name: None } => i16::try_from(*index).ok().map(GridLineDecl::Line),
        // A named line filtered to an occurrence (`2 main-start`).
        GridLine::Line {
            index,
            name: Some(name),
        } => Some(GridLineDecl::Named {
            name: name.clone(),
            index: i16::try_from(*index).ok(),
        }),
        GridLine::Span { index, name: None } => u16::try_from(*index).ok().map(GridLineDecl::Span),
        GridLine::Span { .. } => unsupported::<GridLineDecl>("a span anchored at a named line"),
    }
}

/// `grid-template-areas`: the areas' line bounds and the implied track
/// counts (`None` for `none`).
fn parse_areas(areas: &GridTemplateAreas) -> Option<GridNames> {
    let GridTemplateAreas::Areas {
        rows,
        columns,
        bounds,
    } = areas
    else {
        return None;
    };
    let (rows, columns) = (*rows as usize, *columns as usize);
    if columns == 0 || columns > MAX_GRID_TRACKS || rows > MAX_GRID_TRACKS {
        return None;
    }
    let areas = bounds
        .iter()
        .map(|(name, [r1, r2, c1, c2])| {
            (
                name.clone(),
                [
                    *r1 as i16 + 1,
                    *r2 as i16 + 2,
                    *c1 as i16 + 1,
                    *c2 as i16 + 2,
                ],
            )
        })
        .collect();
    Some(GridNames {
        areas,
        implied_rows: rows as u16,
        implied_columns: columns as u16,
        ..GridNames::default()
    })
}

fn unsupported<T>(what: &str) -> Option<T> {
    debug!("html css: unsupported {what}");
    None
}

#[cfg(test)]
#[path = "../testing/unit/cascade.rs"]
mod tests;
