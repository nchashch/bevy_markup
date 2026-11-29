//! O(N) bounded template lexer (ADR 0053).
//!
//! Splits a template into literal text, `{{ ... }}` expressions, and
//! `{% ... %}` tags while applying `{{-`/`-}}`/`{%-`/`-%}`/`{#-`/`-#}`
//! whitespace trimming, stripping `{# ... #}` comments, and passing
//! `{% raw %}...{% endraw %}` bodies through verbatim.

use super::TemplateError;

/// Top-level template chunks produced by [`lex`].
#[derive(Clone, Debug, PartialEq)]
pub enum Chunk {
    Text(String),
    Expr(Vec<Token>),
    Tag(Vec<Token>),
}

/// Tokens inside `{{ ... }}` and `{% ... %}` delimiters.
#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    Ident(String),
    Str(String),
    Int(i64),
    Float(f64),
    Dot,
    Comma,
    Pipe,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Eq,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Tilde,  // recognized so parser emits a helpful diagnostic
    LBrace, // recognized so parser emits a helpful diagnostic
    RBrace,
    Colon,
}

/// Splits `source` into chunks under explicit source-byte and token caps.
pub fn lex(
    name: &str,
    source: &str,
    max_source_bytes: usize,
    max_tokens: usize,
) -> Result<Vec<Chunk>, TemplateError> {
    if source.len() > max_source_bytes {
        return Err(TemplateError::limit(format!(
            "{name}: template source ({} bytes) exceeds MAX_TEMPLATE_SOURCE_BYTES ({max_source_bytes})",
            source.len()
        )));
    }

    let bytes = source.as_bytes();
    let mut chunks = Vec::new();
    let mut pos = 0usize;
    let mut trim_next_leading = false;
    let mut total_tokens = 0usize;

    while pos < bytes.len() {
        let Some(rel) = find_opener(&bytes[pos..]) else {
            push_text(&mut chunks, &source[pos..], trim_next_leading);
            break;
        };
        let open = pos + rel;
        if open > pos {
            push_text(&mut chunks, &source[pos..open], trim_next_leading);
        }

        let kind = bytes[open + 1];
        let mut inner_start = open + 2;
        if bytes.get(inner_start) == Some(&b'-') {
            inner_start += 1;
            trim_prev_trailing(&mut chunks);
        }

        let (closer, respect_strings) = match kind {
            b'#' => (b'#', false),
            b'{' => (b'}', true),
            b'%' => (b'%', true),
            _ => unreachable!(),
        };
        let Some(end) = find_closer(bytes, inner_start, closer, respect_strings) else {
            let delim = match kind {
                b'#' => "{#",
                b'{' => "{{",
                _ => "{%",
            };
            return Err(TemplateError::syntax(format!("{name}: unclosed `{delim}`")));
        };
        let (inner_end, trim_right) = if end > inner_start && bytes[end - 1] == b'-' {
            (end - 1, true)
        } else {
            (end, false)
        };

        if kind == b'#' {
            trim_next_leading = trim_right;
            pos = end + 2;
            continue;
        }

        let tokens = lex_inner(name, &source[inner_start..inner_end], max_tokens - total_tokens)?;
        total_tokens += tokens.len();

        if kind == b'%' && matches!(tokens.as_slice(), [Token::Ident(kw)] if kw == "raw") {
            let raw_start = end + 2;
            let (raw_end, after_endraw, endraw_trim_right) = find_endraw(name, source, raw_start)?;
            let raw_text = &source[raw_start..raw_end];
            push_text(&mut chunks, raw_text, trim_right);
            trim_next_leading = endraw_trim_right;
            pos = after_endraw;
        } else {
            chunks.push(if kind == b'{' {
                Chunk::Expr(tokens)
            } else {
                Chunk::Tag(tokens)
            });
            trim_next_leading = trim_right;
            pos = end + 2;
        }
    }

    Ok(chunks)
}

fn push_text(chunks: &mut Vec<Chunk>, text: &str, trim_leading: bool) {
    let text = if trim_leading { text.trim_start() } else { text };
    if text.is_empty() {
        return;
    }
    if let Some(Chunk::Text(prev)) = chunks.last_mut() {
        prev.push_str(text);
    } else {
        chunks.push(Chunk::Text(text.to_owned()));
    }
}

fn trim_prev_trailing(chunks: &mut Vec<Chunk>) {
    if let Some(Chunk::Text(prev)) = chunks.last_mut() {
        prev.truncate(prev.trim_end().len());
        if prev.is_empty() {
            chunks.pop();
        }
    }
}

/// Finds the next `{{`, `{%`, or `{#` in `bytes`.
fn find_opener(bytes: &[u8]) -> Option<usize> {
    (0..bytes.len().saturating_sub(1))
        .find(|&i| bytes[i] == b'{' && matches!(bytes[i + 1], b'{' | b'%' | b'#'))
}

/// Finds `closer` followed by `}` starting at `start`, skipping quoted strings
/// when `respect_strings` is true.
fn find_closer(bytes: &[u8], start: usize, closer: u8, respect_strings: bool) -> Option<usize> {
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i + 1 < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if respect_strings && matches!(b, b'"' | b'\'') {
            quote = Some(b);
        } else if b == closer && bytes[i + 1] == b'}' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Finds `{% endraw %}` (with optional `-` trim markers) starting at `from`.
/// Returns `(raw_end, after_endraw_pos, endraw_trim_right)`.
fn find_endraw(name: &str, source: &str, from: usize) -> Result<(usize, usize, bool), TemplateError> {
    let bytes = source.as_bytes();
    let mut cursor = from;
    while let Some(next) = source[cursor..].find("{%") {
        let open = cursor + next;
        let Some(close_rel) = source[open + 2..].find("%}") else {
            break;
        };
        let close = open + 2 + close_rel;
        let tag_open = source[open..close]
            .rfind("{%")
            .map_or(open, |rel| open + rel);
        let trim_left = bytes.get(tag_open + 2) == Some(&b'-');
        let inner_start = tag_open + 2 + usize::from(trim_left);
        if inner_start <= close {
            let trim_right = close > inner_start && bytes[close - 1] == b'-';
            let inner_end = close - usize::from(trim_right);
            if source[inner_start..inner_end].trim() == "endraw" {
                let raw_end = if trim_left {
                    from + source[from..tag_open].trim_end().len()
                } else {
                    tag_open
                };
                return Ok((raw_end, close + 2, trim_right));
            }
        }
        cursor = close + 2;
    }
    Err(TemplateError::syntax(format!(
        "{name}: unclosed `{{% raw %}}` block"
    )))
}

fn lex_inner(name: &str, input: &str, budget: usize) -> Result<Vec<Token>, TemplateError> {
    let bytes = input.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if tokens.len() >= budget {
            return Err(TemplateError::limit(format!(
                "{name}: template exceeds maximum token count"
            )));
        }
        let single = match b {
            b'.' => Some(Token::Dot),
            b',' => Some(Token::Comma),
            b'|' => Some(Token::Pipe),
            b'(' => Some(Token::LParen),
            b')' => Some(Token::RParen),
            b'[' => Some(Token::LBracket),
            b']' => Some(Token::RBracket),
            b'{' => Some(Token::LBrace),
            b'}' => Some(Token::RBrace),
            b':' => Some(Token::Colon),
            b'+' => Some(Token::Plus),
            b'-' => Some(Token::Minus),
            b'*' => Some(Token::Star),
            b'/' => Some(Token::Slash),
            b'%' => Some(Token::Percent),
            b'~' => Some(Token::Tilde),
            _ => None,
        };
        if let Some(tok) = single {
            tokens.push(tok);
            i += 1;
            continue;
        }
        let eq_next = bytes.get(i + 1) == Some(&b'=');
        match b {
            b'=' => {
                tokens.push(if eq_next { Token::EqEq } else { Token::Eq });
                i += 1 + usize::from(eq_next);
            }
            b'!' if eq_next => {
                tokens.push(Token::NotEq);
                i += 2;
            }
            b'!' => {
                return Err(TemplateError::syntax(format!(
                    "{name}: unexpected `!` (use `not` for boolean negation)"
                )));
            }
            b'<' => {
                tokens.push(if eq_next { Token::Le } else { Token::Lt });
                i += 1 + usize::from(eq_next);
            }
            b'>' => {
                tokens.push(if eq_next { Token::Ge } else { Token::Gt });
                i += 1 + usize::from(eq_next);
            }
            b'"' | b'\'' => {
                let (s, next) = lex_string(name, input, i)?;
                tokens.push(Token::Str(s));
                i = next;
            }
            b'0'..=b'9' => {
                let (tok, next) = lex_number(name, input, i)?;
                tokens.push(tok);
                i = next;
            }
            _ if b.is_ascii_alphabetic() || b == b'_' => {
                let start = i;
                while bytes
                    .get(i)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
                {
                    i += 1;
                }
                tokens.push(Token::Ident(input[start..i].to_owned()));
            }
            _ => {
                let ch = input[i..].chars().next().unwrap_or('?');
                return Err(TemplateError::syntax(format!(
                    "{name}: unexpected character `{ch}` in template tag"
                )));
            }
        }
    }
    Ok(tokens)
}

fn lex_number(name: &str, input: &str, start: usize) -> Result<(Token, usize), TemplateError> {
    let bytes = input.as_bytes();
    let mut i = start;
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i += 1;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        let num: f64 = input[start..i].parse().map_err(|_| {
            TemplateError::syntax(format!("{name}: invalid float literal `{}`", &input[start..i]))
        })?;
        if !num.is_finite() {
            return Err(TemplateError::syntax(format!(
                "{name}: non-finite float literal `{}`",
                &input[start..i]
            )));
        }
        Ok((Token::Float(num), i))
    } else {
        let num: i64 = input[start..i].parse().map_err(|_| {
            TemplateError::syntax(format!(
                "{name}: invalid integer literal `{}`",
                &input[start..i]
            ))
        })?;
        Ok((Token::Int(num), i))
    }
}

fn lex_string(name: &str, input: &str, start: usize) -> Result<(String, usize), TemplateError> {
    let bytes = input.as_bytes();
    let quote = bytes[start];
    let mut i = start + 1;
    let mut out = String::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == quote {
            return Ok((out, i + 1));
        }
        if b == b'\\' {
            i += 1;
            let Some(ch) = input[i..].chars().next() else {
                return Err(TemplateError::syntax(format!(
                    "{name}: unterminated string escape"
                )));
            };
            match ch {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                '\'' => out.push('\''),
                '0' => out.push('\0'),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
            i += ch.len_utf8();
        } else {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    Err(TemplateError::syntax(format!(
        "{name}: unterminated string literal"
    )))
}
