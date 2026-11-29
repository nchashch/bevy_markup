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
#[path = "../testing/unit/template.rs"]
mod tests;
