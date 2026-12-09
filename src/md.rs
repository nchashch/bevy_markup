//! Markdown as a source syntax ([ADR 0014]): `.md` templates and Markdown
//! Fluent values convert here into the HTML the rest of the pipeline
//! already parses — Markdown is sugar for documents, never a second DOM
//! model.
//!
//! Dialect: CommonMark plus the GFM extensions (tables, strikethrough,
//! task lists) and footnotes. Raw inline/block HTML passes through
//! unchanged, so a Markdown page can embed real UI — `data-on-click`
//! buttons, containers — like an HTML template can.
//!
//! The conversion is small enough to run per re-render: streaming events
//! into `push_html`, no AST, no allocation beyond the output string.
//!
//! [ADR 0014]: docs/agents/adr/0014-markdown-via-pulldown-cmark.md

use std::ops::Range;

use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd};

/// The class injected into every element Markdown compilation constructs
/// (paragraphs, headings, images, links, emphasis, tables, …), so a
/// document styles its Markdown content apart from the raw-HTML `<img>`
/// tags it embeds — which pass through untouched, as in any HTML template,
/// and can add the class by hand if they want it.
pub(crate) const MARKDOWN_CLASS: &str = "markdown";

/// Emitted before every constructed start tag (see [`MARKDOWN_CLASS`]);
/// `to_html` rewrites `marker + <tag>` into the classed tag and drops the
/// marker before the HTML reaches `tl`.
const MARKER: &str = "\u{1}bevy-markup\u{1}";

/// The dialect: CommonMark plus tables, strikethrough, task lists and
/// footnotes. Shared by the conversion and the code-range scans
/// ([`code_ranges`]), which must agree on what is code.
const OPTIONS: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_TASKLISTS)
    .union(Options::ENABLE_FOOTNOTES);

/// pulldown-cmark pads a table's short rows with empty cells up to its own
/// limit of 2¹⁸ per table and ends the table there. A text in which one
/// table could reach that many converts without table support instead
/// ([`options_for`]): such a table is far past anything authored, and its
/// output would depend on where the limit falls.
const MAX_TABLE_PADDING: u64 = 1 << 18;

/// An upper bound on the empty cells one table in `text` could be padded
/// with: every column of a delimiter row (a line holding `|`) has a `-`,
/// so it has at most as many columns as `-`s; every later line is at most
/// one row, missing at most all columns but one. `\r` counts as a line
/// break, as it does for pulldown.
fn table_padding_bound(text: &str) -> u64 {
    let lines = text.split(['\n', '\r']).count() as u64;
    text.split(['\n', '\r'])
        .enumerate()
        .filter(|(_, line)| line.contains('|'))
        .map(|(at, line)| {
            let columns = line.bytes().filter(|&byte| byte == b'-').count() as u64;
            columns
                .saturating_sub(1)
                .saturating_mul(lines - at as u64 - 1)
        })
        .max()
        .unwrap_or(0)
}

/// The dialect for `text`: [`OPTIONS`], without tables when one could pad
/// past [`MAX_TABLE_PADDING`]. The conversion and the code scans both ask
/// here, so they agree on what is code.
fn options_for(text: &str) -> Options {
    if table_padding_bound(text) >= MAX_TABLE_PADDING {
        OPTIONS.difference(Options::ENABLE_TABLES)
    } else {
        OPTIONS
    }
}

/// Whether `source` is a single-line plain paragraph that CommonMark + GFM +
/// footnotes renders verbatim as `<p class="markdown">{source}</p>\n` with no
/// Markdown parsing or HTML escaping.
fn is_plain_paragraph(source: &str) -> bool {
    let bytes = source.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    let last = *bytes.last().unwrap();
    if matches!(
        first,
        b' ' | b'\t'
            | b'#'
            | b'-'
            | b'+'
            | b'*'
            | b'>'
            | b'='
            | b'~'
            | b'`'
            | b'['
            | b'|'
            | b'<'
    ) || matches!(last, b' ' | b'\t')
    {
        return false;
    }
    // Ordered list marker: leading ASCII digits followed by `.` or `)`.
    if first.is_ascii_digit() {
        let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        if matches!(bytes.get(digits), Some(b'.' | b')')) {
            return false;
        }
    }
    for &b in bytes {
        if b < 0x20
            || b == 0x7f
            || matches!(
                b,
                b'\\'
                    | b'*'
                    | b'_'
                    | b'`'
                    | b'['
                    | b']'
                    | b'<'
                    | b'>'
                    | b'&'
                    | b'"'
                    | b'~'
                    | b'|'
                    | b'!'
                    | b'^'
            )
        {
            return false;
        }
    }
    true
}

/// Converts Markdown `source` to the HTML `tl` parses. Not a round trip:
/// the output is one `<p>` per paragraph etc., which the walk reads
/// transparently (a `<p>` inside a translated block's fragment becomes
/// plain runs).
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn to_html(source: &str) -> String {
    if is_plain_paragraph(source) {
        let mut out = String::with_capacity(source.len() + 26);
        out.push_str("\n<p class=\"markdown\">");
        out.push_str(source);
        out.push_str("</p>\n");
        return out;
    }
    convert(source, false)
}

/// [`to_html`](Self), for a `.md` *template* (ADR 0020): Tera syntax
/// survives verbatim — a paragraph of only Tera tags passes through
/// unwrapped, inline Tera runs inside text pass raw (unescaped) — so the
/// conversion runs once at load and the per-frame path is Tera-only.
/// Text inside code blocks and code spans is Tera-literal: it stays
/// escaped text, like any Markdown code content.
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub(crate) fn to_html_template(source: &str) -> String {
    convert(&separate_statements(&dedent_blocks(source).0), true)
}

/// Converts already-dedented and statement-separated Markdown template text
/// produced by [`template_code_ranges_and_prepared`].
pub(crate) fn convert_prepared_template(separated: &str) -> String {
    convert(separated, true)
}

/// The byte ranges of `text` that pulldown renders as code: inline code
/// spans (backticks included) and code blocks — fenced (fence lines
/// included) and indented — in document order. CommonMark's own rules
/// decide (fence lengths, lazy continuations, tabs, escaped backticks,
/// blocks inside lists and quotes), not a re-implementation of them
/// (review_0003 G13/G17, review_0004 H04).
fn code_ranges(text: &str) -> Vec<Range<usize>> {
    Parser::new_ext(text, options_for(text))
        .into_offset_iter()
        .filter(|(event, _)| matches!(event, Event::Code(_) | Event::Start(Tag::CodeBlock(_))))
        .map(|(_, range)| range)
        .collect()
}

/// The byte ranges of a `.md` template's `source` that its conversion
/// ([`to_html_template`]) renders as code — where Tera is literal text,
/// so an `{% include %}` there is no reference. Computed on the text the
/// conversion actually parses (after [`dedent_blocks`] and
/// [`separate_statements`], which change indentation and blank lines)
/// and mapped back to `source` offsets.
#[cfg(test)]
pub(crate) fn template_code_ranges(source: &str) -> Vec<Range<usize>> {
    template_code_ranges_and_prepared(source).0
}

/// [`template_code_ranges`], also returning the dedented, statement-separated
/// text so the loader can convert it directly when `resolve_references` leaves
/// `source` unchanged.
pub(crate) fn template_code_ranges_and_prepared(source: &str) -> (Vec<Range<usize>>, String) {
    let (dedented, lines) = dedent_blocks(source);
    let (separated, inserted) = separate_statements_mapped(&dedented);
    // `inserted` holds the separated text's offsets of the added newlines.
    let to_source =
        |at: usize| dedented_to_source(&lines, at - inserted.partition_point(|&added| added < at));
    let ranges = code_ranges(&separated)
        .into_iter()
        .map(|range| to_source(range.start)..to_source(range.end))
        .collect();
    (ranges, separated)
}

/// Block bodies nested deeper than this keep their indentation: each
/// level re-parses its body to tell code from structure, so the pass is
/// O(size × depth) — 16 is far past authored nesting and keeps 600 KB of
/// pathologically nested blocks at ~50 ms (release).
const MAX_DEDENT_DEPTH: usize = 16;

/// One source line during [`dedent_blocks`]: the text (its `\n`
/// included) and the columns removed from its indentation so far.
struct DedentLine<'a> {
    text: &'a str,
    cut: usize,
}

impl DedentLine<'_> {
    /// The leading whitespace's width in columns (a tab advances to the
    /// next multiple of four, as CommonMark counts it) and its length in
    /// bytes.
    fn lead(&self) -> (usize, usize) {
        let mut width = 0;
        for (at, byte) in self.text.bytes().enumerate() {
            match byte {
                b' ' => width += 1,
                b'\t' => width += 4 - width % 4,
                _ => return (width, at),
            }
        }
        (width, self.text.len())
    }

    /// Whitespace only (or empty).
    fn blank(&self) -> bool {
        self.text.trim().is_empty()
    }

    /// The indentation as the current level sees it (outer levels' cuts
    /// applied).
    fn indent(&self) -> usize {
        self.lead().0 - self.cut
    }

    /// The line as the current level sees it.
    fn render(&self, out: &mut String) {
        let (width, bytes) = self.lead();
        if self.cut == 0 {
            out.push_str(self.text);
        } else {
            out.extend(std::iter::repeat_n(' ', width - self.cut));
            out.push_str(&self.text[bytes..]);
        }
    }
}

/// Which block an own-line opener or closer belongs to: a Tera statement
/// keyword, or an HTML element name (lowercased).
#[derive(Clone, PartialEq, Eq)]
enum BlockKey<'a> {
    Tera(&'a str),
    Html(String),
}

/// What an own-line Tera statement or HTML tag does to the block structure.
#[derive(Clone, PartialEq, Eq)]
enum BlockTag<'a> {
    Open(BlockKey<'a>),
    /// `elif`/`else`: splits the innermost Tera block's body.
    Middle,
    Close(BlockKey<'a>),
}

impl BlockKey<'_> {
    /// How the block's body is treated: `Some(true)` dedented and searched
    /// for nested blocks, `Some(false)` dedented only (`{% raw %}`: Tera
    /// reads its statements as text), `None` left verbatim (`<pre>`,
    /// `<textarea>`, `<script>`, `<style>`: their whitespace is content).
    fn body(&self) -> Option<bool> {
        match self {
            BlockKey::Tera("raw") => Some(false),
            BlockKey::Tera(_) => Some(true),
            BlockKey::Html(name) => {
                (!matches!(name.as_str(), "pre" | "textarea" | "script" | "style")).then_some(true)
            }
        }
    }

    /// Whether only this block's own closer means anything inside it.
    fn opaque(&self) -> bool {
        self.body() != Some(true)
    }
}

/// HTML elements that have no closing tag.
const VOID_ELEMENTS: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// The structural role of `line`: a template block statement alone on its line
/// (`if`/`for`/`block`/`raw`/`macro`/`call`/`t` open, `elif`/`else` split,
/// `end…` close), or an HTML tag alone on its line (`<div class="card">` opens,
/// `</div>` closes; void and self-closing tags, comments and lines holding more
/// than one tag don't). Anything else (inline statements, `include`,
/// expressions, text, inline HTML) is content.
fn block_tag(line: &str) -> Option<BlockTag<'_>> {
    let trimmed = line.trim();
    if trimmed.starts_with('<') {
        return html_tag(trimmed);
    }
    let inner = trimmed.strip_prefix("{%")?.strip_suffix("%}")?;
    // One statement: no second closer inside.
    if inner.contains("%}") {
        return None;
    }
    let inner = inner.trim_matches('-').trim();
    let keyword = inner
        .split(|c: char| c.is_whitespace() || c == '(')
        .next()?;
    const BLOCK_TAGS: [&str; 7] = ["if", "for", "block", "raw", "macro", "call", "t"];
    if BLOCK_TAGS.contains(&keyword) {
        Some(BlockTag::Open(BlockKey::Tera(keyword)))
    } else if matches!(keyword, "elif" | "else") {
        Some(BlockTag::Middle)
    } else {
        let closed = keyword.strip_prefix("end")?;
        BLOCK_TAGS
            .contains(&closed)
            .then_some(BlockTag::Close(BlockKey::Tera(closed)))
    }
}

/// [`block_tag`] for a trimmed line starting with `<`.
fn html_tag(trimmed: &str) -> Option<BlockTag<'static>> {
    let valid = |name: &str| {
        name.starts_with(|c: char| c.is_ascii_alphabetic())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    if let Some(rest) = trimmed.strip_prefix("</") {
        let name = rest.strip_suffix('>')?.trim_end();
        return valid(name).then(|| BlockTag::Close(BlockKey::Html(name.to_ascii_lowercase())));
    }
    let rest = trimmed.strip_prefix('<')?;
    // One opening tag: it ends the line, and nothing else opens a tag.
    if !rest.ends_with('>') || rest.ends_with("/>") || rest.contains('<') {
        return None;
    }
    let name_end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .unwrap_or(rest.len());
    let (name, after) = rest.split_at(name_end);
    if !valid(name) || !after.starts_with(|c: char| c.is_whitespace() || c == '>') {
        return None;
    }
    let name = name.to_ascii_lowercase();
    (!VOID_ELEMENTS.contains(&name.as_str())).then(|| BlockTag::Open(BlockKey::Html(name)))
}

/// Removes, from the body of every own-line Tera block (`{% if %}`,
/// `{% for %}`, `{% block %}`, … each segment between its opener, its
/// `elif`/`else` and its closer) and every own-line HTML container
/// (`<div>` … `</div>`; review_0004's H11 follow-up: an indented
/// `<div>` body after a blank line was an indented code block too — not
/// `<pre>`/`<textarea>`/`<script>`/`<style>`, whose whitespace is
/// content), the indentation the body's lines share —
/// recursively, outermost first, so nested bodies line up with their
/// statements. Tera indentation is for the author's readability, not
/// Markdown: without this, a body indented four spaces became an indented
/// code block once separation put a blank line after its statement
/// (review_0004 H11). A body's *relative* indentation (a nested list, an
/// indented code block inside it) is kept. Statement lines that Markdown
/// reads as code (a Tera sample in a fence) are content, not structure;
/// a `{% raw %}` body is dedented but not searched for statements.
///
/// Returns the text and, per line, where its content starts in the
/// output and in `source`, for mapping output offsets back.
fn dedent_blocks(source: &str) -> (String, Vec<LineMap>) {
    let mut lines: Vec<DedentLine<'_>> = source
        .split_inclusive('\n')
        .map(|text| DedentLine { text, cut: 0 })
        .collect();
    if source.contains("{%") || source.contains('<') {
        dedent_level(&mut lines, 0);
    }
    let mut out = String::with_capacity(source.len());
    let mut map = Vec::with_capacity(lines.len());
    let mut source_at = 0;
    for line in &lines {
        let line_start = out.len();
        line.render(&mut out);
        let (_, lead_bytes) = line.lead();
        let content_len = line.text.len() - lead_bytes;
        map.push(LineMap {
            out_start: line_start,
            out_content: out.len() - content_len,
            source_start: source_at,
            source_content: source_at + lead_bytes,
        });
        source_at += line.text.len();
    }
    (out, map)
}

/// Where one line's content starts in [`dedent_blocks`]' output and in
/// its source (the removed part is leading whitespace only).
struct LineMap {
    out_start: usize,
    out_content: usize,
    source_start: usize,
    source_content: usize,
}

/// A [`dedent_blocks`] output offset as a source offset.
fn dedented_to_source(map: &[LineMap], at: usize) -> usize {
    let Some(line) = map[..map.partition_point(|line| line.out_start <= at)].last() else {
        return at;
    };
    if at >= line.out_content {
        line.source_content + (at - line.out_content)
    } else {
        // Inside the (shortened) indentation: the same distance before the
        // content, within the source line's own indentation.
        line.source_content
            .saturating_sub(line.out_content - at)
            .max(line.source_start)
    }
}

/// One level of [`dedent_blocks`]: finds the top-level blocks among
/// `lines`, dedents each body segment, and recurses into it.
fn dedent_level(lines: &mut [DedentLine<'_>], depth: usize) {
    if depth > MAX_DEDENT_DEPTH {
        return;
    }
    // Skip rendering and pulldown's `code_ranges` pass altogether when this
    // slice has no own-line opener and closer (every leaf body hits this).
    let (mut has_open, mut has_close) = (false, false);
    for line in lines.iter() {
        if line.blank() {
            continue;
        }
        match block_tag(line.text) {
            Some(BlockTag::Open(_)) => has_open = true,
            Some(BlockTag::Close(_)) => has_close = true,
            _ => {}
        }
        if has_open && has_close {
            break;
        }
    }
    if !has_open || !has_close {
        return;
    }
    // The level as Markdown reads it, to tell code from structure.
    let mut text = String::new();
    let mut starts = Vec::with_capacity(lines.len());
    for line in lines.iter() {
        line.render(&mut text);
        // Where the line's content starts (after its rendered indentation).
        starts.push(text.len() - (line.text.len() - line.lead().1));
    }
    let code = code_ranges(&text);
    let mut code_index = 0;
    let mut in_code = |index: usize| {
        let at = starts[index];
        while code.get(code_index).is_some_and(|range| range.end <= at) {
            code_index += 1;
        }
        code.get(code_index).is_some_and(|range| range.start <= at)
    };

    // The top-level blocks: their key, opener, `elif`/`else` and closer
    // lines.
    let mut blocks: Vec<(BlockKey<'_>, Vec<usize>)> = Vec::new();
    let mut stack: Vec<(BlockKey<'_>, Vec<usize>)> = Vec::new();
    // Inside an opaque block (`{% raw %}`, `<pre>`, …) only its own closer
    // means anything.
    let mut opaque: Option<BlockKey<'_>> = None;
    for index in 0..lines.len() {
        if lines[index].blank() || in_code(index) {
            continue;
        }
        let Some(tag) = block_tag(lines[index].text) else {
            continue;
        };
        if let Some(key) = &opaque {
            if tag != BlockTag::Close(key.clone()) {
                continue;
            }
        }
        match tag {
            BlockTag::Open(key) => {
                if key.opaque() {
                    opaque = Some(key.clone());
                }
                stack.push((key, vec![index]));
            }
            BlockTag::Middle => {
                if let Some((BlockKey::Tera(_), marks)) = stack.last_mut() {
                    marks.push(index);
                }
            }
            BlockTag::Close(key) => {
                opaque = None;
                // An unclosed inner block is dropped (Tera would reject the
                // template; HTML would close it implicitly); a closer with no
                // opener is content.
                let Some(open) = stack.iter().rposition(|(open, _)| *open == key) else {
                    continue;
                };
                stack.truncate(open + 1);
                let (key, mut marks) = stack.pop().expect("found above");
                if stack.is_empty() {
                    marks.push(index);
                    blocks.push((key, marks));
                }
            }
        }
    }

    for (key, marks) in blocks {
        let Some(search) = key.body() else {
            continue;
        };
        for pair in marks.windows(2) {
            let body = &mut lines[pair[0] + 1..pair[1]];
            dedent_segment(body);
            if search {
                dedent_level(body, depth + 1);
            }
        }
    }
}

/// Removes the indentation `body`'s lines share. Blank lines don't count,
/// nor do a fenced block's inner lines — their indentation is the code's,
/// and CommonMark strips at most the fence's own indent from them — so a
/// fence's content at column 0 doesn't pin the segment.
fn dedent_segment(body: &mut [DedentLine<'_>]) {
    let mut fence: Option<(u8, usize)> = None;
    let mut shared = usize::MAX;
    for line in body.iter() {
        if line.blank() {
            continue;
        }
        let trimmed = line.text.trim_start();
        let run = |marker: u8| trimmed.bytes().take_while(|&byte| byte == marker).count();
        match fence {
            Some((marker, length)) => {
                // The closer: the same marker, at least as long, nothing after.
                if run(marker) >= length && trimmed[run(marker)..].trim().is_empty() {
                    fence = None;
                    shared = shared.min(line.indent());
                }
            }
            None => {
                shared = shared.min(line.indent());
                for marker in [b'`', b'~'] {
                    if run(marker) >= 3 {
                        fence = Some((marker, run(marker)));
                    }
                }
            }
        }
    }
    if shared == 0 || shared == usize::MAX {
        return;
    }
    for line in body.iter_mut() {
        line.cut += line.indent().min(shared);
    }
}

/// Puts Tera *statements* (`{% … %}`, `{# … #}`, including the `-`
/// whitespace-control variants) on their own line when they have a line
/// to themselves, so they cannot merge with neighbouring Markdown
/// content into one block. A statement *inside* a line (an attribute
/// value, a list item, a heading, a table cell, or after other content
/// on its line — inline Tera included, review_0003 G18) stays inline —
/// the Tera rewrite (ADR 0020) handles inline runs. Statements inside
/// code (code spans, fenced and indented code blocks, as pulldown reads
/// the source) are left verbatim. Interpolations (`{{ … }}`) are inline
/// content and stay where they are.
pub(crate) fn separate_statements(source: &str) -> String {
    separate_statements_mapped(source).0
}

/// [`separate_statements`], plus the output offsets of the newlines it
/// inserted (ascending), for mapping output offsets back to `source`.
fn separate_statements_mapped(source: &str) -> (String, Vec<usize>) {
    if !source.contains("{%") && !source.contains("{#") {
        return (source.to_owned(), Vec::new());
    }
    // Separation never moves code: its blank lines go around whole lines
    // outside code, which can't open, close or split a fence or a span.
    let code = code_ranges(source);
    let mut code_index = 0;
    let mut out = String::with_capacity(source.len() + 16);
    let mut inserted = Vec::new();
    let bytes = source.as_bytes();
    // Every scan moves forward from the cursor or covers only the bytes
    // between the previous statement and this one, so the loop is linear
    // (review_0003 G14: re-scanning a long line per statement was
    // quadratic).
    let mut cursor = 0;
    // The start of the line holding the current statement.
    let mut line_start = 0;
    // The first newline at or after the current statement, else
    // `source.len()` (cached for the statements sharing one long line: a
    // missing newline must be remembered too, or every statement on a
    // last line re-scans to the end).
    let mut next_newline: Option<usize> = None;
    let mut search = 0;
    while let Some(found) = source[search..].find('{') {
        let start = search + found;
        let (closer, respect_strings) = match bytes.get(start + 1) {
            Some(b'%') => (b'%', true),
            Some(b'#') => (b'#', false),
            _ => {
                search = start + 1;
                continue;
            }
        };
        // Inside code: skip to the code's end.
        while code.get(code_index).is_some_and(|range| range.end <= start) {
            code_index += 1;
        }
        if let Some(range) = code.get(code_index).filter(|range| range.start <= start) {
            search = range.end;
            continue;
        }
        // A lone `{%`/`{#` without its closer is text; so is the rest.
        let Some(close_at) =
            crate::tpl::lexer::find_closer(bytes, start + 2, closer, respect_strings)
        else {
            break;
        };
        let end = close_at + 2;
        // The statement's line: everything before it on its line counts —
        // an inline statement earlier on the line included (G18: the old
        // line start was the cursor, mid-line after such a statement).
        if let Some(newline) = source[cursor..start].rfind('\n') {
            line_start = cursor + newline + 1;
        }
        if next_newline.is_none_or(|at| at < start) {
            next_newline = Some(
                source[start..]
                    .find('\n')
                    .map_or(source.len(), |at| start + at),
            );
        }
        let line_end = next_newline.unwrap_or(source.len());
        let before = &source[line_start..start];
        // A multi-line statement's closer is past its first line's end:
        // nothing follows it on that line.
        let after = if end <= line_end {
            &source[end..line_end]
        } else {
            ""
        };
        out.push_str(&source[cursor..start]);
        if before.trim().is_empty() && after.trim().is_empty() {
            inserted.push(out.len());
            out.push('\n');
            out.push_str(&source[start..end]);
            inserted.push(out.len());
            out.push('\n');
        } else {
            out.push_str(&source[start..end]);
        }
        cursor = end;
        search = end;
    }
    out.push_str(&source[cursor..]);
    (out, inserted)
}

/// The shared conversion: `tera` selects whether Tera syntax passes
/// through verbatim (ADR 0020) or converts as Markdown text.
fn convert(source: &str, tera: bool) -> String {
    let mut html = String::with_capacity(source.len() * 2);
    let parser = Parser::new_ext(source, options_for(source));
    let marked = Marked {
        parser,
        pending: None,
    };
    if tera {
        let mut events: Vec<Event<'_>> = marked.collect();
        decode_code_entities(&mut events);
        let events = rewrite(events);
        pulldown_cmark::html::push_html(&mut html, events.into_iter());
    } else {
        let mut code_block = false;
        let stream = marked.map(|mut event| {
            match &mut event {
                Event::Start(Tag::CodeBlock(_)) => code_block = true,
                Event::End(TagEnd::CodeBlock) => code_block = false,
                Event::Code(code) => {
                    if let std::borrow::Cow::Owned(decoded) = crate::template::decode_text(&**code)
                    {
                        *code = decoded.into();
                    }
                }
                Event::Text(text) if code_block => {
                    if let std::borrow::Cow::Owned(decoded) = crate::template::decode_text(&**text)
                    {
                        *text = decoded.into();
                    }
                }
                _ => {}
            }
            event
        });
        pulldown_cmark::html::push_html(&mut html, stream);
    }
    inject_class(&html)
}

/// Decodes the five entities in code spans and code blocks, once: code
/// content is the one place pulldown doesn't resolve character
/// references (`&amp;` stays in the event text), so a value escaped by
/// `parse_args` was escaped a second time by `push_html` there and a
/// code span showed `&amp;` for `&`. Text events need no decode:
/// pulldown decodes references into them, and `push_html` re-escapes —
/// which is also what keeps an escaped value's `<` text instead of
/// markup (review_0003 G01). The build decodes the result once more, so
/// a pattern's own documented `&lt;` still shows as `<`.
fn decode_code_entities(events: &mut [Event<'_>]) {
    let mut code_block = false;
    for event in events {
        match event {
            Event::Start(Tag::CodeBlock(_)) => code_block = true,
            Event::End(TagEnd::CodeBlock) => code_block = false,
            Event::Code(code) => {
                if let std::borrow::Cow::Owned(decoded) = crate::template::decode_text(&**code) {
                    *code = decoded.into();
                }
            }
            Event::Text(text) if code_block => {
                if let std::borrow::Cow::Owned(decoded) = crate::template::decode_text(&**text) {
                    *text = decoded.into();
                }
            }
            _ => {}
        }
    }
}

/// An event stream that emits [`MARKER`] before every constructed start
/// tag. Raw HTML (`Html`/`InlineHtml` events) is passed through without
/// one — that is the whole distinction: pulldown-constructed versus
/// handwritten. Raw HTML *blocks* skip the marker too: pulldown writes
/// their content verbatim, so a marker there would class the author's own
/// first tag.
struct Marked<'a> {
    parser: Parser<'a>,
    /// The start tag waiting behind its marker.
    pending: Option<Event<'a>>,
}

impl<'a> Iterator for Marked<'a> {
    type Item = Event<'a>;

    fn next(&mut self) -> Option<Event<'a>> {
        if let Some(event) = self.pending.take() {
            return Some(event);
        }
        match self.parser.next()? {
            // Not an element of its own: content only.
            Event::Start(Tag::HtmlBlock) => Some(Event::Start(Tag::HtmlBlock)),
            Event::Start(tag) => {
                // The marker must not be treated as text; it is an `Html`
                // event because `push_html` writes those verbatim.
                self.pending = Some(Event::Start(tag));
                Some(Event::Html(CowStr::from(MARKER)))
            }
            event => Some(event),
        }
    }
}

/// Adjusts the raw-block depth for the `raw`/`endraw` tags in `text` (any
/// `{% … %}` whose body is `raw`/`endraw`; the template lexer scans raw
/// content textually, so a tag inside a code fence still ends the block).
fn update_raw_depth(text: &str, raw: &mut usize) {
    for (tera, part) in tera_runs(text) {
        if !tera {
            continue;
        }
        let Some(body) = part
            .strip_prefix("{%")
            .and_then(|s| s.strip_suffix("%}"))
            .map(|s| s.trim().trim_matches('-').trim())
        else {
            continue;
        };
        if body == "raw" {
            *raw += 1;
        } else if body == "endraw" {
            *raw = raw.saturating_sub(1);
        }
    }
}

/// The template syntax runs of `text`: `(is_template, slice)` pairs in order —
/// every `{{ … }}`, `{% … %}` and `{# … #}` (quoted strings inside `{{`/`{%`
/// skip their own closing pair). Also swallows a trailing unclosed tag
/// (the source is mid-template-expansion).
fn tera_runs(text: &str) -> Vec<(bool, &str)> {
    use crate::tpl::lexer::{find_closer, find_opener};
    let bytes = text.as_bytes();
    let mut runs: Vec<(bool, &str)> = Vec::new();
    let mut start = 0;
    while let Some(rel) = find_opener(&bytes[start..]) {
        let open = start + rel;
        let (closer, respect_strings) = match bytes[open + 1] {
            b'{' => (b'}', true),
            b'%' => (b'%', true),
            _ => (b'#', false),
        };
        let end =
            find_closer(bytes, open + 2, closer, respect_strings).map_or(bytes.len(), |at| at + 2);
        if open > start {
            runs.push((false, &text[start..open]));
        }
        runs.push((true, &text[open..end]));
        start = end;
    }
    if start < text.len() {
        runs.push((false, &text[start..]));
    }
    if runs.is_empty() {
        runs.push((false, text));
    }
    runs
}

/// The Tera-aware rewrite (ADR 0020): text splits into plain and Tera
/// runs — Tera as raw `Html`, which `push_html` writes unescaped — and a
/// paragraph whose text is only Tera passes through without its `<p>`
/// wrapper and marker (no element is constructed). Code blocks and code
/// spans are Tera-literal: their text stays escaped, like any Markdown
/// code content.
fn rewrite(events: Vec<Event<'_>>) -> Vec<Event<'_>> {
    let mut out = Vec::with_capacity(events.len());
    let mut code_block = false;
    // Inside a `{% raw %}` block: Tera passes its content through
    // verbatim, so code there must NOT be Tera-literalized — the escape
    // braces would pass through raw and display as `{{ "{" }}` garbage
    // (review_0003 G07).
    let mut raw = 0usize;
    let mut index = 0;
    while index < events.len() {
        match &events[index] {
            // The marker precedes a constructed start tag. A paragraph
            // start begins a pure-Tera inspection: the paragraph's text up
            // to its end, its marker and its wrapper dropped when every
            // text run in it is Tera.
            Event::Html(text) if text.as_ref() == MARKER => {
                let starts_paragraph =
                    matches!(events.get(index + 1), Some(Event::Start(Tag::Paragraph)));
                if starts_paragraph {
                    // The paragraph's text as one string: a Tera span can
                    // span a softbreak (a multi-line `{# comment #}` —
                    // per-piece scanning read each line separately and
                    // left the comment visible as a paragraph).
                    let mut whole = String::new();
                    let mut pure = true;
                    let mut cursor = index + 2;
                    while cursor < events.len()
                        && !matches!(events[cursor], Event::End(TagEnd::Paragraph))
                    {
                        match &events[cursor] {
                            Event::Text(text) => whole.push_str(text),
                            Event::SoftBreak => whole.push('\n'),
                            _ => pure = false,
                        }
                        cursor += 1;
                    }
                    let ends = cursor < events.len();
                    if pure && ends && tera_runs(&whole).iter().all(|(tera, _)| *tera) {
                        // The paragraph's Tera tags pass through verbatim;
                        // their raw tags still count (Tera scans them).
                        update_raw_depth(&whole, &mut raw);
                        out.push(Event::Html(CowStr::Boxed(whole.into_boxed_str())));
                        index = cursor + 1;
                        continue;
                    }
                }
                out.push(Event::Html(CowStr::from(MARKER)));
                index += 1;
            }
            Event::Start(Tag::CodeBlock(_)) => {
                code_block = true;
                out.push(events[index].clone());
                index += 1;
            }
            Event::End(TagEnd::CodeBlock) => {
                code_block = false;
                out.push(events[index].clone());
                index += 1;
            }
            // Inline code: literal, escaped by `push_html` — and
            // Tera-literal: Tera never sees an original opener in it —
            // unless a raw block wraps it: Tera scans raw content
            // textually (its raw ends even inside a code fence), so the
            // verbatim content's own raw tags still count.
            Event::Code(code) => {
                if raw > 0 {
                    update_raw_depth(code, &mut raw);
                    out.push(Event::Code(code.clone()));
                } else {
                    out.push(Event::Code(tera_literal(code)));
                }
                index += 1;
            }
            Event::Text(text) if code_block => {
                if raw > 0 {
                    update_raw_depth(text, &mut raw);
                    out.push(Event::Text(text.clone()));
                } else {
                    out.push(Event::Text(tera_literal(text)));
                }
                index += 1;
            }
            // Raw HTML blocks/inline HTML stay verbatim (`Event::Html`), while
            // still tracking `{% raw %}`/`{% endraw %}` depth for later code.
            Event::Html(text) | Event::InlineHtml(text) => {
                if text.contains("raw") && text.contains("%}") {
                    update_raw_depth(text, &mut raw);
                }
                out.push(events[index].clone());
                index += 1;
            }
            Event::Text(text) => {
                if text.contains("raw") && text.contains("%}") {
                    update_raw_depth(text, &mut raw);
                }
                for (tera, part) in tera_runs(text) {
                    let owned = CowStr::Boxed(part.to_owned().into_boxed_str());
                    out.push(if tera {
                        Event::Html(owned)
                    } else {
                        Event::Text(owned)
                    });
                }
                index += 1;
            }
            event => {
                out.push(event.clone());
                index += 1;
            }
        }
    }
    out
}

/// Code text that Tera cannot execute: every `{` becomes an expression
/// printing a literal brace, so no original `{{`/`{%`/`{#` opener
/// survives (Tera sees only balanced expressions it runs). Code spans
/// and blocks keep their content verbatim — ADR 0020 — whether the
/// content is a variable reference, a raw block or an unbalanced string.
fn tera_literal(code: &CowStr<'_>) -> CowStr<'static> {
    let code: &str = code;
    // Owned: `out` must not borrow the event vector.
    CowStr::from(if code.contains('{') {
        code.replace('{', "{{ \"{\" }}")
    } else {
        code.to_owned()
    })
}

/// Rewrites each `MARKER + <tag …>` into `<tag … class="markdown">`
/// (appending to a tag that already has a class) and drops the markers.
fn inject_class(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(index) = rest.find(MARKER) {
        out.push_str(&rest[..index]);
        rest = &rest[index + MARKER.len()..];
        // The constructed start tag follows (pulldown may put a newline
        // between, since the marker leaves the output mid-line).
        let whitespace = rest.len() - rest.trim_start().len();
        out.push_str(&rest[..whitespace]);
        rest = &rest[whitespace..];
        let Some(tag) = rest.strip_prefix('<') else {
            // No tag after the marker (nothing to class): drop the marker.
            continue;
        };
        let Some(close) = tag.find('>') else {
            break;
        };
        let (inside, after) = tag.split_at(close);
        let name_end = inside
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .unwrap_or(inside.len());
        let (name, attrs) = inside.split_at(name_end);
        out.push('<');
        match attrs.find(" class=\"") {
            // Append inside the existing class list.
            Some(at) => {
                let value_at = at + " class=\"".len();
                match attrs[value_at..].find('"') {
                    // A class-like text inside another attribute's value
                    // with no closing `"`: leave the tag verbatim (review_0003 G04).
                    None => out.push_str(inside),
                    Some(value_rel) => {
                        let value_end = value_at + value_rel;
                        out.push_str(name);
                        out.push_str(&attrs[..value_end]);
                        out.push(' ');
                        out.push_str(MARKDOWN_CLASS);
                        out.push('"');
                        out.push_str(&attrs[value_end + 1..]);
                    }
                }
            }
            None => {
                out.push_str(name);
                out.push_str(" class=\"");
                out.push_str(MARKDOWN_CLASS);
                out.push('"');
                out.push_str(attrs);
            }
        }
        out.push('>');
        rest = &after[1..];
    }
    out.push_str(rest);
    out
}

/// Whether an asset path is a Markdown template.
pub(crate) fn is_markdown(name: &str) -> bool {
    name.ends_with(".md") || name.ends_with(".markdown")
}

#[cfg(test)]
#[path = "../testing/unit/md.rs"]
mod tests;
