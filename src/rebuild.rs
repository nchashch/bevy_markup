//! When an `HtmlUi` is rebuilt or restyled, and with which stylesheet: a pure
//! decision over one frame's observations, kept apart from the ECS so it can
//! be tested exhaustively. [`build_html_ui`](crate::build::build_html_ui)
//! gathers a [`Frame`] per entity and acts on the [`Decision`].
//!
//! Rules:
//! - The entity's own `HtmlStylesheet` wins when it's ready. A failed one
//!   falls back to the `DefaultStylesheet`; a failed (or no) default means
//!   unstyled. A sheet still loading that would be used defers the update:
//!   the UI never flashes unstyled. So does a document still rendering.
//! - Structure changes (template output, translations, outline) update the
//!   children for the new document; style changes (stylesheets, their
//!   images, fonts) restyle them. Both reconcile in place (`build.rs`); the
//!   decision picks the event and the stylesheet. An entity never built yet builds; when both
//!   kinds are pending, the rebuild wins.
//! - Any change updates, at once or — if it arrives while a needed sheet is
//!   loading — the frame that sheet resolves (ready *or* failed). Asset
//!   failures emit no event, so this deferral is what turns a failure into an
//!   update; and re-requesting an already failed sheet reads as loading for a
//!   frame, so a change seen only then must not be lost.
//! - Default-stylesheet changes count only while the default applies (no
//!   ready override).

use bevy::prelude::*;

/// A stylesheet's load state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Ready,
    Loading,
    Failed,
}

/// One frame's observations for one `HtmlUi`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Frame {
    /// The entity's `HtmlStylesheet`, if it has one.
    pub own: Option<Phase>,
    /// The `DefaultStylesheet`, if set.
    pub default: Option<Phase>,
    /// The template has rendered (successfully or not).
    pub document_ready: bool,
    /// The override was set, replaced, removed or reloaded, or its images
    /// loaded.
    pub own_changed: bool,
    /// The same for the default stylesheet.
    pub default_changed: bool,
    /// `FontFamilies` changed.
    pub fonts_changed: bool,
    /// An element's `:hover`/`:active` state changed: restyle (the styles
    /// are state-dependent, the structure isn't).
    pub state_changed: bool,
    /// The UI's context values for the sheet's `var()` names changed:
    /// restyle (the values style, they don't render).
    pub vars_changed: bool,
    /// An `<img>` inline image of this UI loaded (or reloaded): restyle so
    /// its inline box takes the image's size.
    pub images_changed: bool,
    /// Structure: template output, translations or the debug outline changed.
    pub content_changed: bool,
}

/// Which stylesheet an update uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Own,
    Default,
    Unstyled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// Update the children for new content, styled from this source.
    Build(Source),
    /// Restyle the existing children from this source.
    Restyle(Source),
    /// Nothing changed.
    Skip,
    /// A needed stylesheet, or the document, isn't ready.
    Wait,
}

/// The kind of update a change needs; a rebuild covers a restyle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Update {
    Restyle,
    Build,
}

/// Per-entity state: whether it was built, and which update is waiting.
#[derive(Component, Default, Debug)]
pub(crate) struct RebuildState {
    built: bool,
    pending: Option<Update>,
    /// A style-side change is outstanding: observed but not yet applied by
    /// an executed update. Unlike `pending` it survives being merged into
    /// a later `Build`, so the consumer can tell a content-only build from
    /// one that carries style changes (and must not reuse cached specs).
    style_pending: bool,
    /// ADR 0029: a *full-page* style change latched while a needed sheet
    /// loads. The swap frame's `default_changed`-class flags are consumed
    /// by its `Wait`; the resolution frame's are all-false — this bit
    /// carries the change's full-page-ness across the wait, so the
    /// resolution frame's restyle doesn't run scoped and reuse the
    /// (now-stale) specs.
    pending_full_style: bool,
    /// The context's `--` values' hash as of the last update: `Frame`'s
    /// `vars_changed` compares against it. Only restyled builds record it
    /// (a `Wait` keeps the old hash, so the change outlives the wait).
    pub(crate) vars: u64,
    /// The `var(--name)` names the last build's inline `style`
    /// attributes referenced: hashed with the sheet's names (the sheet
    /// can't know them — they are per element).
    pub(crate) inline_vars: Vec<String>,
    /// Cache validity for `vars`: when true and neither the active stylesheet,
    /// context presence/value, nor inline vars changed, `context_vars_hash`
    /// cannot differ from `vars` and is skipped.
    pub(crate) vars_checked: bool,
    pub(crate) vars_sheet: Option<AssetId<crate::style::Stylesheet>>,
    pub(crate) vars_had_context: bool,
}

impl RebuildState {
    /// Whether no update is pending on this entity (used to skip work and avoid
    /// triggering change detection on idle frames).
    pub(crate) fn is_idle(&self) -> bool {
        self.built && self.pending.is_none()
    }
    /// Whether a style-side change is outstanding (see the field).
    pub(crate) fn style_pending(&self) -> bool {
        self.style_pending
    }

    /// The executed update applied the styles: cached specs may be reused
    /// again once a fresh render arrives.
    pub(crate) fn style_pending_applied(&mut self) {
        self.style_pending = false;
        self.pending_full_style = false;
    }

    /// ADR 0029: a full-page style change is outstanding — latched during
    /// a `Wait` (the flags that would say so on the resolution frame are
    /// consumed). The consumer's `full_style` must OR it in.
    pub(crate) fn pending_full_style(&self) -> bool {
        self.pending_full_style
    }

    pub fn decide(&mut self, frame: Frame) -> Decision {
        let own_ready = frame.own == Some(Phase::Ready);
        // ADR 0029: a full-page style change (a sheet, font, image or
        // var() change — an interaction flip scopes) latches its
        // full-page-ness across a `Wait`, alongside the pending update.
        let full_style = frame.own_changed
            || (!own_ready && frame.default_changed)
            || frame.fonts_changed
            || frame.images_changed
            || frame.vars_changed;
        let style = full_style || frame.state_changed;
        self.pending_full_style |= full_style;
        // The bit is consumed by the consumer when the update runs, not
        // here: a style change seen during a `Wait` must still be visible
        // in the build that finally runs for it.
        self.style_pending |= style;
        let change = if frame.content_changed {
            Some(Update::Build)
        } else if style {
            Some(Update::Restyle)
        } else {
            None
        };
        let pending = self.pending.take().max(change);
        let source = match (frame.own, frame.default) {
            (Some(Phase::Ready), _) => Some(Source::Own),
            (Some(Phase::Loading), _) => None,
            (Some(Phase::Failed) | None, Some(Phase::Ready)) => Some(Source::Default),
            (Some(Phase::Failed) | None, Some(Phase::Loading)) => None,
            (Some(Phase::Failed) | None, Some(Phase::Failed) | None) => Some(Source::Unstyled),
        };
        let (Some(source), true) = (source, frame.document_ready) else {
            self.pending = pending;
            return Decision::Wait;
        };
        match pending {
            None => Decision::Skip,
            // Nothing to restyle yet.
            Some(Update::Build) | Some(Update::Restyle) if !self.built => {
                self.built = true;
                Decision::Build(source)
            }
            Some(Update::Build) => Decision::Build(source),
            Some(Update::Restyle) => Decision::Restyle(source),
        }
    }
}

#[cfg(test)]
#[path = "../testing/unit/rebuild.rs"]
mod tests;
