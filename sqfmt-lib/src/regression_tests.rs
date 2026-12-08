use super::*;
use sqparse::ast::{Expression, StatementType};

fn types(source: &str) -> Vec<TokenType<'_>> {
    sqparse::tokenize(
        source.strip_prefix('\u{feff}').unwrap_or(source),
        sqparse::Flavor::SquirrelRespawn,
    )
    .unwrap()
    .into_iter()
    .map(|item| item.token.ty)
    .filter(|ty| !matches!(ty, TokenType::Empty))
    .collect()
}

fn stable(source: &str, format: Format) -> String {
    let output = format_source(source, format.clone()).unwrap();
    let tokens = sqparse::tokenize(
        output.strip_prefix('\u{feff}').unwrap_or(&output),
        sqparse::Flavor::SquirrelRespawn,
    )
    .unwrap();
    sqparse::parse(&tokens, sqparse::Flavor::SquirrelRespawn).unwrap();
    assert_eq!(
        format_source(&output, format).unwrap(),
        output,
        "input: {source}"
    );
    output
}

#[test]
fn disabled_regions_keep_closing_markers_and_following_code() {
    for input in [
        "// fmt: off\nlocal a = [\n// fmt: on\n]\nbar()\n",
        "// fmt: off\nfoo(\n1\n// fmt: on\n,\n)\nbar()\n",
        "// fmt: off\nfoo()\n// fmt: on\n;\nbar()\n",
        "// fmt: on\n// fmt: off\nfoo(  1 );\n// fmt: off\nbar();\n// fmt: on\nbaz()\n",
    ] {
        let output = stable(input, Format::default());
        assert!(output.contains("bar()"));
        assert_eq!(
            output
                .lines()
                .filter(|line| line.trim() == "// fmt: on")
                .count(),
            input
                .lines()
                .filter(|line| line.trim() == "// fmt: on")
                .count()
        );
    }
}

#[test]
fn changed_directive_sequences_fail_without_replacing_any_text() {
    // Wrapping an ordinary comment must not accidentally introduce a real directive.
    let error = format_source(
        "// fmt: off extra words\nfoo()\n",
        Format {
            column_limit: 11,
            ..Format::default()
        },
    )
    .unwrap_err();
    assert!(error.contains("could not find"));
    let source = "// fmt: off\nfoo()\n// fmt: on\nbar()\n";
    let tokens = sqparse::tokenize(source, sqparse::Flavor::SquirrelRespawn).unwrap();
    let original = format_disabled_regions(source, &tokens);
    for changed in [
        "// fmt: off\nfoo()\nbar()\n",
        "// fmt: on\n// fmt: off\nfoo()\n// fmt: on\nbar()\n",
    ] {
        let mut formatted = changed.to_string();
        assert!(restore_disabled_regions(&mut formatted, source, &original).is_err());
        assert_eq!(formatted, changed);
    }
}

#[test]
fn directive_comments_do_not_wrap_at_tiny_column_limits() {
    let input = "// fmt: off\nfoo(  1 );\n// fmt: on\nbar()\n";
    let output = stable(
        input,
        Format {
            column_limit: 5,
            ..Format::default()
        },
    );
    assert!(output.contains("// fmt: off\nfoo(  1 );\n// fmt: on\n"));
    let unmatched = "// fmt: off\nfoo(  1 );";
    assert_eq!(stable(unmatched, Format::default()), unmatched);
}

#[test]
fn empty_bodies_remain_empty_and_do_while_reparses() {
    for input in [
        "while(x);\nfoo()\n",
        "if(x);\nfoo()\n",
        "for(;;);\nfoo()\n",
        "foreach(x in xs);\nfoo()\n",
        "do;while(x)\nfoo()\n",
        "function f();\nfoo()\n",
        "if(x);else;\nfoo()\n",
    ] {
        let output = stable(input, Format::default());
        if input.starts_with("function") {
            assert!(output.contains("{\n}"), "{output}");
        } else {
            assert!(
                output.contains("\t;\n") && !output.contains('{'),
                "{output}"
            );
        }
        let tokens = sqparse::tokenize(&output, sqparse::Flavor::SquirrelRespawn).unwrap();
        assert_eq!(
            sqparse::parse(&tokens, sqparse::Flavor::SquirrelRespawn)
                .unwrap()
                .statements
                .len(),
            2
        );
    }
}

#[test]
fn required_statement_separators_survive() {
    for input in [
        "foo();(bar)()\n",
        "foo();;(bar)()\n",
        "foo();[bar].len()\n",
        "foo();-x\n",
        "foo();<1,2,3>\n",
        "function f(){foo();(bar)()}\n",
    ] {
        let output = stable(input, Format::default());
        assert_eq!(types(input), types(&output));
    }
    assert_eq!(
        format_source_default("foo();\nbar();\n").unwrap(),
        "foo()\nbar()\n"
    );
}

#[test]
fn unary_operator_tokens_never_merge_or_reorder() {
    for input in [
        "local a = - -x\n",
        "local a = - --x\n",
        "local a = -- -x\n",
        "local a = ++ ++x\n",
        "local a = - - --x\n",
    ] {
        let output = stable(input, Format::default());
        assert_eq!(types(input), types(&output));
    }
}

#[test]
fn optional_array_commas_cannot_change_element_count() {
    for second in ["-2", "(b)", "[b]", "<1,2,3>"] {
        let input = format!("local a = [\n// first\na,\n{second}\n]\n");
        let output = stable(
            &input,
            Format {
                array_multiline_commas: false,
                ..Format::default()
            },
        );
        let tokens = sqparse::tokenize(&output, sqparse::Flavor::SquirrelRespawn).unwrap();
        let ast = sqparse::parse(&tokens, sqparse::Flavor::SquirrelRespawn).unwrap();
        let StatementType::VarDefinition(definition) = &ast.statements[0].ty else {
            panic!("expected variable")
        };
        let Expression::Array(array) = &*definition
            .definitions
            .last_item
            .initializer
            .as_ref()
            .unwrap()
            .value
        else {
            panic!("expected array")
        };
        assert_eq!(array.values.len(), 2);
    }
}

#[test]
fn last_argument_comma_comments_and_directives_survive_both_layouts() {
    for columns in [12, 160] {
        for input in [
            "foo(1, // KEEP\n)\n",
            "foo(1 /* KEEP */, )\n",
            "foo(1\n/* KEEP */ ,)\n",
            "foo(\n1\n#if SERVER\n,\n#endif\n)\n",
        ] {
            let output = stable(
                input,
                Format {
                    column_limit: columns,
                    ..Format::default()
                },
            );
            if input.contains("KEEP") {
                assert!(output.contains("KEEP"));
            }
            if input.contains("#if") {
                assert!(output.lines().any(|line| line.trim() == "#if SERVER"));
                assert!(output.lines().any(|line| line.trim() == "#endif"));
            }
        }
    }
}

#[test]
fn numeric_member_receivers_keep_the_dot_separate() {
    for number in ["1", "1.0", "0x12", "012", "0.000001"] {
        let input = format!("local x = {number} .tostring()\n");
        let output = stable(&input, Format::default());
        assert_eq!(types(&input), types(&output));
    }
}

#[test]
fn comment_only_empty_containers_are_stable_and_standalone() {
    for input in [
        "local x = [\n// KEEP\n]\n",
        "enum E {\n// KEEP\n}\n",
        "class C {\n// KEEP\n}\n",
        "struct S {\n// KEEP\n}\n",
    ] {
        let output = stable(input, Format::default());
        assert!(output.lines().any(|line| line.trim() == "// KEEP"));
    }
}

#[test]
fn indentation_is_bounded_and_styles_are_exact() {
    for style in ["tabs", "spaces", "spaceship", ""] {
        assert!(Format::default().set_indent(style, 4).is_err());
        let config: config::FileConfig =
            toml::from_str(&format!("indent_style = {style:?}\n")).unwrap();
        assert!(config.apply(Format::default()).is_err());
    }
    for width in [0, 17, usize::MAX] {
        for style in ["space", "tab"] {
            assert!(Format::default().set_indent(style, width).is_err());
        }
    }
    for width in [0, 17, i64::MAX] {
        let config: config::FileConfig =
            toml::from_str(&format!("indent_width = {width}\n")).unwrap();
        assert!(config.apply(Format::default()).is_err());
    }
    for width in [1, 16] {
        assert!(Format::default().set_indent("space", width).is_ok());
    }
}

#[test]
fn nonfinite_literals_fail_instead_of_becoming_identifiers() {
    for input in ["local x = 1.0e999\n", "local x = -1.0e999\n"] {
        assert!(
            format_source_default(input)
                .unwrap_err()
                .contains("non-finite float")
        );
    }
}

#[test]
fn bom_and_dominant_line_endings_are_preserved_without_changing_strings() {
    let input = "\u{feff}function f(){\r\nlocal x=1\r\n}\r\n";
    let output = stable(input, Format::default());
    assert_eq!(
        output,
        "\u{feff}function f()\r\n{\r\n\tlocal x = 1\r\n}\r\n"
    );
    let input = "local text = @\"first\nsecond\"\r\nfoo()\r\nbar()\r\n";
    let output = stable(input, Format::default());
    assert_eq!(types(input), types(&output));
    assert!(output.ends_with("bar()\r\n"));
    assert!(!output.contains("\r\r\n"));
    let input = "// fmt: off\r\nfoo(  1 );\r\n// fmt: on\r\nbar()\r\n";
    let output = stable(input, Format::default());
    assert!(output.contains("foo(  1 );\r\n"));
}

#[test]
fn empty_semicolon_bodies_are_preserved() {
    // https://github.com/Bobbyperson/sqformat/issues/39
    let issue = "if ( 1 && 2 )\n\t;\nelse\n\tAssert( false )\nif ( 1 == 2 )\n\tAssert( false )\nelse\n\t;\nif ( 1 != 2 )\n\t;\nelse\n\tAssert( false )\nif ( 1 >= 2 )\n\tAssert( false )\nelse\n\t;\n";
    for input in [
        issue,
        "if ( x )\n\t;\nfoo()\n",
        "if ( x )\n\t;\nelse if ( y )\n\t;\nelse\n\t;\nfoo()\n",
        "if ( x )\n\twhile ( y )\n\t\t;\nfoo()\n",
        "while ( x )\n\t;\nfoo()\n",
        "for ( ; ; )\n\t;\nfoo()\n",
        "foreach ( x in y )\n\t;\nfoo()\n",
        "do\n\t;\nwhile ( x )\nfoo()\n",
        "if ( x )\n\t; // nothing\nfoo()\n",
        "void function F()\n{\n\tif ( x )\n\t\t;\n\telse\n\t\tfoo()\n}\n",
    ] {
        assert_eq!(stable(input, Format::default()), input);
    }
    // Inline input is normalized onto its own line.
    assert_eq!(
        stable("if(x);else foo()\nwhile(x);\n", Format::default()),
        "if ( x )\n\t;\nelse\n\tfoo()\nwhile ( x )\n\t;\n"
    );
    // A preprocessor branch around the `;` stays around it.
    let guarded = "if ( x )\n\t#if SERVER\n\t\t;\n#endif\nfoo()\n";
    assert_eq!(stable(guarded, Format::default()), guarded);
    // Without a statement-level `;`, the empty body becomes a block and no `;` is doubled.
    for input in [
        "class C { function F() while(x); [key] = 1 }\n",
        "try {} catch(e) while(x);\n(foo)()\n",
        "if(x);\n(foo)()\n",
        "while(x);\n[1].len()\n",
    ] {
        let output = stable(input, Format::default());
        assert!(!output.contains(";;"), "{input:?} -> {output:?}");
    }
    // Many separated statements still format, and the output is accepted again.
    let many = "if ( a ) f();\n".repeat(1100);
    let output = stable(&many, Format::default());
    assert_eq!(output, "if ( a )\n\tf()\n".repeat(1100));
    // An existing empty block is left as a block.
    let block = "if ( x )\n{\n}\nelse\n\tfoo()\n";
    assert_eq!(stable(block, Format::default()), block);
}
