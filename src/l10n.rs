//! Fluent localization of HTML via `data-l10n-id` / `data-l10n-args`, the
//! attribute convention from Fluent's DOM bindings (`fluent-dom`):
//!
//! ```html
//! <h1 data-l10n-id="inventory-title">Inventory</h1>
//! <p data-l10n-id="hp-status" data-l10n-args='{"hp": 7, "max": 10}'></p>
//! ```
//!
//! Any element with `data-l10n-id` (block, container or inline) gets the
//! message's formatted value as its content, replacing its children; its own
//! content is the fallback when the message is missing or no [`ActiveLocale`]
//! is set. `data-l10n-args` is a JSON object of Fluent variables (numbers stay
//! numbers, so plural selectors work). Build it with the `json` filter the
//! crate registers on its MiniJinja environment, which prints a value as JSON
//! with its strings escaped — a map literal,
//! `data-l10n-args='{{ {"name": player, "coins": coins} | json }}'`, or a whole
//! map from one variable, `data-l10n-args='{{ args | json }}'`. Don't splice a
//! value into hand-written JSON (`'{"name": "{{ player }}"}'`): a value
//! holding `"` then adds arguments of its own.
//!
//! Translations are markup, like fluent-dom's "DOM overlays": a value may
//! contain inline elements (`Press <kbd>Ctrl</kbd>…`), styled by the CSS like
//! document elements. In `.ftl` values write a literal `<`/`&` as
//! `&lt;`/`&amp;` and a literal `{`/`}` as `{"{"}`/`{"}"}`.
//!
//! Named elements keep the source's attributes while translators own the
//! text and word order: a translation's `<b data-l10n-name="who">Ada</b>` is
//! styled as the translated element's own `data-l10n-name="who"` descendant
//! (its tag, `id` and classes). Each source element can be used once; a name
//! with no unused source element of the same tag is plain text.
//!
//! ```html
//! <p data-l10n-id="meet">Meet <b data-l10n-name="who" class="hero"></b>.</p>
//! ```
//!
//! Deliberate differences from fluent-dom (verified against it by the
//! `fluent_oracle` test vectors): translation markup isn't sanitized —
//! nested elements, `class`/`id` and non-text-level elements in a translation
//! are kept and styled (Bevy UI has no scripts or links to protect); string
//! args are HTML-escaped before formatting, so values like `Ada <The Brave>`
//! stay text; and numbers format as fluent-rs does (`1234.5`, no locale
//! grouping like `1,234.5`).
//!
//! # Locale bundles
//!
//! Messages come from a `*.ftl.ron` bundle ([`LocaleBundle`]): a manifest
//! naming the locale and its FTL resources, registered by
//! [`BevyMarkupPlugin`](crate::BevyMarkupPlugin):
//!
//! ```ron
//! (
//!     locale: "en-US",
//!     resources: ["ui.ftl"],
//! )
//! ```
//!
//! Resource paths resolve relative to the manifest (like a URL: `../ui.ftl`
//! from the asset root, `/ui/ui.ftl` from the asset root) and are read as
//! dependencies, so Bevy's file watcher reloads every bundle that uses an
//! edited `.ftl` file (a manual `AssetServer::reload` must name the bundle).
//! A resource with syntax errors still loads — Fluent keeps its valid
//! messages — with the errors logged.
//!
//! # Markdown values
//!
//! The manifest's `markdown: bool` opts the bundle's message values into
//! Markdown (ADR 0014): each message's pattern converts to HTML once, at
//! bundle load (ADR 0020's per-message cache — the formatted arguments
//! substitute into the cached HTML; messages with select expressions,
//! adjacent placeables, term/message references, or a value whose marker
//! would land in a link destination, convert per frame), CommonMark +
//! tables/strikethrough/task lists/footnotes. Off by default — HTML-authored
//! bundles must not flip it (Markdown would read their literal `+`/`-`/`#`
//! line starts as syntax). Note the interplay: string args are HTML-escaped
//! (they can't inject markup) but their characters are still Markdown, so a
//! value like `{{ name }} is here` would emphasize a name that starts with
//! `*`. FTL continuation lines are indented (FTL syntax), so a Markdown
//! list starts at two spaces.
//!
//! ```ron
//! (
//!     locale: "en-US",
//!     resources: ["journal.ftl"],
//!     markdown: true,
//! )
//! ```

use bevy::asset::{AssetLoader, LoadContext, io::Reader};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use fluent::{FluentArgs, FluentResource, bundle::FluentBundle, memoizer::MemoizerKind};
use serde::Deserialize;
use std::{borrow::Borrow, ops::Deref, sync::Arc};
use unic_langid::LanguageIdentifier;

use crate::html::RenderedHtml;
use crate::md;
use crate::template::decode_attribute;

/// The Fluent resources of one locale, loaded from a `*.ftl.ron` manifest
/// (see the [locale bundles](self#locale-bundles) section). Use it via
/// [`ActiveLocale`]. The manifest's `markdown: bool` (default off) opts the
/// bundle's message values into Markdown: the formatted value converts to
/// HTML (`md::to_html`) before the walk parses it as markup — cached per
/// message (ADR 0020 Decision 3), so the conversion runs once per load.
#[derive(Asset, Clone, TypePath)]
pub struct LocaleBundle(Arc<BundleState>);

/// A [`FluentBundle`] over shared resources: an asset must be `Send + Sync`,
/// so the concurrent memoizer.
type ConcurrentBundle = fluent::concurrent::FluentBundle<Arc<FluentResource>>;

impl Deref for LocaleBundle {
    type Target = ConcurrentBundle;

    fn deref(&self) -> &Self::Target {
        &self.0.bundle
    }
}

/// ADR 0020 Decision 3: `markdown: true` messages' patterns pre-convert at
/// bundle load — each placeable becomes a `\u{2}index\u{3}` marker, the
/// pattern converts to HTML once, and every frame substitutes the formatted
/// arguments into the cached HTML. Messages with selectors, or with two
/// placeables and no text between them (their formatted values can't be
/// split apart textually), convert per frame instead.
struct BundleState {
    bundle: ConcurrentBundle,
    markdown: Option<MarkdownCache>,
}

#[derive(Default)]
struct MarkdownCache {
    messages: HashMap<String, MarkdownEntry>,
}

struct MarkdownEntry {
    /// The converted HTML, with `\u{2}index\u{3}` markers at the
    /// placeables.
    html: String,
    /// The pattern's literal text runs: `parts[0]` before the first
    /// placeable, `parts[k]` between placeables, `parts[n]` after the last.
    parts: Vec<String>,
}

/// The marker that stands for placeable `index` in a cached pattern.
fn marker(index: usize) -> String {
    format!("\u{2}{index}\u{3}")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocaleBundleDescriptor {
    locale: LanguageIdentifier,
    resources: Vec<String>,
    /// Message values are Markdown (ADR 0014). Default: plain HTML markup.
    #[serde(default)]
    markdown: bool,
}

#[derive(Default, TypePath)]
pub(crate) struct LocaleBundleLoader {
    /// The app's `AssetPlugin::unapproved_path_mode` is `Allow`
    /// (bug_0087).
    pub(crate) allow_unapproved: bool,
}

impl AssetLoader for LocaleBundleLoader {
    type Asset = LocaleBundle;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &(),
        load_context: &mut LoadContext<'_>,
    ) -> Result<LocaleBundle, BevyError> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let manifest: LocaleBundleDescriptor = ron::de::from_bytes(&bytes)?;

        let mut bundle = ConcurrentBundle::new_concurrent(vec![manifest.locale]);
        let mut sources = Vec::new();
        // A path listed twice is read once: repeating it only re-parsed the
        // file and warned about every message id as a duplicate (review_0003
        // G22).
        let mut seen = std::collections::HashSet::new();
        for name in manifest.resources {
            let path = load_context.path().resolve_embed_str(&name)?;
            if !seen.insert(path.clone()) {
                continue;
            }
            if crate::template::is_remote(&path) {
                return Err(format!("resource names a remote source: {name}").into());
            }
            // `read_asset_bytes` skips Bevy's own unapproved-path check:
            // enforce the app's `AssetPlugin::unapproved_path_mode`
            // (bug_0087; `Deny` refuses like `Forbid` — a resource can't
            // ask for `override_unapproved`).
            if path.is_unapproved() && !self.allow_unapproved {
                return Err(format!("resource escapes the asset root: {name}").into());
            }
            // Reading through the load context makes each `.ftl` a
            // dependency of the bundle: with Bevy's file watcher, editing one
            // reloads every bundle that uses it.
            let bytes = load_context.read_asset_bytes(path.clone()).await?;
            let source = String::from_utf8(bytes)?;
            // ADR 0045: FTL is untrusted, and fluent-syntax (0.12) panics or
            // overflows its stack on some resources (UPSTREAM U1, U2): those
            // are refused before it parses them.
            crate::ftl_check::check(&source).map_err(|err| format!("`{path}`: {err}"))?;
            // A resource with syntax errors still loads: Fluent keeps its
            // valid messages and the errors name the broken ones.
            let resource = match FluentResource::try_new(source.clone()) {
                Ok(resource) => resource,
                Err((resource, errors)) => {
                    for error in errors {
                        error!("parsing `{path}`: {error}");
                    }
                    resource
                }
            };
            sources.push(source);
            // Duplicate message ids across resources: the earlier one wins.
            if let Err(errors) = bundle.add_resource(Arc::new(resource)) {
                for error in errors {
                    warn!("adding `{path}`: {error}");
                }
            }
        }
        Ok(LocaleBundle(Arc::new(BundleState {
            bundle,
            markdown: manifest.markdown.then(|| markdown_cache(&sources)),
        })))
    }

    fn extensions(&self) -> &[&str] {
        &["ftl.ron"]
    }
}

/// The [`LocaleBundle`] that `data-l10n-id` attributes resolve against.
/// `None` (the default): no localization, elements show their own content.
/// Set a different handle to switch language; every `HtmlUi` re-localizes
/// once the bundle is loaded, so preload bundles you'll switch to.
#[derive(Resource, Default, Clone, Debug, Reflect)]
#[reflect(Resource, Default)]
pub struct ActiveLocale(pub Option<Handle<LocaleBundle>>);

impl ActiveLocale {
    pub fn new(bundle: Handle<LocaleBundle>) -> Self {
        Self(Some(bundle))
    }

    /// Switches to `bundle`.
    pub fn set(&mut self, bundle: Handle<LocaleBundle>) {
        self.0 = Some(bundle);
    }
}

/// Translations for an `HtmlUi`'s `data-l10n-id` elements (`Err` holds why a
/// lookup failed). Maintained by
/// [`HtmlUiSystems::Localize`](crate::HtmlUiSystems::Localize); see
/// [`HtmlDocument::outline`](crate::template::HtmlDocument::outline) to inspect it.
#[derive(Component, Default)]
pub struct LocalizedText(pub(crate) HashMap<tl::NodeHandle, Result<String, String>>);

#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn localize(
    mut events: MessageReader<AssetEvent<LocaleBundle>>,
    locale: Res<ActiveLocale>,
    bundles: Res<Assets<LocaleBundle>>,
    mut views: Query<(Ref<RenderedHtml>, &mut LocalizedText)>,
) {
    let Some(handle) = &locale.0 else {
        events.clear();
        if locale.is_changed() {
            for (_, mut localized) in &mut views {
                if !localized.0.is_empty() {
                    localized.0.clear();
                }
            }
        }
        return;
    };
    // `.fold`, not `.any`: the iterator consumes events one at a time —
    // `.any` stops at the first match, leaving a second matching event
    // (Modified then LoadedWithDependencies on a hot reload) to re-serve
    // next frame with an extra re-resolve and rebuild.
    let bundle_ready = events.read().fold(false, |ready, event| {
        ready
            || match event {
                AssetEvent::LoadedWithDependencies { id } | AssetEvent::Modified { id } => {
                    *id == handle.id()
                }
                _ => false,
            }
    });
    // Not loaded (yet, or ever — a failed asset emits no event): its load
    // event triggers localization. A render that changed meanwhile must
    // not inherit the previous document's translations (they key on the
    // old DOM's handles and would land on the wrong elements): drop them,
    // the elements show their fallback content until the bundle arrives.
    let Some(bundle) = bundles.get(handle) else {
        for (rendered, mut localized) in &mut views {
            if rendered.is_changed() {
                localized.0.clear();
            }
        }
        return;
    };
    for (rendered, mut localized) in &mut views {
        if !bundle_ready && !rendered.is_changed() && !locale.is_changed() {
            continue;
        }
        let RenderedHtml::Ready(document) = &*rendered else {
            continue;
        };
        localized.0 = resolve_all(document.dom(), &bundle.0.bundle, bundle.0.markdown.as_ref());
    }
}

/// Resolves every `data-l10n-id` element in `dom` against `bundle`. With
/// the Markdown cache (ADR 0020 Decision 3), each value substitutes its
/// formatted arguments into the message's pre-converted HTML; without it,
/// each formatted value converts to HTML (`md::to_html`).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn resolve_all(
    dom: &tl::VDom,
    bundle: &ConcurrentBundle,
    markdown: Option<&MarkdownCache>,
) -> HashMap<tl::NodeHandle, Result<String, String>> {
    let parser = dom.parser();
    let mut out = HashMap::default();
    let mut stack: Vec<tl::NodeHandle> = dom.children().to_vec();
    while let Some(handle) = stack.pop() {
        let Some(tl::Node::Tag(tag)) = handle.get(parser) else {
            continue;
        };
        let attributes = tag.attributes();
        match attributes.get("data-l10n-id").flatten() {
            Some(id) => {
                let args = attributes.get("data-l10n-args").flatten();
                let id = decode_attribute(id.as_utf8_str()).into_owned();
                let args = args.map(|args| decode_attribute(args.as_utf8_str()));
                let text = translate(bundle, &id, args.as_deref());
                out.insert(
                    handle,
                    match markdown.and_then(|cache| cache.messages.get(&id)) {
                        Some(entry) => {
                            // The cache is an accelerator: a text that
                            // doesn't split (an argument swallowing a
                            // literal part) falls back to converting the
                            // formatted text per value.
                            text.and_then(|text| {
                                substitute(entry, &text).map_or_else(
                                    || markdown_per_value(bundle, &id, args.as_deref()),
                                    Ok,
                                )
                            })
                        }
                        None if markdown.is_some() => {
                            text.and_then(|_| markdown_per_value(bundle, &id, args.as_deref()))
                        }
                        None => text,
                    },
                );
            }
            // Translated elements replace their children, so only descend
            // into untranslated ones.
            None => stack.extend(tag.children().top().iter().copied()),
        }
    }
    out
}

pub(crate) fn translate<R, M>(
    bundle: &FluentBundle<R, M>,
    id: &str,
    args_json: Option<&str>,
) -> Result<String, String>
where
    R: Borrow<FluentResource>,
    M: MemoizerKind,
{
    translate_with(bundle, id, args_json, false)
}

/// A `markdown: true` message the cache can't take, converted per value:
/// the formatted text goes through pulldown, so the string arguments'
/// characters must not be Markdown. They are escaped by `parse_args`
/// (HTML: an arg's `<a … data-on-click>` stays text, review_0003 G01)
/// *and* made inert (`inert_markdown`: an arg's `[x](url)` or `![x](p)`
/// became a real link or image here while the cached path showed it as
/// text, review_0004 H03); the stand-ins are restored after conversion.
fn markdown_per_value<R, M>(
    bundle: &FluentBundle<R, M>,
    id: &str,
    args_json: Option<&str>,
) -> Result<String, String>
where
    R: Borrow<FluentResource>,
    M: MemoizerKind,
{
    translate_with(bundle, id, args_json, true).map(|text| restore_inert(&md::to_html(&text)))
}

/// The first Private Use Area code point of the stand-ins: an inert
/// ASCII character `c` is carried through the conversion as
/// `INERT_BASE + c`, which means nothing to Markdown in text or code.
const INERT_BASE: u32 = 0xF700;

/// The characters a string argument must not contribute as Markdown:
/// ASCII punctuation (links, images, emphasis, code, headings, lists,
/// tables, footnotes, escapes) and line breaks (block structure). `&`,
/// `<`, `>`, `"` and `'` are left to `escape_html`, whose entities need
/// their `&#;` — and restoring a stand-in to one of those would forge
/// markup.
fn is_inert(c: char) -> bool {
    (c.is_ascii_punctuation() && !matches!(c, '&' | '<' | '>' | '"' | '\''))
        || matches!(c, '\n' | '\r' | '\t')
}

/// `text` with its Markdown-significant characters swapped for their
/// stand-ins — unless it is shaped like a Fluent identifier (letters,
/// digits, `-`, `_`, starting with a letter): such a value may be a
/// select's variant key (`[two-handed]`), which a swapped `-` would no
/// longer match, and it can't start a link, image, list or heading.
fn inert_markdown(text: &str) -> String {
    let identifier = text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if identifier {
        return text.to_owned();
    }
    text.chars()
        .map(|c| {
            if is_inert(c) {
                char::from_u32(INERT_BASE + c as u32).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

/// The converted HTML with the stand-ins back as their characters. Only
/// stand-ins of inert characters are restored: a value carrying, say,
/// the stand-in of `<` keeps it as that private-use character.
fn restore_inert(html: &str) -> String {
    html.chars()
        .map(|c| {
            let original = (c as u32)
                .checked_sub(INERT_BASE)
                .and_then(char::from_u32)
                .filter(|original| original.is_ascii() && is_inert(*original));
            original.unwrap_or(c)
        })
        .collect()
}

fn translate_with<R, M>(
    bundle: &FluentBundle<R, M>,
    id: &str,
    args_json: Option<&str>,
    inert: bool,
) -> Result<String, String>
where
    R: Borrow<FluentResource>,
    M: MemoizerKind,
{
    let message = bundle
        .get_message(id)
        .ok_or_else(|| format!("missing message `{id}`"))?;
    let pattern = message
        .value()
        .ok_or_else(|| format!("message `{id}` has no value"))?;

    let args = args_json
        .map(|json| parse_args(json, inert).map_err(|err| format!("`{id}` data-l10n-args: {err}")))
        .transpose()?;

    let mut errors = Vec::new();
    let text = bundle.format_pattern(pattern, args.as_ref(), &mut errors);
    if let Some(err) = errors.first() {
        return Err(format!("formatting `{id}`: {err}"));
    }
    // Drop the Unicode bidi isolation marks Fluent wraps placeables in; the
    // bundle is shared behind an `Arc`, so `set_use_isolating` isn't reachable.
    Ok(text
        .chars()
        .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
        .collect())
}

/// Fuzzing entry (ADR 0020's `markdown: true` path, exercised by
/// `fuzz::translate`): the cache is built from the same source, and the
/// formatted value substitutes into it — never panics, errors are values.
#[cfg(feature = "fuzzing")]
pub(crate) fn markdown_fuzz(ftl: &str, id: &str, args_json: &str) -> Option<String> {
    // As the loader: checked before fluent-syntax parses it (ADR 0045).
    crate::ftl_check::check(ftl).ok()?;
    let cache = markdown_cache(&[ftl.to_owned()]);
    let entry = cache.messages.get(id)?;
    let text = translate_markdown_value(ftl, id, args_json)?;
    substitute(entry, &text)
}

/// The `markdown: true` per-frame path, split out for the fuzz harness:
/// format the message against a plain (non-markdown) bundle, then
/// substitute into the cache — the same text the real bundle produces.
#[cfg(feature = "fuzzing")]
fn translate_markdown_value(ftl: &str, id: &str, args_json: &str) -> Option<String> {
    crate::ftl_check::check(ftl).ok()?;
    let resource = fluent::FluentResource::try_new(ftl.to_owned()).ok()?;
    let locale: unic_langid::LanguageIdentifier = "en".parse().ok()?;
    let mut bundle = fluent::concurrent::FluentBundle::new_concurrent(vec![locale]);
    bundle.add_resource(resource).ok()?;
    translate(&bundle, id, Some(args_json)).ok()
}

/// Substitutes the formatted arguments into a cached pattern's HTML. The
/// cached `parts` are the pattern's `n + 1` literal runs (empty at the
/// edges when the pattern starts or ends with a placeable; multi-line
/// runs joined): `text` must be `parts[0]`, then each placeable's
/// formatted value (bidi isolation marks stripped), then the next part,
/// and so on — the first part anchors the text's start, the last its
/// end. Each gap replaces its `\u{2}index\u{3}` marker verbatim (the
/// values were escaped by `parse_args`; ADR 0020's Decision 4). `None`:
/// the text doesn't split (a part moved or vanished) — the caller
/// converts the formatted text directly instead.
fn substitute(entry: &MarkdownEntry, text: &str) -> Option<String> {
    const ISOLATES: [char; 2] = ['\u{2068}', '\u{2069}'];
    let last = entry.parts.len() - 1;
    let first = entry.parts.first()?;
    if !text.starts_with(first.as_str()) || !text.ends_with(entry.parts[last].as_str()) {
        return None;
    }
    if last == 0 {
        // No placeables: the text must be the pattern verbatim.
        return Some(entry.html.clone());
    }
    // One value per marker: value k runs from the end of `parts[k]` to
    // the start of `parts[k + 1]`. An ambiguous split (the part occurs
    // more than once — an argument's value contains the separator text)
    // can't be resolved: the per-value conversion handles it.
    let mut bounds = Vec::with_capacity(last);
    let mut cursor = first.len();
    let limit = text.len() - entry.parts[last].len();
    for part in &entry.parts[1..last] {
        if cursor > limit {
            return None;
        }
        let haystack = &text[cursor..limit];
        let start = cursor + haystack.find(part.as_str())?;
        if haystack.rfind(part.as_str()) != Some(start - cursor) {
            return None;
        }
        bounds.push((cursor, start));
        cursor = start + part.len();
    }
    if cursor > limit {
        return None;
    }
    bounds.push((cursor, limit));
    // The values (isolation marks stripped).
    let values: Vec<String> = bounds
        .into_iter()
        .map(|(start, end)| {
            text[start..end]
                .chars()
                .filter(|c| !ISOLATES.contains(c))
                .collect()
        })
        .collect();
    // The HTML's markers substitute in one left-to-right pass: a value
    // containing marker characters must not be re-substituted (the
    // back-to-front `replace` re-expanded a value's marker into another
    // argument's value).
    let mut out = String::with_capacity(entry.html.len());
    let mut html_rest = entry.html.as_str();
    for (index, value) in values.iter().enumerate() {
        let tag = marker(index);
        let Some(at) = html_rest.find(tag.as_str()) else {
            return None;
        };
        out.push_str(&html_rest[..at]);
        out.push_str(value);
        html_rest = &html_rest[at + tag.len()..];
    }
    out.push_str(html_rest);
    Some(out)
}

/// Builds the Markdown cache from a resource's source (ADR 0020
/// Decision 3): per message without selectors, adjacent placeables, or
/// term/message references, the pattern's `n + 1` literal runs anchor
/// `substitute` (empty at the edges when the pattern starts or ends with
/// a placeable), and the pattern — its placeables replaced by markers —
/// converts to HTML once. Duplicate message ids keep the first (the
/// bundle's own choice). Messages whose conversion leaves a marker in a
/// Markdown link destination don't cache: CommonMark rejects control
/// characters there, so the link is lost.
/// Whether a marker sits where CommonMark won't render it: inside a
/// link destination (`[docs](…)` — control characters are rejected
/// there, the link is lost) or inside an angle bracket (an autolink or
/// HTML tag context). Escaped (`\(`) brackets are text.
fn marker_in_live_position(html: &str) -> bool {
    let bytes = html.as_bytes();
    let mut scan = 0;
    while scan < bytes.len() {
        match bytes[scan] {
            b'\\' => scan += 2,
            b'<' => {
                let end = html[scan..].find('>').map_or(html.len(), |at| scan + at);
                if html[scan..end].contains('\u{2}') {
                    return true;
                }
                scan = end + 1;
            }
            // A bracket pulldown escaped (the autolink/HTML form failed):
            // a marker flush against it is in the same broken position.
            b'&' => {
                if html[scan..].starts_with("&lt;\u{2}") || html[scan..].starts_with("\u{3}&gt;") {
                    return true;
                }
                scan += 1;
            }
            b']' if bytes.get(scan + 1) == Some(&b'(') => {
                let mut depth = 1;
                let mut cursor = scan + 2;
                while cursor < bytes.len() {
                    match bytes[cursor] {
                        b'\\' => cursor += 2,
                        b'(' => {
                            depth += 1;
                            cursor += 1;
                        }
                        b')' => {
                            depth -= 1;
                            cursor += 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => cursor += 1,
                    }
                }
                if html[scan + 2..cursor.min(html.len())].contains('\u{2}') {
                    return true;
                }
                scan = cursor;
            }
            _ => scan += 1,
        }
    }
    false
}

#[cfg_attr(feature = "hotpath", hotpath::measure)]
fn markdown_cache(sources: &[String]) -> MarkdownCache {
    use fluent_syntax::ast::Expression;
    use fluent_syntax::ast::InlineExpression;
    use fluent_syntax::ast::PatternElement;
    let mut cache = MarkdownCache::default();
    // Ids seen so far, across sources: the bundle keeps the FIRST
    // occurrence of a duplicate id — a cacheable later one must not
    // shadow it (the bundle serves the first pattern; the cache held
    // the second).
    let mut seen: std::collections::HashSet<String> = Default::default();
    for source in sources {
        // Re-parsed here: Fluent's own `FluentResource` keeps its AST
        // private, but exposes the (partial) entries — a resource with a
        // syntax error used to be skipped whole (every message in it
        // converted per frame, and the duplicate-id rule broke).
        let resource = match fluent::FluentResource::try_new(source.clone()) {
            Ok(resource) => resource,
            Err((resource, _errors)) => resource,
        };
        for entry in resource.entries() {
            let fluent_syntax::ast::Entry::Message(message) = entry else {
                continue;
            };
            let Some(id) = message.id.name.split('.').next().map(str::to_owned) else {
                continue;
            };
            if !seen.insert(id.clone()) {
                // The bundle keeps the first occurrence; so does the cache
                // (a cacheable later duplicate must not shadow it).
                continue;
            }
            let Some(pattern) = &message.value else {
                continue;
            };
            let mut parts: Vec<String> = vec![String::new()];
            let mut html = String::new();
            let mut index = 0;
            let mut placeable_before = false;
            let mut cached = true;
            for element in &pattern.elements {
                match element {
                    PatternElement::TextElement { value } => {
                        placeable_before = false;
                        parts.last_mut().unwrap().push_str(value);
                        html.push_str(value);
                    }
                    PatternElement::Placeable { expression } => {
                        if placeable_before {
                            // Two placeables, no text between: their
                            // formatted values can't be split apart
                            // textually.
                            cached = false;
                            break;
                        }
                        let uncachable = match expression {
                            Expression::Select { .. } => true,
                            Expression::Inline(inline) => matches!(
                                inline,
                                InlineExpression::MessageReference { .. }
                                    | InlineExpression::TermReference { .. }
                            ),
                        };
                        if uncachable {
                            // A select picks per arguments; a term or
                            // message reference expands to markup (its
                            // Markdown must convert), not literal text.
                            cached = false;
                            break;
                        }
                        placeable_before = true;
                        html.push_str(&marker(index));
                        parts.push(String::new());
                        index += 1;
                    }
                }
            }
            if cached {
                let html = md::to_html(&html);
                if marker_in_live_position(&html) {
                    // A marker inside a link destination or an angle
                    // bracket: CommonMark rejects control characters
                    // there (the link is lost) or the bracket makes it
                    // an HTML tag — convert per value instead.
                    continue;
                }
                cache
                    .messages
                    .entry(id)
                    .or_insert(MarkdownEntry { html, parts });
            }
        }
    }
    cache
}

/// `inert`: string values are also made inert for a Markdown conversion
/// (`inert_markdown`, the per-value path).
#[allow(clippy::needless_continue)]
fn parse_args(json: &str, inert: bool) -> Result<FluentArgs<'static>, String> {
    let serde_json::Value::Object(map) =
        crate::template::parse_attribute_json(json).map_err(|err| err.to_string())?
    else {
        return Err("expected a JSON object".to_owned());
    };
    let mut args = FluentArgs::new();
    for (key, value) in map {
        match value {
            serde_json::Value::Number(number) => match number.as_f64() {
                Some(number) => args.set(key, number),
                None => return Err(format!("`{key}`: number out of range")),
            },
            // Translations are parsed as markup: escape the value, so
            // its characters are text (raw values injected markup on
            // the Markdown per-value path, review_0003 G01).
            serde_json::Value::String(string) => {
                if inert {
                    args.set(key, escape_html(&inert_markdown(&string)));
                } else {
                    args.set(key, escape_html(&string));
                }
            }
            serde_json::Value::Bool(flag) => args.set(key, flag.to_string()),
            _ => {
                return Err(format!(
                    "`{key}`: only numbers, strings and bools are supported"
                ));
            }
        }
    }
    Ok(args)
}

/// Escapes text for inclusion in markup (inverse of `decode_text`).
fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// First-class Fluent lookup for template rendering (`{{ t(...) }}` and
/// `{% t ... %}...{% endt %}`, ADR 0053): passes typed arguments directly to
/// Fluent without a JSON round-trip, escaping string arguments while leaving
/// translator markup unescaped.
impl crate::tpl::FluentLookup for LocaleBundle {
    fn format(&self, id: &str, args: &[(&str, crate::tpl::FluentArg<'_>)]) -> Option<String> {
        let format_raw = |inert: bool| -> Option<String> {
            let message = self.0.bundle.get_message(id)?;
            let pattern = message.value()?;
            let mut fluent_args = FluentArgs::new();
            for &(key, value) in args {
                match value {
                    crate::tpl::FluentArg::Str(s) => {
                        if inert {
                            fluent_args.set(key, escape_html(&inert_markdown(s)));
                        } else {
                            fluent_args.set(key, escape_html(s));
                        }
                    }
                    crate::tpl::FluentArg::Int(n) => fluent_args.set(key, n),
                    crate::tpl::FluentArg::Float(n) => {
                        if !n.is_finite() {
                            return None;
                        }
                        fluent_args.set(key, n);
                    }
                    crate::tpl::FluentArg::Bool(b) => {
                        fluent_args.set(key, if b { "true" } else { "false" });
                    }
                }
            }
            let mut errors = Vec::new();
            let text = self.0.bundle.format_pattern(
                pattern,
                (!args.is_empty()).then_some(&fluent_args),
                &mut errors,
            );
            if !errors.is_empty() {
                return None;
            }
            Some(
                text.chars()
                    .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
                    .collect(),
            )
        };

        let Some(markdown) = self.0.markdown.as_ref() else {
            return format_raw(false);
        };
        let html = match markdown.messages.get(id) {
            Some(entry) => {
                let text = format_raw(false)?;
                substitute(entry, &text)
                    .or_else(|| format_raw(true).map(|t| restore_inert(&md::to_html(&t))))?
            }
            None => {
                let text = format_raw(true)?;
                restore_inert(&md::to_html(&text))
            }
        };
        // Unwrap a single wrapping `<p>…</p>` so `{% t %}` works inline inside
        // `<p>`, `<span>`, `<button>`, etc., while multi-paragraph Markdown
        // keeps its `<p>` tags.
        let trimmed = html.trim();
        if let Some(inner) = trimmed
            .strip_prefix("<p>")
            .and_then(|s| s.strip_suffix("</p>"))
            && !inner.contains("</p>")
        {
            return Some(inner.to_owned());
        }
        Some(html)
    }
}

#[cfg(test)]
#[path = "../testing/unit/l10n.rs"]
mod tests;
