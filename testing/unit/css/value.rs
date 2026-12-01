use bevy::ui::Val;
use cssparser::{Parser, ParserInput};

use super::*;

fn lp(text: &str) -> Option<Lp> {
    let mut input = ParserInput::new(text);
    Parser::new(&mut input).parse_entirely(parse_lp).ok()
}

fn numeric(text: &str) -> Option<Numeric> {
    let mut input = ParserInput::new(text);
    Parser::new(&mut input).parse_entirely(parse_numeric).ok()
}

/// The largest magnitude anywhere in an expression (products count
/// their factor).
fn magnitude(expr: &CalcExpr) -> f32 {
    let val = |val: &Val| match *val {
        Val::Px(v)
        | Val::Percent(v)
        | Val::Em(v)
        | Val::Rem(v)
        | Val::Vw(v)
        | Val::Vh(v)
        | Val::VMin(v)
        | Val::VMax(v) => v.abs(),
        Val::Auto => 0.0,
    };
    match expr {
        CalcExpr::Val(v) => val(v),
        CalcExpr::Sum(a, b) => magnitude(a).max(magnitude(b)),
        CalcExpr::Product(k, inner) => k.abs().max(magnitude(inner)),
        CalcExpr::Min(args) | CalcExpr::Max(args) => args.iter().map(magnitude).fold(0.0, f32::max),
    }
}

/// The largest magnitude a parsed length keeps.
fn lp_magnitude(lp: &Lp) -> f32 {
    match lp {
        Lp::Dim(v, _) | Lp::Percent(v) => v.abs(),
        Lp::Calc(Some(expr)) => magnitude(expr),
        Lp::Calc(None) => 0.0,
    }
}

/// Huge but finite values clamp to `MAX_CSS_MAGNITUDE` (Bevy's layout
/// sums and multiplies them, and two values near `f32::MAX` add up to
/// infinity, which panics in bevy_ui and parley: UPSTREAM U52, U53).
#[test]
fn huge_values_clamp_to_the_bound() {
    assert_eq!(lp("3e38px"), Some(Lp::Dim(MAX_CSS_MAGNITUDE, Unit::Px)));
    assert_eq!(lp("-3e38em"), Some(Lp::Dim(-MAX_CSS_MAGNITUDE, Unit::Em)));
    assert_eq!(lp("3e38"), Some(Lp::Dim(MAX_CSS_MAGNITUDE, Unit::Px)));
    assert_eq!(lp("1e30%"), Some(Lp::Percent(MAX_CSS_MAGNITUDE)));
    assert_eq!(lp("1e30in"), Some(Lp::Dim(MAX_CSS_MAGNITUDE, Unit::Abs)));
    assert_eq!(lp("1e30vw"), Some(Lp::Dim(MAX_CSS_MAGNITUDE, Unit::Vw)));
    assert_eq!(numeric("1e30"), Some(Numeric::Number(MAX_CSS_MAGNITUDE)));
    assert_eq!(
        numeric("-1e30deg"),
        Some(Numeric::Angle(-MAX_CSS_MAGNITUDE))
    );
    assert_eq!(numeric("1e30s"), Some(Numeric::Time(MAX_CSS_MAGNITUDE)));
    assert_eq!(
        numeric("calc(1e20 * 1e10)"),
        Some(Numeric::Number(MAX_CSS_MAGNITUDE))
    );
    // Values inside the bound are kept as written.
    assert_eq!(lp("1234.5px"), Some(Lp::Dim(1234.5, Unit::Px)));
    assert_eq!(lp("-50%"), Some(Lp::Percent(-50.0)));
}

/// A mixed-unit `calc()` keeps its terms (they are added up at layout
/// time), each within the bound; a fold that overflows is invalid.
#[test]
fn calc_terms_stay_within_the_bound() {
    let Some(Lp::Calc(Some(expr))) = lp("calc(3e38px + 1em + 3e38px)") else {
        panic!("a mixed-unit calc parses");
    };
    assert!(magnitude(&expr) <= MAX_CSS_MAGNITUDE, "{expr:?}");
    let Some(Lp::Calc(Some(expr))) = lp("calc((1e30px + 1em) * 1e5)") else {
        panic!("a scaled mixed-unit calc parses");
    };
    assert!(magnitude(&expr) <= MAX_CSS_MAGNITUDE, "{expr:?}");
    // Folding overflows f32: refused, never infinite.
    assert_eq!(lp("calc(3e38px + 3e38px)"), None);
    assert_eq!(lp("calc(1e30px * 1e30)"), None);
    assert_eq!(lp("calc((1e30px + 1em) * 1e30)"), None);
    assert_eq!(numeric("calc(1e30 * 1e30)"), None);
}

/// Non-finite literals and math constants are refused.
#[test]
fn non_finite_values_are_refused() {
    for text in [
        "1e39px",
        "-1e39px",
        "calc(infinity * 1px)",
        "calc(NaN * 1px)",
        "1e39%",
    ] {
        assert_eq!(lp(text), None, "{text}");
    }
    for text in [
        "1e39",
        "calc(infinity)",
        "calc(-infinity)",
        "calc(NaN)",
        "sqrt(-1)",
    ] {
        assert_eq!(numeric(text), None, "{text}");
    }
}

proptest::proptest! {
    /// Whatever magnitude, unit and arithmetic a length uses, a parsed
    /// value is finite and within the bound: the whole class of
    /// overflow inputs (bug_0249).
    #[test]
    fn parsed_lengths_are_finite_and_bounded(
        mantissa in -10.0f32..10.0,
        exponent in 0i32..40,
        unit in proptest::sample::select(vec!["px", "em", "rem", "%", "vw", "vh", "in", "pt", ""]),
        factor_exponent in 0i32..40,
        shape in 0usize..6,
    ) {
        let value = format!("{mantissa}e{exponent}{unit}");
        let factor = format!("1e{factor_exponent}");
        let text = match shape {
            0 => value.clone(),
            1 => format!("calc({value} + 1em + {value})"),
            2 => format!("calc({value} * {factor})"),
            3 => format!("calc(({value} - 1px) / {factor})"),
            4 => format!("min({value}, 1em, calc({value} * {factor}))"),
            _ => format!("clamp(1px, calc({value} + 2vw), {value})"),
        };
        if let Some(parsed) = lp(&text) {
            let max = lp_magnitude(&parsed);
            proptest::prop_assert!(max.is_finite() && max <= MAX_CSS_MAGNITUDE, "{text}: {parsed:?}");
        }
    }

    /// bug_0257: flat operator chains past the term limit are always
    /// refused (regardless of operator or unit mix), never building a
    /// stack-overflowing AST spine.
    #[test]
    fn bug_0257_calc_expressions_over_term_limit_are_rejected(
        terms in 150usize..260,
        kind in 0usize..4,
    ) {
        let text = match kind {
            0 => {
                let body = (0..terms)
                    .map(|i| if i % 2 == 0 { "1px" } else { "1%" })
                    .collect::<Vec<_>>()
                    .join(" + ");
                format!("calc({body})")
            }
            1 => {
                let body = vec!["1px"; terms].join(" + ");
                format!("calc({body})")
            }
            2 => {
                let mut body = String::from("1px");
                for _ in 1..terms {
                    body.push_str(" * 1");
                }
                format!("calc({body})")
            }
            _ => {
                let body = vec!["1px"; terms].join(", ");
                format!("min({body})")
            }
        };
        proptest::prop_assert_eq!(lp(&text), None, "kind={} terms={}", kind, terms);
    }
}

/// bug_0257: flat `calc()` / `min()` chains with zero nested parens are
/// bounded before they can overflow a 2 MB thread stack; moderate chains
/// still parse.
#[test]
fn bug_0257_flat_calc_chains_are_bounded() {
    let ok_sum = format!("calc({})", vec!["1px"; 32].join(" + "));
    assert_eq!(
        lp(&ok_sum),
        Some(Lp::Calc(Some(CalcExpr::Val(Val::Px(32.0)))))
    );

    let mixed = format!(
        "calc({})",
        (0..200)
            .map(|i| if i % 2 == 0 { "1px" } else { "1%" })
            .collect::<Vec<_>>()
            .join(" + ")
    );
    let same = format!("calc({})", vec!["1px"; 200].join(" + "));
    let prod = format!("calc(1px{})", " * 1".repeat(200));
    let wide_min = format!("min({})", vec!["1px"; 200].join(", "));
    for text in [&mixed, &same, &prod, &wide_min] {
        assert_eq!(lp(text), None, "expected over-limit math to be refused");
    }

    // 3,000-term chains (which overflowed a 2 MB debug stack before
    // bug_0257) must refuse cleanly on a 2 MB thread.
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let huge_mixed = format!(
                "calc({})",
                (0..3000)
                    .map(|i| if i % 2 == 0 { "1px" } else { "1%" })
                    .collect::<Vec<_>>()
                    .join(" + ")
            );
            let huge_same = format!("calc({})", vec!["1px"; 3000].join(" + "));
            let huge_prod = format!("calc(1px{})", " * 1".repeat(3000));
            for text in [&huge_mixed, &huge_same, &huge_prod] {
                assert_eq!(lp(text), None);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

fn image(text: &str) -> Option<Option<String>> {
    let mut input = ParserInput::new(text);
    Parser::new(&mut input).parse_entirely(parse_image).ok()
}

fn non_negative(text: &str) -> Option<f32> {
    let mut input = ParserInput::new(text);
    Parser::new(&mut input)
        .parse_entirely(parse_non_negative)
        .ok()
}

fn close(actual: Option<Numeric>, expected: Numeric) {
    let value = |n: Numeric| match n {
        Numeric::Number(v) | Numeric::Percent(v) | Numeric::Angle(v) | Numeric::Time(v) => v,
    };
    let actual = actual.unwrap_or_else(|| panic!("{expected:?}: invalid"));
    assert_eq!(
        std::mem::discriminant(&actual),
        std::mem::discriminant(&expected),
        "{actual:?} vs {expected:?}"
    );
    assert!(
        (value(actual) - value(expected)).abs() < 1e-3,
        "{actual:?} vs {expected:?}"
    );
}

/// Units and math over every type the parser folds: numbers, percentages,
/// angles (`deg`/`grad`/`rad`/`turn`), times (`s`/`ms`), the constants.
#[test]
fn math_folds_each_type() {
    close(numeric("100grad"), Numeric::Angle(90.0));
    close(numeric("3.14159265rad"), Numeric::Angle(180.0));
    close(numeric("0.5turn"), Numeric::Angle(180.0));
    close(numeric("250ms"), Numeric::Time(0.25));
    close(numeric("calc(1 + 2)"), Numeric::Number(3.0));
    close(numeric("calc(10% + 20%)"), Numeric::Percent(30.0));
    close(numeric("calc(90deg + 0.25turn)"), Numeric::Angle(180.0));
    close(numeric("calc(1s + 500ms)"), Numeric::Time(1.5));
    close(numeric("calc(10 / 4)"), Numeric::Number(2.5));
    close(numeric("calc(10% * 3)"), Numeric::Percent(30.0));
    close(numeric("calc(10deg * 3)"), Numeric::Angle(30.0));
    close(numeric("calc(2s * 3)"), Numeric::Time(6.0));
    close(numeric("calc(30deg / 3)"), Numeric::Angle(10.0));
    close(numeric("calc(pi)"), Numeric::Number(std::f32::consts::PI));
    close(
        numeric("calc(2 * e)"),
        Numeric::Number(2.0 * std::f32::consts::E),
    );
    assert_eq!(numeric("calc(1 + 1%)"), None, "mixed types");
    assert_eq!(numeric("calc(tau)"), None);
    assert_eq!(numeric("foo(1)"), None, "not a math function");
}

/// Units bevy_markup can't map (`ex`, container units, …) are valid; math
/// over one is valid and unsupported, whichever operation holds it.
#[test]
fn unmapped_units_are_valid_and_unsupported() {
    assert!(
        matches!(lp("1ex"), Some(Lp::Dim(_, Unit::Other))),
        "{:?}",
        lp("1ex")
    );
    assert!(matches!(lp("2cqw"), Some(Lp::Dim(_, Unit::Other))));
    assert_eq!(lp("1foo"), None);
    for text in [
        "calc(1ex)",
        "calc(1ex + 1px)",
        "calc(1px + 1ex)",
        "calc(1ex * 2)",
        "calc(1ex * 1px)",
        "calc(1ex / 2)",
        "calc(1ex / 1px)",
    ] {
        assert_eq!(lp(text), Some(Lp::Calc(None)), "{text}");
    }
    assert_eq!(lp("calc(1px * 1px)"), None);
}

/// A product's factors multiply into a kept min()/max() (scaled twice);
/// an infinite factor is refused there too.
#[test]
fn factors_multiply_into_kept_functions() {
    assert_eq!(
        lp("calc(min(1px, 1%) * 2 * 3)"),
        lp("calc(min(1px, 1%) * 6)")
    );
    assert_ne!(
        lp("calc(min(1px, 1%) * 2 * 3)"),
        lp("calc(min(1px, 1%) * 5)")
    );
    assert_eq!(
        lp("calc(min(1px, 1%) * 1e8 * 1e8 * 1e8 * 1e8 * 1e8)"),
        None,
        "the factor overflows to infinity"
    );
}

/// Every nesting path counts toward `MAX_CALC_DEPTH`: math functions
/// (each argument of `clamp()`), and parentheses.
#[test]
fn nesting_depth_counts_on_every_path() {
    let wrappers: [fn(&str) -> String; 7] = [
        |x| format!("calc({x})"),
        |x| format!("min({x})"),
        |x| format!("max(0px, {x})"),
        |x| format!("clamp({x}, 0px, 1px)"),
        |x| format!("clamp(0px, {x}, 1px)"),
        |x| format!("clamp(0px, 1px, {x})"),
        |x| format!("calc(({x}))"),
    ];
    for (i, wrap) in wrappers.iter().enumerate() {
        let nested = |levels: usize| (0..levels).fold("1px".to_owned(), |x, _| wrap(&x));
        assert!(lp(&nested(6)).is_some(), "wrapper {i}: 6 levels");
        assert!(lp(&nested(20)).is_none(), "wrapper {i}: 20 levels");
    }
    let parens = |levels: usize| format!("calc({}1px{})", "(".repeat(levels), ")".repeat(levels));
    assert!(lp(&parens(10)).is_some());
    assert!(lp(&parens(40)).is_none());
}

#[test]
fn non_negative_numbers_and_images() {
    assert_eq!(non_negative("0"), Some(0.0));
    assert_eq!(non_negative("2.5"), Some(2.5));
    assert_eq!(non_negative("-1"), None);
    assert_eq!(non_negative("-0.5"), None);
    assert_eq!(image("url(a.png)"), Some(Some("a.png".to_owned())));
    assert_eq!(image("none"), Some(None));
    assert_eq!(image("linear-gradient(red, blue)"), Some(None));
    assert_eq!(image("-webkit-image-set(url(a.png) 1x)"), Some(None));
    assert_eq!(image("foo"), None);
    assert_eq!(image("foo(1)"), None);
}
