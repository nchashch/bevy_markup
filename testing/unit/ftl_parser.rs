//! The parser against fluent-syntax 0.12 itself (ADR 0054): the same tree
//! — entries, Junk spans, pattern text, expressions — on generated and
//! fixed FTL, an incomplete escape is Junk where fluent-syntax panics, and
//! the nesting limit is safe on a 2 MB thread.

use super::*;
use proptest::prelude::*;

/// fluent-syntax's tree for `source`, in bevy_markup's AST; `None` where
/// it panics (an escape cut off by a multi-byte character, U1).
fn real_tree(source: &str) -> Option<ast::Resource> {
    use fluent_syntax::ast as fs;
    let parsed = std::panic::catch_unwind(|| match fluent_syntax::parser::parse_runtime(source) {
        Ok(resource) => resource,
        Err((resource, _)) => resource,
    })
    .ok()?;
    fn id(identifier: &fs::Identifier<&str>) -> ast::Identifier {
        ast::Identifier {
            name: identifier.name.to_owned(),
        }
    }
    fn pattern(pattern: &fs::Pattern<&str>) -> ast::Pattern {
        ast::Pattern {
            elements: pattern
                .elements
                .iter()
                .map(|element| match element {
                    fs::PatternElement::TextElement { value } => ast::PatternElement::TextElement {
                        value: (*value).to_owned(),
                    },
                    fs::PatternElement::Placeable { expression } => {
                        ast::PatternElement::Placeable {
                            expression: expr(expression),
                        }
                    }
                })
                .collect(),
        }
    }
    fn arguments(arguments: &fs::CallArguments<&str>) -> ast::CallArguments {
        ast::CallArguments {
            positional: arguments.positional.iter().map(inline).collect(),
            named: arguments
                .named
                .iter()
                .map(|named| ast::NamedArgument {
                    name: id(&named.name),
                    value: inline(&named.value),
                })
                .collect(),
        }
    }
    fn inline(inline: &fs::InlineExpression<&str>) -> ast::InlineExpression {
        match inline {
            fs::InlineExpression::StringLiteral { value } => ast::InlineExpression::StringLiteral {
                value: (*value).to_owned(),
            },
            fs::InlineExpression::NumberLiteral { value } => ast::InlineExpression::NumberLiteral {
                value: (*value).to_owned(),
            },
            fs::InlineExpression::FunctionReference {
                id: name,
                arguments: args,
            } => ast::InlineExpression::FunctionReference {
                id: id(name),
                arguments: arguments(args),
            },
            fs::InlineExpression::MessageReference {
                id: name,
                attribute,
            } => ast::InlineExpression::MessageReference {
                id: id(name),
                attribute: attribute.as_ref().map(id),
            },
            fs::InlineExpression::TermReference {
                id: name,
                attribute,
                arguments: args,
            } => ast::InlineExpression::TermReference {
                id: id(name),
                attribute: attribute.as_ref().map(id),
                arguments: args.as_ref().map(arguments),
            },
            fs::InlineExpression::VariableReference { id: name } => {
                ast::InlineExpression::VariableReference { id: id(name) }
            }
            fs::InlineExpression::Placeable { expression } => ast::InlineExpression::Placeable {
                expression: Box::new(expr(expression)),
            },
        }
    }
    fn expr(expression: &fs::Expression<&str>) -> ast::Expression {
        match expression {
            fs::Expression::Inline(inline_expression) => {
                ast::Expression::Inline(inline(inline_expression))
            }
            fs::Expression::Select { selector, variants } => ast::Expression::Select {
                selector: inline(selector),
                variants: variants
                    .iter()
                    .map(|variant| ast::Variant {
                        key: match &variant.key {
                            fs::VariantKey::Identifier { name } => ast::VariantKey::Identifier {
                                name: (*name).to_owned(),
                            },
                            fs::VariantKey::NumberLiteral { value } => {
                                ast::VariantKey::NumberLiteral {
                                    value: (*value).to_owned(),
                                }
                            }
                        },
                        value: pattern(&variant.value),
                        default: variant.default,
                    })
                    .collect(),
            },
        }
    }
    fn attributes(attributes: &[fs::Attribute<&str>]) -> Vec<ast::Attribute> {
        attributes
            .iter()
            .map(|attribute| ast::Attribute {
                id: id(&attribute.id),
                value: pattern(&attribute.value),
            })
            .collect()
    }
    let body = parsed
        .body
        .iter()
        .filter_map(|entry| match entry {
            fs::Entry::Message(message) => Some(ast::Entry::Message(ast::Message {
                id: id(&message.id),
                value: message.value.as_ref().map(pattern),
                attributes: attributes(&message.attributes),
            })),
            fs::Entry::Term(term) => Some(ast::Entry::Term(ast::Term {
                id: id(&term.id),
                value: pattern(&term.value),
                attributes: attributes(&term.attributes),
            })),
            fs::Entry::Junk { content } => {
                let start = content.as_ptr() as usize - source.as_ptr() as usize;
                Some(ast::Entry::Junk {
                    start,
                    end: start + content.len(),
                })
            }
            _ => None,
        })
        .collect();
    Some(ast::Resource { body })
}

/// bevy_markup's tree for `source` (within the limits).
fn our_tree(source: &str) -> ast::Resource {
    parse(source).expect("within the limits").0
}

/// Both parsers agree on `source` (where fluent-syntax doesn't panic).
fn assert_same_tree(source: &str) {
    if let Some(real) = real_tree(source) {
        assert_eq!(our_tree(source), real, "{source:?}");
    }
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

/// An incomplete `\u`/`\U` escape before a multi-byte character is a
/// syntax error: its entry is Junk and the rest of the resource loads
/// (fluent-syntax panics there, U1). In text a `\u` is plain characters
/// (bug_0236).
#[test]
fn incomplete_escapes_before_non_ascii_are_junk() {
    for bad in [
        "u = {\"\\U\u{fffd}\"}\nok = v\n",
        "u = { \"\\u12é\" }\nok = v\n",
        "cmd = Wpisz { \"\\użyj\" }\nok = v\n",
    ] {
        let (resource, errors) = parse(bad).expect("not refused");
        assert_eq!(errors.len(), 1, "{bad:?}");
        assert!(
            matches!(resource.body[0], ast::Entry::Junk { .. }),
            "{bad:?}"
        );
        assert!(matches!(&resource.body[1], ast::Entry::Message(m) if m.id.name == "ok"));
    }
    for fine in [
        "path = C:\\Users\\me\n",
        "u = { \"\\u00e9\\U01F600\" }\n",
        "x = \\u12 é\n",
        "x = \\Ué\n",
        "path = Folder C:\\użytkownik\n",
        "cmd = Wpisz \\użyj w konsoli\n",
        "x = \\u12é\n    .attr = C:\\użytkownik\n",
    ] {
        let (_, errors) = parse(fine).expect("not refused");
        assert!(errors.is_empty(), "{fine:?}");
        assert_same_tree(fine);
    }
}

/// Each recursion cycle: up to the limit passes, one more is refused.
#[test]
fn nesting_is_bounded_on_every_cycle() {
    for kind in ["braces", "calls", "selects"] {
        let at_limit = nested(kind, MAX_FTL_NESTING);
        assert!(parse(&at_limit).is_ok(), "{kind}");
        assert_same_tree(&at_limit);
        assert!(
            matches!(
                parse(&nested(kind, MAX_FTL_NESTING + 1)),
                Err(Refused::TooDeep(_))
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
        assert!(matches!(parse(&source), Err(Refused::TooDeep(_))));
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
    // Interleaved: a placeable (1 level), a call (1), a select whose
    // variant holds a placeable (2), up to exactly the limit.
    let mut mixed = "1".to_owned();
    let mut depth = 1; // the outer `{ … }`
    for step in 0.. {
        let (cost, next) = match step % 3 {
            0 => (1, format!("{{ {mixed} }}")),
            1 => (1, format!("NUMBER({mixed})")),
            _ => (2, format!("{{ $n ->\n *[other] {{ {mixed} }}\n}}")),
        };
        if depth + cost > MAX_FTL_NESTING {
            break;
        }
        depth += cost;
        mixed = next;
    }
    assert!(depth >= MAX_FTL_NESTING - 1);
    sources.push(format!("x = {{ {mixed} }}\n"));
    for source in sources {
        let formatted = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                // The real parser, and bevy_markup's formatter (ADR 0054).
                let (resource, errors) = parse(&source).expect("within the limit");
                assert!(errors.is_empty(), "{errors:?}");
                let locale: unic_langid::LanguageIdentifier = "en".parse().ok()?;
                let mut bundle = crate::ftl::Bundle::new(&locale);
                bundle.add_resource(std::sync::Arc::new(resource));
                let pattern = bundle.message("x")?.value.as_ref()?;
                let mut args = crate::ftl::Args::new();
                args.set("n", 1.0);
                Some(bundle.format(pattern, Some(&args)))
            })
            .unwrap()
            .join()
            .expect("no stack overflow");
        // Within the formatter's depth (the calls' only error: no function
        // `F` or `NUMBER` is registered).
        match formatted {
            Some(Ok(_)) => {}
            Some(Err(crate::ftl::FormatError::Unknown {
                kind: "function", ..
            })) => {}
            other => panic!("{other:?}"),
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    /// Around escapes the trees agree wherever fluent-syntax finishes;
    /// where it panics (U1), bevy_markup's parse finishes with a Junk
    /// entry. Never a refusal: escapes aren't limits.
    #[test]
    fn escapes_parse_as_fluent_syntax_does_or_are_junk(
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
        let ours = parse(&source).map(|(resource, _)| resource);
        prop_assert!(ours.is_ok(), "{:?}", source);
        match real_tree(&source) {
            Some(real) => prop_assert_eq!(ours.unwrap(), real, "{:?}", source),
            None => prop_assert!(
                ours.unwrap().body.iter().any(|e| matches!(e, ast::Entry::Junk { .. })),
                "{:?}", source
            ),
        }
    }

    /// The parser builds fluent-syntax's tree for every resource: the same
    /// messages, terms, junk spans, pattern text and expressions, so error
    /// recovery restarts where fluent-syntax restarts.
    #[test]
    fn the_parser_builds_fluent_syntaxs_tree(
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
        if let (Ok((ours, _)), Some(real)) = (parse(&source), real_tree(&source)) {
            prop_assert_eq!(ours, real, "{:?}", source);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3000))]

    /// Multi-line patterns: lines indented differently (the common indent
    /// is removed), blank and whitespace-only lines, placeables at a line's
    /// start, CRLF, trailing spaces, attributes and the characters that end
    /// a pattern (`.`, `[`, `*`, `}`) — in messages, attributes, terms and
    /// select variants.
    #[test]
    fn multiline_patterns_dedent_as_fluent_syntax_does(
        lines in prop::collection::vec(
            (
                0usize..7,
                prop::sample::select(vec![
                    "a", "b c", "{ $x }", "", "  ", "{ $y } z", "q { $x }",
                    ".attr = v", "[x] no", "*[y] no", "} no", "é ü", "{ $x ->\n   *[o] v\n  }",
                ]),
                prop::sample::select(vec!["\n", "\r\n", " \n", "  \r\n"]),
            ),
            1..8,
        ),
        first in prop::sample::select(vec!["", "head", "{ $h }", "  lead "]),
        shape in 0usize..4,
    ) {
        let mut body = String::from(first);
        for (indent, content, end) in &lines {
            body.push_str(end);
            body.push_str(&" ".repeat(*indent));
            body.push_str(content);
        }
        let source = match shape {
            0 => format!("x = {body}\ny = v\n"),
            1 => format!("x = v\n    .a = {body}\ny = v\n"),
            2 => format!("-t = {body}\nx = {{ -t }}\n"),
            _ => format!("x = {{ $s ->\n   *[o] {body}\n }}\ny = v\n"),
        };
        if let (Ok((ours, _)), Some(real)) = (parse(&source), real_tree(&source)) {
            prop_assert_eq!(ours, real, "{:?}", source);
        }
    }
}

/// Fixed cases of `the_parser_builds_fluent_syntaxs_tree` that its
/// generator reaches only on some seeds (two mutation runs at the same
/// source disagreed): CRLF and a lone CR in a placeable's blank, a line
/// break inside a string literal, and the callee spelling rule
/// (uppercase, digits, `_`, `-`).
#[test]
fn the_parser_builds_fluent_syntaxs_tree_on_fixed_cases() {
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
        assert_same_tree(&source);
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
        assert_same_tree(source);
    }
    // Each call's arguments are one level while open, not after: many
    // calls in a row stay within the nesting limit.
    let source = format!("x = {}\n", "{ F(1) }".repeat(MAX_FTL_NESTING + 8));
    assert_same_tree(&source);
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
        assert!(parse(&accepted).is_ok());
        assert_same_tree(&accepted);
        for n in [MAX_FTL_ARGUMENTS + 1, 20_000] {
            assert_eq!(parse(&call(n)).err(), Some(Refused::TooManyArguments(1)));
        }
    }
    // Nested calls each get their own width budget, as do separate calls.
    let args = "0,".repeat(MAX_FTL_ARGUMENTS - 1) + "0";
    let source = format!("m = {{ FUNC(FUNC({args}), FUNC({args})) }}\n");
    assert!(parse(&source).is_ok());
    assert_same_tree(&source);
    assert!(
        parse(&format!(
            "m = text\nn = {{ -term({}) }}",
            (0..65)
                .map(|i| format!("a{i}: 0"))
                .collect::<Vec<_>>()
                .join(", ")
        ))
        .is_err_and(|e| e == Refused::TooManyArguments(2))
    );
}

/// What a Junk entry's error says: the loader logs it. A call left open at
/// the end of the text misses its `)`; a named argument's value must be a
/// literal, any other position takes an inline expression.
#[test]
fn syntax_errors_name_what_was_expected() {
    let errors = |source: &str| {
        parse(source)
            .unwrap()
            .1
            .iter()
            .map(|error| error.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(errors("a = x\nm = { F("), ["line 2: expected `)`"]);
    assert_eq!(errors("m = { F(a: $x) }"), ["line 1: expected a literal"]);
    assert_eq!(
        errors("m = { ) }"),
        ["line 1: expected an inline expression"]
    );
}

/// A number literal's fraction digits are unbounded (ADR 0054): any
/// length parses as fluent-syntax parses it and formats in every position
/// (selector, term argument, variant key, placeable) — the operands keep
/// what CLDR rules read (`ftl::Number::operands`).
#[test]
fn long_fractions_parse_and_format() {
    let shapes = |n: &str| {
        [
            format!("m = {{ {n} ->\n    [one] a\n   *[other] b\n }}\n"),
            format!("-t = {{ $n ->\n    [one] a\n   *[other] b\n }}\nm = {{ -t(n: {n}) }}\n"),
            format!("m = {{ {n} ->\n    [1] a\n   *[other] b\n }}\n"),
            format!("m = {{ 1 ->\n    [{n}] a\n   *[other] b\n }}\n"),
            format!("m = {{ {n} }}\n"),
        ]
    };
    for digits in [19, 20, 64, 400] {
        let number = format!("1{}.{}", "9".repeat(400), "0".repeat(digits));
        for source in shapes(&number) {
            assert_same_tree(&source);
            let (resource, errors) = parse(&source).expect("within the limits");
            assert!(errors.is_empty(), "{errors:?}");
            let mut bundle = crate::ftl::Bundle::new(&"en".parse().expect("locale"));
            bundle.add_resource(std::sync::Arc::new(resource));
            let pattern = bundle
                .message("m")
                .and_then(|m| m.value.as_ref())
                .expect("m");
            assert!(bundle.format(pattern, None).is_ok(), "{source}");
        }
    }
}

/// Every FTL file in the repository (the examples' locales, the test
/// vectors) parses to fluent-syntax's tree, without syntax errors.
#[test]
fn the_repositorys_resources_parse_as_fluent_syntax_does() {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "ftl") {
                out.push(path);
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    walk(&root.join("examples"), &mut files);
    walk(&root.join("tests"), &mut files);
    assert!(files.len() > 40, "{} files", files.len());
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap();
        let (ours, errors) = parse(&source).expect("within the limits");
        assert!(errors.is_empty(), "{}: {errors:?}", file.display());
        assert_eq!(Some(ours), real_tree(&source), "{}", file.display());
    }
}

/// Parse time against fluent-syntax on the repository's FTL, concatenated
/// 20 times: `cargo test --release --lib ftl::parser::tests::speed --
/// --ignored --nocapture`.
#[test]
#[ignore = "a measurement: run in release"]
fn speed_against_fluent_syntax() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut source = String::new();
    let mut stack = vec![root.join("examples"), root.join("tests")];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "ftl") {
                source.push_str(&std::fs::read_to_string(&path).unwrap());
                source.push('\n');
            }
        }
    }
    let source = source.repeat(20);
    let best = |f: &dyn Fn() -> usize| {
        (0..7)
            .map(|_| {
                let started = std::time::Instant::now();
                assert!(f() > 0);
                started.elapsed()
            })
            .min()
            .unwrap()
    };
    let ours = best(&|| parse(&source).unwrap().0.body.len());
    let theirs = best(&|| {
        let resource = match fluent_syntax::parser::parse_runtime(source.clone()) {
            Ok(resource) => resource,
            Err((resource, _)) => resource,
        };
        resource.body.len()
    });
    let borrowed = best(&|| {
        let resource = match fluent_syntax::parser::parse_runtime(source.as_str()) {
            Ok(resource) => resource,
            Err((resource, _)) => resource,
        };
        resource.body.len()
    });
    eprintln!(
        "SPEED {} KB: ours {ours:?}, fluent-syntax owned (String, as step 1 used it) {theirs:?}, borrowed (&str, as fluent-bundle uses it) {borrowed:?}",
        source.len() / 1024
    );
}
