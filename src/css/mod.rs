//! bevy_markup's CSS parser (ADR 0048): stylesheets, `style` attributes and
//! `var()`-substituted values, parsed on `cssparser`'s tokenizer into the
//! declarations the cascade applies. It parses only what bevy_markup maps to
//! Bevy UI; everything else is dropped like an invalid declaration.
//!
//! Every input is untrusted (ADR 0044). The parsers recurse only on nested
//! blocks, whose depth `cascade::nesting_over_limit` bounds before any text
//! reaches them; `calc()` keeps a depth counter of its own, and every
//! number is checked finite, so no value carries NaN or infinity into the
//! cascade.

pub(crate) mod color;
pub(crate) mod grid;
pub(crate) mod property;
pub(crate) mod select;
pub(crate) mod sheet;
pub(crate) mod value;

use cssparser::{BasicParseErrorKind, ParseError, ParseErrorKind, Parser};
/// Why a parse failed: an invalid selector, or a value outside the
/// grammar bevy_markup parses. The lifetime is cssparser's error type's.
#[derive(Clone, Debug)]
pub(crate) enum CssError<'i> {
    Selector(select::SelectorError),
    Invalid,
    #[doc(hidden)]
    _Source(std::marker::PhantomData<&'i ()>),
}

/// A parse error in any of the CSS parsers.
pub(crate) type Error<'i> = ParseError<'i, CssError<'i>>;

/// A parse result.
pub(crate) type Parsed<'i, T> = Result<T, Error<'i>>;

/// An invalid-value error at the parser's position.
pub(crate) fn invalid<'i, T>(input: &Parser<'i, '_>) -> Parsed<'i, T> {
    Err(input.new_custom_error(CssError::Invalid))
}

/// ASCII-lowercases `s`, borrowing without allocation when no ASCII uppercase
/// byte is present (the common case in stylesheets).
pub(crate) fn lowercase_ascii(s: &str) -> std::borrow::Cow<'_, str> {
    if s.bytes().any(|b| b.is_ascii_uppercase()) {
        std::borrow::Cow::Owned(s.to_ascii_lowercase())
    } else {
        std::borrow::Cow::Borrowed(s)
    }
}

/// An ASCII-lowercased token string: wraps a `CowRcStr<'i>` with zero heap
/// allocation when already lowercase ASCII.
pub(crate) enum LowerStr<'i> {
    Same(cssparser::CowRcStr<'i>),
    Lower(String),
}

impl<'i> LowerStr<'i> {
    pub(crate) fn from_cow_rc(s: cssparser::CowRcStr<'i>) -> Self {
        if s.bytes().any(|b| b.is_ascii_uppercase()) {
            LowerStr::Lower(s.to_ascii_lowercase())
        } else {
            LowerStr::Same(s)
        }
    }

    pub(crate) fn as_str(&self) -> &str {
        match self {
            LowerStr::Same(s) => s.as_ref(),
            LowerStr::Lower(s) => s.as_str(),
        }
    }
}

impl std::ops::Deref for LowerStr<'_> {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl<'i> From<&'i str> for LowerStr<'i> {
    fn from(s: &'i str) -> Self {
        LowerStr::Same(cssparser::CowRcStr::from(s))
    }
}

impl PartialEq<str> for LowerStr<'_> {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for LowerStr<'_> {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// A readable message for a parse error, with its position (the sheet
/// loader's error text).
pub(crate) fn describe(error: &Error<'_>) -> String {
    let what = match &error.kind {
        ParseErrorKind::Basic(BasicParseErrorKind::UnexpectedToken(token)) => {
            format!("unexpected token {token:?}")
        }
        ParseErrorKind::Basic(BasicParseErrorKind::EndOfInput) => "unexpected end of input".into(),
        ParseErrorKind::Basic(BasicParseErrorKind::AtRuleInvalid(name)) => {
            format!("invalid at-rule @{name}")
        }
        ParseErrorKind::Basic(BasicParseErrorKind::AtRuleBodyInvalid) => {
            "invalid at-rule body".into()
        }
        ParseErrorKind::Basic(BasicParseErrorKind::QualifiedRuleInvalid) => "invalid rule".into(),
        ParseErrorKind::Custom(CssError::Selector(kind)) => format!("invalid selector ({kind:?})"),
        ParseErrorKind::Custom(CssError::Invalid | CssError::_Source(_)) => "invalid value".into(),
    };
    format!(
        "{what} at {}:{}",
        error.location.line + 1,
        error.location.column
    )
}
