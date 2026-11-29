//! Font families for CSS `font-family`.
//!
//! Register each family's faces in the [`FontFamilies`] resource; a CSS
//! `font-family` list resolves to every registered family in order (not
//! just the first hit), and each family's face is picked by
//! `font-weight`/`font-style`. The chain composes into Bevy 0.20's
//! fallback list: fontique picks the first face that covers a glyph, so
//! mixed scripts (Latin + CJK) render from different fonts without
//! bundling. Changing the resource rebuilds every `HtmlUi`.
//!
//! A face is any [`FontSource`]: a loaded font file, or a family resolved
//! from the fonts installed on the system (a name like `"DejaVu Serif"` or a
//! generic like [`FontSource::serif`]; needs Bevy's `system_font_discovery`,
//! which the `system_fonts` feature enables). For system families, bold and
//! italic are requested from the system, which picks the family's real faces.
//!
//! ```no_run
//! # use bevy::prelude::*;
//! # use bevy_markup::prelude::*;
//! fn register(asset_server: Res<AssetServer>, mut fonts: ResMut<FontFamilies>) {
//!     fonts
//!         // Font files: one per face.
//!         .insert(
//!             "Iosevka Slab Mono",
//!             FontFaces::new(asset_server.load("fonts/IosevkaSlabMono-Regular.ttf"))
//!                 .with_bold(asset_server.load("fonts/IosevkaSlabMono-Bold.ttf")),
//!         )
//!         // The system's serif family, all faces.
//!         .insert("Body", FontFaces::new(FontSource::serif()))
//!         .set_generic(GenericFamily::Monospace, "Iosevka Slab Mono");
//! }
//! ```

use bevy::platform::collections::HashMap;
use bevy::prelude::*;

/// Bounds on the text bevy_markup asks Bevy to rasterize, so a page's CSS
/// can't exhaust memory through font sizes.
///
/// Bevy rasterizes glyphs into font atlases kept per exact font size and
/// never frees them (UPSTREAM U55): each size used costs at least a
/// 512×512 RGBA atlas (1 MiB, held in main memory and on the GPU), and a
/// glyph gets an atlas as large as itself — up to twice the font size for
/// tall glyphs (`j`, `$`). Measured on Bevy 0.20: a thousand elements at
/// slightly different sizes took 1 GB; sixteen letters at 8192 px took
/// 2.3 GB.
///
/// Set it before spawning `HtmlUi`s: a change applies to styles computed
/// afterwards. Raise the limits for apps that need more sizes (large
/// displays, typography-heavy documents); lower them on memory-constrained
/// platforms (WebGL 2's textures stop at 2048 px).
///
/// ```no_run
/// # use bevy::prelude::*;
/// # use bevy_markup::prelude::*;
/// App::new()
///     .add_plugins((DefaultPlugins, BevyMarkupPlugin))
///     .insert_resource(HtmlFontLimits {
///         max_font_size: 1024.0,
///         max_font_sizes: 32,
///     });
/// ```
#[derive(Resource, Clone, Debug, PartialEq, Reflect)]
pub struct HtmlFontLimits {
    /// The largest computed `font-size`, in logical px; larger sizes are
    /// clamped to it. Default 2048: the tallest glyphs' atlases then stay
    /// within 8192 px — the default texture size limit on WebGPU and many
    /// GPUs — at a scale factor up to 2. Values above 8192 count as 8192:
    /// larger glyphs overflow the glyph rasterizer (UPSTREAM U54).
    pub max_font_size: f32,
    /// How many distinct computed font sizes the app may use, all `HtmlUi`s
    /// together (default 128). Past it, a new size is replaced by the
    /// nearest size already in use (by ratio): Bevy keeps those sizes'
    /// atlases anyway, so reusing them costs no memory. The sizes counted
    /// stay counted for the app's lifetime, as Bevy's atlases do. At least
    /// one size is always allowed.
    pub max_font_sizes: usize,
}

impl Default for HtmlFontLimits {
    fn default() -> Self {
        Self {
            max_font_size: 2048.0,
            max_font_sizes: 128,
        }
    }
}

/// The font sizes in use, against [`HtmlFontLimits`] (copied in each build).
#[derive(Resource, Default, Debug)]
pub(crate) struct FontSizeBudget {
    pub(crate) limits: HtmlFontLimits,
    /// Sorted, distinct.
    sizes: Vec<f32>,
}

impl FontSizeBudget {
    /// `size` as it may be used: within `[0, max_font_size]`, and one of the
    /// sizes in use once `max_font_sizes` are (the nearest by ratio).
    pub(crate) fn admit(&mut self, size: f32) -> f32 {
        let ceiling = crate::cascade::MAX_FONT_SIZE;
        let max = match self.limits.max_font_size {
            max if max.is_nan() => ceiling,
            max => max.clamp(0.0, ceiling),
        };
        let size = if size.is_nan() {
            0.0
        } else {
            size.clamp(0.0, max)
        };
        if size == 0.0 {
            // Draws nothing: no atlas.
            return size;
        }
        match self.sizes.binary_search_by(|used| used.total_cmp(&size)) {
            Ok(_) => size,
            Err(at) if self.sizes.len() < self.limits.max_font_sizes.max(1) => {
                self.sizes.insert(at, size);
                size
            }
            Err(at) => {
                let below = at.checked_sub(1).map(|i| self.sizes[i]);
                let above = self.sizes.get(at).copied();
                match (below, above) {
                    (Some(below), Some(above)) if above / size < size / below => above,
                    (Some(below), _) => below,
                    (None, Some(above)) => above,
                    (None, None) => unreachable!("at least one size is admitted"),
                }
            }
        }
    }

    /// How many distinct sizes are in use.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.sizes.len()
    }
}

/// CSS generic family keywords that can be mapped to a registered family.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Reflect)]
pub enum GenericFamily {
    Serif,
    SansSerif,
    Monospace,
    Cursive,
    Fantasy,
    SystemUi,
}

/// The faces of one family. Missing faces fall back as CSS font matching
/// does (style narrows before weight): bold-italic → italic → bold → regular.
/// A system family (any [`FontSource`] other than a handle) usually needs
/// only `regular`: bold and italic are then requested from the system.
#[derive(Clone, Debug)]
pub struct FontFaces {
    pub regular: FontSource,
    pub bold: Option<FontSource>,
    pub italic: Option<FontSource>,
    pub bold_italic: Option<FontSource>,
}

impl FontFaces {
    pub fn new(regular: impl Into<FontSource>) -> Self {
        Self {
            regular: regular.into(),
            bold: None,
            italic: None,
            bold_italic: None,
        }
    }

    pub fn with_bold(mut self, bold: impl Into<FontSource>) -> Self {
        self.bold = Some(bold.into());
        self
    }

    pub fn with_italic(mut self, italic: impl Into<FontSource>) -> Self {
        self.italic = Some(italic.into());
        self
    }

    pub fn with_bold_italic(mut self, bold_italic: impl Into<FontSource>) -> Self {
        self.bold_italic = Some(bold_italic.into());
        self
    }

    /// The face for this weight/style, with fallbacks.
    pub fn face(&self, bold: bool, italic: bool) -> FontSource {
        let pick = match (bold, italic) {
            // CSS font matching: an italic face (bold synthesized) beats an
            // upright bold one.
            (true, true) => self
                .bold_italic
                .as_ref()
                .or(self.italic.as_ref())
                .or(self.bold.as_ref()),
            (true, false) => self.bold.as_ref(),
            (false, true) => self.italic.as_ref(),
            (false, false) => None,
        };
        pick.unwrap_or(&self.regular).clone()
    }
}

/// Registered font families, by CSS name (matched case-insensitively).
#[derive(Resource, Default, Debug)]
pub struct FontFamilies {
    families: Vec<(String, FontFaces)>,
    generics: HashMap<GenericFamily, String>,
}

impl FontFamilies {
    /// Registers (or replaces) the family `name`.
    pub fn insert(&mut self, name: impl Into<String>, faces: FontFaces) -> &mut Self {
        let name = name.into();
        match self.index_of(&name) {
            Some(index) => self.families[index].1 = faces,
            None => self.families.push((name, faces)),
        }
        self
    }

    /// Makes the CSS generic keyword (`serif`, `monospace`, …) mean the
    /// registered family `name`.
    pub fn set_generic(&mut self, generic: GenericFamily, name: impl Into<String>) -> &mut Self {
        self.generics.insert(generic, name.into());
        self
    }

    pub fn get(&self, name: &str) -> Option<&FontFaces> {
        self.index_of(name).map(|index| &self.families[index].1)
    }

    fn index_of(&self, name: &str) -> Option<usize> {
        self.families
            .iter()
            .position(|(family, _)| family.eq_ignore_ascii_case(name))
    }

    pub(crate) fn faces(&self, index: usize) -> Option<&FontFaces> {
        self.families.get(index).map(|(_, faces)| faces)
    }

    /// The CSS `font-family` list resolved to registered family indexes, in
    /// CSS order (generics through their mapped names, unregistered names
    /// skipped): the text font composes the chain into Bevy 0.20's
    /// per-glyph fallback list (ADR 0015).
    pub(crate) fn resolve_chain(&self, list: &[FamilyRef]) -> Vec<usize> {
        list.iter()
            .filter_map(|family| match family {
                FamilyRef::Named(name) => self.index_of(name),
                FamilyRef::Generic(generic) => self.index_of(self.generics.get(generic)?),
            })
            .collect()
    }
}

/// One entry of a CSS `font-family` list.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FamilyRef {
    Named(String),
    Generic(GenericFamily),
}

#[cfg(test)]
#[path = "../testing/unit/fonts.rs"]
mod tests;
