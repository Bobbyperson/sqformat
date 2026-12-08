# Language Server Handoff

This document tracks the language server implementation so work can continue without reconstructing prior decisions.

## Goal

Build a native Rust language server beside `sqformat`, reusing `sqparse` for syntax and `sqfmt-lib` for formatting. Keep protocol code separate from semantic analysis.

## Current Capabilities

1. Full-document synchronization and live recovered syntax diagnostics.
2. LSP formatting through `sqfmt-lib`, with `.sqformat.toml` discovered the same way the CLI discovers it. VS Code uses it and keeps the process formatter only as a fallback.
3. Hierarchical document symbols and project-wide fuzzy workspace symbols.
4. Local and cross-file go-to-definition.
5. Find references and rename with lexical shadowing support.
6. Hover signatures and declaration details.
7. Scope-aware completion for visible lexical declarations, indexed globals, and members resolved through explicit or inferred nominal types, typedef aliases, inheritance, class construction, declared returns, `expect`, document-local inline structs, table shapes, and source-order structural slots.
8. Receiver-based member definition, hover, references, and rename for resolved nominal and document-local structural owners, including inherited/overridden members, typed field chains, local aliases/reassignment, and static table/runtime slots.
9. Workspace scanning, dynamic file watching, open-buffer overrides, and workspace-folder changes.
10. Signature help for named functions, nominal/table methods, explicit or inherited class constructors, synthesized zero-argument constructors, function/lambda expressions directly assigned to variables, and direct source-order local aliases of those callable declarations.
11. Source-order local and existing-structural-member value flow, conservative joins for existing facts, and static-key structural slot update/insertion on paths classified as definite or inserted by every joined branch.
12. Callable value flow: reassigned function/lambda expressions, function values stored in structural slots, `functionref`-typed parameters, variables, and struct fields, and calls through a declared `functionref` return type.
13. Call post-initializers augment the called value with per-instance slots, so completion, definition, hover, references, and rename see the base type's members and the added slots together.
14. Undeclared return types are inferred from the values a function returns, including across files and through chains of calls.
15. File-local declarations are separated from exported globals, so only `global` declarations and `globalize_all_functions` functions are visible to other files.
16. Conditional compilation regions are recovered from `#if` directives, and completion and cross-file definition ignore declarations whose VM cannot coexist with the asking position's.
17. `mod.json` manifests supply each listed script's VM targets and load order, so unguarded code is narrowed to the VMs its file runs in and duplicate definitions are presented in load order.
18. Semantic tokens for keywords, literals, operators, and identifiers classified by declaration kind, with code the file's VM cannot reach reported as comments so themes dim it.
19. Semantic diagnostics for declarations that reuse a name their own lexical scope already binds, published beside syntax errors with the first declaration as related information.
20. Semantic diagnostics for members a fully known `struct` or `class` does not declare, resolved through the same owner chain as completion and navigation.
21. Semantic diagnostics for calls whose argument count no declaration of the callee accepts, respecting defaulted and variadic parameters.
22. Semantic diagnostics for initializers and `return` values whose nominal type contradicts a declared one.

## Architecture Decisions

- The server is a new binary crate, not a wrapper around the `sqformat` process. It calls Rust libraries directly.
- Open documents are stored as owned source strings plus owned symbol and semantic analysis. Borrowing `sqparse` ASTs exist only during reanalysis on open/change and are never cached in a self-referential structure.
- Initial synchronization is `TextDocumentSyncKind::FULL`. Incremental parsing is deferred until measurements justify it.
- Diagnostics are pushed on open and change, then cleared on close. Syntax errors are errors; everything the analysis infers is a warning, because Squirrel accepts it and the server's own resolution is incomplete.
- LSP positions are UTF-16 code-unit positions. Source and parser ranges remain UTF-8 byte offsets and are converted at the protocol boundary.
- The server's formatting capability can be disabled through initialization options, which is how a client that formats some other way avoids a duplicate provider.
- Formatting intentionally remains strict and requires syntactically valid input. Recovery applies only to language-server analysis and diagnostics.
- Native `sqparse` partial tokenization/parsing recovers balanced regions around parser, delimiter, invalid-character, and unterminated-string errors without fake AST nodes.
- Recovery is implemented by the local `sqparse::tokenize_partial` and `sqparse::parse_partial` APIs. `sqfmt-lsp` temporarily uses a local path dependency until those APIs are versioned and tagged.
- Document symbols are cached as owned names, kinds, byte ranges, selection ranges, and child symbols. UTF-16 conversion occurs only at the LSP response boundary, keeping the cache reusable for document and workspace-symbol responses.
- Document symbols and semantic analysis consume independently recovered, trusted top-level statements. Malformed statements are omitted rather than represented by stale or synthetic nodes.
- Workspace folders are recursively scanned for `.nut` and `.gnut` files after initialization. Symlinked directories are skipped to avoid recursive cycles.
- The workspace index stores source text, owned document symbols, and owned semantic analysis per URI. Open buffers override disk entries; closing a buffer restores its disk version; watched create/change/delete events update unopened files.
- `workspace/symbol` flattens nested symbols with `::` container names, ranks case-insensitive exact, prefix, substring, then subsequence matches, and returns at most 100 results.
- Workspace folder additions/removals are supported. Legacy single-root clients fall back to `rootUri` when no `workspaceFolders` are provided.
- Semantic analysis stores owned declarations and identifier references from each document's trusted statements. References resolved during source-order AST traversal retain their local declaration range; unresolved bare/root identifiers are candidates for exact workspace declaration lookup.
- Lexical scopes currently cover functions, parameters, block locals, loops, foreach variables, catch variables, lambdas, captures, nested functions, and class bodies. Local lookup honors shadowing and enclosing scopes.
- `textDocument/definition` resolves declaration tokens and local references in the current document first, then exact-name global declarations across the workspace. Duplicate globals are returned as multiple deterministic alternatives.
- `textDocument/references` uses local declaration-range identity to exclude shadowed same-name variables. Global references collect exact-name root-namespace declaration and reference sites across indexed files and honor `includeDeclaration`.
- Rename supports prepare-rename placeholders and validates new names through the Squirrel lexer. Local rename edits one resolved declaration and its references; global rename edits all matching root declarations and references, including the normal `global function Foo` plus implementation pair.
- Unresolved globals cannot be renamed. Named members require a receiver that resolves uniquely to a nominal or document-local structural owner; nonliteral computed property/method names remain unavailable for definition, references, and rename.
- Semantic declarations now retain an owned declaration kind and canonical Squirrel detail string. Details include function/method/constructor signatures, typed/defaulted parameters, variables, constants, classes, structs, enums, typedefs, fields, generic/reference/nullable types, and functionref types.
- `textDocument/hover` uses the same resolver as definition/references/rename. Local references show their resolved declaration detail; global references show every exact indexed declaration detail in stable URI/range order, deduplicating identical adjacent signatures.
- Semantic declarations retain their lexical visibility interval and scope depth. `textDocument/completion` returns the innermost visible declaration for each name first, then deduplicated indexed globals, with declaration kinds and canonical details/documentation.
- Declarations retain nominal declared/return/type-object information and nominal or document-local structural member ownership. Dotted references retain an owned symbolic receiver chain, which the workspace resolves through explicit types, typedef canonicalization, inheritance, class construction, declared method returns, `expect`, typed structural fields, and source-order local/structural value flow. Cyclic or conflicting aliases and inheritance chains resolve conservatively to no owner.
- Member completion uses the same owner resolution as navigation. A temporary collision-free identifier probe supports completion after a bare or partial `.`, and only the exact inserted reference is used; the synthetic document is never cached or used for diagnostics.
- Member references and rename share identity across member declarations, bare owner-scope references, and dotted references. Rename requires one exact member declaration and rejects a new name that collides in the relevant structural owner or nominal owner/base chain.
- Semantic types distinguish nominal names from document-local structural identities. Anonymous inline structs use their exact source range as identity, so same-named fields in separate inline structs do not collide or enter global nominal lookup.
- Table literals use the same document-local structural identities. Identifier slots, identifier-shaped JSON keys, constructors, and named function slots become non-lexical members; computed keys remain dynamic. JSON declaration ranges exclude quotes so rename preserves valid syntax.
- Function and lambda expressions directly assigned to variables attach their signature to the existing declaration identity. Calls and unfinished-call probes therefore reuse normal lexical binding and signature resolution without a separate callable registry.
- Every other function or lambda expression evaluates to `ValueSource::Callable`, identified by the expression's own source range and resolved through a per-document callable map. Reassignment and structural-slot storage therefore carry a signature without inventing a declaration, and the value stays document-local like structural type identities.
- Declarations typed with a `functionref` carry the signature that type describes, and functions returning one carry it as `return_signature`. Calling a value resolves through the callee's declarations, so `Call(callee)` reads their return signature while a direct call reads their own.
- A call with a post-initializer analyzes that table as its own structural shape and yields `ValueSource::Augmented`, pairing the call's type with the shape holding the added slots. `ResolvedType::Augmented` flattens to an owner chain of the base chain followed by those slots, so every member lookup consults one ordered list and the base keeps precedence for names it already declares.
- `#if` directives never reach the parser, because Squirrel lexes `#` as a script-style comment and `Comment::ScriptStyle` keeps only the text, without a range. `conditional.rs` therefore scans source lines directly, which also works on files that fail to tokenize. It skips lines inside block comments; a directive-looking line inside a multi-line string would still be read as one.
- Each guarded run of source records the VMs it can run in as `VmTargets`, a `SERVER`/`CLIENT`/`UI` set. Conditions are evaluated per VM in three-valued logic, so identifiers such as `MP` or `DEV` are undetermined and never narrow the VM set: `#if SERVER` yields `SERVER`, `#if UI || CLIENT` yields both, `#if !UI` yields the other two, and `#if MP` stays open. An `#else` takes the parent's VMs minus those an earlier branch definitely claimed, so an unknown `#if` leaves its `#else` open too.
- `tokens.rs` builds semantic tokens from lexical tokens plus the document's declarations and references, keyed by range start so classification is a map lookup rather than a scan. Names the document does not declare are classified through a resolver the server backs with the workspace index, and builtin type names such as `int` and `entity`, which no file declares, are classified as types.
- Comments carry no source range in `sqparse`, so they are not emitted; the client's grammar keeps coloring them. Punctuation is also left alone, so bracket colorization survives. Only keywords, operators, literals, and identifiers are sent.
- Inactive code is reported as comment tokens rather than a custom type, because the protocol has no inactive-region token and every theme dims comments. Regions are dimmed only when a manifest proves the file cannot reach them.
- `manifest.rs` reads each `mod.json` in the workspace: `Scripts[].Path` resolves against `mod/scripts/vscripts` beside the manifest, `RunOn` reuses the same condition evaluation as `#if`, and `LoadPriority` plus the entry's position give a load order. A file no manifest lists keeps every VM open, so unlisted and non-Northstar projects behave exactly as before.
- A declaration's effective targets are its region's targets intersected with its file's manifest targets, and a query position's targets are computed the same way. That is what narrows unguarded code, which `#if` alone cannot do.
- Declarations carry the targets of the region they sit in, assigned in a pass after analysis. Completion and definitions of unresolved cross-file names drop declarations whose targets share no VM with the asking position. Hover, references, rename, and workspace symbols are deliberately unfiltered, so a rename still covers every branch.
- Declarations record both `file_scope` and `is_global`. A file-scope declaration is exported only when the file names it in a `global` statement or declares `globalize_all_functions`, which covers the `global function Foo` forward declaration plus its later plain implementation. Cross-file lookups use exports; same-file resolution keeps working through lexical scopes, which already hold every file-scope declaration.
- Type names still resolve project-wide by name, over file-scope declarations rather than exports, so a file-local `struct` keeps resolving inside its own file. Narrowing that to per-file visibility needs a resolution context that knows which file is asking, and belongs with the duplicate-global work.
- Function declarations retain the values their `return` statements produce. When a function declares no return type, calling it resolves by resolving those values in the declaring document and requiring them all to agree.
- Value resolution now tracks which document a value came from, separately from the open-buffer override. A declaration found in another file resolves its own recorded values, structural identities, and returns against that file's analysis, which the previous single-`semantic` parameter silently got wrong.
- Post-initializer slots are declared as per-instance members of the augmenting shape. Analysis cannot tell whether a name already exists on the base, because that needs workspace resolution, so a slot naming an existing base member is not linked to the base declaration.
- Intraprocedural flow facts are keyed by lexical declaration range and structural owner/member identity. References capture the value known at that source position, preventing later assignments or slot insertion from retroactively changing earlier navigation.
- Direct local aliases/reassignment and existing structural member `=` updates propagate exact symbolic values. Static property and literal-string `<-` targets create structural declarations when execution is classified as definite; nonliteral computed keys and nominal per-instance slots remain dynamic.
- `if`/`else`, ternaries, short-circuit operators, and try/catch conservatively join local and existing-member value facts. Loop/switch regions apply unknown barriers, and function/lambda bodies use isolated flow state.
- Slots inserted where execution is not definite are held as pending flow facts instead of being discarded. A join keeps only slots present on both sides, so a slot inserted by every branch is declared once the paths rejoin and a one-path insertion stays unavailable. Pending slots survive nesting, are dropped by loop/switch barriers, and never cross into function or lambda bodies.
- `analyze_document` tokenizes and parses a document once and returns every owned view of it: symbols, semantics, kept lexical tokens, and syntax errors. Open, change, and workspace indexing all go through it, so a document that used to be tokenized and parsed three times now is once.
- `DocumentAnalysis` keeps syntax errors as owned ranges and messages rather than built diagnostics, because indexing a file the server will never publish for should not pay to build them. `diagnostics()` turns them into diagnostics and adds the per-document semantic checks.
- Semantic tokens no longer tokenize on every request. The analysis keeps a `LexicalToken` per token that a lexical kind alone classifies, plus identifiers, and `semantic_tokens` classifies those identifiers from the document's declarations and the workspace. They are kept only for open buffers, which is the only place the request is served from.
- `diagnostics.rs` holds the checks a single document's analysis answers, and owns the shared `Diagnostic` builder. Checks that need other files live with the workspace index instead.
- `SemanticDocument` carries name and owner indices into its own declarations, built once when analysis finishes. Workspace-wide lookups visit every indexed file, so scanning each file's declaration list there was quadratic in project size; the indices make the inner step a hash lookup.
- Duplicate lexical declarations are recorded where the analyzer binds a name, because that is the only place scope identity exists. The root scope is exempt: file-scope names are root-table slots, where a `global function Foo` forward declaration plus its plain implementation is the normal pattern and redefinition is legal. A name that becomes a slot on another table, `function Class::Method` and `function Class::constructor`, is exempt for the same reason.
- Duplicates are warnings, not errors. The corpus proves the parameter case compiles: seven shipping files declare a body local with its own parameter's name. Whether the compiler also accepts two `local`s of one name in one block was not established, and a warning is right either way, because the check reports what is suspicious rather than what fails to compile.
- Two declarations are compared only when one's `#if` branches are a prefix of the other's. Sibling branches never compile together, and unrelated chains such as `#if SP` and `#if MP` depend on build defines the server does not model, so neither is treated as a duplicate. VM target intersection alone could not do this, because those conditions leave every VM open. `branch_spans` records that structure separately from `conditional_spans`, which drops runs any VM can reach.
- Member checks need the workspace index, which lives in the binary, so `invalid_member_diagnostics` sits on `WorkspaceIndex` and `Backend::diagnostics` joins it with the library's per-document checks. The library exposes `warning` so both build the same diagnostic shape.
- A missing member only proves something when the member list is complete, so the check runs only on a `closed_owner_chain`: every link, including every base, must be a `struct` or `class` declared in the workspace. That is what keeps `entity` and the rest of the game's native types silent, since nothing in a mod repository declares them.
- Table literals, inline structs, and post-initializer slots are excluded entirely. Their names come from `<-` insertion the analyzer models only along source order, so absence there means "not seen yet", not "not a member".
- A member reference the analyzer already marked unavailable, a slot used before its insertion point, is skipped. That is a different defect and belongs in its own check.
- A typed `foreach` records its declared type on both the value and index declarations, through the same `record_declared_type` path as any other typed declaration. It previously recorded none, so the most common way a Respawn script names a struct resolved to nothing for member completion, hover, definition, and this check alike.
- Call arity is checked against the same signatures signature help resolves, and only when every candidate's parameter list is known exactly. A call is reported only when no candidate accepts its argument count, so duplicate globals and a forward declaration beside its implementation cannot produce a false positive between them.
- A `global function Foo` forward declaration names no parameters. It contributes nothing rather than making every such call unjudgeable, because the plain implementation beside it is the same function and does say how it is called.
- Two exemptions came out of the corpus, and between them they removed all 202 initial false positives. A function in a `globalize_all_functions` file is skipped, because that statement overwrites root-table slots and is exactly how a mod replaces a function the game itself declares, whose real parameter list is not in the workspace. A bare call that binds to a `function Class::Method` slot is skipped, because the class scope binds that name lexically even though Squirrel would reach a global of the same name instead.
- The class case reuses `closed_owner_chain`. A class whose base chain leaves the workspace may inherit a constructor the server cannot see, so neither its own absence of one nor its parameter list can be trusted.
- Declared-type mismatches compare only nominal types both sides fully declare, through `closed_owner_chain` on each side. The declared side is canonicalized through typedef aliases first, and a value satisfies a declared type when that name appears anywhere in the value's own base chain, so a subclass where a base is declared stays silent while the reverse is reported.
- A typed declaration now records the value its initializer produced. Resolution still prefers the declared type, so nothing about navigation changed, but the mismatch check needs both sides to compare them. A `var` or exported variable therefore also gained initializer-based resolution it did not have.
- `return_sources` became `returns`, which carries each returned expression's range beside its value, because a mismatch has to be reported where the `return` is rather than on the function.
- A committed branch slot uses its earliest insertion site as the declaration and records the remaining sites as member references, so references and rename cover every branch. Its declaration carries `available_from`, the end of the joining construct, which member completion uses instead of the declaration start so the slot is not offered inside the branches themselves.

## Known Constraints

- Strict `sqparse::tokenize` still rejects lexer and delimiter errors, but language-server diagnostics and analysis use `tokenize_partial_with_error_limit`; balanced regions outside discarded or quarantined contexts remain analyzable.
- Strict `sqparse::parse` still stops at the first parser error, while the language server uses `parse_partial` to return independently valid top-level statements and multiple parser errors.
- `TokenAffinity` is re-exported by the current local `sqparse` working tree but is not part of tagged `v0.4.2`. LSP parser diagnostics currently use the indicated token range, or document end for EOF, without applying affinity.
- Member inference remains unavailable for nonliteral computed keys, global or captured mutation, and per-instance slot insertion through `<-` on an augmented or nominal receiver.
- Member diagnostics fire only for nominal struct and class owners. Native types, tables, inline structs, and augmented values are silent by design, which in a mod repository is most member accesses: the corpus resolves 29,671 of 42,117 member references to some owner but only 4,162 to a closed chain, because types such as `TitanLoadoutDef` are declared in the game's own scripts rather than in NorthstarMods.
- The member check does not consider VM targets. A member declared only under `#if SERVER` still counts as declared when referenced from a client branch, which is the conservative direction.
- Duplicate detection covers only names the analyzer binds into a scope. Struct fields, table-literal slots, and enum members are recorded outside the scope map, so duplicates among them are not reported yet.
- A function's parameters and the top level of its body are one scope, which is what makes a body local that hides a parameter reportable. A local in a nested block is a normal shadow and is not reported.
- Return inference requires every recorded return to resolve to the same type, so a literal, `null`, or otherwise unresolved return blocks it rather than being ignored. A bare `return` records no value at all, so it neither contributes nor blocks.
- Recursive functions are bounded by the existing depth budget rather than a fixed point, so a function that can return itself resolves to nothing instead of to its non-recursive branch.
- A `ValueSource::Callable` names a range in the document that produced it, so an anonymous function stored in a field is only callable within that document. Cross-file callables need a declared `functionref` type, which nominal members such as struct fields do carry.
- Recovery is intentionally conservative, and each family of diagnostics is capped separately at 100: syntax, per-document semantic, and member. A pathological file can therefore publish up to 300. Raw lexer errors discard the affected top-level statement or quarantine its enclosing delimiter context, so heavily malformed nested syntax can still suppress otherwise recoverable declarations in that context.
- Formatter configuration lives in `sqfmt_lib::config`: `FileConfig` is the `.sqformat.toml` shape, `find`/`discover` walk upward for it, and `Format::set_indent` is the one place a style name and a width become an indent string. The CLI reads a named or discovered file and applies its own flags on top; the server reads the file the client named or discovers from the document's directory.
- The CLI still discovers from the current directory and the server from the file being formatted, which is what each one means by "nearest". They read the same file the same way once found.
- Structural-slot insertions join only across explicit joined paths. An `if` without an `else`, a slot inserted inside a loop or switch, and a slot inserted only on the right side of `&&`/`||` stay unavailable, even when the surrounding code guarantees the insertion.
- Unfinished-call recovery tries at most 32 inserted closing parentheses, and recursive owner/value resolution stops at depth 32.
- Declared-type mismatches compare 169 of the corpus's 11,251 initializer and return sites. The rest declare a native or game-declared type on one side, exactly as with the member check: what a mod repository writes is mostly `entity`, `array<...>`, and primitives, none of which any file in the workspace declares. Primitive and literal types are not compared at all, because `true`, `false`, and `null` are plain identifiers in this AST and the dialect's implicit numeric conversions are not modeled.
- Arity is checked for 10,501 of the corpus's 51,803 calls. The rest reach native functions, values with no resolvable signature, or names a `globalize_all_functions` file overrides. Arity also ignores VM targets, like the member check, and does not check argument types.
- Duplicate nominal member declarations make rename ambiguous. Definition can return all declarations, while completion deduplicates before sorting and can select a nondeterministic representative because indexed files are stored in a `HashMap`.

## Work Log

### 2026-08-13

- Inspected `sqformat`, `sqparse`, and `sqformat-vscode`.
- Confirmed that token and lexer ranges are byte offsets and that the AST borrows source tokens.
- Chose a sidecar Rust server with full synchronization and owned document text.
- Chose to preserve the existing VS Code formatting provider during the diagnostic-server rollout.
- Added the `sqformat-lsp` workspace crate using `tower-lsp-server` 0.23.
- Implemented full-document open/change/close synchronization and pushed syntax diagnostics.
- Implemented standalone LSP formatting through `sqfmt-lib`, configurable through the `provideFormatting` initialization option.
- Added byte-offset to UTF-16 position conversion and five unit tests covering positions and diagnostics.
- Integrated `sqformat-vscode` with `vscode-languageclient` 10.1. The client disables LSP formatting so the existing formatter provider remains authoritative.
- Added language server enable/path settings and made startup failure non-fatal to existing formatter use.
- Updated source installation instructions to install both `sqformat` and `sqformat-lsp` packages explicitly.
- Updated the release matrix to publish `sqformat-lsp` beside `sqformat` for Linux, macOS, and Windows targets while preserving existing formatter asset names.
- Added analysis-only recovery that reports multiple lexer/parser errors and continues into later top-level statements without relaxing formatting syntax requirements.
- Added cascade suppression for expression errors immediately before closing delimiters.
- Added hierarchical `textDocument/documentSymbol` support for functions, constructors, classes, methods, structs, fields, enums, enum members, globals, constants, typedefs, and variable declarations.
- Nested declarations are represented under enclosing classes, methods, functions, and control-flow bodies. Open-document analysis caches owned symbol data instead of borrowed AST nodes or preconverted LSP structures.
- Added project-wide `workspace/symbol` support for opened and unopened files, exposed in VS Code through `Ctrl+T`.
- Added dynamic `.nut`/`.gnut` file watching, workspace-folder lifecycle handling, open-buffer overrides, close-to-disk restoration, and stale-entry pruning.
- Added `textDocument/definition` support for parameters, locals, loop/catch variables, class-scope declarations, types, functions, and cross-file global declarations.
- Added UTF-16 position-to-byte conversion and cached semantic analysis for opened and unopened workspace files.
- Added Find All References, prepare-rename, and Rename Symbol for locally resolved declarations and exact workspace globals.
- Added Squirrel identifier validation, declaration inclusion filtering, descending edit ordering, and shadow-safe local rename sets.
- Added Markdown hover information for declarations and references, including cross-file forward declarations and typed implementations.
- Updated the root and VS Code READMEs to document the language server feature set, editor commands, workspace requirement, strict semantic parsing boundary, and current lack of property/member resolution.

## Validation

Completed on 2026-08-13:

- `cargo test --all-features`: 103 tests passed for the initial vertical slice. Recovery validation adds three LSP tests; rerun totals are recorded below.
- `cargo clippy --all-targets --all-features -- -D warnings`: passed.
- `cargo fmt --all -- --check`: passed.
- `npm run compile` in `sqformat-vscode`: passed.
- `npx @vscode/vsce ls`: confirmed compiled client and runtime dependencies are packaged.
- Raw stdio JSON-RPC smoke test: initialize, syntax diagnostic publication, shutdown, and exit passed.
- Raw stdio JSON-RPC formatting smoke test: full-document edit returned expected `sqformat` output.
- Recovery rerun: `cargo test --all-features` passed with 106 tests total.
- Recovery rerun: full workspace Clippy, Rust formatting, TypeScript compilation, and `git diff --check` passed.
- Raw stdio JSON-RPC recovery test: two malformed statements produced two diagnostics in a single publication while a later valid statement remained analyzable.
- Document-symbol rerun: `cargo test --all-features` passed with 108 tests total; full workspace Clippy, Rust formatting, TypeScript compilation, and `git diff --check` passed.
- Raw stdio JSON-RPC document-symbol test: the server advertised support and returned a nested class -> method -> local variable hierarchy with correct enclosing and selection ranges.
- Workspace-symbol rerun: `cargo test --all-features` passed with 111 tests total; full workspace Clippy, Rust formatting, TypeScript compilation, and `git diff --check` passed.
- Raw stdio JSON-RPC workspace test: initialization indexed an unopened file, dynamic watching registered, fuzzy query returned a nested method, an unsaved open buffer replaced the disk symbol, close restored disk state, and deletion removed the result.
- Definition rerun: `cargo test --all-features` passed with 115 tests total; full workspace Clippy, Rust formatting, TypeScript compilation, and `git diff --check` passed.
- Raw stdio JSON-RPC definition test: an inner shadowed local resolved locally, a later reference resolved to the function parameter, and a call resolved to an unopened cross-file global declaration.
- References/rename rerun: `cargo test --all-features` passed with 118 tests total; full workspace Clippy, Rust formatting, TypeScript compilation, and `git diff --check` passed.
- Raw stdio JSON-RPC references/rename test: local references excluded a shadow variable, declaration inclusion toggled correctly, prepare-rename selected the identifier, local rename edited only the resolved binding, a global forward declaration/implementation/cross-file call renamed together, and an invalid identifier returned error `-32602`.
- Hover unit coverage validates canonical generics, references, nullable types, functionref typedefs, defaulted parameters, typed locals, and stable global declaration details.
- Raw stdio JSON-RPC hover test: a local parameter returned `entity player`, and a cross-file global call returned both `global function Shared` and `int function Shared(string value)` in stable Markdown code blocks.
- Hover rerun: `cargo test --all-features` passed with 120 tests total; full workspace Clippy, Rust formatting, TypeScript compilation, VS Code package listing, and `git diff --check` passed.
- Added lexical and workspace-global completion with scope lifetime tracking, declaration-order filtering for variables, shadow-name deduplication, canonical detail/documentation, and member-position suppression.
- Completion unit coverage validates nested shadowing, sibling-function isolation, declaration order, stable workspace-global collection, and member-position detection.
- Raw stdio JSON-RPC completion test: the server advertised completion and returned a typed parameter, an earlier local, and a deduplicated cross-file global with both forward and implementation signatures.
- Completion rerun: `cargo test --all-features` passed with 124 tests total; full workspace Clippy, Rust formatting, VS Code TypeScript compilation, and `git diff --check` passed.
- Added conservative nominal receiver analysis for explicit parameter/local/global/field types, class construction, and declared method return chains, including cross-file class and struct members.
- Added member completion after valid partial names and invalid bare dots through an ephemeral strict sentinel parse, plus member definition, hover, references, prepare-rename, and rename.
- Member unit coverage validates ownership/type metadata, dotted receiver records, bare/partial completion probes, cross-file method chains, and exact occurrence collection.
- Raw stdio JSON-RPC member tests: bare-dot completion returned a cross-file method; a chained method resolved definition/hover through its declared return type; references and rename edited a declaration, bare class-scope call, and dotted call together.
- Nominal member rerun: `cargo test --all-features` passed with 127 tests total; full workspace Clippy, Rust formatting, VS Code TypeScript compilation, and `git diff --check` passed.
- Fixed bare-dot completion when the receiver type and members are declared in the same invalid open buffer: temporary completion semantics now override that URI for both receiver resolution and member lookup.
- Same-file regression rerun: raw stdio completion returned `GetWeapon` and `Respawn`; `cargo test --all-features` passed with 128 tests total, plus Clippy, Rust formatting, and `git diff --check`.
- Fixed chained bare-dot completion in the same invalid open buffer by propagating the temporary semantic override through recursive global/member return-type lookup.
- Same-file chain regression: raw stdio completion after `pilot.GetWeapon().` returned `Damage`; full tests, Clippy, Rust formatting, and `git diff --check` passed.
- Added workspace-aware typedef alias canonicalization with cycle/conflict rejection, nearest-declaration class inheritance with override shadowing, and deterministic `local value = Type()` / `local value = TypedFactory()` receiver inference.
- Alias/inheritance/inference raw stdio test: an alias-typed receiver completed inherited/direct methods, inherited definition resolved to the base, and an overridden chained method resolved to the child declaration.
- Alias/inheritance/inference rerun: `cargo test --all-features` passed with 131 tests total; full workspace Clippy, Rust formatting, VS Code TypeScript compilation, and `git diff --check` passed.
- Fixed completion probes in large files with existing `.x` accesses: the old one-character sentinel could select an unrelated member reference. Probes now generate a collision-free identifier and match its exact inserted byte range.
- Reproduced and validated against InfectionRework's full 2,374-line `_gamemode_inf.gnut`; alias/inheritance completion returned `BaseOnly`, `Next`, and `PilotOnly`. Added a same-named-member regression; full tests, Clippy, formatting, and `git diff --check` passed.
- Added `textDocument/signatureHelp` for named functions and nominal methods, advertising `(` and `,` triggers plus `)` retrigger. Structured signatures retain typed/defaulted/variadic parameters and call records retain AST-level top-level commas.
- Signature help uses valid cached calls first, then a private balanced-call probe for common unfinished calls. It resolves globals and inherited/overridden method receivers through the same workspace override path as completion and reports the innermost call plus active parameter.
- Raw stdio signature tests returned `GlobalCall(int first, float second, ...)` and inherited `Configure(int team, string name = ...)` with active parameter 1 after a comma.
- Signature-help rerun: `cargo test --all-features` passed with 134 tests total; full workspace Clippy, Rust formatting, VS Code TypeScript compilation, and `git diff --check` passed.
- Added class-call signature help. Explicit constructors are relabeled as `ClassName(params)`, nearest inherited constructors are used through the existing owner chain, and classes without a constructor synthesize `ClassName()`.
- Raw stdio constructor tests returned inherited `Child(int team, string name = ...)` with active parameter 1 and synthetic `Empty()` with no active parameter.
- Constructor-signature rerun: `cargo test --all-features` passed with 135 tests total; full workspace Clippy, Rust formatting, VS Code TypeScript compilation, and `git diff --check` passed.
- Extended conservative receiver inference so `local value = expect Type(source)` retains the asserted nominal type. Direct `expect` receivers and typed struct-field chains are covered alongside the new initializer path.
- Raw stdio completion tests returned `Respawn` for both an expect-inferred local and `holder.pilot.` where `pilot` is a typed struct field.
- Receiver-inference rerun: `cargo test --all-features` passed with 136 tests total; full workspace Clippy, Rust formatting, VS Code TypeScript compilation, and `git diff --check` passed.
- Added an initial native `sqparse::parse_partial` vertical slice. It returns normally parsed top-level statements plus parser errors and discarded absolute token ranges without fabricating AST nodes or changing strict `parse()` behavior.
- LSP parser diagnostics, symbols, and semantics now consume recovered statements. A raw stdio test with an unrelated malformed function plus an unfinished `pilot.` published both diagnostics and still completed `Respawn`.
- Recovery currently requires strict tokenization and balanced delimiters. `sqfmt-lsp` temporarily uses the local `../../sqparse` path until the parser change is versioned and tagged.
- Partial-parser integration rerun: `sqparse` passed 13 unit tests and 6 doctests; `sqformat` passed 137 tests, workspace Clippy/formatting passed, and the VS Code extension compiled. Strict `sqparse` Clippy on the current toolchain has 13 pre-existing `collapsible_if` failures; allowing that existing lint confirms the new recovery code is otherwise clean.
- Added delimiter-only `sqparse::tokenize_partial` recovery. It returns independently indexed regions, quarantines mismatched delimiter contexts, never exposes unmatched openers to parser `close_index` unwraps, and marks truncated edges so false declarations are rejected.
- LSP diagnostics, symbols, and semantics now consume trusted token regions. A raw stdio test recovered after `Call(]`, published both the mismatch and unfinished-member diagnostics, and still completed `Respawn` in a later function.
- Delimiter-recovery rerun: `sqparse` passed 20 unit tests, 6 doctests, formatting, docs, and Clippy with only the pre-existing `collapsible_if` lint allowed; `sqformat` passed 138 tests, strict Clippy, and formatting; the VS Code extension compiled.
- Manual VS Code validation passed after reinstall/reload: constructor signatures, `expect`/typed-field completion, parser-error recovery, and completion after an earlier mismatched delimiter all remained functional.

### Continued on 2026-08-14

- Moved invalid-character and unterminated-string recovery into `sqparse::tokenize_partial`. The token iterator now advances by exact UTF-8 scalar or malformed-string span, reports all native lexer errors with original byte ranges, and resumes at a statement boundary without synthetic tokens.
- Removed the LSP mask-and-retry fallback. Diagnostics, symbols, semantics, completion probes, and workspace indexing now share the native recovered regions; invalid characters and unterminated strings no longer erase all semantic data in a file.
- Raw-lexer recovery coverage validates multiple multibyte invalid characters, statement-boundary discard, recovery after an EOL string, preservation before a multiline EOF verbatim string, and LSP symbols/semantics on both sides of raw lexer errors. Unrelated closers no longer terminate delimiter quarantine, and the LSP uses bounded error retention while semantic-only callers retain no diagnostic payloads. `sqparse` passed 26 unit tests, 6 doctests, docs, and Clippy with only the 13 pre-existing `collapsible_if` lints allowed; `sqformat` passed 141 tests and strict Clippy; the VS Code extension compiled.
- Added document-local structural type identities and member resolution for anonymous inline structs, including the Respawn `struct { ... } file` state pattern. Completion probes, definition, hover, references, rename, same-named shape isolation, and chains from structural fields into nominal classes share the new resolver.
- Inline-struct coverage validates distinct same-named fields, direct fields, nominal field chains, temporary bare-dot completion semantics, and file-scoped state members. `sqformat` passed 143 tests and strict Clippy; the VS Code extension compiled.
- Added static table-literal shapes with identifier and JSON members, nested structural values, nominal initializer chains, named table methods/constructors, and quote-safe JSON member ranges. Call post-initializers remain traversal-only until nominal shape augmentation is modeled.
- Added signatures for function and lambda expressions directly assigned to variables. Cached calls and unfinished-call probes resolve these through their lexical declaration, while aliases and returned callables remain deferred to value flow.
- Table/callable coverage validates distinct table identities, member occurrences, JSON ranges, nominal chains, named table methods, local function/lambda signatures, bare-dot completion probes, and unfinished-call signature probes. `sqformat` passed 145 tests and strict Clippy; the VS Code extension compiled.
- Added source-order value snapshots for local aliases and reassignment, structural member updates, and static property/literal-string `<-` insertion. Member references track whether the slot existed at that use, so later insertion does not backfill earlier definition/reference results.
- Added conservative flow forks/joins for branches, ternaries, and short-circuit expressions; repeated and complex control-flow regions invalidate uncertain values. Completion queries now filter structural declarations by cursor offset so future runtime slots are not suggested early.
- Flow coverage validates alias independence after reassignment, before/after member value types, unavailable future references, quote-safe runtime string slots, occurrence isolation, before/after insertion completion, agreeing/differing branch joins, and loop invalidation. `sqformat` passed 147 tests and strict Clippy.
- Fixed short-circuit flow so `<-` on the right side of `&&` or `||` is not treated as definitely executed. The expanded flow regression keeps conditional runtime slots out of declarations and completion; `sqformat` remained at 147 tests and passed strict Clippy.
- Current-tree audit rerun: `sqparse` passed 26 unit tests, 6 doctests, and Clippy with only the recorded `collapsible_if` lint allowed; `sqformat` passed 147 tests and strict Clippy; the VS Code extension compiled; `git diff --check` passed in all three working trees.
- Added all-path structural slot joining. Insertions on nondefinite paths become pending flow facts, joins keep only slots inserted on both sides, and rejoining a definite path declares them with the earliest site as the declaration and the remaining sites as member references.
- Added `OwnedDeclaration::available_from` so member completion offers a joined slot only after the construct that joined it, while definition, references, and rename still anchor on the insertion site.
- Slot-join coverage validates agreeing and differing branch values, one-sided `if` insertions remaining undeclared, nested all-path insertions, loop-barrier rejection, occurrence counts covering every insertion site, and completion before and after the joining construct. `sqformat` passed 148 tests, strict Clippy, and `git diff --check`; `cargo fmt --check` is clean for the changed files.
- Raw stdio JSON-RPC slot-join test: completion after `holder.` returned only the all-path `both` slot and omitted the one-sided `oneSide` slot.
- Fixed the server ignoring `exit` when the client never answers `client/registerCapability`. `initialized` awaited that server-to-client request unconditionally, so an unanswered request left the notification's service future pending, `serve` never returned, and the process stayed alive. `initialize` now records `workspace.didChangeWatchedFiles.dynamicRegistration` and only registers the watcher when the client advertises it, logging an informational message otherwise.
- Added callable value flow. Function and lambda expressions now evaluate to `ValueSource::Callable` backed by a per-document callable map, so reassignment and `<-` slot storage keep a signature; direct variable assignment still prefers the named declaration signature so existing labels are unchanged.
- Added `functionref` signatures for typed parameters, variables, and struct fields, plus `return_signature` on functions, class methods, and table methods that return a `functionref`. Signature resolution now fans out to the callee's declarations once, reading their own signature for a direct call and their return signature for a call on a call.
- Callable coverage validates a reassigned local, a `functionref` return through a local, a `functionref` parameter, a function stored in a structural slot, a `functionref` struct field, and the unfinished-call probe on a reassigned local. `sqformat` passed 149 tests, strict Clippy, formatting, and `git diff --check`.
- Raw stdio JSON-RPC callable test: signature help inside an unfinished `cb(` returned `function(float second)` after reassignment, and inside `returned(` returned `function(int damage)` from the declared `functionref` return type.
- Added call post-initializer augmentation. The post-initializer is analyzed as its own structural shape, the call yields `ValueSource::Augmented`, and `ResolvedType::Augmented` flattens into one owner chain so member lookup consults the base chain before the added slots. `table_values` was replaced by the existing table-shape analysis and removed.
- Post-initializer coverage validates the preserved base type, a slot declaration and its occurrences, a base method still resolving to the class, an unresolved base still exposing its slots, and cross-file completion unioning base members with local slots. `sqformat` passed 150 tests, strict Clippy, formatting, and `git diff --check`.
- Raw stdio JSON-RPC post-initializer test: completion after `weapon.` returned the class method `Fire` and the post-initializer slot `ammo`.
- Added undeclared return type inference. Function declarations record their returned values, and a call on a function with no declared return type resolves those values in the declaring document, requiring unanimous agreement.
- Reworked value resolution to carry the document a value belongs to, so declarations from other files resolve their own ranges. This fixed a latent cross-file defect where another file's initializer sources and structural identities were resolved against the querying document.
- Return-inference coverage validates a direct construction, a chain through another inferred function, disagreeing returns, self-recursion, and a cross-file call whose return value is a local in the declaring file. `sqformat` passed 151 tests, strict Clippy, formatting, and `git diff --check`.
- Raw stdio JSON-RPC return-inference test: completion after `MakeLocal().` in a second file returned `Respawn` from the inferred `Pilot` return type.
- Separated file-local declarations from exported globals. Every top-level declaration used to be recorded as global, so same-named helpers in different files were one project-wide symbol. Declarations now carry `file_scope` alongside `is_global`, and only `global` statements and `globalize_all_functions` export.
- Surveyed NorthstarMods to check the model: 7744 plain top-level function definitions against 2219 `global function` declarations, 56 plain `struct` against 104 `global struct`, no classes at all, and 23 files using `globalize_all_functions`.
- Corpus validation on `OnPlayerKilled`, a file-local function defined in eight gamemode files: references returned 18 results across 9 files before the change and 2 results in 1 file after, while the exported `AddCallback_OnPlayerKilled` still returned 39 results across 35 files.
- Added conditional compilation regions. `conditional.rs` scans `#if`/`#elseif`/`#else`/`#endif` lines, evaluates conditions over the `SERVER`/`CLIENT`/`UI` VMs in three-valued logic, and returns the guarded runs of source; declarations record the targets of the region containing them.
- Completion, including member completion, and cross-file definition now drop declarations whose VM cannot coexist with the asking position's. The NorthstarMods corpus has 1076 `#if` directives with 126 `#else` and 70 `#elseif`.
- Conditional coverage validates simple and boolean conditions, `#else` and nesting, unknown identifiers staying open, directives inside block comments being ignored, target compatibility, and declaration filtering by target.
- Raw stdio JSON-RPC target test: completing inside `#if CLIENT` offered a `#if CLIENT` global and an unguarded one while hiding a `#if SERVER` global.
- Added `mod.json` support. The workspace scan collects manifests alongside scripts, maps listed scripts to VM targets and load order, and the watcher now registers `**/mod.json` so a manifest edit rebuilds that mapping without a restart.
- Manifest coverage validates `RunOn` parsing including boolean forms, scripts without `RunOn`, load-order ordering, unlisted files staying open, and an unguarded global in a `SERVER` script being hidden from a `UI` position.
- Added semantic tokens. `textDocument/semanticTokens/full` is advertised with a legend of keyword, string, number, operator, function, method, variable, parameter, property, class, struct, enum, type, and comment, plus declaration and readonly modifiers.
- Token coverage validates declaration and reference classification, workspace fallback for undeclared names, builtin type names, delta encoding, and dimming of unreachable regions.
- Raw stdio JSON-RPC token tests: a real 2374-line corpus file produced 404 well-formed tokens and a UI menu script 1686, both ordered and non-overlapping; a `RunOn: UI` script with a `#if SERVER` block reported exactly that block's lines as comments.
- Corpus finding: none of the 37 manifest-listed scripts containing `#if` have a provably dead region, because shared scripts declare `RunOn` expressions such as `( CLIENT || SERVER ) && MP` that keep both branches reachable. Dimming is correct but only fires for single-VM scripts that guard another VM.
- Corpus validation on manifests: completing in the `RunOn: UI` script `menu_ns_modmenu.nut` offered 3530 items without the unguarded `NorthstarCustomPrecache` global, while completing in its own `RunOn: SERVER && MP` script offered 3751 items including it. `sqformat` passed 161 tests, strict Clippy, formatting, and `git diff --check`.
- Corpus validation on `sh_custom_scoreboard_columns.gnut`, which guards `Client_` and `Server_` globals in one file: completing inside its `#if CLIENT` block offered 3728 items including the client and shared functions but not the server one, and completing inside its `#if SERVER` block offered 3845 items with the reverse.
- File-local coverage validates exported forward declaration plus implementation, `globalize_all_functions`, file-local functions and structs staying out of cross-file lookups, and a call binding to its own file's helper when two files share the name. Existing fixtures that relied on cross-file visibility now declare their exports. `sqformat` passed 152 tests, strict Clippy, formatting, and `git diff --check`.
- Exit validation: a client that advertises dynamic registration still receives the `workspace/didChangeWatchedFiles` registration and exits with code 0; a client that does not receives no registration request and also exits with code 0. `vscode-languageclient` sets that capability, so the extension keeps live file watching.
- Added semantic diagnostics, starting with duplicate lexical declarations. `declare` records a binding that overwrites a name in the same scope, `diagnostics.rs` turns those into warnings with the first declaration as related information, and `document_diagnostics` publishes them beside syntax errors from the analysis `did_open`/`did_change` already ran.
- Added `branch_spans`/`branches_nested` so declarations are compared only when one's directive branches contain the other's. `conditional_spans` cannot answer this, because it keeps only runs some VM cannot reach and `#if SP` leaves every VM open.
- Corpus validation drove the rules: a first pass over NorthstarMods reported 25 duplicates, all but 8 of them names declared once per branch of an `#if` chain whose condition says nothing about the VM, plus `function __scriptVarDelegate::_typeof` colliding with `function CBaseEntity::_typeof` in one block. Exempting namespaced definitions and requiring nested branches left 7, every one a body local that hides its own parameter, in code that ships and compiles. That is why duplicates are warnings.
- Duplicate coverage validates a duplicate parameter and local in one scope, a local shadowing a parameter, block/foreach shadowing and namespaced slots staying silent, exclusive `#if` branches on both the VM and the build axis staying silent, and a duplicate inside one branch still reporting. `sqformat` passed 171 tests, strict Clippy, and `git diff --check`; `rustfmt --edition 2024` is clean for the changed files.
- Raw stdio JSON-RPC duplicate test: opening a file with a redeclared local, a parameter-shadowing local, and an `#if SP`/`#else` pair published exactly two warnings, each carrying the first declaration's range.
- Corpus rerun over all 381 scripts: 7 warnings, all parameter shadowing, pinned by the corpus sweep in `check_corpus.py`, which later became `check_warnings_over_the_corpus`; the other corpus checks still pass.
- Added known-invalid member diagnostics. `WorkspaceIndex::invalid_member_diagnostics` walks a document's member references, resolves each receiver with the same resolver completion uses, and reports a name absent from a closed owner chain.
- Fixed typed `foreach` declarations carrying no type. `record_declared_type` now attaches the declared type and type identity to both the value and index variables, which fixes member resolution for the idiom the corpus uses most.
- Corpus validation: over 381 files the check examined 4,162 member references against complete member lists and reported nothing, so no working code is flagged. Instrumentation counted 42,117 member references, 29,671 of which resolve to an owner; the gap is native and game-declared types the check deliberately skips. The `foreach` fix accounts for 670 newly resolved receivers and 154 newly checked references.
- Positive corpus validation: injecting `playerCounts` into a real `ServerInfo` field access in `menu_ns_serverbrowser.nut` is reported, and the unedited file is clean. That access is a `foreach ( ServerInfo server in servers )` value, so it also pins the `foreach` fix at corpus scale.
- Member coverage validates a missing struct field, a missing method on a class with an inherited one present, a valid inherited method staying silent, a `foreach`-typed receiver, an `entity` receiver, a table literal, and a class whose base is not declared in the workspace. `sqformat` passed 173 tests, strict Clippy, formatting, and `git diff --check`.
- Raw stdio JSON-RPC member test: a struct typo published one warning while an `entity` method call and a table slot published none.

### Continued on 2026-08-15

- Added call arity diagnostics. `WorkspaceIndex::call_arity_diagnostics` resolves each call's callee through the signature path signature help already uses and reports a call no candidate signature accepts. `OwnedCall` gained an argument count and `OwnedParameter` an `optional` flag, so required and maximum counts come from the parameter list rather than its label.
- Corpus validation drove the exemptions. A first pass over NorthstarMods reported 202 warnings in three names: `Hud_Hide`, `Hud_Show`, and `ClientCommand`, all declared as untyped stubs in `_global_entities.gnut`, which declares `globalize_all_functions`, plus `WaitSignal`, `EndSignal`, and `Signal`, which are bare calls inside `class/cbaseentity.nut` that bind to the `function CBaseEntity::...` slot beside them. Skipping implicitly globalized functions and bare calls onto namespaced slots left zero warnings over all 381 scripts.
- `OwnedDeclaration` gained `implicitly_global` and `namespaced` to record those two facts where the analyzer knows them. `implicitly_global` separates `globalize_all_functions` from an explicit `global` statement; `namespaced` is the existing `function Class::Method` test the duplicate check already applied, now kept on the declaration.
- Coverage measurement: the check judges 10,501 of the corpus's 51,803 calls.
- Arity coverage validates too few and too many arguments, defaulted and variadic parameters, a forward declaration plus its implementation, a class constructor and a synthesized one, an anonymous function value, and calls left alone for an open base chain, an untyped callee, and a native name. `sqformat` passed 176 tests, strict Clippy, formatting, and `git diff --check`.
- Positive corpus validation: adding an argument to a real `DisplayFocusedServerInfo` call in `menu_ns_serverbrowser.nut` is reported, and the unedited file is clean.
- Added declared-type mismatch diagnostics. `WorkspaceIndex::type_mismatch_diagnostics` compares each typed declaration's initializer and each `return` against the function's declared return type, using the same closed owner chains the member check requires on both sides.
- Corpus validation: over 381 files the check compared 169 of 11,251 initializer and return sites and reported nothing. Positive validation appends a probe assigning the file-local `serverStruct` to a `ServerInfo`, which is reported, while the unedited file is clean.
- Unified the analysis pass. `analyze_document` tokenizes and parses once and returns symbols, semantics, kept lexical tokens, and syntax errors together; open, change, and workspace indexing all use it, and semantic-token requests reuse the kept tokens instead of tokenizing again.
- Added name and owner indices to `SemanticDocument`, because every workspace-wide lookup scanned every declaration of every indexed file.
- Release measurements on the 381-file corpus: scan 450ms; per-file publish 35ms before the indices and 10.7ms after, of which 1.2ms is the unified analysis. Scanning stays synchronous, because 450ms once does not justify a background scan.
- Moved formatter configuration discovery into `sqfmt_lib::config`. The CLI's `TomlConfig`, `find_config`, `load_config`, and indent-style handling became `FileConfig`, `find`, `discover`, and `Format::set_indent`, with a `ConfigError` the CLI turns into its exit and the server logs. The CLI keeps discovering from the current directory and applying its flags on top.
- LSP formatting now uses the discovered format instead of `format_source_default`, and accepts a `configFile` initialization option mirroring the CLI's `--config`.
- The VS Code extension sends `provideFormatting: true` and registers its process formatter only when the language server is not running, so the two never both provide formatting.
- Formatting coverage validates applying only the settings a file names, keeping the style when only the width changes, rejecting an unknown style, and finding the nearest config above a directory. A raw stdio check formats a file two directories below a `.sqformat.toml` and gets two-space indentation.
- Mismatch coverage validates a wrong initializer, a wrong return, a subclass satisfying a declared base, a typedef alias on the declared side, and silence for an `entity` receiver, an unresolved call, and a generic type. `sqformat` passed 177 tests, strict Clippy, formatting, and `git diff --check`; `check_corpus.py` passed 10/10 and `check_features.py` 11/11.

### Final rerun on 2026-08-15

- `cargo test --all-features`: 181 tests passed.
- `cargo clippy --all-targets --all-features -- -D warnings`: passed.
- `rustfmt --edition 2024 --check` on `sqfmt/src`, `sqfmt-lib/src`, and `sqfmt-lsp/src`: clean. The workspace-wide `cargo fmt --check` still proposes unrelated wrapping in `sqparse/src/parser/function.rs`, as recorded above.
- `check_features.py`: 12/12. `check_corpus.py` against NorthstarMods: 10/10.
- `sqformat --check -r` over NorthstarMods: 381 files unchanged, so no formatting behavior moved.
- `npm run compile` and `npx @vscode/vsce ls` in `sqformat-vscode`: passed, with the compiled client packaged.

## Release Notes

- The release workflow changes were reviewed locally but were not executed through GitHub Actions during this work.
- The VS Code package now includes `vscode-languageclient` and its production dependencies rather than excluding all of `node_modules`.
- The extension version is `0.2.0`. A temporary VSIX was successfully packaged at `/tmp/opencode/sqformat-vscode-0.2.0.vsix`; nothing was published.

## Resume Here

### Repository State

- `sqformat` is on `feature/lint` at local-only commit `0f128ad`. The branch is seven commits ahead of and two commits behind `origin/main`; the two it is behind are a dependabot `similar` bump and its merge. Nothing here has been pushed.
- Untracked `.codex/hooks.json`, `AGENTS.md`, and `CLAUDE.md` remain unrelated local artifacts.
- `sqformat-vscode` is on `master` at local-only commit `e79a60a` and has no configured Git remote.
- `sqparse` is on `feature/lint`; `feature/lint`, local `main`, `origin/main`, and tag `v0.4.2` all point to `8c432bd`. Recovery APIs remain uncommitted in `src/lib.rs`, `src/lexer/mod.rs`, `src/lexer/token_iter.rs`, `src/parser/mod.rs`, and `src/parser/token_list.rs`; untracked `CLAUDE.md` is unrelated.
- No tag, release, remote push, or Marketplace publication for this work is represented in these trees. The current public sqformat release is `v1.2.1` and contains formatter assets, not `sqformat-lsp`.
- `sqfmt-lsp/Cargo.toml` points to `../../sqparse`. This works only in the present sibling-directory layout; a clean sqformat checkout, including current GitHub Actions jobs, cannot resolve it. Replace it with a released/tagged dependency and regenerate `Cargo.lock` before CI or release. The lockfile currently contains both the local parser and tagged `v0.4.2` parser sources.

### Key Files

- `sqfmt-lsp/src/main.rs`: LSP lifecycle, document cache, protocol handlers, and capability advertisement.
- `sqfmt-lsp/src/lib.rs`: the single `analyze_document` pass, `DocumentAnalysis`, UTF-16/byte conversion, public analysis helpers, and unit tests.
- `sqfmt-lsp/src/symbol.rs`: owned document/workspace symbols and fuzzy ranking.
- `sqfmt-lsp/src/semantic.rs`: owned declarations/references/calls, lexical scopes, canonical details/signatures, nominal and structural identities, table shapes, and source-order flow analysis.
- `sqfmt-lsp/src/conditional.rs`: `#if` region scanning, three-valued condition evaluation, VM target sets, and directive branch paths.
- `sqfmt-lsp/src/diagnostics.rs`: per-document semantic checks over a computed analysis, and the shared diagnostic builder.
- `sqfmt-lsp/src/manifest.rs`: `mod.json` reading for script VM targets and load order.
- `sqfmt-lib/src/config.rs`: the `Format` settings, the `.sqformat.toml` shape, and the discovery every tool shares.
- `sqfmt-lsp/src/tokens.rs`: semantic token classification, encoding, and inactive-region dimming.
- `sqfmt-lsp/tests/manual/`: raw stdio JSON-RPC checks, with `check_features.py` self-contained and `check_corpus.py` needing a NorthstarMods checkout. Run them after protocol, indexing, or project-semantics changes; `cargo test` does not.
- `sqfmt-lsp/src/workspace.rs`: synchronous recursive indexing, disk/watch lifecycle, invalid-member diagnostics, global/member occurrence lookup, typedef and inheritance resolution, callable signatures, structural-owner identity, and filesystem/resolution tests.
- `sqformat-vscode/src/extension.ts`: `vscode-languageclient` startup, plus the process formatter it registers only when the server is not running.
- `sqfmt-lsp/Cargo.toml` and root `Cargo.lock`: temporary parser dependency and duplicate-source lock state.
- `sqparse/src/lexer/mod.rs` and `src/lexer/token_iter.rs`: partial token regions, delimiter quarantine, raw lexer recovery, and bounded error retention.
- `sqparse/src/parser/mod.rs` and `src/parser/token_list.rs`: partial top-level parsing and recovery cursors.
- `sqparse/src/lib.rs`: public recovery API and `TokenAffinity` exports.
- `sqformat-vscode/package.json`, `.vscodeignore`, and `package-lock.json`: extension version, LSP settings, and runtime packaging policy.
- `.github/workflows/release.yml`: configured to build and upload formatter and LSP binaries for five targets, but unable to run from a clean checkout while `sqfmt-lsp` uses `../../sqparse`.

### Local Development

From `/home/austin/projects/sqstuff/sqformat`:

```sh
cargo test --all-features
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
cargo install --path sqfmt-lsp --force
```

Formatting the whole workspace also reaches the sibling `sqparse` tree and proposes unrelated
wrapping there, so format the changed files directly instead:

```sh
rustfmt --edition 2024 sqfmt-lsp/src/*.rs
```

The stdio checks are not part of `cargo test`:

```sh
cargo build -p sqformat-lsp
cd sqfmt-lsp/tests/manual
python3 check_features.py ../../../target/debug/sqformat-lsp
python3 check_corpus.py ../../../target/debug/sqformat-lsp
```

From `/home/austin/projects/sqstuff/sqparse`:

```sh
cargo test --all-features
cargo fmt --all -- --check
cargo doc --all-features
cargo clippy --all-targets --all-features -- -D warnings
```

Strict `sqparse` Clippy currently has the 13 pre-existing `collapsible_if` failures recorded in the work log. Allowing only that lint confirms the recovery changes are otherwise clean.
The current toolchain's full formatting check also proposes unrelated line wrapping in the otherwise-clean `sqparse/src/parser/function.rs`; this was intentionally not included in the recovery changes.

From `/home/austin/projects/sqstuff/sqformat-vscode`:

```sh
npm install
npm run compile
npx @vscode/vsce package --out /tmp/opencode/sqformat-vscode-0.2.0.vsix
code --install-extension /tmp/opencode/sqformat-vscode-0.2.0.vsix --force
```

Reload VS Code after reinstalling the server. Open a project folder to index unopened `.nut` and `.gnut` files; an individually opened file is still synchronized, diagnosed, and indexed as an open buffer. Logs appear under **Output -> sqformat**.

### Release Checklist

1. Review the `sqparse` recovery API, update its package version from `0.4.0`, update public documentation, resolve or explicitly disposition strict-Clippy failures, then commit, tag, and push it.
2. Replace `../../sqparse` with the released source. Prefer one parser source/version across `sqfmt`, `sqfmt-lib`, and `sqfmt-lsp`, or explicitly accept the duplicate; regenerate `Cargo.lock`.
3. Integrate the two commits currently present only on `origin/main` into the divergent `sqformat/feature/lint` branch.
4. Commit intended changes separately in all three repositories while keeping unrelated local artifacts out.
5. Validate from clean checkouts: parser tests/docs/fmt/Clippy; formatter/LSP tests/fmt/strict Clippy/docs/idempotency; TypeScript compilation; `vsce ls`; and raw stdio recovery/formatting/navigation/signature smoke tests.
6. Run the modified release matrix after removing the sibling path dependency and verify formatter plus LSP binaries for all five targets.
7. Decide whether to bundle the extension client. If not, verify the approximately 390-file production-`node_modules` package contents, size, licenses, and runtime loading.
8. Confirm versions (`sqformat-lsp` is `0.1.0`; the extension is `0.2.0`) and ensure source-install instructions point to a pushed revision containing `sqformat-lsp`.
9. Produce fresh release assets and a fresh VSIX, install them in a clean environment, verify executable discovery and `.sqformat.toml` formatting behavior, then publish only when desired.

## Next Milestones

1. Continue semantic diagnostics in soundness order. Duplicate lexical declarations, known-invalid members, call arity, and declared-type mismatches are done; next are unresolved and duplicate globals, which need project semantics first, because deciding that a name resolves to nothing means modeling the game's own declarations, and deciding which duplicate wins means modeling override semantics. Each needs the same corpus pass: a check that reports nothing surprising on NorthstarMods, which compiles, before it ships.
2. Cache resolution per document version if the workspace-wide checks become visible while typing. The unification and the declaration indices are done, and the measurements that would justify a background scan are recorded under Scaling Notes.
3. Version and tag the new `sqparse` API and run release validation when a public milestone is desired.

## Scaling Notes

- Measured on NorthstarMods in release, 381 files: the initial scan takes 450ms, and publishing every diagnostic for every file takes 10.7ms per file. Of that, the unified analysis is 1.2ms and the three workspace-wide checks are 3.8ms for members, 5.0ms for arity, and 0.8ms for declared types. Before the declaration indices the three checks cost 35ms per file together.
- Workspace scanning was left synchronous. 450ms once at startup on the largest corpus this server is aimed at does not justify the ordering and staleness a background scan introduces; the measurement is here so the decision can be revisited on a bigger project.
- The workspace-wide checks remain the per-keystroke cost. They take the workspace read lock once per publish and resolve every member reference, call, and typed declaration in the document, which repeats work completion does per request. Caching resolution per document version is the next lever if that becomes visible.
- Semantic diagnostics run over the analysis open/change already produced, so publishing costs a walk of the duplicate list rather than another pass. Each family is capped at 100, and diagnostics are published only for open files.
- Initial workspace scanning is synchronous under the workspace write lock. Every indexed file is read into memory and analyzed once by `analyze_document`.
- Unopened files recover symbols from trusted regions around parser, delimiter, invalid-character, and unterminated-string errors. Diagnostics are still published only for opened files.
- File watching depends on client dynamic-registration support, which the server now checks in `initialize` before sending `client/registerCapability`. Open-buffer synchronization still works without it, but external disk changes will require a folder rescan or server restart on clients that do not advertise it.
- Member resolution is conservative for nominal types, inline structs, table shapes, local aliases/reassignment, and recognized static structural slots. New slots are accepted only when execution is definite or when every joined path inserts them; slots inside loop/switch regions are rejected. Call post-initializers contribute per-instance slots beside the base type. Untyped returns are inferred when every return agrees. Nonliteral keys, global/captured mutation, precise repeated-flow effects, and slots inserted with `<-` on an augmented or nominal receiver remain unresolved.
- Signature help covers named functions/methods, table methods, class calls, directly assigned function/lambda values, direct source-order local aliases, reassigned anonymous functions and lambdas, function values in structural slots, `functionref`-typed parameters/variables/struct fields, and calls through a declared `functionref` return type. Anonymous function values reaching another file through a field, immediately invoked function expressions, untyped inferred returns, and calls inside discarded/quarantined recovery contexts remain unresolved. The unfinished-call probe reparses the full document up to 32 times.
- Completion uses lexical scope ranges from valid or independently recovered statements and suppresses names declared later in source order for variable declarations. Functions, types, and other predeclared declarations remain available throughout their lexical scope.
- Global resolution is exact-name and project-wide across exported declarations, narrowed by conditional compilation and manifest VM targets. It does not model module/import boundaries, and load order orders duplicates rather than deciding which one wins.
- Semantic tokens are full-document only; no delta or range requests are implemented. Each request re-encodes the whole token list, but from the tokens the document's analysis already kept rather than from a fresh tokenization.
- Member references are classified as properties, because telling a method from a field needs owner resolution per token. Identifiers with no declaration, no workspace match, and no builtin name are left untyped so the client falls back to its grammar.
- Only scripts a manifest lists are narrowed by file. In NorthstarMods 102 of 381 script files are listed, because vanilla overrides are declared in the game's own `scripts.rson`, which the repository does not contain. Everything else falls back to every VM, which is the previous behavior.
- Load order is used to order duplicate definitions, not to decide which one wins. Deciding a winner needs override semantics this does not model, and belongs with the duplicate-global diagnostics.
- Both branches of a directive are still analyzed and indexed. Declarations are filtered at the response boundary rather than removed from the index, so diagnostics, symbols, and rename continue to see every branch.
- Load order and VM targets live in each mod's `mod.json`, whose `Scripts` entries carry `Path`, a `RunOn` expression such as `( CLIENT || SERVER ) && MP`, and a `LoadPriority` on the mod itself. `manifest.rs` reads all three.
- Semantic analysis and document symbols use only trusted statements from recovered token regions; declarations inside discarded or quarantined malformed contexts are intentionally unavailable.
- Exact-name global reference/rename follows the current project-wide root namespace and may include same-name declarations that runtime load order would disambiguate. This is consistent with current definition lookup but should be revisited when project/module semantics are modeled.
- Full synchronization performs synchronous whole-document analysis on every change; there is no debounce, cancellation, or incremental parsing.
- The workspace index retains source, symbols, and semantic data for every indexed file; open documents additionally keep a separate document-cache copy. Memory use is linear in corpus size with duplication for open buffers.
- Member completion reparses the complete document for its sentinel probe; unfinished signature help may do so up to 32 times. Receiver recursion is separately capped at depth 32.
- Duplicate same-name nominal members are not deterministically represented in completion because deduplication occurs before final sorting over `HashMap`-ordered files.
