//! The formatter against fluent-bundle 0.16 (ADR 0054): generated
//! resources × arguments × locales, every message and attribute formatted
//! by both. Where fluent-bundle formats without an error, the text is the
//! same; where it reports one, so does the formatter. Inputs fluent-bundle
//! doesn't finish are counted, not compared. The two deliberate differences
//! (a term's arguments survive a nested term reference; messages and terms
//! have separate names) are kept out of the generator and pinned by their
//! own tests.

use super::*;
use std::sync::Arc;

/// A small deterministic generator (xorshift64*), so a failing case prints
/// its seed and source.
struct Gen(u64);

impl Gen {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

const MESSAGES: usize = 4;
const TERMS: usize = 3;

/// A single-line pattern; `in_term`: no term references (they'd reach the
/// deliberate difference), `depth` bounds nested selects.
fn pattern(g: &mut Gen, in_term: bool, depth: usize) -> String {
    let mut out = String::new();
    for _ in 0..1 + g.below(3) {
        if g.below(3) == 0 {
            out.push_str(g.pick(&["x", "hi ", " ", "1", "é", "a-b"]));
        } else {
            out.push_str(&placeable(g, in_term, depth));
        }
    }
    if out.trim().is_empty() {
        out.push('x');
    }
    out
}

fn literal(g: &mut Gen) -> String {
    g.pick(&[
        "\"s\"",
        "\"\\u0041\\\\\\\"\"",
        "\"\\U01F600\"",
        "\"one\"",
        "\"\"",
        "1",
        "-1.50",
        "0.0",
        "2",
        "0",
        "1.0",
        "12.345",
        "1000000",
    ])
    .to_owned()
}

/// A named argument's value: fluent-syntax reads no negative number there.
fn named(g: &mut Gen) -> String {
    let value = literal(g);
    if value.starts_with('-') {
        value[1..].to_owned()
    } else {
        value
    }
}

fn reference(g: &mut Gen, in_term: bool) -> String {
    let message = g.below(MESSAGES);
    let term = g.below(TERMS);
    let attribute = g.pick(&["a", "b"]);
    // A term's attribute is a selector only (`selector`). In a term, no
    // references: through a message they reach a nested term, where
    // fluent-bundle loses the term's arguments (the deliberate difference,
    // `term_arguments_survive_a_nested_term`).
    if in_term {
        return match g.below(2) {
            0 => format!("${}", g.pick(&["v0", "v1", "v2"])),
            _ => literal(g),
        };
    }
    match g.below(8) {
        0 => format!("m{message}"),
        1 => format!("m{message}.{attribute}"),
        2 => format!("${}", g.pick(&["v0", "v1", "v2"])),
        3 => literal(g),
        4 => format!("-t{term}"),
        5 => format!("-t{term}(v0: {})", named(g)),
        // Named arguments are literals; a variable goes positional.
        6 => format!("-t{term}(${}, v1: {})", g.pick(&["v0", "v1"]), named(g)),
        _ => format!("-t{term}({}, v0: {})", literal(g), named(g)),
    }
}

fn selector(g: &mut Gen, in_term: bool) -> String {
    match g.below(6) {
        3 if in_term => "$v1".to_owned(),
        0 | 1 => format!("${}", g.pick(&["v0", "v1", "v2"])),
        2 => literal(g),
        3 => format!("-t{}.{}", g.below(TERMS), g.pick(&["a", "b"])),
        4 => "NUMBER($v0)".to_owned(),
        _ => "$v0".to_owned(),
    }
}

fn placeable(g: &mut Gen, in_term: bool, depth: usize) -> String {
    match g.below(if depth == 0 { 5 } else { 7 }) {
        0..=2 => format!("{{ {} }}", reference(g, in_term)),
        3 => format!("{{ {{ {} }} }}", g.pick(&["$v0", "\"s\"", "1"])),
        4 => format!("{{ FN({}) }}", reference(g, in_term)),
        _ => {
            let mut keys = vec![
                "one", "other", "a", "1", "1.0", "0", "few", "many", "zero", "two",
            ];
            let count = 1 + g.below(3);
            let mut variants = String::new();
            for i in 0..count {
                let key = keys.remove(g.below(keys.len()));
                let star = if i == count - 1 { "*" } else { "" };
                let value = pattern(g, in_term, depth - 1);
                variants.push_str(&format!("\n   {star}[{key}] {value}"));
            }
            format!("{{ {} ->{variants}\n }}", selector(g, in_term))
        }
    }
}

fn resource(g: &mut Gen) -> String {
    let mut out = String::new();
    for i in 0..MESSAGES {
        if g.below(6) == 0 {
            out.push_str(&format!("m{i} =\n    .a = {}\n", pattern(g, false, 2)));
            continue;
        }
        out.push_str(&format!("m{i} = {}\n", pattern(g, false, 2)));
        if g.below(2) == 0 {
            out.push_str(&format!("    .a = {}\n", pattern(g, false, 1)));
        }
    }
    for i in 0..TERMS {
        out.push_str(&format!("-t{i} = {}\n", pattern(g, true, 2)));
        if g.below(2) == 0 {
            out.push_str(&format!("    .a = {}\n", pattern(g, true, 1)));
        }
    }
    out
}

/// Argument values: integers, floats, strings that are and aren't plural
/// categories.
fn value(g: &mut Gen) -> Option<(fluent::FluentValue<'static>, Value<'static>)> {
    Some(match g.below(12) {
        0 => return None,
        1..=5 => {
            let n = [0i64, 1, 2, 3, 5, 11, 21, -1, 1_000_000][g.below(9)];
            (n.into(), Value::from(n))
        }
        6..=8 => {
            let n = [
                1.5,
                0.0,
                -0.0,
                0.1,
                2.25,
                1e21,
                1.0,
                0.30000000000000004,
                1e-300,
                -1.0 / 3.0,
            ][g.below(10)];
            (n.into(), Value::from(n))
        }
        _ => {
            let s = ["a", "one", "other", "x y", "1"][g.below(5)];
            (s.into(), Value::from(s))
        }
    })
}

const LOCALES: &[&str] = &["en-US", "ru", "ar", "ja", "pl", "fr", "cy", "xx"];

#[derive(Default, Debug)]
struct Tally {
    compared: usize,
    equal_text: usize,
    both_failed: usize,
    oracle_unfinished: usize,
}

fn compare(seed: u64, tally: &mut Tally) {
    let mut g = Gen(seed | 1);
    let source = resource(&mut g);
    let locale: unic_langid::LanguageIdentifier = g.pick(LOCALES).parse().unwrap();
    let mut oracle_args = fluent::FluentArgs::new();
    let mut args = Args::new();
    for name in ["v0", "v1", "v2"] {
        if let Some((theirs, ours)) = value(&mut g) {
            oracle_args.set(name, theirs);
            args.set(name, ours);
        }
    }
    let (parsed, errors) = parse(&source).unwrap();
    assert!(
        errors.is_empty(),
        "the generator wrote invalid FTL:\n{source}\n{errors:?}"
    );
    let mut ours = Bundle::new(&locale);
    assert!(ours.add_resource(Arc::new(parsed)).is_empty());
    let mut theirs = fluent::FluentBundle::new(vec![locale.clone()]);
    theirs.set_use_isolating(false);
    theirs
        .add_resource(fluent::FluentResource::try_new(source.clone()).unwrap())
        .unwrap();

    for i in 0..MESSAGES {
        let id = format!("m{i}");
        let message = ours.message(&id).unwrap();
        let theirs_message = theirs.get_message(&id).unwrap();
        let mut pairs = vec![(message.value.as_ref(), theirs_message.value())];
        pairs.push((
            message.attributes.first().map(|a| &a.value),
            theirs_message.get_attribute("a").map(|a| a.value()),
        ));
        for (pattern, oracle_pattern) in pairs {
            let (Some(pattern), Some(oracle_pattern)) = (pattern, oracle_pattern) else {
                continue;
            };
            let oracle = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut errors = Vec::new();
                let text = theirs
                    .format_pattern(oracle_pattern, Some(&oracle_args), &mut errors)
                    .into_owned();
                (text, errors)
            }));
            let Ok((text, errors)) = oracle else {
                tally.oracle_unfinished += 1;
                continue;
            };
            tally.compared += 1;
            let mine = ours.format(pattern, Some(&args));
            let context = || format!("seed {seed}, {locale}, {id}, args {args:?}\n{source}");
            match (&mine, errors.is_empty()) {
                (Ok(mine), true) => {
                    assert_eq!(mine, &text, "{}", context());
                    tally.equal_text += 1;
                }
                (Err(_), false) => tally.both_failed += 1,
                (Ok(mine), false) => panic!(
                    "fluent-bundle failed ({errors:?}, text {text:?}), ours formatted {mine:?}: {}",
                    context()
                ),
                (Err(err), true) => {
                    panic!(
                        "ours failed ({err}), fluent-bundle formatted {text:?}: {}",
                        context()
                    )
                }
            }
        }
    }
}

/// The formatter agrees with fluent-bundle on generated resources.
#[test]
fn formats_as_fluent_bundle_does() {
    // Keep an unfinished oracle call from printing per case.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut tally = Tally::default();
    let cases = std::env::var("FTL_DIFFERENTIAL_CASES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(3_000u64);
    for seed in 0..cases {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            compare(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15), &mut tally)
        }));
        if let Err(payload) = outcome {
            std::panic::set_hook(hook);
            let message = payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                .unwrap_or_default();
            panic!("{message}");
        }
    }
    std::panic::set_hook(hook);
    eprintln!("{tally:?}");
    // Both outcomes are exercised: texts compared and errors agreed.
    assert!(tally.equal_text > tally.compared / 5, "{tally:?}");
    assert!(tally.both_failed > tally.compared / 10, "{tally:?}");
}

/// A term's arguments are its own until it returns, whatever it
/// references: after a nested term, `$x` is still the outer term's
/// (fluent-bundle loses it there and reads the call's arguments).
#[test]
fn term_arguments_survive_a_nested_term() {
    let (resource, _) =
        parse("-inner = in\n-outer = { -inner } { $x }\nm = { -outer(x: \"local\") }\n").unwrap();
    let mut bundle = Bundle::new(&"en".parse().unwrap());
    bundle.add_resource(Arc::new(resource));
    let message = bundle.message("m").unwrap().value.as_ref().unwrap();
    let mut args = Args::new();
    args.set("x", "global");
    assert_eq!(bundle.format(message, Some(&args)).unwrap(), "in local");
    // Without the argument the term prints it as written, no error.
    let (resource, _) = parse("-t = { $x }\nm = { -t }\n").unwrap();
    let mut bundle = Bundle::new(&"en".parse().unwrap());
    bundle.add_resource(Arc::new(resource));
    let message = bundle.message("m").unwrap().value.as_ref().unwrap();
    assert_eq!(bundle.format(message, Some(&args)).unwrap(), "{$x}");
}

/// Messages and terms are separate names: `brand` and `-brand` are both
/// kept; a duplicate within one kind keeps the first and is reported.
#[test]
fn messages_and_terms_have_separate_names() {
    let (resource, _) = parse("-brand = Term\nbrand = { -brand } msg\nbrand = second\n").unwrap();
    let mut bundle = Bundle::new(&"en".parse().unwrap());
    let duplicates = bundle.add_resource(Arc::new(resource));
    assert_eq!(duplicates.len(), 1, "{duplicates:?}");
    let message = bundle.message("brand").unwrap().value.as_ref().unwrap();
    assert_eq!(bundle.format(message, None).unwrap(), "Term msg");
}

/// Every limit is an error at its edge: placeables per call
/// (fluent-bundle's 100), recursion depth, bytes written, cycles.
#[test]
fn limits_are_errors() {
    let one = |source: String, id: &str| {
        let (resource, errors) = parse(&source).unwrap();
        assert!(errors.is_empty(), "{errors:?}");
        let mut bundle = Bundle::new(&"en".parse().unwrap());
        bundle.add_resource(Arc::new(resource));
        let message = bundle.message(id).unwrap().value.as_ref().unwrap();
        bundle.format(message, None)
    };
    let placeables = |n: usize| format!("m = {}\n", "{\"x\"}".repeat(n));
    assert_eq!(one(placeables(MAX_PLACEABLES), "m").unwrap().len(), 100);
    assert_eq!(
        one(placeables(MAX_PLACEABLES + 1), "m"),
        Err(FormatError::TooManyPlaceables)
    );
    // A chain of references, each one level per pattern, placeable and
    // expression: deeper than the limit fails, and fits a 2 MB thread.
    let chain = |n: usize| {
        let mut source = String::from("m0 = end\n");
        for i in 1..n {
            source.push_str(&format!("m{i} = {{ m{} }}\n", i - 1));
        }
        (source, format!("m{}", n - 1))
    };
    let (source, id) = chain(40);
    assert_eq!(one(source, &id).as_deref(), Ok("end"));
    let (source, id) = chain(95);
    let deep = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || one(source, &id))
        .unwrap()
        .join()
        .expect("no stack overflow");
    assert_eq!(deep, Err(FormatError::TooDeep));
    // Bytes: a 64 KiB message referenced 17 times passes 1 MiB.
    let big = "x".repeat(64 * 1024);
    let refs = "{ big }".repeat(17);
    assert_eq!(
        one(format!("big = {big}\nm = {refs}\n"), "m"),
        Err(FormatError::TooLong)
    );
    let refs = "{ big }".repeat(15);
    assert!(one(format!("big = {big}\nm = {refs}\n"), "m").is_ok());
    assert_eq!(
        one("a = { b }\nb = { a }\n".to_owned(), "a"),
        Err(FormatError::Cyclic)
    );
}

/// Plural operands of every float, and of a literal with many fraction
/// digits: the category of the exact digits.
#[test]
fn plural_operands_are_total() {
    let rules = intl_pluralrules::PluralRules::create(
        "en".parse::<unic_langid::LanguageIdentifier>().unwrap(),
        intl_pluralrules::PluralRuleType::CARDINAL,
    )
    .unwrap();
    for value in [
        1e-300,
        -1e-300,
        f64::MIN_POSITIVE,
        f64::NAN,
        f64::INFINITY,
        f64::MAX,
        1.0 / 3.0,
        1.0,
        -1.0,
    ] {
        let operands = Number::new(value).operands();
        let _ = rules.select(operands);
    }
    let one = Number::new(1.0).operands();
    assert_eq!((one.i, one.v, one.f), (1, 0, 0));
    let mut literal = Number::literal("1.00").unwrap().operands();
    assert_eq!((literal.i, literal.v, literal.f, literal.w), (1, 2, 0, 0));
    literal = Number::literal("2.50").unwrap().operands();
    assert_eq!((literal.v, literal.f, literal.w, literal.t), (2, 50, 1, 5));
    // 40 fraction digits on a literal: the last 19 of the fraction.
    let long = Number::literal(&format!("0.5{}", "0".repeat(39))).unwrap();
    let operands = long.operands();
    assert_eq!((operands.v, operands.f, operands.t), (40, 0, 5));
}

/// A literal's written zeros appended to a fraction that no longer fits a
/// `u64`: the operand keeps the last 19 digits of the whole digit string.
#[test]
fn appended_zeros_keep_the_last_nineteen_digits() {
    // `f64` prints 17 fraction digits; the literal writes 22.
    let text = "0.1234567890123456789012";
    let number = Number::literal(text).unwrap();
    let printed = number.value.to_string();
    let fraction = printed.split_once('.').unwrap().1;
    assert_eq!(fraction.len(), 17);
    let digits = format!("{fraction}{}", "0".repeat(22 - 17));
    let expected: u64 = digits[digits.len() - 19..].parse().unwrap();
    let operands = number.operands();
    assert_eq!((operands.v, operands.f), (22, expected));
    // Below the overflow the zeros are plain multiplication.
    let operands = Number::literal("2.5000").unwrap().operands();
    assert_eq!((operands.v, operands.f), (4, 5000));
}

#[test]
fn format_errors_describe_themselves() {
    for (error, text) in [
        (
            FormatError::Unknown {
                kind: "variable",
                name: "$x".into(),
            },
            "unknown variable: $x",
        ),
        (FormatError::NoValue("m".into()), "message `m` has no value"),
        (FormatError::Cyclic, "a reference cycle"),
        (
            FormatError::MissingDefault,
            "a select without a default variant",
        ),
    ] {
        assert_eq!(error.to_string(), text);
    }
    for error in [
        FormatError::TooManyPlaceables,
        FormatError::TooDeep,
        FormatError::TooLong,
        FormatError::TooManySteps,
    ] {
        assert!(!error.to_string().is_empty(), "{error:?}");
    }
}

/// Formatting time against fluent-bundle on typical messages (a plural
/// select over a number, a term with arguments, plain interpolation):
/// `cargo test --release --lib ftl::tests::speed -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement: run in release"]
fn speed_against_fluent_bundle() {
    let source = "-brand = { $case ->\n   *[nom] Acme\n    [gen] Acme's\n }\n\
                  items = { $n ->\n    [one] { $n } item from { -brand(case: \"gen\") } shop\n   *[other] { $n } items from { -brand } shop\n }\n\
                  greet = Hello, { $name }! You have { $count } new messages.\n";
    let locale: unic_langid::LanguageIdentifier = "en-US".parse().unwrap();
    let mut ours = Bundle::new(&locale);
    ours.add_resource(Arc::new(parse(source).unwrap().0));
    let mut theirs = fluent::FluentBundle::new(vec![locale]);
    theirs.set_use_isolating(false);
    theirs
        .add_resource(fluent::FluentResource::try_new(source.to_owned()).unwrap())
        .unwrap();
    let rounds = 200_000;
    let time = |f: &mut dyn FnMut(usize) -> usize| {
        let mut best = std::time::Duration::MAX;
        let mut sink = 0;
        for _ in 0..5 {
            let started = std::time::Instant::now();
            for i in 0..rounds {
                sink += f(i);
            }
            best = best.min(started.elapsed());
        }
        assert!(sink > 0);
        best / rounds as u32
    };
    for id in ["items", "greet"] {
        let pattern = ours.message(id).unwrap().value.as_ref().unwrap();
        let oracle = theirs.get_message(id).unwrap().value().unwrap();
        let mine = time(&mut |i| {
            let mut args = Args::new();
            args.set("n", (i % 7) as f64);
            args.set("name", "Ada");
            args.set("count", i as f64);
            ours.format(pattern, Some(&args)).unwrap().len()
        });
        let fluent = time(&mut |i| {
            let mut args = fluent::FluentArgs::new();
            args.set("n", (i % 7) as f64);
            args.set("name", "Ada");
            args.set("count", i as f64);
            let mut errors = Vec::new();
            theirs
                .format_pattern(oracle, Some(&args), &mut errors)
                .len()
        });
        eprintln!("SPEED {id}: ours {mine:?}, fluent-bundle {fluent:?} per call");
    }
}
