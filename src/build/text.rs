//! Inline text run collection, inline images/links, `text-transform`, and whitespace collapsing.

use std::rc::Rc;

use bevy::platform::collections::HashMap;
use bevy::prelude::*;

use crate::cascade::{
    self, Ancestor, DecorationDecl, ElementState, InlineStyle, Pseudo, SiblingLink,
    TextTransformSpec, WhiteSpaceSpec,
};
use crate::html::HtmlElement;
use crate::signals::{self, SignalBinding, SignalTrigger};
use crate::template::{decode_attribute, decode_text};

use super::collect::{Ctx, MAX_DOM_DEPTH, ancestor_from, sibling_states, walk_translation};
use super::style::{Style, element_of, faded};

/// A stretch of text in one style, or an inline `<img>` (empty `text`).
#[derive(Clone)]
pub(super) struct Run {
    pub(super) text: String,
    pub(super) style: Style,
    /// The owning inline element's `background-color` and `text-decoration`
    /// (not inherited in CSS, but propagated down the inline subtree here;
    /// a nested element's own declaration replaces them).
    pub(super) extras: RunExtras,
    /// `Some` for an `<img>`: rendered as an inline box in the block's text.
    pub(super) image: Option<ImageRun>,
}

/// Run-level (non-inherited) properties of an inline element.
#[derive(Clone, Default, PartialEq)]
pub(super) struct RunExtras {
    pub(super) background: Option<Color>,
    pub(super) decoration: DecorationDecl,
    /// The `<a>` this run belongs to: its bindings (the `open` click signal
    /// carrying the href, plus the element's own `data-on-*` hooks), its
    /// element info, and its DOM node (for `:hover` state). Inherited by
    /// the runs inside the element; `None` outside links.
    pub(super) link: Option<LinkRun>,
}

impl RunExtras {
    /// Fades every color with the element's computed `opacity`.
    fn faded(self, opacity: f32) -> Self {
        Self {
            background: self.background.map(|color| faded(color, opacity)),
            decoration: DecorationDecl {
                color: self.decoration.color.map(|color| faded(color, opacity)),
                ..self.decoration
            },
            link: self.link,
        }
    }
}

/// A link's identity for its spans: the click bindings and the element.
#[derive(Clone, PartialEq)]
pub(super) struct LinkRun {
    pub(super) bindings: Vec<SignalBinding>,
    pub(super) element: HtmlElement,
    pub(super) handle: tl::NodeHandle,
}

/// An `<img>`: the loaded image and its `width`/`height` attributes (px;
/// `None` keeps the image's size, one `None` preserves the aspect ratio).
/// Percentages resolve against the containing block's content box at
/// layout time (see `size_images`).
#[derive(Clone)]
pub(super) struct ImageRun {
    pub(super) image: Handle<Image>,
    pub(super) width: Option<ImageSize>,
    pub(super) height: Option<ImageSize>,
    /// The intrinsic size when it's known before the image is in
    /// `Assets<Image>`: an inline `<svg>`'s, from its parsed document
    /// (ADR 0038 §4; the image is inserted after the build).
    pub(super) intrinsic: Option<Vec2>,
}

/// An `<img>`'s `width`/`height` attribute value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ImageSize {
    /// Logical pixels.
    Px(f32),
    /// A fraction of the containing block's content box (`width="50%"`).
    Percent(f32),
}

impl ImageSize {
    pub(super) fn px(self) -> Option<f32> {
        match self {
            ImageSize::Px(px) => Some(px),
            ImageSize::Percent(_) => None,
        }
    }
}

impl ImageRun {
    /// The inline box's size: the image's intrinsic size, unless a CSS
    /// `width`/`height` is declared (then `size_images` sizes the box at
    /// layout time). `None` also while the image is still loading (its load
    /// restyles the UI, which sizes the box).
    pub(super) fn box_size(&self, images: &Assets<Image>) -> Option<Vec2> {
        let size = match self.intrinsic {
            Some(size) => size,
            None => images.get(&self.image)?.size().as_vec2(),
        };
        match (self.width, self.height) {
            (None, None) => Some(size),
            _ => None,
        }
    }
}

/// Runs for `tag`'s content: its translation if it has one, else its
/// children. Translations are markup (fluent-dom style overlays): inline
/// elements in them are styled by the stylesheet like elements in the
/// document; entities are decoded.
pub(super) fn push_content_runs(
    ctx: &Ctx,
    handle: tl::NodeHandle,
    tag: &tl::HTMLTag,
    style: &Style,
    extras: RunExtras,
    runs: &mut Vec<Run>,
    chain: Rc<Vec<Ancestor>>,
    reactive: &mut bool,
) {
    let translated = walk_translation(ctx, handle, tag, |fragment, nodes| {
        let positions = sibling_states(nodes, fragment);
        run_walk(
            fragment,
            nodes.iter().copied(),
            style,
            &extras,
            runs,
            Rc::clone(&chain),
            reactive,
            &positions,
        );
    });
    if !translated {
        let children = tag.children();
        let children = children.top().as_slice();
        let positions = sibling_states(children, ctx);
        run_walk(
            ctx,
            children.iter().copied(),
            style,
            &extras,
            runs,
            chain,
            reactive,
            &positions,
        );
    }
}

pub(super) fn push_runs(
    ctx: &Ctx,
    handle: tl::NodeHandle,
    style: &Style,
    extras: RunExtras,
    runs: &mut Vec<Run>,
    chain: Rc<Vec<Ancestor>>,
    reactive: &mut bool,
    state: ElementState,
) {
    // The root's own structural state (the caller's: a text node has
    // none; its children's compute in the walk).
    let positions = HashMap::from_iter([(handle, state)]);
    run_walk(
        ctx,
        std::iter::once(handle),
        style,
        &extras,
        runs,
        chain,
        reactive,
        &positions,
    );
}

/// The runs walk over a set of roots, iterative (an explicit stack; a
/// node's children are pushed in reverse so the visit order — and with it
/// the run merge order and the named-overlay consumption — is the same
/// depth-first document order the recursion visited). The tree's depth
/// costs heap, not stack.
fn run_walk<'a>(
    ctx: &Ctx<'a, '_, '_>,
    roots: impl IntoIterator<Item = tl::NodeHandle>,
    style: &Style,
    extras: &RunExtras,
    runs: &mut Vec<Run>,
    chain: Rc<Vec<Ancestor>>,
    reactive: &mut bool,
    positions: &HashMap<tl::NodeHandle, ElementState>,
) {
    // The chain is shared (an Rc clone is O(1)); the depth caps how deep
    // the chain grows — inline nesting used to be uncapped, and every
    // level cloned the whole chain plus hashed it for the style cache
    // (20k nested `<b>` cost ~4×10⁸ ancestor copies, review_0003 G06).
    // Past MAX_DOM_DEPTH the text is kept, the ancestor contribution
    // stops — the same rule as the block walk.
    let mut stack: Vec<(
        tl::NodeHandle,
        Style,
        RunExtras,
        Rc<Vec<Ancestor>>,
        usize,
        ElementState,
    )> = roots
        .into_iter()
        .map(|handle| {
            let state = positions.get(&handle).cloned().unwrap_or_default();
            (
                handle,
                style.clone(),
                extras.clone(),
                Rc::clone(&chain),
                0,
                state,
            )
        })
        .collect();
    // Reversed: the last entry pops first, so the first root (and, in the
    // tag arm, the leftmost child) is visited first.
    stack.reverse();
    while let Some((handle, style, extras, chain, depth, element_state)) = stack.pop() {
        match handle.get(ctx.parser) {
            Some(tl::Node::Raw(text)) => {
                let text = decode_text(text.as_utf8_str());
                // Capitalization continues a word across inline elements
                // (`<b>foo</b>bar` is one word): the block's previous
                // character is the context, as in Blink.
                let previous = runs.last().and_then(|run| run.text.chars().last());
                let text = transform_text(&text, style.text_transform, previous);
                match runs.last_mut() {
                    Some(last)
                        if last.style == style && last.extras == extras && last.image.is_none() =>
                    {
                        last.text.push_str(&text);
                    }
                    _ => runs.push(Run {
                        text,
                        style,
                        extras,
                        image: None,
                    }),
                }
            }
            Some(tl::Node::Tag(tag)) => {
                // The tag's own interaction state (`:hover` on a link span,
                // say): entities with `DomNode` carry it (the link spans do).
                let state = ctx
                    .states
                    .and_then(|states| states.get(&handle))
                    .copied()
                    .unwrap_or_default();
                // The element, computed once: `element` consumes a named
                // overlay's entry (each usable once), so all uses share it.
                let element = ctx.element(tag);
                // Parsed once per tag (feeds var tracking, style_of, run_extras,
                // and image_size / inline_svg_of).
                let inline = cascade::inline_style(tag);
                if let Some(inline) = &inline {
                    // Run-level inline styles' var() names count too (G30:
                    // only block-level ones were tracked — an inline span
                    // with `style="color: var(--brand)"` kept the old color).
                    for name in inline.var_names() {
                        ctx.inline_vars.borrow_mut().insert(name);
                    }
                }
                // This element becomes the nearest ancestor for its content.
                let child_chain = if depth < MAX_DOM_DEPTH {
                    let mut child_chain = Vec::with_capacity(chain.len() + 1);
                    child_chain.push(match element.clone() {
                        Some(owned) => Ancestor {
                            link: SiblingLink(element_state.previous_siblings.clone()),
                            ..ancestor_from(owned, state, element_state.position())
                        },
                        None => Ancestor {
                            pseudo: state,
                            position: element_state.position(),
                            link: SiblingLink(element_state.previous_siblings.clone()),
                            ..Ancestor::default()
                        },
                    });
                    child_chain.extend(chain.iter().cloned());
                    Rc::new(child_chain)
                } else {
                    Rc::clone(&chain)
                };
                // ADR 0041: a `<canvas>` inside text has no box here (only a
                // canvas directly in a container is a node), and its
                // content is fallback no browser shows: nothing at all.
                if tag.name().as_utf8_str().eq_ignore_ascii_case("canvas") {
                    debug!(
                        "html canvas: a <canvas> inside text isn't shown; put it directly in \
                         a container"
                    );
                    continue;
                }
                if tag.name().as_utf8_str() == *"img"
                    || (cfg!(feature = "svg") && tag.name().as_utf8_str() == *"svg")
                {
                    // An inline `<svg>` is one image too (ADR 0038 §4):
                    // its children are never walked as text.
                    // The run's size styles from the image's CSS — reactive
                    // to a flip like any other run (ADR 0029).
                    if let Some(element) = &element {
                        *reactive |=
                            ctx.styler
                                .pseudo_reactive(element, &chain, &ElementState::default());
                    }
                    push_image_run(
                        ctx,
                        tag,
                        element.as_ref(),
                        state,
                        inline.as_ref(),
                        &style,
                        extras,
                        runs,
                        &chain,
                        &element_state,
                    );
                    continue;
                }
                // An unmatched `data-l10n-name` element is plain text.
                let declared = element.as_ref().map(|element| {
                    ctx.styler
                        .declared(element, state, inline.as_ref(), &chain, &element_state)
                });
                let style = match (&element, &declared) {
                    (Some(element), Some(declared)) => {
                        let styled = ctx.styler.style_from_declared(element, &style, declared);
                        // ADR 0029: the run carries this element's style —
                        // the owning block re-cascades on a flip when the
                        // element could react to one.
                        *reactive |= ctx.styler.pseudo_reactive(element, &chain, &element_state);
                        styled
                    }
                    _ => style,
                };
                // This element's `background`/`text-decoration` over the
                // subtree's running values, faded with its opacity.
                let inherited_link = extras.link.clone();
                let mut extras = declared
                    .as_deref()
                    .and_then(|declared| ctx.styler.run_extras_from_declared(declared))
                    .map(|extras| extras.faded(style.opacity))
                    .unwrap_or(extras);
                // A link: its runs become picked span entities that emit the
                // `open` signal with the href when clicked (plus the element's
                // own `data-on-*` hooks). No href → plain styled text, as in
                // browsers. Nested elements inherit the enclosing link (their
                // own extras would otherwise replace it), so a non-link
                // element's extras keep the inherited one.
                if tag.name().as_utf8_str() == *"a"
                    && let Some(href) = tag.attributes().get("href").flatten()
                {
                    let href = decode_attribute(href.as_utf8_str());
                    if !href.is_empty() {
                        let mut bindings = signals::signal_bindings(tag);
                        bindings.push(SignalBinding {
                            trigger: SignalTrigger::Click,
                            name: "open".to_owned(),
                            payload: serde_json::json!({ "href": href }),
                        });
                        extras.link = Some(LinkRun {
                            bindings,
                            element: element_of(tag),
                            handle,
                        });
                    } else {
                        extras.link = inherited_link;
                    }
                } else {
                    extras.link = inherited_link;
                }
                // A translation's markup replaces the element's content; its
                // walk is a nested `run_walk` (a fragment context has no
                // translations of its own, so this never nests further).
                // Own children are pushed in reverse, so the next pops are
                // the leftmost subtree: the same depth-first document order
                // the recursion visited.
                let translated = walk_translation(ctx, handle, tag, |fragment, nodes| {
                    let nested = sibling_states(nodes, fragment);
                    run_walk(
                        fragment,
                        nodes.iter().copied(),
                        &style,
                        &extras,
                        runs,
                        Rc::clone(&child_chain),
                        reactive,
                        &nested,
                    );
                });
                if !translated {
                    let children = tag.children();
                    let children = children.top().as_slice();
                    let child_positions = sibling_states(children, ctx);
                    for &child in children.iter().rev() {
                        let child_state = child_positions.get(&child).cloned().unwrap_or_default();
                        stack.push((
                            child,
                            style.clone(),
                            extras.clone(),
                            Rc::clone(&child_chain),
                            depth + 1,
                            child_state,
                        ));
                    }
                }
            }
            Some(tl::Node::Comment(_)) | None => {}
        }
    }
}

/// The `<img>` / inline `<svg>` run: the image flows inline as an
/// `InlineBox`/`InlineImage` child of the block's `Text`. Unsupported
/// sources (URLs, data URIs) and a missing `src` attribute are skipped.
#[allow(clippy::too_many_arguments)]
fn push_image_run(
    ctx: &Ctx,
    tag: &tl::HTMLTag,
    element: Option<&HtmlElement>,
    state: Pseudo,
    inline: Option<&InlineStyle>,
    style: &Style,
    extras: RunExtras,
    runs: &mut Vec<Run>,
    ancestors: &[Ancestor],
    element_state: &ElementState,
) {
    let Some(element) = element else {
        return;
    };
    let declared = ctx
        .styler
        .declared(element, state, inline, ancestors, element_state);
    let image = if tag.name().as_utf8_str() == "svg" {
        #[cfg(feature = "svg")]
        {
            // `currentColor` is the element's own computed color.
            let own = ctx.styler.style_from_declared(element, style, &declared);
            ctx.styler.inline_svg_of_declared(tag, own.color, &declared)
        }
        #[cfg(not(feature = "svg"))]
        None
    } else {
        ctx.styler.image_of_declared(tag, &declared)
    };
    let Some(image) = image else {
        return;
    };
    runs.push(Run {
        text: String::new(),
        style: style.clone(),
        extras,
        image: Some(image),
    });
}

/// ADR 0028: `text-transform` applied to the run's text at collection
/// (post-`decode`, pre-collapse: the transform never produces or removes
/// whitespace).
pub(super) fn transform_text(
    text: &str,
    transform: TextTransformSpec,
    previous: Option<char>,
) -> String {
    match transform {
        TextTransformSpec::None => text.to_owned(),
        // Full case mappings (`ß` → `SS`) and the final-sigma rule.
        TextTransformSpec::Uppercase => text.to_uppercase(),
        TextTransformSpec::Lowercase => text.to_lowercase(),
        TextTransformSpec::Capitalize => capitalize(text, previous),
    }
}

/// `text-transform: capitalize` as Chrome renders it (checked against it
/// by the browser oracle, `tests/vectors/text_transform_unicode`; Chrome
/// 159 moved to CSS Text 3's rules): the first letter of each word — past
/// leading connector punctuation (`_foo` → `_Foo`), nothing when a digit
/// comes first — takes its full titlecase mapping (`ǆ` → `ǅ`, `ß` → `Ss`,
/// `ﬁ` → `Fi`, `ŉ` → `ʼN`).
/// Words are ICU's (UAX #29: apostrophes and `·` join, a word starting
/// with a digit has nothing to capitalize, CJK breaks from Latin) plus a
/// break around `.` and `:` between letters, where Chrome's ICU is
/// tailored to break (`A.B.C`, `O:Clock`). `previous` is the character
/// before `text` in the block, so a word continues across elements.
fn capitalize(text: &str, previous: Option<char>) -> String {
    use icu_casemap::CaseMapperBorrowed;
    use icu_casemap::options::{LeadingAdjustment, TitlecaseOptions, TrailingCase};
    use icu_segmenter::WordSegmenter;
    use icu_segmenter::options::WordBreakInvariantOptions;

    let mut probe = String::with_capacity(text.len() + 4);
    probe.extend(previous);
    let offset = probe.len();
    probe.push_str(text);
    let mut starts: Vec<usize> = WordSegmenter::new_auto(WordBreakInvariantOptions::default())
        .segment_str(&probe)
        .collect();
    let chars: Vec<(usize, char)> = probe.char_indices().collect();
    for (index, &(at, character)) in chars.iter().enumerate() {
        if matches!(
            character,
            '.' | ':' | '\u{FE52}' | '\u{FE55}' | '\u{FF0E}' | '\u{FF1A}'
        ) && index > 0
            && chars[index - 1].1.is_alphabetic()
            && chars
                .get(index + 1)
                .is_some_and(|(_, next)| next.is_alphabetic())
        {
            starts.push(at);
            starts.push(at + character.len_utf8());
        }
    }
    starts.sort_unstable();
    starts.dedup();
    // Each word's first letter or digit (the character CSS capitalizes;
    // a digit means nothing to capitalize): the word start, or the first
    // alphanumeric character before the next word start.
    let mut capitalized: Vec<usize> = Vec::new();
    let mut next_start = starts.iter().peekable();
    let mut searching = false;
    for &(at, character) in &chars {
        while next_start.next_if(|&&start| start <= at).is_some() {
            searching = true;
        }
        if searching && character.is_alphanumeric() {
            searching = false;
            if character.is_alphabetic() {
                capitalized.push(at);
            }
        }
    }
    let case = CaseMapperBorrowed::new();
    let options = {
        let mut options = TitlecaseOptions::default();
        options.leading_adjustment = Some(LeadingAdjustment::None);
        options.trailing_case = Some(TrailingCase::Unchanged);
        options
    };
    // The root locale (CSS's `capitalize` is language-neutral here); its
    // type is icu_locale_core's, inferred from the call below.
    let root = "und".parse().expect("`und` is a valid language identifier");
    let mut out = String::with_capacity(text.len());
    let mut one = [0u8; 4];
    for &(at, character) in &chars {
        if at < offset {
            continue;
        }
        if capitalized.binary_search(&at).is_ok() {
            out.push_str(&case.titlecase_segment_with_only_case_data_to_string(
                character.encode_utf8(&mut one),
                &root,
                options,
            ));
        } else {
            out.push(character);
        }
    }
    out
}

/// Whitespace handling for a block's runs (ADR 0028): collapsed as in
/// HTML's `normal`/`nowrap`, or — for the preserved kinds (`pre`,
/// `pre-wrap`) — kept, minus a newline right after the start tag and
/// trailing whitespace.
pub(super) fn finish_runs(mut runs: Vec<Run>, white_space: WhiteSpaceSpec) -> Vec<Run> {
    if !matches!(
        white_space,
        WhiteSpaceSpec::Preserve | WhiteSpaceSpec::PreserveWrap
    ) {
        return collapse_runs(runs);
    }
    if let Some(first) = runs.first_mut() {
        let stripped = first
            .text
            .strip_prefix("\r\n")
            .or_else(|| first.text.strip_prefix('\n'));
        if let Some(stripped) = stripped {
            first.text = stripped.to_owned();
        }
    }
    if let Some(last) = runs.last_mut() {
        let trimmed = last.text.trim_end_matches(is_html_whitespace).len();
        last.text.truncate(trimmed);
    }
    runs.retain(|run| !run.text.is_empty() || run.image.is_some());
    runs
}

/// HTML whitespace (space, tab, LF, FF, CR): what collapsing and trimming
/// touch. NBSP, U+3000 and other Unicode spaces are content.
fn is_html_whitespace(c: char) -> bool {
    c.is_ascii_whitespace()
}

/// HTML whitespace collapsing across run boundaries: whitespace sequences
/// become one space, leading/trailing space of the block is dropped, and
/// emptied runs are removed.
fn collapse_runs(runs: Vec<Run>) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::with_capacity(runs.len());
    // Start as if after a space so the block's leading whitespace is dropped.
    let mut after_space = true;
    for run in runs {
        if let Some(image) = run.image {
            // An inline image ends the whitespace sequence: spaces beside it
            // are significant, like around a word.
            out.push(Run {
                text: String::new(),
                style: run.style,
                extras: run.extras,
                image: Some(image),
            });
            after_space = false;
            continue;
        }
        let mut text = String::with_capacity(run.text.len());
        for c in run.text.chars() {
            if is_html_whitespace(c) {
                if !after_space {
                    text.push(' ');
                    after_space = true;
                }
            } else {
                text.push(c);
                after_space = false;
            }
        }
        if !text.is_empty() {
            out.push(Run {
                text,
                style: run.style,
                extras: run.extras,
                image: None,
            });
        }
    }
    if let Some(last) = out.last_mut().filter(|last| last.image.is_none()) {
        let trimmed = last.text.trim_end_matches(is_html_whitespace).len();
        last.text.truncate(trimmed);
        if last.text.is_empty() {
            out.pop();
        }
    }
    out
}

#[cfg(test)]
#[path = "../../testing/unit/build/text.rs"]
mod tests;
