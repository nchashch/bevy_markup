//! Per-frame layout-dependent passes: `calc()`, `overflow: auto`, and CSS-sized `<img>` boxes.

use bevy::prelude::*;
use bevy::text::InlineBox;

use crate::cascade::{CalcBasis, CalcExpr, CalcProp, node_field, node_field_mut};

use super::text::ImageSize;

/// A node with `calc()`-valued layout properties: [`resolve_calc`]
/// evaluates them per frame against the measured basis (the containing
/// block's content box, the font sizes, the viewport) and writes the
/// concrete pixels.
#[derive(Component, Debug, PartialEq, Clone)]
pub(crate) struct CalcSized {
    /// The element's own font size (`em`'s basis), captured at collection.
    pub(super) em: f32,
    pub(super) exprs: Vec<(CalcProp, CalcExpr)>,
}

/// The node's `overflow: auto` axes (ADR 0027): the build clips them and
/// [`promote_auto_scroll`] promotes them to scrolling when the laid-out
/// content overflows. CSS-owned like the `Node` fields: the spec writes
/// it and a restyle without the declaration takes it back.
#[derive(Component, Clone, Copy, Default, PartialEq, Debug)]
pub(crate) struct AutoScroll(pub [bool; 2]);

/// An `<img>` with a CSS-declared `width`/`height` (px or `%`): its inline
/// box is sized against the containing block's content box (the last
/// frame's layout) by [`size_images`]. The box spawns at 0 and is sized in
/// the same frame, before `UiSystems::Prepare`.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub(crate) struct InlineImageSized {
    /// The declared `width`, if any.
    pub(super) width: Option<ImageSize>,
    /// The declared `height`, if any.
    pub(super) height: Option<ImageSize>,
}

/// The `<img>` images a UI's current build uses: their loads restyle the UI
/// so the inline boxes take their sizes (Bevy's own `AssetChanged`-driven
/// sizer races the asset events here, so bevy_markup sizes the boxes).
#[derive(Component, Deref, Default)]
pub(crate) struct InlineImages(pub Vec<Handle<Image>>);

/// ADR 0027: `overflow: auto` scrolls if needed. The build clips the axis
/// (CSS's `hidden`); this system — running after layout, in
/// `UiSystems::PostLayout` — promotes it to scrolling when the laid-out
/// content overflows the box and demotes it when it doesn't. The write
/// re-layouts the next frame: the same one-frame model the calc resolver
/// uses (the promotion is stable — the content's size doesn't depend on
/// the axis's clip/scroll mode).
///
/// It runs on a `Node` or `AutoScroll` change too: an in-place restyle or
/// update rewrites the element's `Node` from its spec (the axis back to
/// `Hidden`) without changing the layout, so with `ComputedNode` alone a
/// restyled panel — a `:hover` one, say — stopped scrolling for good
/// (review_0005 I09). The axis is written only when it differs (a plain
/// `&mut` would mark the `Node` changed every run).
pub(crate) fn promote_auto_scroll(
    mut nodes: Query<
        (&mut Node, &ComputedNode, &AutoScroll),
        Or<(Changed<ComputedNode>, Changed<Node>, Changed<AutoScroll>)>,
    >,
) {
    for (mut node, computed, auto) in &mut nodes {
        for (axis, (size, content)) in [
            (0usize, (computed.size.x, computed.content_size.x)),
            (1usize, (computed.size.y, computed.content_size.y)),
        ] {
            if !auto.0[axis] {
                continue;
            }
            let want = if content > size {
                OverflowAxis::Scroll
            } else {
                OverflowAxis::Hidden
            };
            let current = if axis == 0 {
                node.overflow.x
            } else {
                node.overflow.y
            };
            if current != want {
                if axis == 0 {
                    node.overflow.x = want;
                } else {
                    node.overflow.y = want;
                }
            }
        }
    }
}

/// Resolves `calc()`-valued layout properties per frame: `em`/`rem`
/// against the font sizes, `%` against the containing block's content box
/// per axis, viewport units against the UI root's size. Writes the
/// concrete pixels into the node's fields (the values keep their
/// placeholders until the first resolution; later builds overwrite the
/// fresh spec's placeholder each frame until the values are unchanged).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn resolve_calc(
    mut sized: Query<(Entity, Option<&ChildOf>, &mut Node, &CalcSized)>,
    boxes: Query<&ComputedNode>,
    parents: Query<&ChildOf>,
    rem: Res<RemSize>,
    cameras: Query<&Camera>,
    default_camera: DefaultUiCamera,
    target_cameras: Query<&UiTargetCamera>,
) {
    // The viewport of a UI tree: the camera its top-level root targets
    // (`UiTargetCamera`), else the default UI camera (`IsDefaultUiCamera`,
    // else the window camera Bevy UI renders with — not the last camera
    // spawned, review_0003 G10). A root's own box is *not* the viewport:
    // an auto-sized root shrinks to its content, and a tooltip or HUD
    // root is smaller than the window (review_0004 H08). Without any
    // camera (a headless edge) the root's own box is the only reference.
    let viewport_of = |top: Entity| {
        target_cameras
            .get(top)
            .map(|target| target.0)
            .ok()
            .or_else(|| default_camera.get())
            .and_then(|camera| cameras.get(camera).ok())
            .and_then(Camera::logical_viewport_size)
            .or_else(|| boxes.get(top).ok().map(|box_| box_.size))
            .unwrap_or_default()
    };
    for (entity, child_of, mut node, calc) in &mut sized {
        let (content, viewport) = match child_of {
            Some(child_of) => {
                let parent = child_of.parent();
                let Ok(parent_box) = boxes.get(parent) else {
                    continue;
                };
                let inset = parent_box.border + parent_box.padding;
                let content = Vec2::new(
                    (parent_box.size.x - inset.min_inset.x - inset.max_inset.x).max(0.0),
                    (parent_box.size.y - inset.min_inset.y - inset.max_inset.y).max(0.0),
                );
                // The tree's top-level root (the parent itself for a
                // root's direct child — requiring a grandparent skipped
                // those every frame, review_0004 H07); nested `HtmlUi`
                // roots are walked past.
                let mut top = parent;
                while let Ok(ancestor) = parents.get(top).map(|p| p.0) {
                    top = ancestor;
                }
                (content, viewport_of(top))
            }
            // A top-level `HtmlUi` root has no parent: its containing
            // block is the viewport.
            None => {
                let size = viewport_of(entity);
                (size, size)
            }
        };
        let basis = CalcBasis {
            em: calc.em,
            rem: rem.0,
            viewport,
            content,
        };
        for (prop, expr) in &calc.exprs {
            let Some(mut value) = expr.resolve(&basis, prop.horizontal()) else {
                continue;
            };
            if prop.non_negative() {
                value = value.max(0.0);
            }
            let value = Val::Px(value);
            // Compare through the immutable deref first: taking `&mut`
            // through a `Mut<Node>` marks it changed even for an equal
            // write, and bevy_ui re-upserts every changed node into
            // taffy — every element using `calc()` dirtied layout every
            // frame (review_0003 G15).
            if node_field(&node, *prop) != value {
                *node_field_mut(&mut node, *prop) = value;
            }
        }
    }
}

/// Sizes an `<img>` with a CSS-declared `width`/`height`
/// ([`InlineImageSized`]) against its containing block's content box (the
/// last frame's layout — the same slot
/// [`place_anchored`](crate::anchor::place_anchored) reads). Percentages
/// resolve against the content box; one dimension scales with the aspect
/// ratio preserved; both stretch. Runs every frame but writes only
/// changes, so a settled layout stops touching the entities (and
/// `width: 100%` of an image-sized container is the CSS cyclic case: it
/// converges when the container's width comes from elsewhere — a fixed
/// root or a sibling — and may thrash otherwise).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn size_images(
    mut images: Query<(
        Entity,
        &ChildOf,
        &mut InlineBox,
        &mut InlineImage,
        &InlineImageSized,
    )>,
    blocks: Query<&ComputedNode>,
    assets: Res<Assets<Image>>,
    #[cfg(feature = "svg")] svgs: Query<&crate::svg::SvgRaster>,
) {
    for (entity, parent, mut box_, mut image, sized) in &mut images {
        // Percentages resolve against the containing block's *used* content
        // box (`size` minus borders and padding — `content_size` is the
        // content-driven size, which is 0 for a block stretched by flex and
        // would fix `width: 100%` at zero).
        let Ok(block) = blocks.get(parent.0) else {
            continue;
        };
        // `size` is the border box; the insets (`min_inset` carries the
        // resolved border and padding per edge) come out of it.
        // `ComputedNode` is in physical pixels; the inline box and the
        // image's size are logical (bug_0214: a `width: 50%` image was 100%
        // wide at scale factor 2).
        let inset = block.border + block.padding;
        let content = Vec2::new(
            (block.size.x - inset.min_inset.x - inset.max_inset.x).max(0.0),
            (block.size.y - inset.min_inset.y - inset.max_inset.y).max(0.0),
        ) * block.inverse_scale_factor();
        // An SVG drawn at its display size (ADR 0038 §3) keeps the aspect
        // of its intrinsic size, not of the raster's rounded pixels.
        #[cfg(feature = "svg")]
        let svg = svgs.get(entity).ok().map(|raster| raster.intrinsic);
        #[cfg(not(feature = "svg"))]
        let svg = {
            let _ = entity;
            None
        };
        let Some(intrinsic) =
            svg.or_else(|| assets.get(&image.image).map(|image| image.size().as_vec2()))
        else {
            continue;
        };
        let resolve = |size: ImageSize, base: f32| match size {
            ImageSize::Px(px) => px,
            ImageSize::Percent(fraction) => fraction * base,
        };
        let target = match (sized.width, sized.height) {
            (Some(w), Some(h)) => Vec2::new(resolve(w, content.x), resolve(h, content.y)),
            (Some(w), None) => {
                let width = resolve(w, content.x);
                Vec2::new(width, width * intrinsic.y / intrinsic.x)
            }
            (None, Some(h)) => {
                let height = resolve(h, content.y);
                Vec2::new(height * intrinsic.x / intrinsic.y, height)
            }
            (None, None) => continue,
        };
        if box_.size != target {
            box_.size = target;
        }
        if image.width != Some(target.x) || image.height != Some(target.y) {
            image.width = Some(target.x);
            image.height = Some(target.y);
        }
    }
}
