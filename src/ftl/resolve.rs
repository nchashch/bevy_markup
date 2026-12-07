//! The formatter (ADR 0054): fluent-bundle 0.16's resolution order and
//! output, with every limit an error — placeables per call, recursion
//! depth, bytes written, steps — and every case the input reaches a value
//! or an error.

use fluent_syntax::ast;
use intl_pluralrules::PluralCategory;

use super::{
    Args, Bundle, FormatError, MAX_FORMAT_BYTES, MAX_FORMAT_DEPTH, MAX_FORMAT_STEPS,
    MAX_PLACEABLES, Number, Value,
};

type Step<T> = Result<T, FormatError>;

pub(super) struct Scope<'b, 'a> {
    bundle: &'b Bundle,
    args: Option<&'b Args<'a>>,
    /// Inside a term: its named arguments, and only those.
    local: Option<Args<'b>>,
    /// The pattern the call formats, and the referenced ones being
    /// written: cycles, by address (the list allocates only on a
    /// reference).
    root: *const ast::Pattern<String>,
    active: Vec<*const ast::Pattern<String>>,
    placeables: usize,
    depth: usize,
    written: usize,
    steps: usize,
}

impl<'b, 'a: 'b> Scope<'b, 'a> {
    pub(super) fn new(bundle: &'b Bundle, args: Option<&'b Args<'a>>) -> Self {
        Scope {
            bundle,
            args,
            local: None,
            root: std::ptr::null(),
            active: Vec::new(),
            placeables: 0,
            depth: 0,
            written: 0,
            steps: 0,
        }
    }

    pub(super) fn format(mut self, pattern: &'b ast::Pattern<String>) -> Step<String> {
        let mut out = String::new();
        self.root = pattern;
        self.pattern(&mut out, pattern)?;
        Ok(out)
    }

    fn step(&mut self) -> Step<()> {
        self.steps += 1;
        if self.steps > MAX_FORMAT_STEPS {
            return Err(FormatError::TooManySteps);
        }
        Ok(())
    }

    /// Enters one level of recursion and counts a step.
    fn enter(&mut self) -> Step<()> {
        self.step()?;
        self.depth += 1;
        if self.depth > MAX_FORMAT_DEPTH {
            return Err(FormatError::TooDeep);
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    /// Writes `text`, counting it against the call's bytes.
    fn push(&mut self, out: &mut String, text: &str) -> Step<()> {
        self.reserve(text.len())?;
        out.push_str(text);
        Ok(())
    }

    fn reserve(&mut self, bytes: usize) -> Step<()> {
        charge(&mut self.written, bytes)
    }

    fn pattern(&mut self, out: &mut String, pattern: &'b ast::Pattern<String>) -> Step<()> {
        self.enter()?;
        for element in &pattern.elements {
            self.step()?;
            match element {
                ast::PatternElement::TextElement { value } => self.push(out, value)?,
                ast::PatternElement::Placeable { expression } => {
                    self.placeables += 1;
                    if self.placeables > MAX_PLACEABLES {
                        return Err(FormatError::TooManyPlaceables);
                    }
                    self.expression(out, expression)?;
                }
            }
        }
        self.leave();
        Ok(())
    }

    /// A referenced pattern: written unless it's already being written.
    fn track(&mut self, out: &mut String, pattern: &'b ast::Pattern<String>) -> Step<()> {
        let address: *const ast::Pattern<String> = pattern;
        if address == self.root || self.active.contains(&address) {
            return Err(FormatError::Cyclic);
        }
        self.active.push(address);
        self.pattern(out, pattern)?;
        self.active.pop();
        Ok(())
    }

    fn expression(
        &mut self,
        out: &mut String,
        expression: &'b ast::Expression<String>,
    ) -> Step<()> {
        self.enter()?;
        match expression {
            ast::Expression::Inline(inline) => self.inline(out, inline)?,
            ast::Expression::Select { selector, variants } => {
                let selector = self.resolve(selector)?;
                let chosen = match selector {
                    Value::Str(_) | Value::Num(_) => variants
                        .iter()
                        .find(|variant| self.matches(&variant.key, &selector)),
                    Value::None => None,
                };
                let chosen = chosen
                    .or_else(|| variants.iter().find(|variant| variant.default))
                    .ok_or(FormatError::MissingDefault)?;
                self.pattern(out, &chosen.value)?;
            }
        }
        self.leave();
        Ok(())
    }

    /// Whether variant `key` matches `selector` (fluent-bundle's
    /// `FluentValue::matches`, the key first): equal strings, equal
    /// numbers, or a plural category the number selects.
    fn matches(&self, key: &ast::VariantKey<String>, selector: &Value) -> bool {
        match key {
            ast::VariantKey::Identifier { name } => match selector {
                Value::Str(text) => text.as_ref() == name.as_str(),
                Value::Num(number) => {
                    let category = match name.as_str() {
                        "zero" => PluralCategory::ZERO,
                        "one" => PluralCategory::ONE,
                        "two" => PluralCategory::TWO,
                        "few" => PluralCategory::FEW,
                        "many" => PluralCategory::MANY,
                        "other" => PluralCategory::OTHER,
                        _ => return false,
                    };
                    self.bundle.plurals.select(number.operands()) == Ok(category)
                }
                Value::None => false,
            },
            ast::VariantKey::NumberLiteral { value } => match Number::literal(value) {
                Some(key) => matches!(selector, Value::Num(number) if *number == key),
                // An unparsable number key is a string key.
                None => matches!(selector, Value::Str(text) if text.as_ref() == value.as_str()),
            },
        }
    }

    fn inline(&mut self, out: &mut String, inline: &'b ast::InlineExpression<String>) -> Step<()> {
        self.enter()?;
        match inline {
            ast::InlineExpression::StringLiteral { value } => {
                let text = unescape(value);
                self.push(out, &text)?;
            }
            ast::InlineExpression::NumberLiteral { value } => match Number::literal(value) {
                Some(number) => self.number(out, &number)?,
                None => self.push(out, value)?,
            },
            ast::InlineExpression::MessageReference { id, attribute } => {
                let Some(message) = self.bundle.message(&id.name) else {
                    return Err(unknown("message", &id.name, attribute.as_ref(), ""));
                };
                let pattern = match attribute {
                    Some(attribute) => message
                        .attributes
                        .iter()
                        .find(|candidate| candidate.id.name == attribute.name)
                        .map(|found| &found.value)
                        .ok_or_else(|| unknown("attribute", &id.name, Some(attribute), ""))?,
                    None => message
                        .value
                        .as_ref()
                        .ok_or_else(|| FormatError::NoValue(id.name.clone()))?,
                };
                self.track(out, pattern)?;
            }
            ast::InlineExpression::TermReference {
                id,
                attribute,
                arguments,
            } => {
                // Positional arguments are evaluated and dropped, as in
                // fluent-bundle (their errors and costs count).
                let named = self.arguments(arguments.as_ref())?;
                let Some(term) = self.bundle.term(&id.name) else {
                    return Err(unknown("term", &id.name, attribute.as_ref(), "-"));
                };
                let pattern = match attribute {
                    Some(attribute) => term
                        .attributes
                        .iter()
                        .find(|candidate| candidate.id.name == attribute.name)
                        .map(|found| &found.value)
                        .ok_or_else(|| unknown("attribute", &id.name, Some(attribute), "-"))?,
                    None => &term.value,
                };
                let outer = self.local.replace(named);
                let written = self.track(out, pattern);
                self.local = outer;
                written?;
            }
            ast::InlineExpression::FunctionReference { id, arguments } => {
                self.arguments(Some(arguments))?;
                return Err(FormatError::Unknown {
                    kind: "function",
                    name: format!("{}()", id.name),
                });
            }
            ast::InlineExpression::VariableReference { id } => match match &self.local {
                Some(local) => local.get(&id.name),
                None => self.args.and_then(|args| args.get(&id.name)),
            } {
                // Borrowed in place: the budget is a field of its own.
                Some(Value::Str(text)) => {
                    charge(&mut self.written, text.len())?;
                    out.push_str(text);
                }
                Some(Value::Num(number)) => {
                    let number = number.clone();
                    self.number(out, &number)?;
                }
                Some(Value::None) => {}
                // Inside a term a missing argument is no error: it prints
                // as written.
                None if self.local.is_some() => {
                    let text = format!("{{${}}}", id.name);
                    self.push(out, &text)?;
                }
                None => {
                    return Err(FormatError::Unknown {
                        kind: "variable",
                        name: format!("${}", id.name),
                    });
                }
            },
            ast::InlineExpression::Placeable { expression } => self.expression(out, expression)?,
        }
        self.leave();
        Ok(())
    }

    /// A variable's value: the term's own arguments inside a term, the
    /// call's otherwise (borrowed; a term argument's text is too unless a
    /// reference wrote it).
    fn variable(&self, name: &str) -> Option<Value<'b>> {
        match &self.local {
            Some(local) => local.get(name).cloned(),
            None => self
                .args
                .and_then(|args| args.get(name))
                .map(Value::borrowed),
        }
    }

    /// Writes a number as fluent-bundle prints it.
    fn number(&mut self, out: &mut String, number: &Number) -> Step<()> {
        let start = out.len();
        number.write(out);
        charge(&mut self.written, out.len() - start)
    }

    /// An expression's value, for a selector or an argument.
    fn resolve(&mut self, inline: &'b ast::InlineExpression<String>) -> Step<Value<'b>> {
        self.enter()?;
        let value = match inline {
            ast::InlineExpression::StringLiteral { value } => {
                let text = unescape(value);
                self.reserve(text.len())?;
                Value::Str(text)
            }
            ast::InlineExpression::NumberLiteral { value } => match Number::literal(value) {
                Some(number) => Value::Num(number),
                None => Value::Str(value.as_str().into()),
            },
            ast::InlineExpression::VariableReference { id } => match self.variable(&id.name) {
                Some(value) => value,
                None if self.local.is_some() => Value::None,
                None => {
                    return Err(FormatError::Unknown {
                        kind: "variable",
                        name: format!("${}", id.name),
                    });
                }
            },
            // No function exists: as an argument or a selector a call is
            // no value (fluent-bundle reports no error there).
            ast::InlineExpression::FunctionReference { arguments, .. } => {
                self.arguments(Some(arguments))?;
                Value::None
            }
            _ => {
                let mut text = String::new();
                self.inline(&mut text, inline)?;
                Value::Str(text.into())
            }
        };
        self.leave();
        Ok(value)
    }

    /// A call's named arguments; the positional ones are evaluated too.
    fn arguments(&mut self, arguments: Option<&'b ast::CallArguments<String>>) -> Step<Args<'b>> {
        let mut named = Args::new();
        let Some(arguments) = arguments else {
            return Ok(named);
        };
        for positional in &arguments.positional {
            self.resolve(positional)?;
        }
        for argument in &arguments.named {
            let value = self.resolve(&argument.value)?;
            named.set(argument.name.name.as_str(), value);
        }
        Ok(named)
    }
}

/// Counts `bytes` against the call's output budget.
fn charge(written: &mut usize, bytes: usize) -> Step<()> {
    *written = written.saturating_add(bytes);
    if *written > MAX_FORMAT_BYTES {
        return Err(FormatError::TooLong);
    }
    Ok(())
}

fn unknown(
    kind: &'static str,
    id: &str,
    attribute: Option<&ast::Identifier<String>>,
    sigil: &str,
) -> FormatError {
    let name = match attribute {
        Some(attribute) => format!("{sigil}{id}.{}", attribute.name),
        None => format!("{sigil}{id}"),
    };
    FormatError::Unknown { kind, name }
}

/// A string literal's escapes: `\\`, `\"`, `\uXXXX`, `\UXXXXXX` (an
/// invalid code point is U+FFFD, as in fluent-syntax's `unescape_unicode`).
/// Walks characters, so no escape can split one.
fn unescape(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains('\\') {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let decoded = match chars.next() {
            Some('\\') => '\\',
            Some('"') => '"',
            Some(kind @ ('u' | 'U')) => {
                let len = if kind == 'u' { 4 } else { 6 };
                let digits: String = chars.by_ref().take(len).collect();
                (digits.len() == len)
                    .then(|| u32::from_str_radix(&digits, 16).ok())
                    .flatten()
                    .and_then(char::from_u32)
                    .unwrap_or(char::REPLACEMENT_CHARACTER)
            }
            _ => char::REPLACEMENT_CHARACTER,
        };
        out.push(decoded);
    }
    std::borrow::Cow::Owned(out)
}
