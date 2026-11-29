//! `.html` / `.md` templates compiled by `bevy_markup`'s bounded template
//! engine (ADR 0053), and the parsed DOM result.
//!
//! The loader compiles each file into a [`TemplateSet`],
//! so syntax errors fail the load. `.html`/`.htm`/`.md`/`.markdown` templates
//! get HTML autoescaping of `{{ }}` values. Every render runs under explicit
//! step, depth, and output-byte limits ([`HtmlTemplateLimits`]), and templates
//! cannot construct collections or amplify strings/lists.
//!
//! Templates support first-class Fluent (`{{ t("key", a=x) }}` and
//! `{% t "key" a=x %}fallback{% endt %}`), streaming JSON for argument
//! attributes (`{{ json(name=player) }}` and `{{ args | json }}`), and
//! Jinja-compatible composition (`extends`/`block`, `include`, `import`,
//! `from`, `macro`, `call`/`caller()`).

use std::borrow::Cow;
use std::fmt::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use bevy::asset::{AssetLoader, AssetPath, LoadContext, io::Reader};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;

use crate::html::TemplateContext;
use crate::l10n::LocalizedText;
use crate::md;
use crate::tpl::{FluentLookup, RenderLimits, TemplateError, TemplateSet};

/// Whether `name` has a markup extension whose `{{ }}` emissions are HTML
/// autoescaped.
pub(crate) fn is_markup_extension(name: &str) -> bool {
    [".html", ".htm", ".xml", ".md", ".markdown"]
        .iter()
        .any(|ext| name.ends_with(ext))
}

/// A compiled template loaded from an `.html`/`.htm` file — or a Markdown
/// `.md`/`.markdown` file ([ADR 0014]), whose Markdown converts to HTML once,
/// at asset load (template syntax passes through; ADR 0020). Use it via
/// [`HtmlUi`](crate::html::HtmlUi).
///
/// [ADR 0014]: docs/agents/adr/0014-markdown-via-pulldown-cmark.md
#[derive(Asset, TypePath)]
pub struct HtmlTemplate {
    pub(crate) set: TemplateSet,
    /// Template name inside `set`: the asset path.
    pub(crate) name: String,
    /// Render limits captured at load time from [`HtmlTemplateLimits`].
    pub(crate) limits: RenderLimits,
    /// Whether HTML autoescaping is active for this template.
    pub(crate) autoescape: bool,
}

impl HtmlTemplate {
    /// Renders with `context`, then parses the output into a DOM.
    pub fn render(
        &self,
        context: &TemplateContext,
    ) -> Result<HtmlDocument, Box<dyn std::error::Error + Send + Sync>> {
        let source = self.render_source(context)?;
        Ok(HtmlDocument::parse(source)?)
    }

    /// Renders with `context` to HTML text, without parsing it. A render past
    /// its limits ([`HtmlTemplateLimits`]) fails like a template error.
    pub fn render_source(&self, context: &TemplateContext) -> Result<String, TemplateError> {
        self.render_source_with_locale(context, None)
    }

    /// Renders with `context` and an optional Fluent bundle for first-class
    /// `{{ t(...) }}` / `{% t %}` calls (ADR 0053).
    pub(crate) fn render_source_with_locale(
        &self,
        context: &TemplateContext,
        fluent: Option<&dyn FluentLookup>,
    ) -> Result<String, TemplateError> {
        self.set
            .render(&self.name, &context.0, fluent, self.limits, self.autoescape)
    }

    /// Whether this template (or any included/extended/imported dependency)
    /// contains a first-class Fluent call (`{{ t(...) }}` or `{% t %}`).
    pub(crate) fn uses_fluent(&self) -> bool {
        self.set.uses_fluent()
    }

    /// The template's name (its asset path).
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// The default maximum HTML text a template may render, in bytes (16 MiB).
/// Templates are untrusted input (ADR 0044): `HtmlTemplateLimits` bounds both
/// evaluation steps and output bytes.
pub const MAX_RENDERED_BYTES: usize = 16 << 20;

/// Parsed HTML. Owns its source text.
pub struct HtmlDocument {
    /// Boxed: a `VDomGuard` is ~200 bytes, and `RenderedHtml` holds this.
    dom: Box<tl::VDomGuard>,
    /// The HTML text `dom` was parsed from (`dom` borrows its own leaked copy).
    source: String,
}

impl HtmlDocument {
    pub fn parse(html: String) -> Result<Self, tl::ParseError> {
        let html = match normalize_self_closing(&html) {
            std::borrow::Cow::Borrowed(_) => html,
            std::borrow::Cow::Owned(normalized) => normalized,
        };
        let source = html.clone();
        // SAFETY: `parse_owned` leaks `html` and frees it when the returned
        // `VDomGuard` drops; `VDomGuard::get_ref` ties borrows to the guard.
        let dom = unsafe { tl::parse_owned(html, tl::ParserOptions::default()) }?;
        Ok(Self {
            dom: Box::new(dom),
            source,
        })
    }

    /// The HTML text this document was parsed from.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The parsed DOM.
    pub fn dom(&self) -> &tl::VDom<'_> {
        self.dom.get_ref()
    }

    /// Indented outline of the DOM: one line per element (with attributes),
    /// text node, and comment. Whitespace-only text is skipped. Elements in
    /// `localized` show their translation (`l10n "…"`) instead of children.
    /// Stops at 1 MiB with a closing note: indentation makes an outline
    /// quadratic in the document's depth (bug_0244).
    pub fn outline(&self, localized: &LocalizedText) -> String {
        let dom = self.dom();
        let parser = dom.parser();
        let mut out = String::new();
        let mut writer = OutlineWriter(&mut out);
        let complete = dom
            .children()
            .iter()
            .all(|handle| write_node(&mut writer, parser, &localized.0, *handle).is_ok());
        if !complete {
            out.push_str(OUTLINE_TRUNCATED);
        }
        out
    }
}

/// `tl` leaves character references as written: decode them, so text
/// reads as authored (ADR 0036, the spec's algorithm via `htmlize`). One
/// level: a decoded `&` is not re-scanned (`&amp;lt;` reads back `&lt;`);
/// an unknown reference stays verbatim; legacy names decode without `;`
/// (`&copy2` → "©2"), as in a browser. Borrows when there's nothing to
/// decode.
pub(crate) fn decode_text<'a>(text: impl Into<Cow<'a, str>>) -> Cow<'a, str> {
    htmlize::unescape(text)
}

/// [`decode_text`] for an attribute value: the spec's attribute rule keeps
/// a legacy name followed by an alphanumeric or `=` verbatim, so a query
/// string like `?a=1&copy=2` survives.
pub(crate) fn decode_attribute<'a>(value: impl Into<Cow<'a, str>>) -> Cow<'a, str> {
    htmlize::unescape_attribute(value)
}
/// The template limits an app may set (ADR 0053): explicit caps on evaluation
/// steps, rendered output bytes, and include/macro call depth per render.
/// A render that exceeds any limit fails like a template error, and the UI
/// shows the failure. Templates are untrusted input (ADR 0044).
///
/// Read when a template loads: set it before loading templates (a change
/// applies to templates loaded or reloaded afterwards).
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq, Reflect)]
pub struct HtmlTemplateLimits {
    /// Maximum evaluation steps / loop ticks per render.
    pub max_steps: u64,
    /// Maximum rendered HTML bytes per render (default [`MAX_RENDERED_BYTES`]).
    pub max_output_bytes: usize,
    /// Maximum include / macro / `call` nesting depth.
    pub max_depth: usize,
}

impl Default for HtmlTemplateLimits {
    fn default() -> Self {
        let d = RenderLimits::default();
        Self {
            max_steps: d.max_steps,
            max_output_bytes: d.max_output_bytes,
            max_depth: d.max_depth,
        }
    }
}

impl HtmlTemplateLimits {
    pub(crate) fn to_render_limits(self) -> RenderLimits {
        RenderLimits {
            max_steps: self.max_steps,
            max_output_bytes: self.max_output_bytes,
            max_depth: self.max_depth,
        }
    }
}

/// Shared atomic snapshot of [`HtmlTemplateLimits`] read by the async asset
/// loaders off the ECS thread.
#[derive(Resource, Clone, Debug)]
pub(crate) struct SharedTemplateLimits {
    max_steps: Arc<AtomicU64>,
    max_output_bytes: Arc<AtomicUsize>,
    max_depth: Arc<AtomicUsize>,
}

impl Default for SharedTemplateLimits {
    fn default() -> Self {
        Self::new(RenderLimits::default())
    }
}

impl SharedTemplateLimits {
    pub(crate) fn new(limits: RenderLimits) -> Self {
        Self {
            max_steps: Arc::new(AtomicU64::new(limits.max_steps)),
            max_output_bytes: Arc::new(AtomicUsize::new(limits.max_output_bytes)),
            max_depth: Arc::new(AtomicUsize::new(limits.max_depth)),
        }
    }

    pub(crate) fn get(&self) -> RenderLimits {
        RenderLimits {
            max_steps: self.max_steps.load(Ordering::Relaxed),
            max_output_bytes: self.max_output_bytes.load(Ordering::Relaxed),
            max_depth: self.max_depth.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn store(&self, limits: RenderLimits) {
        self.max_steps.store(limits.max_steps, Ordering::Relaxed);
        self.max_output_bytes
            .store(limits.max_output_bytes, Ordering::Relaxed);
        self.max_depth.store(limits.max_depth, Ordering::Relaxed);
    }
}

/// Compiles `source` as template `name` (default limits) and renders it with
/// `context` (tests).
#[cfg(test)]
pub(crate) fn test_render(
    name: &str,
    source: &str,
    context: serde_json::Value,
) -> Result<String, TemplateError> {
    let mut set = TemplateSet::new();
    set.add(name, source)?;
    let template = HtmlTemplate {
        set,
        name: name.to_owned(),
        limits: RenderLimits::default(),
        autoescape: is_markup_extension(name),
    };
    template.render_source(&TemplateContext::from_serialize(&context))
}

/// Copies a changed [`HtmlTemplateLimits`] to the loaders.
pub(crate) fn sync_template_limits(
    limits: Res<HtmlTemplateLimits>,
    shared: Res<SharedTemplateLimits>,
) {
    if limits.is_changed() {
        shared.store(limits.to_render_limits());
    }
}

/// Immediately copies [`HtmlTemplateLimits`] to [`SharedTemplateLimits`] during
/// plugin `finish` so `Startup` template loads see resources inserted during
/// app setup (bug_0259).
pub(crate) fn sync_template_limits_now(world: &World) {
    if let (Some(limits), Some(shared)) = (
        world.get_resource::<HtmlTemplateLimits>(),
        world.get_resource::<SharedTemplateLimits>(),
    ) {
        shared.store(limits.to_render_limits());
    }
}

/// Parses an argument attribute's JSON (`data-l10n-args`, `data-with`,
/// `data-tooltip-args`), as printed by the `json` filter.
pub(crate) fn parse_attribute_json(text: &str) -> serde_json::Result<serde_json::Value> {
    serde_json::from_str(text)
}

/// `err: source: source…` — the template engine puts detail in the sources.
pub(crate) fn error_chain(err: &(dyn std::error::Error + 'static)) -> String {
    let mut message = err.to_string();
    let mut source = err.source();
    while let Some(err) = source {
        let _ = write!(message, ": {err}");
        source = err.source();
    }
    message
}

/// The most text a DOM outline holds, before [`OUTLINE_TRUNCATED`].
const MAX_OUTLINE_BYTES: usize = 1 << 20;

/// Closes an outline cut at [`MAX_OUTLINE_BYTES`].
const OUTLINE_TRUNCATED: &str = "\n… outline truncated\n";

/// A `String` that takes [`MAX_OUTLINE_BYTES`], then fails the write.
struct OutlineWriter<'a>(&'a mut String);

impl Write for OutlineWriter<'_> {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        let room = MAX_OUTLINE_BYTES.saturating_sub(self.0.len());
        if text.len() <= room {
            self.0.push_str(text);
            return Ok(());
        }
        self.0.push_str(&text[..text.floor_char_boundary(room)]);
        Err(std::fmt::Error)
    }
}

/// Two spaces per level; the writer's limit ends a deep indent early.
fn write_indent(out: &mut OutlineWriter, depth: usize) -> std::fmt::Result {
    for _ in 0..depth {
        out.write_str("  ")?;
    }
    Ok(())
}

/// The DOM outline (depth-first, document order), iterative: the
/// document's depth costs heap, not stack. Stack entries carry the depth,
/// not the indent text, which would cost depth × width (bug_0244).
fn write_node(
    out: &mut OutlineWriter,
    parser: &tl::Parser,
    localized: &HashMap<tl::NodeHandle, Result<String, String>>,
    handle: tl::NodeHandle,
) -> std::fmt::Result {
    let mut stack = vec![(handle, 0usize)];
    while let Some((handle, depth)) = stack.pop() {
        let Some(node) = handle.get(parser) else {
            continue;
        };
        match node {
            tl::Node::Tag(tag) => {
                write_indent(out, depth)?;
                write!(out, "{}", tag.name().as_utf8_str())?;
                for (key, value) in tag.attributes().iter() {
                    match value {
                        Some(value) => write!(out, " {key}=\"{value}\"")?,
                        None => write!(out, " {key}")?,
                    }
                }
                out.write_char('\n')?;
                match localized.get(&handle) {
                    Some(Ok(text)) => {
                        write_indent(out, depth + 1)?;
                        writeln!(out, "l10n {text:?}")?;
                    }
                    Some(Err(err)) => {
                        write_indent(out, depth + 1)?;
                        writeln!(out, "l10n error: {err}")?;
                    }
                    None => {
                        // Reversed: the leftmost child pops first.
                        let children: Vec<tl::NodeHandle> =
                            tag.children().top().iter().copied().collect();
                        for child in children.into_iter().rev() {
                            stack.push((child, depth + 1));
                        }
                    }
                }
            }
            tl::Node::Raw(text) => {
                let text = text.as_utf8_str();
                let text = text.trim();
                if !text.is_empty() {
                    write_indent(out, depth)?;
                    writeln!(out, "{text:?}")?;
                }
            }
            tl::Node::Comment(text) => {
                write_indent(out, depth)?;
                writeln!(out, "{}", text.as_utf8_str())?;
            }
        }
    }
    Ok(())
}

/// Whether `path` names one of Bevy's network asset sources (`http://`,
/// `https://`, with Bevy's `http`/`https` features): content must not
/// fetch remote files — a template include, a Fluent resource, a
/// stylesheet or 9-slice image from a mod or a user would reach the
/// network (review_0003 G19). `<img>` already refused any `://`; other
/// sources (`embedded://`, an app's own named sources) stay usable.
pub(crate) fn is_remote(path: &AssetPath<'_>) -> bool {
    match path.source() {
        bevy::asset::io::AssetSourceId::Name(name) => {
            name.eq_ignore_ascii_case("http") || name.eq_ignore_ascii_case("https")
        }
        bevy::asset::io::AssetSourceId::Default => false,
    }
}

/// The keywords of the tags naming another template (`{% import "x" as
/// ui %}` and `{% from "x" import button %}` bring in macro libraries).
const REFERENCE_TAGS: [&str; 4] = ["include", "extends", "import", "from"];

/// The index just past the `{% endraw %}` group closing the raw block
/// whose opener ends at `after`; `None` when there is none.
fn tera_raw_end(source: &str, after: usize) -> Option<usize> {
    // Plain scan: raw content is verbatim (no strings to respect — a
    // quote inside used to swallow the endraw and drop every later
    // include, review_0003 G13).
    let mut cursor = after;
    while let Some(next) = source[cursor..].find("{%") {
        let open = cursor + next;
        let Some(close_rel) = source[open + 2..].find("%}") else {
            return None;
        };
        let close = open + 2 + close_rel;
        // If another `{%` sits between `open` and `close` (e.g. `{% {% endraw %}`),
        // only the last one before `close` can be `{% endraw %}` (earlier ones
        // contain `{%`). Jumping straight to `close + 2` keeps the scan O(N).
        let tag_open = source[open..close]
            .rfind("{%")
            .map_or(open, |rel| open + rel);
        let body = source[tag_open + 2..close]
            .trim()
            .trim_matches(['-', '+'])
            .trim();
        if body == "endraw" {
            return Some(close + 2);
        }
        cursor = close + 2;
    }
    None
}

/// The index just past the closer (`%}` for a tag, `}}` for an
/// expression) of the Tera span at `source` (which starts with its
/// two-byte opener); quoted strings inside are skipped.
fn tera_span_end(source: &str, closer: [u8; 2]) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut cursor = 2;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'"' | b'\'' => {
                let quote = bytes[cursor];
                cursor += 1;
                while cursor < bytes.len() && bytes[cursor] != quote {
                    cursor += if bytes[cursor] == b'\\' { 2 } else { 1 };
                }
                cursor += 1;
            }
            first
                if first == closer[0]
                    && cursor + 1 < bytes.len()
                    && bytes[cursor + 1] == closer[1] =>
            {
                return Some(cursor + 2);
            }
            _ => cursor += 1,
        }
    }
    None
}

/// Finds the templates `source` (the template at `path`) includes or
/// extends — `{% include "x.html" %}`, `{% extends "base.html" %}`, with
/// either quote — resolves each relative to `path`'s directory (like a
/// URL; `/x` is from the asset root, `embedded://…` keeps its source),
/// and rewrites the reference to the resolved path, which is the name
/// it's registered under. Returns the rewritten source and the resolved
/// paths. In a Markdown template, code (as its conversion reads it:
/// [`md::template_code_ranges`]) is literal text, so a reference there
/// is none.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn resolve_references(
    path: &AssetPath<'static>,
    source: &str,
    allow_unapproved: bool,
) -> Result<(String, Vec<AssetPath<'static>>), BevyError> {
    let mut out = String::with_capacity(source.len());
    let mut references = Vec::new();
    let mut rest = source;
    // Markdown code (code spans, fenced and indented blocks) protects its
    // content: a code sample showing `{% include %}` syntax isn't a
    // reference. pulldown decides what is code (review_0003 G13/G17,
    // review_0004 H04 — the hand-written fence, indent and backtick rules
    // disagreed with it both ways).
    let code = if md::is_markdown(&path.to_string()) {
        md::template_code_ranges(source)
    } else {
        Vec::new()
    };
    let mut code_index = 0;
    // The three stop positions, cached in absolute coordinates: `rest` is
    // always a suffix of `source`, and re-finding a needle that was
    // already located (or one that never occurs) is what made this loop
    // quadratic — 40k `{{ x }}` lines scanned 320 KB twenty times over
    // (review_0003 G14). A cached position is valid until the cursor
    // passes it; a `None` stays `None` (the needle is absent from every
    // suffix too).
    let mut tag_at = rest.find("{%");
    let mut expression_at = rest.find("{{");
    let mut comment_at = rest.find("{#");
    while !rest.is_empty() {
        let base = source.len() - rest.len();
        let refresh = |cached: &mut Option<usize>, needle: &str| {
            if cached.is_some_and(|at| at < base) {
                *cached = rest.find(needle).map(|at| base + at);
            }
        };
        refresh(&mut tag_at, "{%");
        refresh(&mut expression_at, "{{");
        refresh(&mut comment_at, "{#");
        let tag_start = tag_at.map(|at| at - base);
        let expression_start = expression_at.map(|at| at - base);
        let comment_start = comment_at.map(|at| at - base);
        // The earliest of: a comment (its examples are commented out, not
        // references), or a Tera tag/expression — copied as a unit (its
        // quoted strings can contain `{#`, `{%` or `{{`), with a
        // reference tag resolved and a raw block verbatim.
        let start = [tag_start, expression_start, comment_start]
            .into_iter()
            .flatten()
            .min();
        let Some(start) = start else {
            out.push_str(rest);
            return Ok((out, references));
        };
        // A stop inside code: copied verbatim through the code's end.
        while code
            .get(code_index)
            .is_some_and(|range| range.end <= base + start)
        {
            code_index += 1;
        }
        if let Some(range) = code
            .get(code_index)
            .filter(|range| range.start <= base + start)
        {
            let end = range.end - base;
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        if Some(start) == comment_start {
            // A `{# … #}` comment: copied verbatim, its contents skipped.
            let Some(end) = rest[start + 2..].find("#}") else {
                out.push_str(rest);
                return Ok((out, references));
            };
            let end = start + 2 + end + 2;
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        // A Tera tag or expression; the text before it is copied as is.
        out.push_str(&rest[..start]);
        if Some(start) == expression_start {
            // A `{{ … }}` expression: copied verbatim (its strings can
            // contain anything).
            let Some(span_len) = tera_span_end(&rest[start..], *b"}}") else {
                out.push_str(&rest[start..start + 2]);
                rest = &rest[start + 2..];
                continue;
            };
            out.push_str(&rest[start..start + span_len]);
            rest = &rest[start + span_len..];
            continue;
        }
        let Some(tag_len) = tera_span_end(&rest[start..], *b"%}") else {
            // A lone `{%` without its closer: text; keep scanning after it.
            out.push_str(&rest[start..start + 2]);
            rest = &rest[start + 2..];
            continue;
        };
        let tag = &rest[start..start + tag_len];
        let body = tag[2..tag.len() - 2]
            .trim()
            .trim_start_matches(['-', '+'])
            .trim_start();
        let keyword = REFERENCE_TAGS.into_iter().find(|keyword| {
            body.strip_prefix(keyword)
                .is_some_and(|after| after.starts_with(char::is_whitespace))
        });
        let literal = keyword.and_then(|keyword| {
            let after = body[keyword.len()..].trim_start();
            let quote = after.chars().next().filter(|c| *c == '"' || *c == '\'')?;
            let end = after[1..].find(quote)?;
            Some((after, &after[1..1 + end], quote))
        });
        let Some((after, literal, quote)) = literal else {
            let raw_word = body.split_whitespace().next().unwrap_or("");
            let keyword_word = raw_word.trim_matches(['-', '+']);
            if keyword_word == "raw" {
                // `{% raw %} … {% endraw %}`: verbatim through the endraw
                // group (whitespace-control variants included).
                let Some(end) = tera_raw_end(rest, start + tag_len) else {
                    out.push_str(&rest[start..]);
                    return Ok((out, references));
                };
                out.push_str(&rest[start..end]);
                rest = &rest[end..];
            } else {
                out.push_str(tag);
                rest = &rest[start + tag_len..];
            }
            continue;
        };
        let resolved = path.resolve_embed_str(literal)?;
        if is_remote(&resolved) {
            return Err(format!("template include names a remote source: {literal}").into());
        }
        // `read_asset_bytes` skips Bevy's own unapproved-path check
        // (`../..` out of the asset root would load): enforce the app's
        // `AssetPlugin::unapproved_path_mode` here (bug_0087). `Deny` and
        // `Forbid` refuse alike — an include can't ask for Bevy's
        // `override_unapproved`; only `Allow` reads outside the root.
        if resolved.is_unapproved() && !allow_unapproved {
            return Err(format!("template include escapes the asset root: {literal}").into());
        }
        // The resolved path replaces the literal; everything else in the
        // tag (opening, closing quote, whitespace control, `%}`) keeps
        // its original bytes.
        let quote_offset = after.as_ptr() as usize - tag.as_ptr() as usize;
        out.push_str(&tag[..quote_offset]);
        out.push(quote);
        out.push_str(&resolved.to_string());
        out.push_str(&tag[quote_offset + 1 + literal.len()..]);
        rest = &rest[start + tag_len..];
        references.push(resolved);
    }
    out.push_str(rest);
    Ok((out, references))
}

/// `allow_unapproved`: the app's `AssetPlugin::unapproved_path_mode` is
/// `Allow` (read by `BevyMarkupPlugin::build`; bug_0087).
#[derive(Default, TypePath)]
pub(crate) struct HtmlTemplateLoader {
    pub(crate) allow_unapproved: bool,
    pub(crate) limits: SharedTemplateLimits,
}

impl AssetLoader for HtmlTemplateLoader {
    type Asset = HtmlTemplate;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &(),
        load_context: &mut LoadContext<'_>,
    ) -> Result<HtmlTemplate, BevyError> {
        load_template(
            reader,
            self.allow_unapproved,
            self.limits.get(),
            load_context,
        )
        .await
    }

    fn extensions(&self) -> &[&str] {
        &["html", "htm"]
    }
}

/// Loads Markdown templates: the same template machinery (includes, extends,
/// one template set per template); each file's Markdown converts to HTML at
/// load ([`md::to_html_template`](crate::md::to_html_template)), so
/// [`HtmlTemplate::render`] is template-only.
#[derive(Default, TypePath)]
pub(crate) struct MarkdownTemplateLoader {
    pub(crate) allow_unapproved: bool,
    pub(crate) limits: SharedTemplateLimits,
}

impl AssetLoader for MarkdownTemplateLoader {
    type Asset = HtmlTemplate;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &(),
        load_context: &mut LoadContext<'_>,
    ) -> Result<HtmlTemplate, BevyError> {
        load_template(
            reader,
            self.allow_unapproved,
            self.limits.get(),
            load_context,
        )
        .await
    }

    fn extensions(&self) -> &[&str] {
        &["md", "markdown"]
    }
}

/// The shared loader body: the template and everything it includes, extends
/// or imports, by resolved asset path — one [`TemplateSet`] renders them
/// together. Reading them through the load context makes them dependencies:
/// editing one reloads every template that uses it.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
async fn load_template(
    reader: &mut dyn Reader,
    allow_unapproved: bool,
    limits: RenderLimits,
    load_context: &mut LoadContext<'_>,
) -> Result<HtmlTemplate, BevyError> {
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).await?;
    let source = String::from_utf8(bytes)?;

    let root = load_context.path().clone_owned();
    let name = root.to_string();
    let mut templates: Vec<(String, String)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    // Who references whom, for the cycle check below.
    let mut edges: HashMap<String, Vec<String>> = HashMap::default();
    let mut pending = vec![(root, source)];
    while let Some((path, source)) = pending.pop() {
        if !seen.insert(path.to_string()) {
            continue;
        }
        let (source, references) = resolve_references(&path, &source, allow_unapproved)?;
        // ADR 0020: a `.md` template's Markdown converts once, at load —
        // template syntax survives verbatim (`to_html_template`), so the
        // per-frame path is template-only. Per file: an `.html` partial
        // included from a `.md` page stays HTML, and a `.md` partial
        // included from an `.html` page converts.
        let source = if md::is_markdown(&path.to_string()) {
            md::to_html_template(&source)
        } else {
            source
        };
        edges.insert(
            path.to_string(),
            references.iter().map(ToString::to_string).collect(),
        );
        for reference in references {
            if !seen.contains(&reference.to_string()) {
                let bytes = load_context.read_asset_bytes(reference.clone()).await?;
                pending.push((reference, String::from_utf8(bytes)?));
            }
        }
        templates.push((path.to_string(), source));
    }
    // A template that includes, extends or imports itself, directly or
    // not, fails its load: it could only recurse until the depth limit.
    if let Some(cycle) = reference_cycle(&name, &edges) {
        return Err(format!("{name}: circular template reference: {cycle}").into());
    }
    // ADR 0044, 0053: templates are untrusted; compile-time bounds run during
    // `set.add` and every render runs under `limits`.
    let mut set = TemplateSet::new();
    for (path, source) in templates {
        set.add(path, &source)?;
    }
    let autoescape = is_markup_extension(&name);
    Ok(HtmlTemplate {
        set,
        name,
        limits,
        autoescape,
    })
}

/// A cycle of references reachable from `root`, as `a → b → a`.
fn reference_cycle(root: &str, edges: &HashMap<String, Vec<String>>) -> Option<String> {
    // Iterative depth-first search: the path on the stack, its members.
    let mut path: Vec<(&str, usize)> = vec![(root, 0)];
    let mut on_path: std::collections::HashSet<&str> = [root].into();
    let mut done: std::collections::HashSet<&str> = Default::default();
    while let Some((node, next)) = path.last_mut() {
        let targets = edges.get(*node).map_or(&[][..], Vec::as_slice);
        if let Some(target) = targets.get(*next) {
            *next += 1;
            let target = target.as_str();
            if on_path.contains(target) {
                let start = path.iter().position(|(n, _)| *n == target).unwrap_or(0);
                let mut names: Vec<&str> = path[start..].iter().map(|(n, _)| *n).collect();
                names.push(target);
                return Some(names.join(" → "));
            }
            if !done.contains(target) {
                on_path.insert(target);
                path.push((target, 0));
            }
        } else {
            let (finished, _) = path.pop().expect("non-empty");
            on_path.remove(finished);
            done.insert(finished);
        }
    }
    None
}

/// Includes naming a network source fail the load (review_0003 G19:
/// with Bevy's `http`/`https` features a template reached the network);
/// other sources stay usable.
#[test]
fn remote_includes_are_refused() {
    let path = AssetPath::from("page.html");
    for remote in ["https://evil.example/x.html", "HTTP://evil.example/x.html"] {
        let source = format!(r#"{{% include "{remote}" %}}"#);
        assert!(
            resolve_references(&path, &source, false).is_err(),
            "{remote}"
        );
    }
    let (_, references) = resolve_references(
        &path,
        r#"{% include "embedded://crate/part.html" %}"#,
        false,
    )
    .unwrap();
    assert_eq!(references[0].to_string(), "embedded://crate/part.html");
}

/// `json(k=v)` and `| json` print JSON that survives autoescaping and the
/// attribute's entity decoding unchanged, whatever the string holds
/// (bug_0128: emoji sequences, combining accents, control characters).
#[test]
fn json_filter_round_trips_any_string() {
    let render = |template: &str, value: &str| {
        let html = test_render(
            "t.html",
            template,
            serde_json::json!({ "s": value, "obj": { "v": value, "n": 2 } }),
        )
        .unwrap();
        decode_text(&html).into_owned()
    };
    for value in [
        "Ada \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}",
        "Jose\u{301}",
        "bell\u{7} nul\u{0}",
        "quotes \" ' and <tags> & \\u{41}",
        "",
    ] {
        for template in [r#"{{ json(v=s, n=2) }}"#, r#"{{ obj | json }}"#] {
            let json = render(template, value);
            let parsed =
                parse_attribute_json(&json).unwrap_or_else(|err| panic!("{json:?}: {err}"));
            assert_eq!(parsed["v"], value, "{template}: {json:?}");
            assert_eq!(parsed["n"], 2, "numbers stay numbers (plural selectors)");
        }
    }
}

/// The scanner's code protection is pulldown's: the shapes the
/// hand-written fence/indent/backtick rules got wrong (review_0003 G17,
/// review_0004 H04) — a dropped real include fails the render ("Unknown
/// template"), a code sample taken for a reference fails the load
/// (NotFound). Each case states what CommonMark makes of the include.
#[test]
fn scanner_code_is_commonmark_code() {
    let path = AssetPath::from("page.md");
    let resolve = |source: &str| {
        resolve_references(&path, source, false)
            .map(|(_, refs)| refs.iter().map(|r| r.to_string()).collect::<Vec<_>>())
            .unwrap()
    };
    let real = vec!["real.md".to_owned()];
    let none = Vec::<String>::new();
    for (shape, source, expected) in [
        (
            "lazy continuation",
            "Intro\n    {% include \"real.md\" %}\n",
            &real,
        ),
        (
            "list item paragraph",
            "- item\n\n    {% include \"real.md\" %}\n",
            &real,
        ),
        (
            "tab-indented code",
            "Intro\n\n\t{% include \"gone.md\" %}\n",
            &none,
        ),
        (
            "escaped backticks",
            "\\`{% include \"real.md\" %}\\`\n",
            &real,
        ),
        (
            "longer fence closer",
            "```\ncode\n````\n\n{% include \"real.md\" %}\n",
            &real,
        ),
        (
            "shorter fence closer",
            "````\n```\n{% include \"gone.md\" %}\n````\n",
            &none,
        ),
        (
            "fence in a quote",
            "> ```\n> {% include \"gone.md\" %}\n> ```\n",
            &none,
        ),
        (
            "fence in a list",
            "- item\n\n  ```\n  {% include \"gone.md\" %}\n  ```\n",
            &none,
        ),
        (
            "double-backtick span",
            "``a ` {% include \"gone.md\" %} ``\n",
            &none,
        ),
        (
            "unclosed span",
            "a ` b\n\n{% include \"real.md\" %}\n",
            &real,
        ),
        // Indentation inside a Tera block isn't Markdown (review_0004
        // H11): this body line is a paragraph, so the include runs.
        (
            "indented block body",
            "{% if a %}\n    see {% include \"real.md\" %}\n{% endif %}\n",
            &real,
        ),
    ] {
        assert_eq!(&resolve(source), expected, "{shape}");
    }
}

/// Malformed attribute JSON is an error, not a crash (a backslash before
/// a non-ASCII character once panicked the removed escape rewrite).
#[test]
fn malformed_attribute_json_is_an_error() {
    assert!(parse_attribute_json("{\"a\": \"\\u{41}\\é\"}").is_err());
    assert!(parse_attribute_json("{\"a\": ").is_err());
}

/// The scanner's code protection agrees with pulldown on the shapes G13
/// found: a fence after prose, indented code, whitespace-control raw
/// variants, code spans across blank lines (their content is scanned),
/// and raw blocks holding quotes (the endraw scan is plain). Fails when
/// the scanner's protection is reverted.
#[test]
fn scanner_protects_code_like_pulldown() {
    let path = AssetPath::from("page.md");
    let resolve = |source: &str| {
        resolve_references(&path, source, false)
            .map(|(_, refs)| refs.iter().map(|r| r.to_string()).collect::<Vec<_>>())
    };
    // Protected content: the include inside is not a reference.
    assert_eq!(
        resolve("Intro\n\n~~~\n{% include \"gone.md\" %}\n~~~").unwrap(),
        Vec::<String>::new(),
        "a fence after prose protects"
    );
    assert_eq!(
        resolve("Intro\n\n    {% include \"gone.md\" %}\n").unwrap(),
        Vec::<String>::new(),
        "indented code protects"
    );
    assert_eq!(
        resolve("{%raw-%}\n{% include \"gone.md\" %}\n{% endraw -%}").unwrap(),
        Vec::<String>::new(),
        "the whitespace-control raw variant protects"
    );
    assert_eq!(
        resolve("{% raw %}{% it's %}{% endraw %}{% include \"real.html\" %}").unwrap(),
        vec!["real.html".to_owned()],
        "a quote inside a raw block doesn't swallow the endraw"
    );
    // Unprotected: the span's content is scanned.
    assert_eq!(
        resolve("a `\n\n b {% include \"gone.md\" %} c ` d").unwrap(),
        vec!["gone.md".to_owned()],
        "a code span can't span a blank line"
    );
}
/// Puts a space before a `/>` that ends a tag name or a value-less
/// attribute (`<br/>` → `<br />`, `<input disabled/>` → `<input disabled
/// />`), the spelling `tl` parses (bug_0185). `tl` counts `/` as a name
/// character, so `<b/>` became an element named `b/`, never closed: the
/// rest of the document nested inside it (a `<br/>` merged the following
/// paragraphs into one). Only tag names and attribute names are touched:
/// text, comments and attribute values stay as written, and an unquoted
/// value keeps its slash, as HTML reads it (`<a href=/x/>`: the value is
/// `/x/`).
pub(crate) fn normalize_self_closing(html: &str) -> std::borrow::Cow<'_, str> {
    let bytes = html.as_bytes();
    let mut out: Option<String> = None;
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        // A comment or a `<!…>`/`<?…>` declaration: skip it whole.
        if bytes[i..].starts_with(b"<!--") {
            i = html[i + 4..]
                .find("-->")
                .map_or(bytes.len(), |end| i + 4 + end + 3);
            continue;
        }
        if !bytes.get(i + 1).is_some_and(u8::is_ascii_alphabetic) {
            i += 1;
            continue;
        }
        // A start tag: its name, then attributes, up to `>`.
        let mut j = i + 1;
        let mut in_name = true; // the tag name, or an attribute name
        while j < bytes.len() && bytes[j] != b'>' {
            match bytes[j] {
                b'/' if in_name
                    && bytes.get(j + 1) == Some(&b'>')
                    && !bytes[j - 1].is_ascii_whitespace() =>
                {
                    let out = out.get_or_insert_with(|| String::with_capacity(html.len() + 16));
                    out.push_str(&html[copied..j]);
                    out.push(' ');
                    copied = j;
                    j += 1;
                }
                byte if byte.is_ascii_whitespace() => {
                    in_name = true;
                    j += 1;
                }
                b'=' => {
                    // The value: quoted up to its quote, unquoted up to
                    // whitespace or `>` (a `/` there is part of it).
                    j += 1;
                    while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
                        j += 1;
                    }
                    match bytes.get(j) {
                        Some(&quote @ (b'"' | b'\'')) => {
                            j += 1;
                            while j < bytes.len() && bytes[j] != quote {
                                j += 1;
                            }
                            j += 1;
                        }
                        _ => {
                            while j < bytes.len()
                                && bytes[j] != b'>'
                                && !bytes[j].is_ascii_whitespace()
                            {
                                j += 1;
                            }
                        }
                    }
                    in_name = false;
                }
                _ => j += 1,
            }
        }
        i = j;
    }
    match out {
        Some(mut out) => {
            out.push_str(&html[copied..]);
            std::borrow::Cow::Owned(out)
        }
        None => std::borrow::Cow::Borrowed(html),
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_self_closing as norm;

    /// ADR 0053: all historical DAG-amplification and unbounded-filter attack
    /// payloads (`bug_0253`, `bug_0256`, `bug_0258`, `bug_0265`) are rejected
    /// at compile time — zero runtime allocation, zero fuel tricks needed.
    #[test]
    fn amplification_payloads_rejected_at_compile_time() {
        let hostile = [
            // bug_0253: lazy sequence repetition
            "{{ [1] * 100000000 }}",
            "{{ [[1] * 100000000] * 100000000 }}",
            "{{ {'a': [1] * 6000000} }}",
            // bug_0256: tojson(5E13) indent amplification
            "{{ [1] | tojson(5E13) }}",
            "{{ {'a': 1} | tojson(indent=50000000000000) }}",
            // bug_0258: container-of-strings serialization + format + join
            "{% set s = 'x' * 50000 %}{{ ([s] * 600) | json | length }}",
            "{% set s = 'x' * 50000 %}{{ ([s] * 600) | pprint | length }}",
            "{{ ('%(a)65535d' * 500) | format(a=1) | length }}",
            "{{ ['a', 'b'] | join('-') }}",
            // bug_0265: exponential tuple / string doubling via set + ~
            "{% set a = 'x' %}{% set a = a ~ a %}{{ a }}",
            "{% set a = (1, 2) %}{% set a = (a, a, a, a) %}{{ a }}",
            "{% set ns = namespace(s='x') %}{% for i in range(50) %}{% set ns.s = ns.s ~ ns.s %}{% endfor %}",
        ];
        for source in hostile {
            let mut set = TemplateSet::new();
            let err = set.add("t.html", source).expect_err(source);
            assert_eq!(
                err.kind,
                crate::tpl::TemplateErrorKind::Syntax,
                "{source}: {err}"
            );
        }
    }

    /// ADR 0053: deep expressions and deeply nested blocks fail at compile time
    /// without overflowing a 2 MB worker thread (bug_0182).
    #[test]
    fn deep_templates_rejected_safely_on_small_stack() {
        let handle = std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(|| {
                let deep = [
                    format!("{{{{ n{} }}}}", " - n".repeat(500)),
                    format!("{{{{ n{} }}}}", ".x".repeat(500)),
                    format!("{{{{ n{} }}}}", "[0]".repeat(500)),
                    format!("{{{{ {}n{} }}}}", "(".repeat(200), ")".repeat(200)),
                    format!(
                        "{}hi{}",
                        "{% if a %}".repeat(100),
                        "{% endif %}".repeat(100)
                    ),
                ];
                for source in deep {
                    let mut set = TemplateSet::new();
                    let err = set.add("t.html", &source).expect_err("must reject");
                    assert_eq!(
                        err.kind,
                        crate::tpl::TemplateErrorKind::LimitExceeded,
                        "{err}"
                    );
                }
            })
            .unwrap();
        handle.join().unwrap();
    }

    /// bug_0185: what `tl` misreads gets a space; nothing else changes.
    #[test]
    fn self_closing_tags_get_the_space_tl_needs() {
        for (html, expected) in [
            ("<p>A<br/>B</p>", "<p>A<br />B</p>"),
            (
                "<svg><rect/><g><path/></g></svg>",
                "<svg><rect /><g><path /></g></svg>",
            ),
            ("<input disabled/>", "<input disabled />"),
            (
                "<input type=\"text\" disabled/>",
                "<input type=\"text\" disabled />",
            ),
            // Already parsed right, or not a tag name / attribute name.
            ("<br />", "<br />"),
            ("<rect width=\"1\"/>", "<rect width=\"1\"/>"),
            ("<a href=/x/>link</a>", "<a href=/x/>link</a>"),
            ("<a title=\"a/>b\">x</a>", "<a title=\"a/>b\">x</a>"),
            ("<!-- <b/> -->text a/> b", "<!-- <b/> -->text a/> b"),
            ("1 </> 2 < b/>", "1 </> 2 < b/>"),
        ] {
            assert_eq!(norm(html), expected, "{html}");
        }
        assert!(matches!(
            norm("<p>plain</p>"),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    /// Every tag `tl` closes after normalizing: the second paragraph is a
    /// sibling, not nested in a `br/`.
    #[test]
    fn a_self_closing_tag_no_longer_swallows_the_document() {
        for html in [
            "<p>A<br/>B</p><p>C</p>",
            "<p>A <b/> B</p><p>C</p>",
            "<svg><rect/></svg><p>C</p>",
        ] {
            let document = super::HtmlDocument::parse(html.to_owned()).unwrap();
            let dom = document.dom();
            let tops: Vec<String> = dom
                .children()
                .iter()
                .filter_map(|handle| handle.get(dom.parser())?.as_tag())
                .map(|tag| tag.name().as_utf8_str().into_owned())
                .collect();
            assert_eq!(tops.len(), 2, "{html}: top-level tags {tops:?}");
            assert!(
                !tops.iter().any(|name| name.contains('/')),
                "{html}: {tops:?}"
            );
        }
    }

    /// The scanners are linear (review_0003 G14: they used to re-find each
    /// stop needle, or re-scan the line, per statement — a 320 KB template
    /// cost seconds to load). Asserted as *scaling*, not wall time (review_0004
    /// H09: a 2 s bound passed a quadratic rewrite at 1.25 s): 4× the input
    /// may cost at most 8× the time — linear is ~4×, quadratic ~16× — best of
    /// three runs each, so machine speed and load cancel out.
    /// review_0005 I04: each `&#` scanned to the next `;` (or the end of the
    /// text) before checking the digit bound, so a text of `&#` references
    /// without terminators decoded in O(n²) — on every render. Kept for the
    /// dependency that decodes now (ADR 0036). Scaling, not wall time: 4×
    /// the input may cost at most 8× (best of three).
    #[test]
    fn entity_decoding_stays_linear_without_terminators() {
        use std::time::{Duration, Instant};
        let best = |text: &str| {
            (0..3)
                .map(|_| {
                    let start = Instant::now();
                    std::hint::black_box(decode_text(text));
                    start.elapsed()
                })
                .min()
                .unwrap()
        };
        for (shape, unit) in [("numeric", "&#1"), ("hex", "&#x1"), ("named", "&am")] {
            let (small, large) = (best(&unit.repeat(10_000)), best(&unit.repeat(40_000)));
            assert!(
                large < small * 8 + Duration::from_millis(5),
                "decode_text scales superlinearly on {shape}: 10k {small:?}, 40k {large:?}"
            );
        }
    }

    #[test]
    fn scanners_stay_linear_on_pathological_input() {
        use std::time::{Duration, Instant};
        let path = AssetPath::from("p.md");
        let best = |text: &str, run: &dyn Fn(&str)| -> Duration {
            (0..3)
                .map(|_| {
                    let start = Instant::now();
                    run(text);
                    start.elapsed()
                })
                .min()
                .unwrap()
        };
        let resolve = |text: &str| drop(resolve_references(&path, text, false));
        let separate = |text: &str| drop(md::separate_statements(text));
        // Deeply nested, indented blocks: the dedent re-reads each body per
        // level (review_0004 H11), bounded by its depth cap.
        let nested = |count: usize| {
            let open: String = (0..count)
                .map(|depth| format!("{}{{% if a %}}\n", " ".repeat(depth % 40)))
                .collect();
            let close: String = (0..count)
                .rev()
                .map(|depth| format!("{}{{% endif %}}\n", " ".repeat(depth % 40)))
                .collect();
            format!("{open}text\n{close}")
        };
        for (shape, small, large) in [
            (
                "expressions",
                "{{ x }}\n".repeat(10_000),
                "{{ x }}\n".repeat(40_000),
            ),
            ("code spans", "`c`\n".repeat(10_000), "`c`\n".repeat(40_000)),
            (
                "own-line statements",
                "{% if a %}x{% endif %}\n".repeat(10_000),
                "{% if a %}x{% endif %}\n".repeat(40_000),
            ),
            (
                "one line of inline statements",
                "{% if a %}x{% endif %} ".repeat(10_000),
                "{% if a %}x{% endif %} ".repeat(40_000),
            ),
            (
                "deeply nested indented blocks",
                nested(1_000),
                nested(4_000),
            ),
            (
                "raw blocks without an end",
                "{% raw %}{{ ".repeat(10_000),
                "{% raw %}{{ ".repeat(40_000),
            ),
            (
                "an unclosed tag",
                format!("{{{{ {}", "\"a\" ".repeat(10_000)),
                format!("{{{{ {}", "\"a\" ".repeat(40_000)),
            ),
        ] {
            for (scanner, run) in [
                ("resolve_references", &resolve as &dyn Fn(&str)),
                ("separate_statements", &separate),
            ] {
                let (small_time, large_time) = (best(&small, run), best(&large, run));
                assert!(
                    large_time < small_time * 8 + Duration::from_millis(20),
                    "{scanner} scales superlinearly on {shape}: 10k {small_time:?}, 40k {large_time:?}"
                );
            }
        }
    }

    use super::*;
    use proptest::prelude::*;

    /// Text dense in markup characters and entity look-alikes (`&lt;`
    /// typed as text), plus arbitrary characters.
    const MARKUP_TEXT: &str = "(?s)(&lt;|&gt;|&amp;|&quot;|&#39;|[<>&\"';# a-z]|.){0,24}";

    /// References resolve like URLs from the template's directory and are
    /// rewritten to the resolved path; other tags and text stay as written.
    #[test]
    fn references_resolve_relative_to_the_template() {
        let path = AssetPath::parse("ui/pages/main.html").clone_owned();
        let source = r#"{% extends "base.html" %}{%- include '../lib/ui.html' -%}
{% include "/shared/foot.html" %}{% if include %}{{ "include" }}{% endif %}{% block x %}{% endblock %}"#;
        let (out, references) = resolve_references(&path, source, false).unwrap();
        assert_eq!(
            references
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            ["ui/pages/base.html", "ui/lib/ui.html", "shared/foot.html"]
        );
        assert_eq!(
            out,
            r#"{% extends "ui/pages/base.html" %}{%- include 'ui/lib/ui.html' -%}
{% include "shared/foot.html" %}{% if include %}{{ "include" }}{% endif %}{% block x %}{% endblock %}"#
        );
        let embedded = AssetPath::parse("embedded://app/ui/main.html").clone_owned();
        let (_, references) =
            resolve_references(&embedded, r#"{% include "part.html" %}"#, false).unwrap();
        assert_eq!(references[0].to_string(), "embedded://app/ui/part.html");
    }

    /// The scanner's edge cases: an unmatched backtick run is text (it
    /// used to skip to EOF, dropping later includes), a fence at the
    /// file's start closes (it never did), and a `"{#"` inside a Tera
    /// string — in a tag or an expression — is not a comment (it
    /// swallowed everything to the next `#}` or to EOF).
    #[test]
    fn scanner_edge_cases_keep_later_references() {
        let markdown = AssetPath::parse("main.md").clone_owned();
        let (_, references) =
            resolve_references(&markdown, "It`s here\n{% include \"a.md\" %}\n", false).unwrap();
        assert_eq!(references.len(), 1);

        let (_, references) = resolve_references(
            &markdown,
            "```rust\nx\n```\n{% include \"a.md\" %}\n",
            false,
        )
        .unwrap();
        assert_eq!(references.len(), 1);

        let html = AssetPath::parse("main.html").clone_owned();
        let (out, references) = resolve_references(
            &html,
            "{% set x = \"{#\" %}\n{% include \"a.html\" %}\n",
            false,
        )
        .unwrap();
        assert_eq!(references.len(), 1);
        assert!(out.contains("x = \"{#\""), "the tag is verbatim: {out}");

        let (out, references) = resolve_references(
            &html,
            "{% include \"a.html\" %}{{ \"{#\" }}{% include \"b.html\" %}\n",
            false,
        )
        .unwrap();
        assert_eq!(references.len(), 2, "{references:?}");
        assert!(out.contains("{{ \"{#\" }}"), "{out}");
    }

    /// Each of the five references Tera's autoescaping emits decodes to its
    /// character. Catches a dropped or misspelled entry (e.g. `&#x27;`
    /// instead of `&#39;`), which would show raw entities in the UI.
    #[test]
    fn decodes_the_five_escapes() {
        assert_eq!(
            decode_text("&lt;b&gt; &quot;x&quot; &#39;y&#39; &amp;"),
            "<b> \"x\" 'y' &"
        );
    }

    /// Decoding undoes exactly one level of escaping: an escaped entity
    /// (`&amp;lt;`, what Tera emits for a literal `&lt;`) becomes the entity
    /// text, not the character. Catches decoding `&amp;` before the others
    /// (or decoding repeatedly), which turns authored `&lt;` into `<`.
    #[test]
    fn decodes_one_level_only() {
        for decode in [decode_text, decode_attribute] {
            assert_eq!(decode("&amp;lt;"), "&lt;");
            assert_eq!(decode("&amp;amp;"), "&amp;");
            assert_eq!(decode("&amp;quot;&amp;#39;"), "&quot;&#39;");
        }
    }

    /// Known references decode; unknown ones stay verbatim; the spec's
    /// legacy forms decode without `;` in text but not where an attribute
    /// value continues with an alphanumeric or `=` (ADR 0036; Chrome agrees,
    /// the `text_props` vector). The one-level rule keeps a partial decode
    /// from re-decoding (`&amp;nbsp;` reads `&nbsp;`, not the space).
    #[test]
    fn references_decode_as_the_spec_says() {
        // (input, as text, as an attribute value)
        for (input, text, attribute) in [
            ("&nbsp;", "\u{a0}", "\u{a0}"),
            ("&#169;", "©", "©"),
            ("&#x3C;", "<", "<"),
            ("&NotEqualTilde;", "\u{2242}\u{338}", "\u{2242}\u{338}"), // two code points
            ("a & b", "a & b", "a & b"),
            ("&unknown;", "&unknown;", "&unknown;"),
            ("&;", "&;", "&;"),
            // Legacy names without `;`: decoded, except in an attribute
            // where an alphanumeric or `=` follows.
            ("&lt", "<", "<"),
            ("&copy2", "©2", "&copy2"),
            ("?a=1&copy=2", "?a=1©=2", "?a=1&copy=2"),
            ("&notit;", "¬it;", "&notit;"),
            // Numeric references without `;` decode in both.
            ("&#39", "'", "'"),
            // Invalid code points read U+FFFD (0, surrogates, past the top).
            ("&#0;", "\u{FFFD}", "\u{FFFD}"),
            ("&#xD800;", "\u{FFFD}", "\u{FFFD}"),
            ("&#x110000;", "\u{FFFD}", "\u{FFFD}"),
            // The C1 controls read their Windows-1252 replacements.
            ("&#151;", "\u{2014}", "\u{2014}"),
            // Digits only: a sign is no reference.
            ("&#+65;", "&#+65;", "&#+65;"),
            ("&#x41;&#66;", "AB", "AB"),
        ] {
            assert_eq!(decode_text(input), text, "text {input:?}");
            assert_eq!(decode_attribute(input), attribute, "attribute {input:?}");
        }
    }

    /// Nothing to decode borrows: most values (class names, ids, text)
    /// have no `&`.
    #[test]
    fn decoding_borrows_without_references() {
        assert!(matches!(decode_text("plain text"), Cow::Borrowed(_)));
        assert!(matches!(decode_attribute("card wide"), Cow::Borrowed(_)));
    }

    /// Output past `max_output_bytes` fails the render, at the write that
    /// crosses it (bug_0220). Step limits and call-depth limits bound work too.
    #[test]
    fn rendered_output_is_bounded() {
        let template = |source: &str, limits: RenderLimits| {
            let mut set = TemplateSet::new();
            set.add("t.html", source).unwrap();
            HtmlTemplate {
                set,
                name: "t.html".to_owned(),
                limits,
                autoescape: true,
            }
        };
        let high_steps = RenderLimits {
            max_steps: 50_000_000,
            max_output_bytes: MAX_RENDERED_BYTES,
            max_depth: 32,
        };
        let loops = |n: usize| {
            template(
                &format!(
                    "{{% for i in range({n}) %}}{{% for j in range({n}) %}}xxxx{{% endfor %}}{{% endfor %}}"
                ),
                high_steps,
            )
        };
        // 4 × 2 100² = 17.6 MB.
        let err = loops(2100)
            .render_source(&TemplateContext::new())
            .expect_err("over the limit");
        assert_eq!(err.kind, crate::tpl::TemplateErrorKind::LimitExceeded);
        assert!(err.to_string().contains("max_output_bytes"), "{err}");
        // 4 × 2 000² = 16 MB, just under 16 MiB.
        let ok = loops(2000).render_source(&TemplateContext::new()).unwrap();
        assert_eq!(ok.len(), 16_000_000);
        // Step limit stops a tight loop quickly.
        let err = template(
            "{% for i in range(1000000) %}x{% endfor %}",
            RenderLimits {
                max_steps: 500,
                ..RenderLimits::default()
            },
        )
        .render_source(&TemplateContext::new())
        .expect_err("over step limit");
        assert_eq!(err.kind, crate::tpl::TemplateErrorKind::LimitExceeded);
        // Other errors stay what they were.
        let err = template("{{ missing }}", RenderLimits::default())
            .render_source(&TemplateContext::new())
            .expect_err("undefined");
        assert_eq!(err.kind, crate::tpl::TemplateErrorKind::Undefined);
    }

    /// Concatenated text of every raw node in `document`, decoded.
    fn decoded_text(document: &HtmlDocument) -> String {
        let dom = document.dom();
        dom.nodes()
            .iter()
            .filter_map(|node| match node {
                tl::Node::Raw(text) => Some(decode_text(text.as_utf8_str()).into_owned()),
                _ => None,
            })
            .collect()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(128))]

        /// Any string from a template variable (`.html` name → autoescaping)
        /// reads back verbatim after `tl` parsing and `decode_text`.
        #[test]
        fn rendered_variables_round_trip(s in MARKUP_TEXT) {
            let mut set = TemplateSet::new();
            set.add("t.html", "<p>{{ s }}</p>").unwrap();
            let template = HtmlTemplate {
                set,
                name: "t.html".to_owned(),
                limits: RenderLimits::default(),
                autoescape: true,
            };
            let context = TemplateContext::new().with("s", &s);
            let document = template.render(&context).unwrap();
            prop_assert_eq!(document.dom().query_selector("p").unwrap().count(), 1);
            prop_assert_eq!(decoded_text(&document), s);
        }

        /// Arbitrary strings passed through `json(v=s)` and `obj | json`
        /// survive HTML escaping + `decode_text` + `serde_json::from_str`.
        #[test]
        fn json_output_round_trips_proptest(s in MARKUP_TEXT) {
            let mut set = TemplateSet::new();
            set.add("t.html", "{{ json(v=s) }}").unwrap();
            let template = HtmlTemplate {
                set,
                name: "t.html".to_owned(),
                limits: RenderLimits::default(),
                autoescape: true,
            };
            let context = TemplateContext::new().with("s", &s);
            let html = template.render_source(&context).unwrap();
            let decoded = decode_text(&html);
            let parsed = parse_attribute_json(&decoded).unwrap();
            prop_assert_eq!(parsed["v"].as_str(), Some(s.as_str()));
        }
    }

    /// The DOM outline indents each level by two spaces, skips blank text
    /// (formatting whitespace between tags), quotes text, and shows a
    /// translated element's translation (or error) instead of its children.
    #[test]
    fn outline_size_is_bounded() {
        let limit = MAX_OUTLINE_BYTES + OUTLINE_TRUNCATED.len();
        // Deep (2 × 20 000² / 2 = 400 MB of indent unbounded, bug_0244),
        // wide, and one long line cut inside a multi-byte character.
        for source in [
            "<b>".repeat(20_000),
            "<i></i>".repeat(600_000),
            format!("<p>x{}</p>", "é".repeat(MAX_OUTLINE_BYTES)),
        ] {
            let outline = HtmlDocument::parse(source)
                .unwrap()
                .outline(&LocalizedText::default());
            assert!(outline.len() <= limit, "{} bytes", outline.len());
            assert!(outline.ends_with(OUTLINE_TRUNCATED));
        }
        // An outline that fits has no note.
        let outline = HtmlDocument::parse("<p>short</p>".to_owned())
            .unwrap()
            .outline(&LocalizedText::default());
        assert_eq!(outline, "p\n  \"short\"\n");
    }

    #[test]
    fn outline_indents_levels_and_shows_translations() {
        let document = HtmlDocument::parse(
            "<div class=\"a\">\n  <p>Hi <b>there</b></p>\n  <p data-l10n-id=\"t\">x</p>\n  <p data-l10n-id=\"e\">y</p>\n</div>".to_owned(),
        )
        .unwrap();
        let paragraphs: Vec<tl::NodeHandle> = document.dom().query_selector("p").unwrap().collect();
        let mut localized = LocalizedText::default();
        localized
            .0
            .insert(paragraphs[1], Ok("Translated".to_owned()));
        localized.0.insert(paragraphs[2], Err("missing".to_owned()));
        let expected = "\
div class=\"a\"
  p
    \"Hi\"
    b
      \"there\"
  p data-l10n-id=\"t\"
    l10n \"Translated\"
  p data-l10n-id=\"e\"
    l10n error: missing
";
        assert_eq!(document.outline(&localized), expected);
    }

    /// `aria-*` (and every other) attribute shows verbatim in the outline:
    /// the debug view surfaces accessibility attributes without the
    /// pipeline interpreting them. (Attribute order in `tl` is a map
    /// iteration, so assert per attribute, not on the whole line.)
    #[test]
    fn outline_shows_aria_attributes() {
        let document = HtmlDocument::parse(
            "<button aria-label=\"Close\" aria-disabled=\"true\" data-on-click=\"close\">X</button>"
                .to_owned(),
        )
        .unwrap();
        let outline = document.outline(&LocalizedText::default());
        let line = outline.lines().next().unwrap();
        assert!(line.starts_with("button"), "{line}");
        assert!(line.contains("aria-label=\"Close\""), "{line}");
        assert!(line.contains("aria-disabled=\"true\""), "{line}");
        assert!(line.contains("data-on-click=\"close\""), "{line}");
        assert_eq!(outline.lines().nth(1).unwrap(), "  \"X\"");
    }

    /// Error messages include every `source()` in the chain (Tera puts the
    /// useful detail — the missing variable — in a source).
    #[test]
    fn error_chain_includes_all_sources() {
        #[derive(Debug)]
        struct Layer(&'static str, Option<Box<Layer>>);
        impl std::fmt::Display for Layer {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.0)
            }
        }
        impl std::error::Error for Layer {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                self.1.as_deref().map(|layer| layer as _)
            }
        }
        let error = Layer(
            "render failed",
            Some(Box::new(Layer(
                "in t.html",
                Some(Box::new(Layer("unknown variable `x`", None))),
            ))),
        );
        assert_eq!(
            error_chain(&error),
            "render failed: in t.html: unknown variable `x`"
        );
    }

    /// Comments, raw blocks and — in Markdown — fenced code blocks and
    /// inline code spans protect their content: an include inside them is
    /// copied verbatim and not resolved (a commented-out include of a
    /// deleted file must not fail the load; bug_0067). In an `.html` file
    /// backticks are text: an include between them is still a reference.
    #[test]
    fn comments_raw_and_code_are_not_references() {
        let markdown = AssetPath::parse("page.md").clone_owned();
        for source in [
            r#"{# {%- include "gone.html" -%} #}"#,
            r#"{% raw %}{% include "gone.html" %}{% endraw %}"#,
            "```html\n{% include \"gone.html\" %}\n```",
            r#"`{% include "gone.html" %}`"#,
        ] {
            let (out, references) = resolve_references(&markdown, source, false).unwrap();
            assert!(references.is_empty(), "{source:?}: {references:?}");
            assert_eq!(out, source, "{source:?}: rewritten");
        }
        let html = AssetPath::parse("page.html").clone_owned();
        let (_, references) =
            resolve_references(&html, r#"`{% include "part.html" %}`"#, false).unwrap();
        assert_eq!(references.len(), 1, "{references:?}");
    }

    /// Regression (found by the `md` fuzz target): an unclosed `{%` inside an
    /// unclosed `{% raw %}` (including trailing multi-byte UTF-8 or `{%}`) used
    /// to slice `source[at + 2..source.len() - 2]` and panic on an inverted
    /// range or mid-character boundary.
    #[test]
    fn unclosed_raw_tag_does_not_panic() {
        let md = AssetPath::parse("page.md").clone_owned();
        for source in [
            "{% raw %}{%",
            "{% raw %}{%\n",
            "{% raw %}{% \u{FFFD}",
            "{% raw %}{%}",
            "{% raw %}{% foo \u{1F600}",
            "{#}",
        ] {
            let (out, references) = resolve_references(&md, source, false).unwrap();
            assert!(references.is_empty(), "{source:?}: {references:?}");
            assert_eq!(out, source, "{source:?}: rewritten");
        }
        // `{% {% endraw %}` still closes the raw block so later includes resolve.
        let src = r#"{% raw %}{% {% endraw %}{% include "part.md" %}"#;
        let (_, refs) = resolve_references(&md, src, false).unwrap();
        assert_eq!(refs.len(), 1, "{refs:?}");
    }
}
/// bug_0087: an include escaping the asset root is refused unless the
/// app's `AssetPlugin::unapproved_path_mode` is `Allow`.
#[test]
fn includes_outside_the_root_follow_the_unapproved_mode() {
    let path = AssetPath::from("pages/page.html");
    let source = r#"{% include "../../outside.html" %}"#;
    assert!(resolve_references(&path, source, false).is_err());
    let (out, references) = resolve_references(&path, source, true).unwrap();
    assert_eq!(references.len(), 1, "{references:?}");
    assert!(references[0].is_unapproved(), "{out}");
}
