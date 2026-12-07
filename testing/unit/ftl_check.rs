//! The port against fluent-syntax itself: the same entries on generated
//! FTL, and the limit safe for the real parser and resolver on a 2 MB
//! thread.

use super::*;
use proptest::prelude::*;

/// fluent-syntax's entries for `source` (its own parser, unpatched).
fn real_entries(source: &str) -> Vec<Entry> {
    let resource = match fluent_syntax::parser::parse_runtime(source) {
        Ok(resource) => resource,
        Err((resource, _)) => resource,
    };
    resource
        .body
        .iter()
        .filter_map(|entry| match entry {
            fluent_syntax::ast::Entry::Message(message) => {
                Some(Entry::Message(message.id.name.to_owned()))
            }
            fluent_syntax::ast::Entry::Term(term) => Some(Entry::Term(term.id.name.to_owned())),
            fluent_syntax::ast::Entry::Junk { content } => {
                let start = content.as_ptr() as usize - source.as_ptr() as usize;
                Some(Entry::Junk(start, start + content.len()))
            }
            _ => None,
        })
        .collect()
}

fn port_entries(source: &str) -> Vec<Entry> {
    let mut parser = Parser::new(source.as_bytes());
    parser.refuse_constant_wrappers = false;
    parser.parse().expect("within the limit");
    parser.entries
}

/// Nested `levels` deep by one of the parser's recursion cycles.
fn nested(kind: &str, levels: usize) -> String {
    match kind {
        "braces" => format!("x = {}\"a\"{}\n", "{".repeat(levels), "}".repeat(levels)),
        "calls" => format!(
            "x = {{ {}1{} }}\n",
            "F(".repeat(levels - 1),
            ")".repeat(levels - 1)
        ),
        "selects" => {
            let mut inner = "deep".to_owned();
            for _ in 0..levels {
                inner = format!("{{ $n ->\n *[other] {inner}\n}}");
            }
            format!("x = {inner}\n")
        }
        _ => unreachable!(),
    }
}

#[test]
fn incomplete_escapes_before_non_ascii_are_refused() {
    for bad in [
        "u = {\"\\U\u{fffd}\"}\n",
        "u = { \"\\u12é\" }\n",
        "cmd = Wpisz { \"\\użyj\" }\n",
    ] {
        assert!(
            matches!(check(bad), Err(FtlCheckError::BadEscape(_))),
            "{bad:?}"
        );
    }
    for fine in [
        "path = C:\\Users\\me\n",
        "u = { \"\\u00e9\\U01F600\" }\n",
        "x = \\u12 é\n",
        // bug_0236: in text a `\u` is plain characters.
        "x = \\Ué\n",
        "path = Folder C:\\użytkownik\n",
        "cmd = Wpisz \\użyj w konsoli\n",
        "x = \\u12é\n    .attr = C:\\użytkownik\n",
    ] {
        assert_eq!(check(fine), Ok(()), "{fine:?}");
    }
}

/// Each recursion cycle: up to the limit passes, one more is refused.
#[test]
fn nesting_is_bounded_on_every_cycle() {
    for kind in ["braces", "calls", "selects"] {
        assert_eq!(check(&nested(kind, MAX_FTL_NESTING)), Ok(()), "{kind}");
        assert!(
            matches!(
                check(&nested(kind, MAX_FTL_NESTING + 1)),
                Err(FtlCheckError::TooDeep(_))
            ),
            "{kind}"
        );
    }
    // Deep in an attribute, after a junk entry, behind a comment: still
    // seen. A huge depth is refused without recursing that deep.
    let deep = nested("braces", MAX_FTL_NESTING + 1);
    for source in [
        format!("ok = fine\n    .attr = {}\n", &deep[4..]),
        format!("broken = }}\n{deep}"),
        format!("# comment\n{deep}"),
        nested("braces", 100_000),
        nested("calls", 100_000),
    ] {
        assert!(matches!(check(&source), Err(FtlCheckError::TooDeep(_))));
    }
}

/// What the check accepts, the real parser parses and the resolver formats
/// on a 2 MB thread, the stack of Bevy's asset and task threads, in this
/// (debug) build: every cycle at the limit, and the cycles interleaved.
#[test]
fn the_limit_fits_a_two_megabyte_stack() {
    let mut sources: Vec<String> = ["braces", "calls", "selects"]
        .iter()
        .map(|kind| nested(kind, MAX_FTL_NESTING))
        .collect();
    // Interleaved: a call (1 level) and a select whose variant holds a
    // placeable (2), ending on a call, exactly at the limit. (Bare braces
    // nest in the `braces` source; `{ { … } }` around a select's
    // placeables is refused, `FtlCheckError::ConstantWrapper`.)
    let mut mixed = "1".to_owned();
    let mut depth = 1; // the outer `{ … }`
    let mut step = 0;
    while depth < MAX_FTL_NESTING {
        if step % 2 == 1 && depth + 2 < MAX_FTL_NESTING {
            mixed = format!("{{ $n ->\n *[other] {{ {mixed} }}\n}}");
            depth += 2;
        } else {
            mixed = format!("NUMBER({mixed})");
            depth += 1;
        }
        step += 1;
    }
    assert!(mixed.starts_with("NUMBER("));
    sources.push(format!("x = {{ {mixed} }}\n"));
    for source in sources {
        assert_eq!(check(&source), Ok(()), "accepted");
        let formatted = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let resource = fluent::FluentResource::try_new(source).ok()?;
                let locale: unic_langid::LanguageIdentifier = "en".parse().ok()?;
                let mut bundle = fluent::FluentBundle::new(vec![locale]);
                bundle.add_resource(resource).ok()?;
                let message = bundle.get_message("x")?;
                let mut errors = Vec::new();
                let args = fluent::FluentArgs::new();
                Some(
                    bundle
                        .format_pattern(message.value()?, Some(&args), &mut errors)
                        .into_owned(),
                )
            })
            .unwrap()
            .join()
            .expect("no stack overflow");
        assert!(formatted.is_some());
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    /// The escape refusal is exactly fluent-syntax's panic: refused if and
    /// only if `parse_runtime` panics on the resource (bug_0005), in
    /// string literals and text alike (bug_0236).
    #[test]
    fn bad_escapes_are_refused_exactly_when_fluent_syntax_panics(
        pieces in prop::collection::vec(
            prop::sample::select(vec![
                "x = ", "\n", "{ ", " }", "{", "}", "\"", "\\u", "\\U", "\\", "1", "12",
                "1234", "abcdef", "é", "ż", "\u{fffd}", "text ", "-t = ", ".a = ", "  ",
                "{ \"\\u", "{ \"\\U12", "\" }", "$x ->\n *[a] ", "F(", ")",
                // Whole literals around the boundary.
                "{ \"\\u1é\" }", "{ \"\\Uż\" }", "{ \"\\u123é\" }", "{ \"\\u1234é\" }",
                "{ \"\\U12345ż\" }", "{ F(\"\\uż\") }", "{ $x ->\n *[a] { \"\\u1ż\" }\n}",
            ]),
            0..16,
        )
    ) {
        let source = format!("x = {}", pieces.concat());
        let panics = std::panic::catch_unwind(|| {
            let _ = fluent_syntax::parser::parse_runtime(source.as_str());
        })
        .is_err();
        let refused = matches!(check(&source), Err(FtlCheckError::BadEscape(_)));
        prop_assert_eq!(refused, panics, "{:?}", source);
    }

    /// The port reads every resource as fluent-syntax does: the same
    /// messages, terms and junk spans, so error recovery restarts where
    /// the real parser restarts and no entry escapes the depth count.
    #[test]
    fn the_port_finds_fluent_syntaxs_entries(
        pieces in prop::collection::vec(
            prop::sample::select(vec![
                "msg = ", "-term = ", "other = ", "\n", "\r\n", "  ", " ", "{", "}", "{ ",
                " }", "$x", "$", "\"str\"", "\"", "\"a\\\"b\"", "\"\\u00e9\"", "\"\\u1\"",
                "F(", "NUMBER(", "f(", ")", "a: ", "a:", "1", "-1.5", "2.", " -> ", "->\n",
                " ->\n", "[one]", "*[other]", "[1]", "*", "[", "]", ".attr = ", ".", "# c\n",
                "## g\n", "#\n", "text", "é", ",", "x.y", "-t", "-t.a", "-t(a: 1)", "   .a = v\n",
                "\\", "=",
                // Whole constructs, for the errors only they reach.
                "{ f() }", "{ F(1) }", "{ F(a: 1, b: 2) }", "{ F(a: 1, 2) }",
                "{ F(a: 1, a: 2) }", "{ F(a: 1, b) }", "{ F(a: $x) }", "{ -t.a }",
                "{ -t(a: 1) }",
                "{ msg.attr }", "{ { $x } }", "{ 1 }", "{ \"s\" }",
                "{ msg ->\n *[a] x\n}", "{ msg.a ->\n *[a] x\n}", "{ -t ->\n *[a] x\n}",
                "{ -t.a ->\n *[a] x\n}", "{ { 1 } ->\n *[a] x\n}",
                "{ $x ->\n [a] x\n *[b] y\n}", "{ $x ->\n *[a] x\n *[b] y\n}",
                "{ $x ->\n [a] x\n}", "{ $x -> *[a] x }", "{ $x ->\n *[-1.5] x\n}",
            ]),
            0..40,
        )
    ) {
        let source: String = pieces.concat();
        prop_assert_eq!(port_entries(&source), real_entries(&source), "{:?}", source);
    }
}

/// Fixed cases of `the_port_finds_fluent_syntaxs_entries` that its
/// generator reaches only on some seeds (two mutation runs at the same
/// source disagreed): CRLF and a lone CR in a placeable's blank, a line
/// break inside a string literal, and the callee spelling rule
/// (uppercase, digits, `_`, `-`).
#[test]
fn the_port_finds_fluent_syntaxs_entries_on_fixed_cases() {
    for body in [
        "{\r\n$x\r\n}",
        "{ \r\n $x \r\n }",
        "{ \r$x }",
        "{ $x\r }",
        "{ $x ->\r\n [a] A\r\n *[b] B\r\n}",
        "{ \"a\nb\" }",
        "{ \"a\" }",
        "{ F_A(1) }",
        "{ F-A(1) }",
        "{ F1(1) }",
        "{ f(1) }",
        "{ Fa(1) }",
        "{ F-B(1) }",
        "{ F9(1) }",
        "{ \"a\\\\b\" }",
        "{ \"\\{\" }",
        "{ \"\\\"\" }",
        "{ \"\\n\" }",
        "{ -1 }",
        "{ -t }",
        "{ -t.a }",
        "{ - }",
        "{ F(a: -1) }",
        "{ F(a: -t) }",
        "{ F(a: $x) }",
        "{ F(a: { 1 }) }",
        "{ F(a: \"s\") }",
        "{ F(1, a: 2) }",
        "{ F(a: 1, 2) }",
        "{ F(",
        "{ $x }>",
        "{ $x -> }",
        "   ",
        "a\r\n  b",
        "a\r\n  b\r\n",
        "\r\n    .a = b",
        "a\rb",
        "a\r",
        "",
        " ",
        "\r\n",
        " \r\n",
        "a\n   \n  b",
        "a\n\r\n  b",
        "a \r\n  b",
        "\r",
        "\r\r\n  b",
        "a\r\r\n  b",
        "  {$x}  ",
        "{ \"\\u0041\" }",
        "{ \"\\U01F600\" }",
        "{ \"a\\\"b\\\\c\" }",
        "{ -t(a: 1) }",
        "{ -t.a(b: 2) }",
        "{ -1.5 }",
        "{ -x1 }",
        "{ - 1 }",
        "{ -",
        "{ -t",
        "{ F(a: 1, b: 2, c: 3) }",
        "{ F(1 2) }",
        "{ F(\n1\n) }",
        "{ F(\r\n1\r\n) }",
        "{F()}",
        "{ F(1,",
        "{ F(a: 1",
    ] {
        let source = format!("x = {body}\ny = v\n");
        assert_eq!(port_entries(&source), real_entries(&source), "{source:?}");
    }
    for source in [
        "# c\r\nx = v\r\n",
        "# c\r\n# d\r\nx = v\r\n",
        "## g\r\nx = v\r\n",
        "# a\n# b\nx = v\n",
        "# a\r# b\nx = v\n",
        "x = a\ry = b\n",
        "x =\r\n  .a = b\r\ny = v",
        "x = v\r\n\r\n-t = w\r\n",
        "#",
        "# c",
        "#\r\n",
        "#\r",
        "# a\r",
        "#\n#\nx = v\n",
        "#a\nx = v\n",
        "### g\nx = v\n",
        "# a\r\r\nx = v\n",
        "x = v\n#",
        "x = v\n# c\r",
        "#\r\n#\r\nx = v\r\n",
        "# a\n\n# b\nx = v\n",
        "-t = v\n",
        "-t =\n",
        "x =\n\n",
        "x = \r\n",
        "x =   \ry = v",
        "x =\n   \ny = v\n",
        "x =   \n  \n  a\n",
        // A lone CR ends neither a comment nor a pattern's first line.
        "# a\rx = v\n",
        "x =\r  b\n",
        "x =\rb\n",
        "x = a\n  .b =\rc\n",
        "x = { $a ->\r *[o] v\n}\n",
    ] {
        assert_eq!(port_entries(source), real_entries(source), "{source:?}");
    }
    // Each call's arguments are one level while open, not after: many
    // calls in a row stay within the nesting limit.
    let source = format!("x = {}\n", "{ F(1) }".repeat(MAX_FTL_NESTING + 8));
    assert_eq!(port_entries(&source), real_entries(&source));
}

/// review_0009 M05 / bug_0243: wide calls are refused before the
/// duplicate-name scan (here and in fluent-syntax) grows quadratically.
#[test]
fn review_0009_call_arguments_are_bounded() {
    for named in [false, true] {
        let call = |n: usize| {
            let args = (0..n)
                .map(|i| {
                    if named {
                        format!("a{i:06}: 0")
                    } else {
                        "0".into()
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("m = {{ FUNC({args}) }}")
        };
        let accepted = call(MAX_FTL_ARGUMENTS);
        assert_eq!(check(&accepted), Ok(()));
        assert_eq!(port_entries(&accepted), real_entries(&accepted));
        for n in [MAX_FTL_ARGUMENTS + 1, 20_000] {
            assert_eq!(check(&call(n)), Err(FtlCheckError::TooManyArguments(1)));
        }
    }
    // Nested calls each get their own width budget, as do separate calls.
    let args = "0,".repeat(MAX_FTL_ARGUMENTS - 1) + "0";
    let source = format!("m = {{ FUNC(FUNC({args}), FUNC({args})) }}\n");
    assert_eq!(check(&source), Ok(()));
    assert_eq!(port_entries(&source), real_entries(&source));
    assert!(
        check(&format!(
            "m = text\nn = {{ -term({}) }}",
            (0..65)
                .map(|i| format!("a{i}: 0"))
                .collect::<Vec<_>>()
                .join(", ")
        ))
        .is_err_and(|e| e == FtlCheckError::TooManyArguments(2))
    );
}

/// A number literal's fraction digits are bounded where they're parsed:
/// at the limit, the literal selects and formats in every position
/// (selector, term argument, variant key, placeable); one digit more is
/// refused before fluent-syntax parses it.
#[test]
fn long_fractions_are_refused() {
    let shapes = |n: &str| {
        [
            format!("m = {{ {n} ->\n    [one] a\n   *[other] b\n }}\n"),
            format!("-t = {{ $n ->\n    [one] a\n   *[other] b\n }}\nm = {{ -t(n: {n}) }}\n"),
            format!("m = {{ {n} ->\n    [1] a\n   *[other] b\n }}\n"),
            format!("m = {{ 1 ->\n    [{n}] a\n   *[other] b\n }}\n"),
            format!("m = {{ {n} }}\n"),
        ]
    };
    let fraction = |digits: usize| format!("1{}.{}", "9".repeat(400), "0".repeat(digits));
    for source in shapes(&fraction(MAX_FTL_FRACTION_DIGITS)) {
        assert_eq!(check(&source), Ok(()), "{source}");
        assert_eq!(port_entries(&source), real_entries(&source), "{source}");
        let resource = fluent::FluentResource::try_new(source.clone()).expect("valid FTL");
        let mut bundle = fluent::FluentBundle::new(vec!["en".parse().expect("locale")]);
        bundle.add_resource(resource).expect("one resource");
        let pattern = bundle.get_message("m").and_then(|m| m.value()).expect("m");
        let mut errors = Vec::new();
        let _ = bundle.format_pattern(pattern, None, &mut errors);
    }
    for source in shapes(&fraction(MAX_FTL_FRACTION_DIGITS + 1)) {
        let line = source[..source.find('.').expect("a fraction")]
            .matches('\n')
            .count()
            + 1;
        assert_eq!(
            check(&source),
            Err(FtlCheckError::LongFraction(line)),
            "{source}"
        );
    }
}

/// A placeable directly inside another, or a select on a string or number
/// literal, is refused when its content reaches another placeable (a
/// message or term reference, a placeable in a variant), on the line it
/// starts; without one, or with a variable or term attribute as the
/// selector, it stays. Every refused shape is valid FTL.
#[test]
fn constant_wrappers_around_placeables_are_refused() {
    let refused = [
        ("m = { { other } }\n", 1),
        ("m = { { other.attr } }\n", 1),
        ("m = { { -term } }\n", 1),
        ("m = { { FUNC(other) } }\n", 1),
        ("m = { { { other } } }\n", 1),
        ("m = { 1 ->\n   *[other] {$x}\n}\n", 1),
        ("m = { -1.5 ->\n   *[other] {\"x\"}\n}\n", 1),
        ("m = { \"a\" ->\n    [a] {other}\n   *[b] text\n}\n", 1),
        (
            "a = b\nm =\n    text { $x ->\n   *[other] { { -t } }\n}\n",
            4,
        ),
    ];
    for (source, line) in refused {
        assert!(
            !real_entries(source)
                .iter()
                .any(|entry| matches!(entry, Entry::Junk(..))),
            "valid FTL: {source}"
        );
        assert_eq!(
            check(source),
            Err(FtlCheckError::ConstantWrapper(line)),
            "{source}"
        );
    }
    let kept = [
        "m = { { $x } }\n",
        "m = { { \"x\" } }\n",
        "m = { { 1 } }\n",
        "m = { { NUMBER($x) } }\n",
        "m = { 1 ->\n   *[other] text\n}\n",
        "m = { \"a\" ->\n    [a] one\n   *[b] two\n}\n",
        "m = { $x ->\n   *[other] {other}\n}\n",
        "m = { -t.a ->\n   *[other] { -t }\n}\n",
        "m = { NUMBER($x) ->\n   *[other] { { 1 } }\n}\n",
        "m = { other } { -t(x: 1) }\n",
    ];
    for source in kept {
        assert_eq!(check(source), Ok(()), "{source}");
        assert_eq!(port_entries(source), real_entries(source), "{source}");
        let source = format!("other = o\n-t = t\n    .a = a\n{source}");
        let resource = fluent::FluentResource::try_new(source.clone()).expect("valid FTL");
        let mut bundle = fluent::FluentBundle::new(vec!["en".parse().expect("locale")]);
        bundle.add_resource(resource).expect("one resource");
        let pattern = bundle.get_message("m").and_then(|m| m.value()).expect("m");
        let mut errors = Vec::new();
        let _ = bundle.format_pattern(pattern, None, &mut errors);
    }
}
