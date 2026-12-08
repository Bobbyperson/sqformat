use crate::config::Format;

/// Helper to format source code with a given format configuration.
pub fn format_with(source: &str, format: Format) -> String {
    crate::format_source(source, format).unwrap()
}

/// Helper to format source code with default 4-space indent and 80-column limit.
pub fn format_test(source: &str) -> String {
    format_with(
        source,
        Format {
            column_limit: 80,
            indent: "    ".to_string(),
            indent_columns: 4,
            ..Format::default()
        },
    )
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use indoc::indoc;

    #[test]
    fn format_empty_function() {
        let input = "void function Foo() {}";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Foo()
                {
                }
            "}
        );
    }

    #[test]
    fn format_function_with_body() {
        let input = "void function Foo() { print(\"hello\") }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {r#"
                void function Foo()
                {
                    print( "hello" )
                }
            "#}
        );
    }

    #[test]
    fn format_if_else() {
        let input = "void function Test() { if (x) { a() } else { b() } }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Test()
                {
                    if ( x )
                    {
                        a()
                    }
                    else
                    {
                        b()
                    }
                }
            "}
        );
    }

    #[test]
    fn format_else_if() {
        let input = "void function Test() { if (x) { a() } else if (y) { b() } else { c() } }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Test()
                {
                    if ( x )
                    {
                        a()
                    }
                    else if ( y )
                    {
                        b()
                    }
                    else
                    {
                        c()
                    }
                }
            "}
        );
    }

    #[test]
    fn format_variable_definition() {
        let input = "void function Test() { int x = 1 + 2 }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Test()
                {
                    int x = 1 + 2
                }
            "}
        );
    }

    #[test]
    fn format_for_loop() {
        let input = "void function Test() { for (int i = 0; i < 10; i++) print(i) }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Test()
                {
                    for ( int i = 0; i < 10; i++ )
                        print( i )
                }
            "}
        );
    }

    #[test]
    fn format_array_expression() {
        let input = "void function Test() { local arr = [1, 2, 3] }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Test()
                {
                    local arr = [ 1, 2, 3 ]
                }
            "}
        );
    }

    #[test]
    fn format_return_statement() {
        let input = "int function Add(int a, int b) { return a + b }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                int function Add( int a, int b )
                {
                    return a + b
                }
            "}
        );
    }

    #[test]
    fn format_enum() {
        let input = "enum Dir { NORTH = 0, SOUTH = 1 }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                enum Dir
                {
                    NORTH = 0,
                    SOUTH = 1
                }
            "}
        );
    }

    #[test]
    fn format_global_enum() {
        let input = "global enum Dir { NORTH = 0, SOUTH = 1 }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                global enum Dir
                {
                    NORTH = 0,
                    SOUTH = 1
                }
            "}
        );
    }

    #[test]
    fn format_struct() {
        let input = "struct Foo { int x, int y }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                struct Foo
                {
                    int x
                    int y
                }
            "}
        );
    }

    #[test]
    fn format_global_struct() {
        let input = "global struct Foo { int x, int y }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                global struct Foo
                {
                    int x
                    int y
                }
            "}
        );
    }

    #[test]
    fn format_inline_struct_var() {
        let input = "struct { int x, int y } file";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                struct
                {
                    int x
                    int y
                } file
            "}
        );
    }

    #[test]
    fn format_switch() {
        let input = indoc! {"
            void function Test() {
            switch (x) {
            case 0:
            print(\"a\")
            break
            case 1:
            print(\"b\")
            break
            }
            }"};
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {r#"
                void function Test()
                {
                    switch ( x )
                    {
                        case 0:
                            print( "a" )
                            break

                        case 1:
                            print( "b" )
                            break
                    }
                }
            "#}
        );
    }

    #[test]
    fn format_switch_comment_only_case() {
        // Comments in a case body with no statements should be indented at body level,
        // not at the case keyword level.
        let input = indoc! {"
            void function Test() {
            switch (x) {
            case 0:
            // comment
            case 1:
            break
            }
            }"};
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Test()
                {
                    switch ( x )
                    {
                        case 0:
                            // comment

                        case 1:
                            break
                    }
                }
            "}
        );
    }

    #[test]
    fn format_switch_fallthrough_cases() {
        // Consecutive cases with empty bodies (fallthrough) should not be separated
        // by blank lines. Cases with bodies should still have blank lines between them.
        let input = indoc! {r#"
            void function Test() {
            switch (x) {
            case "a":
            case "b":
            case "c":
            print("abc")
            break
            case "d":
            print("d")
            break
            default:
            break
            }
            }"#};
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {r#"
                void function Test()
                {
                    switch ( x )
                    {
                        case "a":
                        case "b":
                        case "c":
                            print( "abc" )
                            break

                        case "d":
                            print( "d" )
                            break

                        default:
                            break
                    }
                }
            "#}
        );
    }

    #[test]
    fn format_try_catch() {
        let input = "void function Test() { try { Danger() } catch (ex) { print(ex) } }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Test()
                {
                    try
                    {
                        Danger()
                    }
                    catch ( ex )
                    {
                        print( ex )
                    }
                }
            "}
        );
    }

    #[test]
    fn format_global_function_declaration() {
        let input = "global function MyFunc";
        let output = format_test(input);
        assert_eq!(output, "global function MyFunc\n");
    }

    #[test]
    fn format_thread_statements() {
        let input = "void function Test() { thread DoThing() }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Test()
                {
                    thread DoThing()
                }
            "}
        );
    }

    #[test]
    fn format_ternary() {
        let input = "void function Test() { local x = a ? b : c }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Test()
                {
                    local x = a ? b : c
                }
            "}
        );
    }

    #[test]
    fn format_nested_calls() {
        let input = "void function Test() { Foo(Bar(Baz())) }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Test()
                {
                    Foo( Bar( Baz() ) )
                }
            "}
        );
    }

    #[test]
    fn format_while_loop() {
        let input = "void function Test() { while (alive) { DoThing() } }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Test()
                {
                    while ( alive )
                    {
                        DoThing()
                    }
                }
            "}
        );
    }

    #[test]
    fn format_do_while() {
        let input = "void function Test() { do { DoThing() } while (alive) }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Test()
                {
                    do
                    {
                        DoThing()
                    }
                    while ( alive )
                }
            "}
        );
    }

    #[test]
    fn format_foreach() {
        let input = "void function Test() { foreach (val in arr) print(val) }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Test()
                {
                    foreach ( val in arr )
                        print( val )
                }
            "}
        );
    }

    #[test]
    fn format_class() {
        let input = "class Foo { x = 1 y = 2 }";
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                class Foo
                {
                    x = 1
                    y = 2
                }
            "}
        );
    }

    #[test]
    fn format_const() {
        let input = "const int MAX = 100";
        let output = format_test(input);
        assert_eq!(output, "const int MAX = 100\n");
    }

    #[test]
    fn format_source_normalizes_and_attaches_comments() {
        let output = crate::format_source(
            indoc! {"
                void function Example() {
                // This comment needs wrapping into readable lines
                /* first */
                x=/* second */ y // trailing comment must not wrap
                }"},
            Format {
                column_limit: 40,
                indent: "    ".to_string(),
                indent_columns: 4,
                ..Format::default()
            },
        )
        .unwrap();

        assert_eq!(
            output,
            indoc! {"
                void function Example()
                {
                    // This comment needs wrapping
                    // into readable lines
                    /* first */
                    x = /* second */ y // trailing comment must not wrap
                }
            "}
        );
    }

    #[test]
    fn format_source_default_preserves_block_and_doc_comments_idempotently() {
        let input = indoc! {"
            /**
             * Documents Example.
             */
            void function Example() {
            /* block comment */
            DoThing()
            }"};
        let output = crate::format_source_default(input).unwrap();

        assert_eq!(
            output,
            concat!(
                "/**\n",
                " * Documents Example.\n",
                "*/\n",
                "void function Example()\n",
                "{\n",
                "\t/* block comment */\n",
                "\tDoThing()\n",
                "}\n",
            )
        );
        assert_eq!(crate::format_source_default(&output).unwrap(), output);
    }

    #[test]
    fn format_source_default_normalizes_literals_and_preserves_operator_spelling() {
        let output = crate::format_source_default(indoc! {r#"
            void function Example() {
            local hex=0x7B
            local octal=0173
            local scientific=1.2345678e11
            local character='A'
            local literal="plain"
            local verbatim=@"verbatim"
            local asset=$"asset"
            local comparison=a<=>b
            }"#})
        .unwrap();

        assert_eq!(
            output,
            concat!(
                "void function Example()\n",
                "{\n",
                "\tlocal hex = 0x7b\n",
                "\tlocal octal = 0173\n",
                "\tlocal scientific = 1.2345678e11\n",
                "\tlocal character = 'A'\n",
                "\tlocal literal = \"plain\"\n",
                "\tlocal verbatim = @\"verbatim\"\n",
                "\tlocal asset = $\"asset\"\n",
                "\tlocal comparison = a <=> b\n",
                "}\n",
            )
        );
    }

    #[test]
    fn format_nested_generic_space_before_close() {
        assert_eq!(
            format_test("table< var, table<var, var> > x"),
            "table<var, table<var, var> > x\n"
        );
    }

    #[test]
    fn format_vector_always_has_spaces() {
        assert_eq!(
            format_test("local x = <1, 2, 3>"),
            "local x = < 1, 2, 3 >\n"
        );
        assert_eq!(
            format_test("local x = <-1, -2, -3>"),
            "local x = < -1, -2, -3 >\n"
        );
    }

    #[test]
    fn format_vector_trailing_comment_stays_single_line() {
        assert_eq!(
            format_test("local x = <\n    1,\n    2,\n    3\n> // trailing comment"),
            "local x = < 1, 2, 3 > // trailing comment\n"
        );
    }

    #[test]
    fn format_binary_assignment_wraps_after_operator() {
        // When a binary assignment is too long, it should break after the `=`
        let output = format_with(
            "void function T() { fp.thirdPersonAnim = EVAC_EMBARK_ANIMS_3P[slot] }",
            Format {
                column_limit: 50,
                indent: "    ".to_string(),
                indent_columns: 4,
                ..Format::default()
            },
        );
        assert_eq!(
            output,
            indoc! {"
                void function T()
                {
                    fp.thirdPersonAnim =
                        EVAC_EMBARK_ANIMS_3P[ slot ]
                }
            "}
        );
    }

    // Regression tests for array formatting idempotency bugs

    #[test]
    fn array_commented_out_element_idempotent() {
        // Bug 1: commented-out array element pulled rest of array onto comment line
        let input = indoc! {r#"
            struct {
                array<string> names = [
                    // "Arc Pylon",
                    "Arc Ball"
                ]
            } file"#};
        let output = format_test(input);
        let output2 = format_test(&output);
        assert_eq!(output, output2, "not idempotent");
        assert_eq!(
            output,
            indoc! {r#"
                struct
                {
                    array<string> names = [
                        // "Arc Pylon",
                        "Arc Ball"
                    ]
                } file
            "#}
        );
    }

    #[test]
    fn array_trailing_comment_on_last_element_idempotent() {
        // Bug 2: last array element with trailing comment gets broken on 2nd pass
        let input = indoc! {"
            struct {
                float[2][3] offsets = [
                    [0.2, 0.0],
                    [0.2, 2.0], // right
                    [0.2, -2.0], // left
                ]
            } file"};
        let output = format_test(input);
        let output2 = format_test(&output);
        assert_eq!(output, output2, "not idempotent");
        assert_eq!(
            output,
            indoc! {"
                struct
                {
                    float[ 2 ][ 3 ] offsets = [
                        [ 0.2, 0.0 ],
                        [ 0.2, 2.0 ], // right
                        [ 0.2, -2.0 ] // left
                    ]
                } file
            "}
        );
    }

    #[test]
    fn array_leading_comments_idempotent() {
        // Bug 3: multi-line array with leading comments gets collapsed then re-expanded
        let input = indoc! {r#"
            const array<string> EVENTS =
            [
                // these are disabled
                // needs to re-enable them
                "DoomTitan",
                "DoomAutoTitan"
            ]"#};
        let output = format_test(input);
        let output2 = format_test(&output);
        assert_eq!(output, output2, "not idempotent");
        assert_eq!(
            output,
            indoc! {r#"
                const array<string> EVENTS = [
                    // these are disabled
                    // needs to re-enable them
                    "DoomTitan",
                    "DoomAutoTitan"
                ]
            "#}
        );
    }

    #[test]
    fn array_last_element_no_comma_trailing_comment_idempotent() {
        // Bug 4: last element without trailing comma loses its trailing comment stability
        let input = indoc! {r#"
            const array< array< string > > ANIMS = [
                [ "a", "b", "c" ], // first
                [ "d", "e", "f" ], // second
                [ "g", "h", "i" ] // third
            ]"#};
        let output = format_test(input);
        let output2 = format_test(&output);
        assert_eq!(output, output2, "not idempotent");
        assert_eq!(
            output,
            indoc! {r#"
                const array<array<string> > ANIMS = [
                    [ "a", "b", "c" ], // first
                    [ "d", "e", "f" ], // second
                    [ "g", "h", "i" ] // third
                ]
            "#}
        );
    }

    #[test]
    fn binary_assignment_trailing_comment_stays_single_line() {
        // Trailing comments on RHS should not force multi-line split
        // Pattern A: LHS = RHS // comment
        assert_eq!(
            format_test("highlight.paramVecs[ 0 ] = colour // <0.8,0.4,0.2>\n"),
            "highlight.paramVecs[ 0 ] = colour // <0.8,0.4,0.2>\n"
        );

        // Pattern B: LHS = literal_RHS // comment
        assert_eq!(
            format_test(
                "serverdetails.showchatprefix = true // GetConVarBool(\"discordlogshowteamchatprefix\")\n"
            ),
            "serverdetails.showchatprefix = true // GetConVarBool(\"discordlogshowteamchatprefix\")\n"
        );

        // Pattern C: table slot <- property_access // comment
        assert_eq!(
            format_test(indoc! {r#"
                void function F() {
                params[ "type" ] <- message.typeofmsg // yr
                }"#}),
            indoc! {r#"
                void function F()
                {
                    params[ "type" ] <- message.typeofmsg // yr
                }
            "#}
        );
    }

    #[test]
    fn binary_assignment_trailing_comment_idempotent() {
        let input = "highlight.paramVecs[ 0 ] = colour // <0.8,0.4,0.2>\n";
        let output = format_test(input);
        let output2 = format_test(&output);
        assert_eq!(output, output2, "not idempotent");
    }

    #[test]
    fn format_preprocessor_if_blocks() {
        // #if / #else / #endif indent the enclosed code one extra level
        let input = indoc! {"
            void function Foo() {
            #if DEV
            DoDevThing()
            #else
            DoProdThing()
            #endif
            }"};
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Foo()
                {
                    #if DEV
                        DoDevThing()
                    #else
                        DoProdThing()
                    #endif
                }
            "}
        );
    }

    #[test]
    fn format_preprocessor_endif_with_following_statement() {
        // #endif followed by more statements inside a block was over-indented
        let input = indoc! {"
            void function Foo() {
            #if DEV
            DoDevThing()
            #endif
            DoProdThing()
            }"};
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Foo()
                {
                    #if DEV
                        DoDevThing()
                    #endif
                    DoProdThing()
                }
            "}
        );
    }

    #[test]
    fn format_preprocessor_define() {
        // #define is a non-block directive and does not change indent depth
        let input = indoc! {"
            void function Foo() {
            #define MAX_PLAYERS 12
            doThing()
            }"};
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Foo()
                {
                    #define MAX_PLAYERS 12
                    doThing()
                }
            "}
        );
    }

    #[test]
    fn format_block_with_only_comment() {
        // A block containing only a comment should have the comment indented
        let input = indoc! {"
            void function Foo() {
            // comment
            }"};
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Foo()
                {
                    // comment
                }
            "}
        );
    }

    #[test]
    fn format_nested_block_with_only_comment() {
        // Comments in nested blocks should indent to the correct depth
        let input = indoc! {"
            void function Foo() {
            if (x) {
            // comment
            }
            }"};
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Foo()
                {
                    if ( x )
                    {
                        // comment
                    }
                }
            "}
        );
    }

    #[test]
    fn format_block_with_only_comment_idempotent() {
        let input = indoc! {"
            void function Foo()
            {
                // comment
            }
        "};
        let output = format_test(input);
        assert_eq!(output, input);
    }

    #[test]
    fn format_lambda_capture_spaces() {
        let input = "void function Test() { OnThreadEnd( function() : (guy) { Foo() } ) }";
        assert_eq!(
            format_test(input),
            indoc! {"
                void function Test()
                {
                    OnThreadEnd(
                        function() : ( guy )
                        {
                            Foo()
                        }
                    )
                }
            "}
        );
    }

    #[test]
    fn format_lambda_capture_multiple() {
        let input = "void function Test() { OnThreadEnd( function() : (a, b, c) { Foo() } ) }";
        assert_eq!(
            format_test(input),
            indoc! {"
                void function Test()
                {
                    OnThreadEnd(
                        function() : ( a, b, c )
                        {
                            Foo()
                        }
                    )
                }
            "}
        );
    }

    #[test]
    fn format_lambda_empty_capture() {
        // Empty capture list should not have spaces: function() : ()
        let input = "void function Test() { OnThreadEnd( function() : () { Foo() } ) }";
        assert_eq!(
            format_test(input),
            indoc! {"
                void function Test()
                {
                    OnThreadEnd(
                        function() : ()
                        {
                            Foo()
                        }
                    )
                }
            "}
        );
    }

    #[test]
    fn format_nested_if_compact_input() {
        let input = indoc! {"
            void function example(entity player) {
            if (IsValid(player)) {
            if (IsAlive(player)) {
            if (player.isMechanical()) {
            player.SetMaxHealth(100)
            }
            }
            }
            }"};
        assert_eq!(
            format_test(input),
            indoc! {"
                void function example( entity player )
                {
                    if ( IsValid( player ) )
                    {
                        if ( IsAlive( player ) )
                        {
                            if ( player.isMechanical() )
                            {
                                player.SetMaxHealth( 100 )
                            }
                        }
                    }
                }
            "}
        );
    }

    #[test]
    fn format_nested_if_spaced_input() {
        let input = indoc! {"
            void function example(entity player) {
                if (IsValid(player)) {
                    if (IsAlive(player)) {
                        if (player.isMechanical()) {
                            player.SetMaxHealth(100)
                        }
                    }
                }
            }"};
        assert_eq!(
            format_test(input),
            indoc! {"
                void function example( entity player )
                {
                    if ( IsValid( player ) )
                    {
                        if ( IsAlive( player ) )
                        {
                            if ( player.isMechanical() )
                            {
                                player.SetMaxHealth( 100 )
                            }
                        }
                    }
                }
            "}
        );
    }

    #[test]
    fn blank_lines_between_assignments_preserved() {
        // Blank lines between assignment expressions should be preserved.
        let input = indoc! {"
            void function Init()
            {
                file.unlocks = {}
                file.entitlementUnlocks = {}

                file.allItems = []
                file.itemRefToGuid = {}

                file.itemData = {}
            }
        "};
        let output = format_test(input);
        assert_eq!(output, input);
        // Also idempotent
        assert_eq!(format_test(&output), output);
    }

    #[test]
    fn blank_lines_between_newslot_assignments_preserved() {
        // Same fix applies to <- (newslot) assignments
        let input = indoc! {"
            void function Init()
            {
                a <- 1

                b <- 2
            }
        "};
        let output = format_test(input);
        assert_eq!(output, input);
    }

    #[test]
    fn format_function_as_call_argument() {
        // When `void` and `function` are on separate lines in the source, the parser
        // splits them into two call arguments. The formatter should rejoin them.
        let input = indoc! {"
            Foo(Bar(), void
                function(entity player) {
                    DoThing(player)
                })"};
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                Foo(
                    Bar(),
                    void function( entity player )
                    {
                        DoThing( player )
                    }
                )
            "}
        );
    }

    #[test]
    fn format_property_access_with_trailing_comment() {
        // A trailing comment on the property should not force it onto a new line.
        let input = indoc! {"
            void function Foo() {
                x = eDamageSourceId
                    .funnyboomer // damage source id
            }"};
        let output = format_test(input);
        assert_eq!(
            output,
            indoc! {"
                void function Foo()
                {
                    x = eDamageSourceId.funnyboomer // damage source id
                }
            "}
        );
    }

    #[test]
    fn expression_delimiter_comments_are_preserved_idempotently() {
        let cases = [
            ("foo( // keep\nbar)\n", "foo( // keep\n    bar\n)\n"),
            ("foo. // keep\nbar\n", "foo\n    . // keep\n    bar\n"),
            (
                "foo({\n// keep\n})\n",
                "foo(\n    {\n        // keep\n    }\n)\n",
            ),
        ];

        for (input, expected) in cases {
            let output = format_test(input);
            assert_eq!(output, expected);
            assert_eq!(format_test(&output), output, "not idempotent: {input}");
        }
    }

    #[test]
    fn binary_rhs_trailing_permission_does_not_leak_into_nested_call() {
        let input = "a + foo(b // comment\n, c)\n";
        let output = format_test(input);

        assert_eq!(
            output,
            "a +\n    foo(\n        b // comment\n        ,\n        c\n    )\n"
        );
        assert_eq!(format_test(&output), output);
    }

    #[test]
    fn multiline_string_literals_preserve_contents() {
        let input = concat!(
            "local verbatim = @\"first  \n",
            "\tsecond\n",
            "\"\n",
            "local escaped = \"first\\\n",
            "second\"\n",
        );
        let output = format_test(input);

        assert_eq!(output, input);
        assert_eq!(format_test(&output), output);
    }

    #[test]
    fn format_table_expression_single_line_with_commas() {
        // slots with commas stay single-line and keep commas
        assert_eq!(
            format_test("void function F() { local x = { a = 1, b = 2 } }"),
            indoc! {"
                void function F()
                {
                    local x = { a = 1, b = 2 }
                }
            "}
        );
    }

    #[test]
    fn format_table_expression_single_line_inserts_commas() {
        // slots without commas collapsed to single-line get commas inserted
        assert_eq!(
            format_test("void function F() { local x = { a = 1 b = 2 c = 3 } }"),
            indoc! {"
                void function F()
                {
                    local x = { a = 1, b = 2, c = 3 }
                }
            "}
        );
    }

    #[test]
    fn format_table_expression_multiline_inserts_commas() {
        // slots without commas that don't fit on one line get commas inserted
        assert_eq!(
            format_with(
                indoc! {"
                    void function F() { local x = { none = 0
                    happy = 1
                    sad = 2
                    angry = 3
                    think1 = 4
                    think2 = 5
                    question = 6 } }"},
                Format {
                    column_limit: 40,
                    indent: "    ".to_string(),
                    indent_columns: 4,
                    ..Format::default()
                }
            ),
            indoc! {"
                void function F()
                {
                    local x = {
                        none = 0,
                        happy = 1,
                        sad = 2,
                        angry = 3,
                        think1 = 4,
                        think2 = 5,
                        question = 6
                    }
                }
            "}
        );
    }

    #[test]
    fn format_if_without_braces() {
        let input = indoc! {"
            void function example(entity player) {
                if (IsValid(player))
                    player.SetMaxHealth(100)
            }"};
        assert_eq!(
            format_test(input),
            indoc! {"
                void function example( entity player )
                {
                    if ( IsValid( player ) )
                        player.SetMaxHealth( 100 )
                }
            "}
        );
    }

    #[test]
    fn format_disabled_region_is_preserved() {
        let input = indoc! {"
            void function Example() {
            // fmt: off
              if(unformatted){DoThing(  1,2 );}

                    KeepThisIndent()
            // fmt: on
            if(formatted){DoThing(1,2)}
            }"};
        let expected = concat!(
            "void function Example()\n",
            "{\n",
            "    // fmt: off\n",
            "  if(unformatted){DoThing(  1,2 );}\n",
            "\n",
            "        KeepThisIndent()\n",
            "    // fmt: on\n",
            "    if ( formatted )\n",
            "    {\n",
            "        DoThing( 1, 2 )\n",
            "    }\n",
            "}\n",
        );
        let output = format_test(input);
        assert_eq!(output, expected);
        assert_eq!(format_test(&output), output);
    }

    #[test]
    fn unmatched_fmt_off_disables_to_end_of_file() {
        let input = indoc! {"
            void function Example() {
            // fmt: off
              DoThing(  1,2 );
            }"};
        assert_eq!(
            format_test(input),
            concat!(
                "void function Example()\n",
                "{\n",
                "    // fmt: off\n",
                "  DoThing(  1,2 );\n",
                "}", // The unmatched region preserves the original missing final newline.
            )
        );
    }

    #[test]
    fn fmt_markers_inside_block_comments_are_ignored() {
        let input = indoc! {"
            /*
            // fmt: off
            */
            void function Example(){DoThing(1)}
        "};
        assert_eq!(
            format_test(input),
            concat!(
                "/*\n",
                "// fmt: off\n",
                "*/\n",
                "void function Example()\n",
                "{\n",
                "    DoThing( 1 )\n",
                "}\n",
            )
        );
    }

    #[test]
    fn fmt_markers_inside_strings_are_ignored() {
        let input = concat!(
            "string text = @\"\n",
            "// fmt: off\n",
            "\"\n",
            "void function Example(){DoThing(1)}\n",
        );
        assert!(format_test(input).contains("    DoThing( 1 )\n"));
    }
}
