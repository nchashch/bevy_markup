//! bevy_markup's FTL parser (ADR 0054, step 2; it grew out of ADR 0045's
//! load-time check). It follows fluent-syntax 0.12's `parse_runtime` and
//! everything it calls — the same pointer moves and the same errors at the
//! same positions — so every resource parses to the entries, Junk spans
//! and pattern text fluent-syntax gives it. Comments are skipped.
//!
//! What the port was for, it now does by construction:
//!
//! - nesting is counted (placeables and call arguments, the levels every
//!   recursion cycle passes through): a resource past [`MAX_FTL_NESTING`]
//!   is refused, so parsing and formatting stay within a 2 MB thread;
//! - a call has at most [`MAX_FTL_ARGUMENTS`] arguments (refused past it):
//!   the duplicate-name check compares each name with the earlier ones;
//! - positions are byte offsets at ASCII bytes, and nothing is sliced at
//!   an escape: an incomplete `\u`/`\U` escape before a multi-byte
//!   character is a syntax error, its entry Junk.

use std::fmt;

use super::ast;

/// The deepest nesting of placeables and call arguments a resource may
/// hold (a 2 MB debug thread parses and formats 64 select levels with
/// room to spare).
pub(crate) const MAX_FTL_NESTING: usize = 64;

/// The most arguments in one call.
pub(crate) const MAX_FTL_ARGUMENTS: usize = 64;

/// Why a resource was refused as a whole (with its 1-based line).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Refused {
    TooDeep(usize),
    TooManyArguments(usize),
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooDeep(line) => write!(
                f,
                "line {line}: placeables or function calls nest deeper than MAX_FTL_NESTING \
                 ({MAX_FTL_NESTING})"
            ),
            Self::TooManyArguments(line) => write!(
                f,
                "line {line}: a call has more than MAX_FTL_ARGUMENTS ({MAX_FTL_ARGUMENTS}) arguments"
            ),
        }
    }
}

/// A syntax error: the entry it's in becomes Junk.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SyntaxError {
    pub kind: &'static str,
    /// 1-based.
    pub line: usize,
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.kind)
    }
}

fn line_of(source: &[u8], offset: usize) -> usize {
    source[..offset.min(source.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

/// Parses `source`: the resource and its syntax errors (one per Junk
/// entry), or a refusal of the whole resource.
pub(crate) fn parse(source: &str) -> Result<(ast::Resource, Vec<SyntaxError>), Refused> {
    let mut parser = Parser::new(source);
    let resource = parser.parse()?;
    let errors = parser
        .errors
        .iter()
        .map(|&(kind, at)| SyntaxError {
            kind,
            line: line_of(source.as_bytes(), at),
        })
        .collect();
    Ok((resource, errors))
}

/// How a parse step stopped: a syntax error (the entry becomes Junk, as
/// in fluent-syntax) or a refusal of the whole resource.
#[derive(Debug)]
enum Stop {
    Error(&'static str, usize),
    TooDeep(usize),
    TooManyArguments(usize),
}

type Step<T> = std::result::Result<T, Stop>;

macro_rules! fail {
    ($kind:expr, $at:expr) => {
        return Err(Stop::Error($kind, $at))
    };
}

#[derive(PartialEq)]
enum Termination {
    LineFeed,
    Crlf,
    PlaceableStart,
    Eof,
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    InitialLineStart,
    LineStart,
    Continuation,
}

enum Placeholder {
    Placeable(ast::Expression),
    Text {
        start: usize,
        end: usize,
        indent: usize,
        role: Role,
    },
}

struct Parser<'a> {
    text: &'a str,
    source: &'a [u8],
    ptr: usize,
    length: usize,
    depth: usize,
    errors: Vec<(&'static str, usize)>,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str) -> Self {
        Parser {
            text,
            source: text.as_bytes(),
            ptr: 0,
            length: text.len(),
            depth: 0,
            errors: Vec::new(),
        }
    }

    fn byte(&self, at: usize) -> Option<u8> {
        self.source.get(at).copied()
    }

    fn current(&self) -> Option<u8> {
        self.byte(self.ptr)
    }

    /// The text between two positions (both at ASCII bytes or the ends,
    /// so on character boundaries; `get` keeps it total regardless).
    fn slice(&self, start: usize, end: usize) -> String {
        self.text.get(start..end).unwrap_or_default().to_owned()
    }

    /// Enters a nesting level (a placeable or call arguments).
    fn enter(&mut self) -> Step<()> {
        self.depth += 1;
        if self.depth > MAX_FTL_NESTING {
            return Err(Stop::TooDeep(self.ptr));
        }
        Ok(())
    }

    // ---- runtime.rs -----------------------------------------------------

    fn parse(&mut self) -> Result<ast::Resource, Refused> {
        let mut body = Vec::new();
        self.skip_blank_block();
        while self.ptr < self.length {
            let entry_start = self.ptr;
            match self.get_entry_runtime(entry_start) {
                Ok(Some(entry)) => body.push(entry),
                Ok(None) => {}
                Err(Stop::Error(kind, at)) => {
                    self.depth = 0;
                    self.skip_to_next_entry_start();
                    self.errors.push((kind, at));
                    body.push(ast::Entry::Junk {
                        start: entry_start,
                        end: self.ptr,
                    });
                }
                Err(Stop::TooDeep(at)) => {
                    return Err(Refused::TooDeep(line_of(self.source, at)));
                }
                Err(Stop::TooManyArguments(at)) => {
                    return Err(Refused::TooManyArguments(line_of(self.source, at)));
                }
            }
            self.skip_blank_block();
        }
        Ok(ast::Resource { body })
    }

    fn get_entry_runtime(&mut self, entry_start: usize) -> Step<Option<ast::Entry>> {
        Ok(match self.current() {
            Some(b'#') => {
                self.skip_comment();
                None
            }
            Some(b'-') => Some(ast::Entry::Term(self.get_term(entry_start)?)),
            _ => Some(ast::Entry::Message(self.get_message(entry_start)?)),
        })
    }

    // ---- core.rs ----------------------------------------------------------

    fn get_message(&mut self, entry_start: usize) -> Step<ast::Message> {
        let id = self.get_identifier()?;
        self.skip_blank_inline();
        self.expect_byte(b'=')?;
        let value = self.get_pattern()?;
        self.skip_blank_block();
        let attributes = self.get_attributes()?;
        if value.is_none() && attributes.is_empty() {
            fail!("a message needs a value or an attribute", entry_start);
        }
        Ok(ast::Message {
            id,
            value,
            attributes,
        })
    }

    fn get_term(&mut self, entry_start: usize) -> Step<ast::Term> {
        self.expect_byte(b'-')?;
        let id = self.get_identifier()?;
        self.skip_blank_inline();
        self.expect_byte(b'=')?;
        self.skip_blank_inline();
        let value = self.get_pattern()?;
        self.skip_blank_block();
        let attributes = self.get_attributes()?;
        match value {
            Some(value) => Ok(ast::Term {
                id,
                value,
                attributes,
            }),
            None => fail!("a term needs a value", entry_start),
        }
    }

    /// A failed attribute ends the list where it started (fluent-syntax's
    /// `get_attributes` is infallible), but a refusal still stops.
    fn get_attributes(&mut self) -> Step<Vec<ast::Attribute>> {
        let mut attributes = Vec::new();
        loop {
            let line_start = self.ptr;
            self.skip_blank_inline();
            if !self.take_byte_if(b'.') {
                self.ptr = line_start;
                break;
            }
            let depth = self.depth;
            match self.get_attribute() {
                Ok(attribute) => attributes.push(attribute),
                Err(Stop::Error(..)) => {
                    self.depth = depth;
                    self.ptr = line_start;
                    break;
                }
                Err(refusal) => return Err(refusal),
            }
        }
        Ok(attributes)
    }

    fn get_attribute(&mut self) -> Step<ast::Attribute> {
        let id = self.get_identifier()?;
        self.skip_blank_inline();
        self.expect_byte(b'=')?;
        match self.get_pattern()? {
            Some(value) => Ok(ast::Attribute { id, value }),
            None => fail!("an attribute needs a value", self.ptr),
        }
    }

    /// The identifier after its first byte (`self.ptr - 1`).
    fn get_identifier_unchecked(&mut self) -> ast::Identifier {
        let mut ptr = self.ptr;
        while matches!(self.byte(ptr), Some(b) if b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            ptr += 1;
        }
        let name = self.slice(self.ptr - 1, ptr);
        self.ptr = ptr;
        ast::Identifier { name }
    }

    fn get_identifier(&mut self) -> Step<ast::Identifier> {
        if !self.is_identifier_start() {
            fail!("expected an identifier (a-z, A-Z)", self.ptr);
        }
        self.ptr += 1;
        Ok(self.get_identifier_unchecked())
    }

    fn get_attribute_accessor(&mut self) -> Step<Option<ast::Identifier>> {
        if self.take_byte_if(b'.') {
            Ok(Some(self.get_identifier()?))
        } else {
            Ok(None)
        }
    }

    fn get_variant_key(&mut self) -> Step<ast::VariantKey> {
        self.skip_blank();
        let key = if self.is_number_start() {
            ast::VariantKey::NumberLiteral {
                value: self.get_number_literal()?,
            }
        } else {
            ast::VariantKey::Identifier {
                name: self.get_identifier()?.name,
            }
        };
        self.skip_blank();
        self.expect_byte(b']')?;
        Ok(key)
    }

    fn get_variants(&mut self) -> Step<Vec<ast::Variant>> {
        let mut variants = Vec::new();
        let mut has_default = false;
        loop {
            let default = self.take_byte_if(b'*');
            if default {
                if has_default {
                    fail!("more than one default variant", self.ptr);
                }
                has_default = true;
            }
            if !self.take_byte_if(b'[') {
                break;
            }
            let key = self.get_variant_key()?;
            match self.get_pattern()? {
                Some(value) => {
                    variants.push(ast::Variant {
                        key,
                        value,
                        default,
                    });
                    self.skip_blank();
                }
                None => fail!("a variant needs a value", self.ptr),
            }
        }
        if has_default {
            Ok(variants)
        } else {
            fail!("a select needs a default variant", self.ptr)
        }
    }

    /// After a `{`: one nesting level.
    fn get_placeable(&mut self) -> Step<ast::Expression> {
        self.enter()?;
        self.skip_blank();
        let expression = self.get_expression()?;
        self.skip_blank_inline();
        self.expect_byte(b'}')?;
        if matches!(
            expression,
            ast::Expression::Inline(ast::InlineExpression::TermReference {
                attribute: Some(_),
                ..
            })
        ) {
            fail!("a term attribute can't be a placeable", self.ptr);
        }
        self.depth -= 1;
        Ok(expression)
    }

    // ---- pattern.rs -------------------------------------------------------

    fn get_pattern(&mut self) -> Step<Option<ast::Pattern>> {
        let mut elements: Vec<Placeholder> = Vec::new();
        let mut last_non_blank = None;
        let mut common_indent: Option<usize> = None;

        self.skip_blank_inline();
        let mut role = if self.skip_eol() {
            self.skip_blank_block();
            Role::LineStart
        } else {
            Role::InitialLineStart
        };

        while self.ptr < self.length {
            if self.take_byte_if(b'{') {
                if role == Role::LineStart {
                    common_indent = Some(0);
                }
                let expression = self.get_placeable()?;
                last_non_blank = Some(elements.len());
                elements.push(Placeholder::Placeable(expression));
                role = Role::Continuation;
            } else {
                let slice_start = self.ptr;
                let mut indent = 0;
                if role == Role::LineStart {
                    indent = self.skip_blank_inline();
                    match self.current() {
                        Some(b) if indent == 0 => {
                            if b != b'\r' && b != b'\n' {
                                break;
                            }
                        }
                        Some(b) => {
                            if matches!(b, b'.' | b'}' | b'[' | b'*') {
                                self.ptr = slice_start;
                                break;
                            }
                        }
                        None => break,
                    }
                }
                let (start, end, non_blank, termination) = self.get_text_slice()?;
                if start != end {
                    if role == Role::LineStart && non_blank {
                        common_indent = Some(common_indent.map_or(indent, |c| c.min(indent)));
                    }
                    if role != Role::LineStart || non_blank || termination == Termination::LineFeed
                    {
                        if non_blank {
                            last_non_blank = Some(elements.len());
                        }
                        elements.push(Placeholder::Text {
                            start: slice_start,
                            end,
                            indent,
                            role,
                        });
                    }
                }
                role = match termination {
                    Termination::LineFeed | Termination::Crlf => Role::LineStart,
                    Termination::PlaceableStart | Termination::Eof => Role::Continuation,
                };
            }
        }

        let Some(last_non_blank) = last_non_blank else {
            return Ok(None);
        };
        let elements = elements
            .into_iter()
            .take(last_non_blank + 1)
            .enumerate()
            .map(|(i, element)| match element {
                Placeholder::Placeable(expression) => ast::PatternElement::Placeable { expression },
                Placeholder::Text {
                    start,
                    end,
                    indent,
                    role,
                } => {
                    let start = if role == Role::LineStart {
                        start + common_indent.map_or(indent, |c| indent.min(c))
                    } else {
                        start
                    };
                    let mut value = self.slice(start, end);
                    if i == last_non_blank {
                        let trimmed = value.trim_end_matches([' ', '\r', '\n']).len();
                        value.truncate(trimmed);
                    }
                    ast::PatternElement::TextElement { value }
                }
            })
            .collect();
        Ok(Some(ast::Pattern { elements }))
    }

    /// A text run: `(start, end, non-blank, why it ended)`.
    fn get_text_slice(&mut self) -> Step<(usize, usize, bool, Termination)> {
        let start = self.ptr;
        let mut non_blank = false;
        while let Some(b) = self.current() {
            match b {
                b'\n' => {
                    self.ptr += 1;
                    return Ok((start, self.ptr, non_blank, Termination::LineFeed));
                }
                b'\r' if self.byte(self.ptr + 1) == Some(b'\n') => {
                    self.ptr += 1;
                    return Ok((start, self.ptr - 1, non_blank, Termination::Crlf));
                }
                b'{' => return Ok((start, self.ptr, non_blank, Termination::PlaceableStart)),
                b'}' => fail!("an unbalanced `}`", self.ptr),
                b' ' => self.ptr += 1,
                _ => {
                    non_blank = true;
                    self.ptr += 1;
                }
            }
        }
        Ok((start, self.ptr, non_blank, Termination::Eof))
    }

    // ---- expression.rs ----------------------------------------------------

    fn get_expression(&mut self) -> Step<ast::Expression> {
        let expression = self.get_inline_expression(false)?;
        self.skip_blank();
        if !self.is_current_byte(b'-') || self.byte(self.ptr + 1) != Some(b'>') {
            if matches!(
                expression,
                ast::InlineExpression::TermReference {
                    attribute: Some(_),
                    ..
                }
            ) {
                fail!("a term attribute can't be a placeable", self.ptr);
            }
            return Ok(ast::Expression::Inline(expression));
        }
        match &expression {
            ast::InlineExpression::MessageReference { .. } => {
                fail!("a message can't be a selector", self.ptr)
            }
            ast::InlineExpression::TermReference {
                attribute: None, ..
            } => fail!("a term can't be a selector", self.ptr),
            ast::InlineExpression::TermReference { .. }
            | ast::InlineExpression::StringLiteral { .. }
            | ast::InlineExpression::NumberLiteral { .. }
            | ast::InlineExpression::VariableReference { .. }
            | ast::InlineExpression::FunctionReference { .. } => {}
            ast::InlineExpression::Placeable { .. } => {
                fail!("expected a simple expression as a selector", self.ptr)
            }
        }
        self.ptr += 2; // ->
        self.skip_blank_inline();
        if !self.skip_eol() {
            fail!("expected a line break after `->`", self.ptr);
        }
        self.skip_blank();
        let variants = self.get_variants()?;
        Ok(ast::Expression::Select {
            selector: expression,
            variants,
        })
    }

    fn get_inline_expression(&mut self, only_literal: bool) -> Step<ast::InlineExpression> {
        match self.current() {
            Some(b'"') => {
                self.ptr += 1;
                let start = self.ptr;
                while let Some(b) = self.current() {
                    match b {
                        b'\\' => match self.byte(self.ptr + 1) {
                            Some(b'\\' | b'{' | b'"') => self.ptr += 2,
                            Some(b'u') => {
                                self.ptr += 2;
                                self.skip_unicode_escape_sequence(4)?;
                            }
                            Some(b'U') => {
                                self.ptr += 2;
                                self.skip_unicode_escape_sequence(6)?;
                            }
                            _ => fail!("an unknown escape sequence", self.ptr),
                        },
                        b'"' => break,
                        b'\n' => fail!("an unterminated string literal", self.ptr),
                        _ => self.ptr += 1,
                    }
                }
                self.expect_byte(b'"')?;
                let value = self.slice(start, self.ptr - 1);
                Ok(ast::InlineExpression::StringLiteral { value })
            }
            Some(b) if b.is_ascii_digit() => Ok(ast::InlineExpression::NumberLiteral {
                value: self.get_number_literal()?,
            }),
            Some(b'-') if !only_literal => {
                self.ptr += 1;
                if self.is_identifier_start() {
                    self.ptr += 1;
                    let id = self.get_identifier_unchecked();
                    let attribute = self.get_attribute_accessor()?;
                    let arguments = self.get_call_arguments()?;
                    Ok(ast::InlineExpression::TermReference {
                        id,
                        attribute,
                        arguments,
                    })
                } else {
                    self.ptr -= 1;
                    Ok(ast::InlineExpression::NumberLiteral {
                        value: self.get_number_literal()?,
                    })
                }
            }
            Some(b'$') if !only_literal => {
                self.ptr += 1;
                let id = self.get_identifier()?;
                Ok(ast::InlineExpression::VariableReference { id })
            }
            Some(b) if b.is_ascii_alphabetic() => {
                self.ptr += 1;
                let id = self.get_identifier_unchecked();
                match self.get_call_arguments()? {
                    Some(arguments) => {
                        let callee = id.name.bytes().all(|c| {
                            c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_' || c == b'-'
                        });
                        if !callee {
                            fail!("a function name is upper case", self.ptr);
                        }
                        Ok(ast::InlineExpression::FunctionReference { id, arguments })
                    }
                    None => {
                        let attribute = self.get_attribute_accessor()?;
                        Ok(ast::InlineExpression::MessageReference { id, attribute })
                    }
                }
            }
            Some(b'{') if !only_literal => {
                self.ptr += 1;
                let expression = self.get_placeable()?;
                Ok(ast::InlineExpression::Placeable {
                    expression: Box::new(expression),
                })
            }
            _ if only_literal => fail!("expected a literal", self.ptr),
            _ => fail!("expected an inline expression", self.ptr),
        }
    }

    /// The arguments of a call, if there are any; one nesting level
    /// while inside them.
    fn get_call_arguments(&mut self) -> Step<Option<ast::CallArguments>> {
        self.skip_blank();
        if !self.take_byte_if(b'(') {
            return Ok(None);
        }
        self.enter()?;
        let mut positional = Vec::new();
        let mut named: Vec<ast::NamedArgument> = Vec::new();
        self.skip_blank();
        while self.ptr < self.length {
            if self.is_current_byte(b')') {
                break;
            }
            if positional.len() + named.len() >= MAX_FTL_ARGUMENTS {
                return Err(Stop::TooManyArguments(self.ptr));
            }
            let expression = self.get_inline_expression(false)?;
            match expression {
                ast::InlineExpression::MessageReference {
                    id,
                    attribute: None,
                } => {
                    self.skip_blank();
                    if self.is_current_byte(b':') {
                        if named.iter().any(|argument| argument.name.name == id.name) {
                            fail!("a named argument repeats a name", self.ptr);
                        }
                        self.ptr += 1;
                        self.skip_blank();
                        let value = self.get_inline_expression(true)?;
                        named.push(ast::NamedArgument { name: id, value });
                    } else {
                        if !named.is_empty() {
                            fail!("a positional argument after a named one", self.ptr);
                        }
                        positional.push(ast::InlineExpression::MessageReference {
                            id,
                            attribute: None,
                        });
                    }
                }
                expression => {
                    if !named.is_empty() {
                        fail!("a positional argument after a named one", self.ptr);
                    }
                    positional.push(expression);
                }
            }
            self.skip_blank();
            self.take_byte_if(b',');
            self.skip_blank();
        }
        self.expect_byte(b')')?;
        self.depth -= 1;
        Ok(Some(ast::CallArguments { positional, named }))
    }

    // ---- helper.rs, comment.rs --------------------------------------------

    fn is_current_byte(&self, b: u8) -> bool {
        self.current() == Some(b)
    }

    fn skip_to_next_entry_start(&mut self) {
        while let Some(b) = self.current() {
            let new_line = self.ptr == 0 || self.byte(self.ptr - 1) == Some(b'\n');
            if new_line && (b.is_ascii_alphabetic() || b == b'-' || b == b'#') {
                break;
            }
            self.ptr += 1;
        }
    }

    fn skip_eol(&mut self) -> bool {
        match self.current() {
            Some(b'\n') => {
                self.ptr += 1;
                true
            }
            Some(b'\r') if self.byte(self.ptr + 1) == Some(b'\n') => {
                self.ptr += 2;
                true
            }
            _ => false,
        }
    }

    /// `length` hex digits; fewer is a syntax error (nothing is sliced, so
    /// a multi-byte character after them is just a byte that isn't one).
    fn skip_unicode_escape_sequence(&mut self, length: usize) -> Step<()> {
        let start = self.ptr;
        for _ in 0..length {
            match self.current() {
                Some(b) if b.is_ascii_hexdigit() => self.ptr += 1,
                _ => break,
            }
        }
        if self.ptr - start != length {
            fail!("an invalid unicode escape sequence", self.ptr);
        }
        Ok(())
    }

    fn is_identifier_start(&self) -> bool {
        matches!(self.current(), Some(b) if b.is_ascii_alphabetic())
    }

    fn take_byte_if(&mut self, b: u8) -> bool {
        if self.is_current_byte(b) {
            self.ptr += 1;
            true
        } else {
            false
        }
    }

    fn skip_blank_block(&mut self) {
        loop {
            let start = self.ptr;
            self.skip_blank_inline();
            if !self.skip_eol() {
                self.ptr = start;
                break;
            }
        }
    }

    fn skip_blank(&mut self) {
        loop {
            match self.current() {
                Some(b' ' | b'\n') => self.ptr += 1,
                Some(b'\r') if self.byte(self.ptr + 1) == Some(b'\n') => self.ptr += 2,
                _ => break,
            }
        }
    }

    fn skip_blank_inline(&mut self) -> usize {
        let start = self.ptr;
        while self.current() == Some(b' ') {
            self.ptr += 1;
        }
        self.ptr - start
    }

    fn expect_byte(&mut self, b: u8) -> Step<()> {
        if !self.is_current_byte(b) {
            fail!(
                match b {
                    b'=' => "expected `=`",
                    b'}' => "expected `}`",
                    b']' => "expected `]`",
                    b')' => "expected `)`",
                    b'"' => "expected `\"`",
                    b'-' => "expected `-`",
                    _ => "expected a token",
                },
                self.ptr
            );
        }
        self.ptr += 1;
        Ok(())
    }

    fn is_number_start(&self) -> bool {
        matches!(self.current(), Some(b) if b.is_ascii_digit() || b == b'-')
    }

    fn is_eol(&self) -> bool {
        match self.current() {
            Some(b'\n') | None => true,
            Some(b'\r') => self.byte(self.ptr + 1) == Some(b'\n'),
            _ => false,
        }
    }

    fn skip_digits(&mut self) -> Step<()> {
        let start = self.ptr;
        while matches!(self.current(), Some(b) if b.is_ascii_digit()) {
            self.ptr += 1;
        }
        if start == self.ptr {
            fail!("expected a digit", self.ptr);
        }
        Ok(())
    }

    fn get_number_literal(&mut self) -> Step<String> {
        let start = self.ptr;
        self.take_byte_if(b'-');
        self.skip_digits()?;
        if self.take_byte_if(b'.') {
            self.skip_digits()?;
        }
        Ok(self.slice(start, self.ptr))
    }

    fn skip_comment(&mut self) {
        loop {
            while self.ptr < self.length && !self.is_eol() {
                self.ptr += 1;
            }
            self.ptr += 1;
            if self.is_current_byte(b'#') {
                self.ptr += 1;
            } else {
                break;
            }
        }
    }
}

#[cfg(test)]
#[path = "../../testing/unit/ftl_parser.rs"]
mod tests;
