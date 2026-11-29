//! Linear-time template lexer for Jinja-compatible delimiters (`{{`, `{%`,
//! `{#`, whitespace trimming `-`, and `{% raw %}...{% endraw %}`).

use super::TemplateError;

/// A top-level piece of a template after outer delimiter splitting.
#[derive(Clone, Debug, PartialEq)]
pub enum Chunk {
    Text(String),
    Expr(Vec<Token>),
    Tag(Vec<Token>),
}

/// A token inside `{{ ... }}` or `{% ... %}`.
#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    Ident(String),
    Str(String),
    Int(i64),
    Float(f64),
    // Punctuation & operators
    Dot,
    Comma,
    Pipe,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Eq,       // =
    EqEq,     // ==
    NotEq,    // !=
    Lt,       // <
    Le,       // <=
    Gt,       // >
    Ge,       // >=
    Plus,     // +
    Minus,    // -
    Star,     // *
    Slash,    // /
    Percent,  // %
    Tilde,    // ~ (recognized so parser emits a helpful diagnostic)
    LBrace,   // { (recognized so parser emits a helpful diagnostic)
    RBrace,   // }
    Colon,    // :
}

/// Splits `source` into chunks, applying `{{-`/`-}}`/`{%-`/`-%}`/`{#-`/`-#}`
/// whitespace trimming and `{% raw %}...{% endraw %}` verbatim blocks.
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
    let mut chunks: Vec<Chunk> = Vec::new();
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
        let trim_left = bytes.get(inner_start) == Some(&b'-');
        if trim_left {
            inner_start += 1;
            trim_prev_trailing(&mut chunks);
        }

        match kind {
            b'#' => {
                // Comment `{# ... #}`
                let Some(end) = find_closer(bytes, inner_start, b'#', false) else {
                    return Err(TemplateError::syntax(format!(
                        "{name}: unclosed comment `{{#`"
                    )));
                };
                let trim_right = end > inner_start && bytes[end - 1] == b'-';
                trim_next_leading = trim_right;
                pos = end + 2;
            }
            b'{' | b'%' => {
                let closer = if kind == b'{' { b'}' } else { b'%' };
                let Some(end) = find_closer(bytes, inner_start, closer, true) else {
                    let delim = if kind == b'{' { "{{" } else { "{%" };
                    return Err(TemplateError::syntax(format!(
                        "{name}: unclosed `{delim}`"
                    )));
                };
                let (inner_end, trim_right) = if end > inner_start && bytes[end - 1] == b'-' {
                    (end - 1, true)
                } else {
                    (end, false)
                };
                let inner = &source[inner_start..inner_end];
                let tokens = lex_inner(name, inner, max_tokens - total_tokens)?;
                total_tokens += tokens.len();

                if kind == b'%'
                    && matches!(tokens.as_slice(), [Token::Ident(kw)] if kw == "raw")
                {
                    // Scan verbatim until matching `{% endraw %}` / `{%- endraw -%}`.
                    let raw_start = end + 2;
                    let (raw_end, after_endraw, endraw_trim_right) =
                        find_endraw(name, source, raw_start)?;
                    let mut raw_text = &source[raw_start..raw_end];
                    if trim_right {
                        raw_text = raw_text.trim_start();
                    }
                    push_text(&mut chunks, raw_text, false);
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
            _ => unreachable!(),
        }
    }

    Ok(chunks)
}

fn push_text(chunks: &mut Vec<Chunk>, text: &str, trim_leading: bool) {
    let text = if trim_leading {
        text.trim_start()
    } else {
        text
    };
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
        let trimmed_len = prev.trim_end().len();
        prev.truncate(trimmed_len);
        if prev.is_empty() {
            chunks.pop();
        }
    }
}

/// Finds the next `{{`, `{%`, or `{#` in `bytes`.
fn find_opener(bytes: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'{' && matches!(bytes[i + 1], b'{' | b'%' | b'#') {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Finds `closer` followed by `}` starting at `start`, skipping quoted strings
/// when `respect_strings` is true.
fn find_closer(bytes: &[u8], start: usize, closer: u8, respect_strings: bool) -> Option<usize> {
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i + 1 < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if respect_strings && (b == b'"' || b == b'\'') {
            quote = Some(b);
            i += 1;
            continue;
        }
        if b == closer && bytes[i + 1] == b'}' {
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
    let mut i = from;
    while i + 1 < bytes.len() {
        if bytes[i] == b'{' && bytes[i + 1] == b'%' {
            let mut inner_start = i + 2;
            let trim_left = bytes.get(inner_start) == Some(&b'-');
            if trim_left {
                inner_start += 1;
            }
            if let Some(end) = find_closer(bytes, inner_start, b'%', false) {
                let (inner_end, trim_right) = if end > inner_start && bytes[end - 1] == b'-' {
                    (end - 1, true)
                } else {
                    (end, false)
                };
                if source[inner_start..inner_end].trim() == "endraw" {
                    let raw_end = if trim_left {
                        from + source[from..i].trim_end().len()
                    } else {
                        i
                    };
                    return Ok((raw_end, end + 2, trim_right));
                }
            }
        }
        i += 1;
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
        match b {
            b'.' => {
                tokens.push(Token::Dot);
                i += 1;
            }
            b',' => {
                tokens.push(Token::Comma);
                i += 1;
            }
            b'|' => {
                tokens.push(Token::Pipe);
                i += 1;
            }
            b'(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            b')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            b'[' => {
                tokens.push(Token::LBracket);
                i += 1;
            }
            b']' => {
                tokens.push(Token::RBracket);
                i += 1;
            }
            b'{' => {
                tokens.push(Token::LBrace);
                i += 1;
            }
            b'}' => {
                tokens.push(Token::RBrace);
                i += 1;
            }
            b':' => {
                tokens.push(Token::Colon);
                i += 1;
            }
            b'+' => {
                tokens.push(Token::Plus);
                i += 1;
            }
            b'-' => {
                tokens.push(Token::Minus);
                i += 1;
            }
            b'*' => {
                tokens.push(Token::Star);
                i += 1;
            }
            b'/' => {
                tokens.push(Token::Slash);
                i += 1;
            }
            b'%' => {
                tokens.push(Token::Percent);
                i += 1;
            }
            b'~' => {
                tokens.push(Token::Tilde);
                i += 1;
            }
            b'=' => {
                if bytes.get(i + 1) == Some(&b'=') {
                    tokens.push(Token::EqEq);
                    i += 2;
                } else {
                    tokens.push(Token::Eq);
                    i += 1;
                }
            }
            b'!' => {
                if bytes.get(i + 1) == Some(&b'=') {
                    tokens.push(Token::NotEq);
                    i += 2;
                } else {
                    return Err(TemplateError::syntax(format!(
                        "{name}: unexpected `!` (use `not` for boolean negation)"
                    )));
                }
            }
            b'<' => {
                if bytes.get(i + 1) == Some(&b'=') {
                    tokens.push(Token::Le);
                    i += 2;
                } else {
                    tokens.push(Token::Lt);
                    i += 1;
                }
            }
            b'>' => {
                if bytes.get(i + 1) == Some(&b'=') {
                    tokens.push(Token::Ge);
                    i += 2;
                } else {
                    tokens.push(Token::Gt);
                    i += 1;
                }
            }
            b'"' | b'\'' => {
                let (s, next) = lex_string(name, input, i)?;
                tokens.push(Token::Str(s));
                i = next;
            }
            b'0'..=b'9' => {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if bytes.get(i) == Some(&b'.')
                    && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)
                {
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    let num: f64 = input[start..i].parse().map_err(|_| {
                        TemplateError::syntax(format!(
                            "{name}: invalid float literal `{}`",
                            &input[start..i]
                        ))
                    })?;
                    if !num.is_finite() {
                        return Err(TemplateError::syntax(format!(
                            "{name}: non-finite float literal `{}`",
                            &input[start..i]
                        )));
                    }
                    tokens.push(Token::Float(num));
                } else {
                    let num: i64 = input[start..i].parse().map_err(|_| {
                        TemplateError::syntax(format!(
                            "{name}: invalid integer literal `{}`",
                            &input[start..i]
                        ))
                    })?;
                    tokens.push(Token::Int(num));
                }
            }
            _ if b.is_ascii_alphabetic() || b == b'_' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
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
            let Some(&esc) = bytes.get(i) else {
                return Err(TemplateError::syntax(format!(
                    "{name}: unterminated string escape"
                )));
            };
            match esc {
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'\\' => out.push('\\'),
                b'"' => out.push('"'),
                b'\'' => out.push('\''),
                b'0' => out.push('\0'),
                other => {
                    out.push('\\');
                    out.push(other as char);
                }
            }
            i += 1;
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
