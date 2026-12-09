//! Fluent owned by bevy_markup (ADR 0054): the parser (`parser.rs`,
//! fluent-syntax 0.12's grammar and output, into `ast.rs`), a bundle, and a
//! formatter with an explicit budget per call (`resolve.rs`), replacing
//! fluent-syntax and fluent-bundle.
//!
//! What it formats is what bevy_markup used fluent-bundle for: messages
//! and their attributes, terms with arguments, selects (string keys, number
//! keys, CLDR plural categories), string and number literals, variables
//! (strings and numbers). No functions are registered: a call is an error,
//! as it was. The output is fluent-bundle's for the same resource and
//! arguments without bidi isolation, with two deliberate differences:
//!
//! - a term's arguments are its own until it returns (fluent-bundle drops
//!   the outer term's arguments after a nested term reference);
//! - messages and terms have separate names (`-brand` and `brand` are two
//!   entries; fluent-bundle keeps whichever comes first).
//!
//! Any error fails the whole call, so error output text isn't specified.

pub(crate) mod ast;
mod number;
pub(crate) mod parser;
mod resolve;

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;

use intl_pluralrules::{PluralRuleType, PluralRules};
use unic_langid::LanguageIdentifier;

pub(crate) use number::Number;

/// A parsed FTL resource.
pub(crate) type Resource = ast::Resource;

pub(crate) use parser::{Refused, SyntaxError};

/// Parses `source`: the resource and its syntax errors (each a Junk
/// entry), or a refusal of the whole resource (nesting, call width).
pub(crate) fn parse(source: &str) -> Result<(Resource, Vec<SyntaxError>), Refused> {
    parser::parse(source)
}

/// The most placeables one call writes, fluent-bundle's limit: every
/// placeable of the message and of what it references counts.
pub(crate) const MAX_PLACEABLES: usize = 100;
/// The deepest the formatter recurses: patterns, placeables, select
/// variants and call arguments each count one level.
pub(crate) const MAX_FORMAT_DEPTH: usize = 256;
/// The most bytes one call writes, temporaries (a term's arguments, a
/// selector) included.
pub(crate) const MAX_FORMAT_BYTES: usize = 1 << 20;
/// The most expressions and pattern elements one call visits.
pub(crate) const MAX_FORMAT_STEPS: usize = 1 << 20;

/// A value an argument or an expression has; text borrowed where it can
/// be (from the resource or the caller's arguments).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value<'a> {
    Str(Cow<'a, str>),
    Num(Number),
    /// What a missing term argument or a function call resolves to: prints
    /// nothing, matches no key.
    None,
}

impl Value<'_> {
    /// The same value, borrowing this one's text.
    pub(crate) fn borrowed(&self) -> Value<'_> {
        match self {
            Value::Str(text) => Value::Str(Cow::Borrowed(text)),
            Value::Num(number) => Value::Num(number.clone()),
            Value::None => Value::None,
        }
    }
}

impl From<String> for Value<'_> {
    fn from(text: String) -> Self {
        Value::Str(Cow::Owned(text))
    }
}

impl<'a> From<&'a str> for Value<'a> {
    fn from(text: &'a str) -> Self {
        Value::Str(Cow::Borrowed(text))
    }
}

impl<'a> From<Cow<'a, str>> for Value<'a> {
    fn from(text: Cow<'a, str>) -> Self {
        Value::Str(text)
    }
}

impl From<f64> for Value<'_> {
    fn from(value: f64) -> Self {
        Value::Num(Number::new(value))
    }
}

impl From<i64> for Value<'_> {
    fn from(value: i64) -> Self {
        Value::Num(Number::new(value as f64))
    }
}

const SMALL_ARGS: usize = 4;

/// Named arguments (a later `set` of a name replaces the earlier).
/// Stores up to [`SMALL_ARGS`] entries inline on the stack (zero heap
/// allocations for typical calls) and spills to a `BTreeMap` beyond that so
/// wide untrusted argument maps stay O(K log K).
#[derive(Clone, Debug)]
pub(crate) struct Args<'a>(ArgsInner<'a>);

#[derive(Clone, Debug)]
enum ArgsInner<'a> {
    Small {
        entries: [Option<(Cow<'a, str>, Value<'a>)>; SMALL_ARGS],
        len: u8,
    },
    Map(Box<BTreeMap<Cow<'a, str>, Value<'a>>>),
}

impl Default for Args<'_> {
    fn default() -> Self {
        Args(ArgsInner::Small {
            entries: [None, None, None, None],
            len: 0,
        })
    }
}

impl<'a> Args<'a> {
    pub(crate) fn new() -> Self {
        Args::default()
    }

    pub(crate) fn set(&mut self, name: impl Into<Cow<'a, str>>, value: impl Into<Value<'a>>) {
        let name = name.into();
        let value = value.into();
        match &mut self.0 {
            ArgsInner::Small { entries, len } => {
                let count = *len as usize;
                for slot in &mut entries[..count] {
                    if let Some((k, v)) = slot
                        && k == &name
                    {
                        *v = value;
                        return;
                    }
                }
                if count < SMALL_ARGS {
                    entries[count] = Some((name, value));
                    *len += 1;
                } else {
                    let mut map = BTreeMap::new();
                    for slot in entries.iter_mut() {
                        if let Some((k, v)) = slot.take() {
                            map.insert(k, v);
                        }
                    }
                    map.insert(name, value);
                    self.0 = ArgsInner::Map(Box::new(map));
                }
            }
            ArgsInner::Map(map) => {
                map.insert(name, value);
            }
        }
    }

    pub(crate) fn get(&self, name: &str) -> Option<&Value<'a>> {
        match &self.0 {
            ArgsInner::Small { entries, len } => {
                for slot in &entries[..*len as usize] {
                    if let Some((k, v)) = slot
                        && k.as_ref() == name
                    {
                        return Some(v);
                    }
                }
                None
            }
            ArgsInner::Map(map) => map.get(name),
        }
    }
}

/// Why a call failed.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FormatError {
    /// `kind` is `message`, `attribute`, `term`, `function` or
    /// `variable`; `name` as written (`-t.a`, `$x`, `f()`).
    Unknown {
        kind: &'static str,
        name: String,
    },
    NoValue(String),
    Cyclic,
    MissingDefault,
    TooManyPlaceables,
    TooDeep,
    TooLong,
    TooManySteps,
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown { kind, name } => write!(f, "unknown {kind}: {name}"),
            Self::NoValue(id) => write!(f, "message `{id}` has no value"),
            Self::Cyclic => f.write_str("a reference cycle"),
            Self::MissingDefault => f.write_str("a select without a default variant"),
            Self::TooManyPlaceables => {
                write!(f, "more than {MAX_PLACEABLES} placeables")
            }
            Self::TooDeep => write!(f, "nests deeper than {MAX_FORMAT_DEPTH} levels"),
            Self::TooLong => write!(f, "writes more than {MAX_FORMAT_BYTES} bytes"),
            Self::TooManySteps => write!(f, "takes more than {MAX_FORMAT_STEPS} steps"),
        }
    }
}

/// One locale's resources: messages and terms by name (the first of a
/// duplicate wins), and its cardinal plural rules.
pub(crate) struct Bundle {
    resources: Vec<Arc<Resource>>,
    messages: HashMap<String, (usize, usize)>,
    terms: HashMap<String, (usize, usize)>,
    plurals: PluralRules,
}

impl Bundle {
    /// A bundle for `locale`: plural rules by CLDR lookup, else English
    /// (fluent-bundle's negotiation).
    pub(crate) fn new(locale: &LanguageIdentifier) -> Self {
        let english: LanguageIdentifier = "en".parse().expect("a valid identifier");
        let available = PluralRules::get_locales(PluralRuleType::CARDINAL);
        let chosen = fluent_langneg::negotiate_languages(
            std::slice::from_ref(locale),
            &available,
            Some(&english),
            fluent_langneg::NegotiationStrategy::Lookup,
        )
        .first()
        .map_or_else(|| english.clone(), |&chosen| chosen.clone());
        let plurals = PluralRules::create(chosen, PluralRuleType::CARDINAL)
            .or_else(|_| PluralRules::create(english, PluralRuleType::CARDINAL))
            .expect("CLDR has English cardinal rules");
        Bundle {
            resources: Vec::new(),
            messages: HashMap::new(),
            terms: HashMap::new(),
            plurals,
        }
    }

    /// Adds a resource's messages and terms; a name already in the bundle
    /// keeps its first entry, and each such duplicate is returned.
    pub(crate) fn add_resource(&mut self, resource: Arc<Resource>) -> Vec<String> {
        let index = self.resources.len();
        let mut duplicates = Vec::new();
        for (position, entry) in resource.body.iter().enumerate() {
            let (names, name, kind) = match entry {
                ast::Entry::Message(message) => (&mut self.messages, &message.id.name, ""),
                ast::Entry::Term(term) => (&mut self.terms, &term.id.name, "-"),
                _ => continue,
            };
            if names.contains_key(name.as_str()) {
                duplicates.push(format!("duplicate {kind}{name}: the first one is kept"));
            } else {
                names.insert(name.clone(), (index, position));
            }
        }
        self.resources.push(resource);
        duplicates
    }

    fn entry(&self, at: Option<&(usize, usize)>) -> Option<&ast::Entry> {
        let &(resource, position) = at?;
        self.resources.get(resource)?.body.get(position)
    }

    pub(crate) fn message(&self, id: &str) -> Option<&ast::Message> {
        match self.entry(self.messages.get(id))? {
            ast::Entry::Message(message) => Some(message),
            _ => None,
        }
    }

    pub(crate) fn term(&self, id: &str) -> Option<&ast::Term> {
        match self.entry(self.terms.get(id))? {
            ast::Entry::Term(term) => Some(term),
            _ => None,
        }
    }

    /// Formats `pattern` (a message's value or attribute) with `args`.
    pub(crate) fn format<'a>(
        &'a self,
        pattern: &'a ast::Pattern,
        args: Option<&'a Args<'_>>,
    ) -> Result<String, FormatError> {
        resolve::Scope::new(self, args).format(pattern)
    }
}

#[cfg(test)]
#[path = "../../testing/unit/ftl.rs"]
mod tests;
