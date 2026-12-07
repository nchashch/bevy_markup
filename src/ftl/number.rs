//! Fluent numbers (ADR 0054): what fluent-bundle 0.16's `FluentNumber`
//! prints and how it selects plural categories, with the operands computed
//! here, total on every `f64`.

use intl_pluralrules::operands::PluralOperands;

/// A number argument or literal. Equal when the value and the fraction
/// digits a literal wrote are (`1` ≠ `1.0` as variant keys, as in
/// fluent-bundle).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Number {
    pub value: f64,
    /// A literal's digits after its `.`: the printed number keeps at least
    /// as many (`1.50` prints `1.50`). `None` for arguments.
    pub fraction_digits: Option<usize>,
}

impl Number {
    pub(crate) fn new(value: f64) -> Self {
        Number {
            value,
            fraction_digits: None,
        }
    }

    /// A number literal's text (`-?[0-9]+(\.[0-9]+)?`, which every literal
    /// the parser accepts is); `None` if it doesn't parse as a float.
    pub(crate) fn literal(text: &str) -> Option<Self> {
        let value: f64 = text.parse().ok()?;
        Some(Number {
            value,
            fraction_digits: text.find('.').map(|at| text.len() - at - 1),
        })
    }

    /// Appends the printed number: `f64`'s `Display` (no grouping, no
    /// exponent), padded with zeros to the literal's fraction digits.
    pub(crate) fn write(&self, out: &mut String) {
        use std::fmt::Write;
        let start = out.len();
        let _ = write!(out, "{}", self.value);
        if let Some(digits) = self.fraction_digits {
            let present = out[start..].find('.').map(|at| out.len() - start - at - 1);
            if present.is_none() {
                out.push('.');
            }
            let missing = digits.saturating_sub(present.unwrap_or(0));
            out.extend(std::iter::repeat_n('0', missing));
        }
    }

    /// The CLDR plural operands: from the value's `Display` text (as
    /// `intl_pluralrules`' `TryFrom<f64>` reads it), then a literal's
    /// written fraction digits as trailing zeros. A fraction operand keeps
    /// its last 19 digits: every CLDR rule reads the fraction modulo a
    /// power of ten no larger than 1000.
    pub(crate) fn operands(&self) -> PluralOperands {
        let text = self.value.to_string();
        let absolute = text.strip_prefix('-').unwrap_or(&text);
        let n = absolute.parse::<f64>().unwrap_or(0.0);
        let mut operands = match absolute.split_once('.') {
            Some((integer, fraction)) => {
                let trimmed = fraction.trim_end_matches('0');
                PluralOperands {
                    n,
                    i: digits(integer),
                    v: fraction.len(),
                    w: trimmed.len(),
                    f: digits(fraction),
                    t: digits(trimmed),
                }
            }
            None => PluralOperands {
                n,
                i: n as u64,
                v: 0,
                w: 0,
                f: 0,
                t: 0,
            },
        };
        if let Some(wanted) = self.fraction_digits
            && wanted > operands.v
        {
            operands.f = append_zeros(operands.f, wanted - operands.v);
            operands.v = wanted;
        }
        operands
    }
}

/// The digits as a number (leading zeros allowed), or their last 19 when
/// there are more (0 for none).
fn digits(text: &str) -> u64 {
    text.parse().unwrap_or_else(|_| {
        let tail = &text[text.len().saturating_sub(19)..];
        tail.parse().unwrap_or(0)
    })
}

/// `value` with `zeros` zeros appended, or its last 19 digits.
fn append_zeros(value: u64, zeros: usize) -> u64 {
    let mut value = value;
    for _ in 0..zeros.min(19) {
        value = match value.checked_mul(10) {
            Some(next) => next,
            // Keep the last 19 decimal digits.
            None => (value % 1_000_000_000_000_000_000) * 10,
        };
    }
    if zeros >= 19 { 0 } else { value }
}
