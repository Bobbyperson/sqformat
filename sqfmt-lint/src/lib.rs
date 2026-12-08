use sqparse::ast::{
    ClassDefinition, ConstDefinitionStatement, Expression, FunctionDefinition, GlobalDefinition,
    IfStatementType, Slot, Statement, StatementType, TableSlotType, VarDefinitionStatement,
};
use sqparse::token::{Comment, LiteralToken, Token};
use std::collections::HashSet;
use std::ops::Range;

pub mod conditional;
mod manifest;
mod rules;
pub mod semantic;
mod semantic_rules;
mod vanilla_signals;

pub use sqfmt_lib::MAX_ANALYSIS_DEPTH;

pub use conditional::{
    ConditionalSpan, VmTargets, condition_targets, conditional_spans, targets_at,
};
pub use manifest::{LoadOrder, ScriptEntry, read_manifest};
pub use semantic::{
    DeclarationKind, OwnedArgument, OwnedCall, OwnedDeclaration, OwnedDuplicate,
    OwnedMemberReference, OwnedParameter, OwnedReference, OwnedSignature, SemanticDocument,
    TypeIdentity, ValueSource,
};
pub use semantic_rules::{
    ARGUMENT_TYPE_RULE, CALL_ARITY_RULE, CALLBACK_SIGNATURE_MISMATCH_RULE,
    DUPLICATE_DECLARATION_RULE, INITIALIZER_TYPE_RULE, INVALID_MEMBER_RULE,
    REMOTE_FUNCTION_NOT_GLOBAL_RULE, RETURN_TYPE_RULE, ResolvedType, SemanticFile, SemanticMember,
    SemanticWorkspace, UNUSED_VARIABLE_RULE,
};

pub const THREADED_LOOP_RULE: &str = "threaded-loop-without-wait";
pub const INVALID_ENTITY_RULE: &str = "invalid-entity-use";
pub const WAIT_ZERO_RULE: &str = "wait-zero";
pub const UNREGISTERED_SIGNAL_RULE: &str = "unregistered-signal";
pub const UNCHECKED_ENCODED_EHANDLE_RULE: &str = "unchecked-encoded-ehandle";
pub const ENTITY_USE_AFTER_YIELD_RULE: &str = "entity-use-after-yield";
pub const UNSAFE_ARRAY_INDEX_RULE: &str = "unsafe-array-index";
pub const UNRESOLVED_MANIFEST_CALLBACK_RULE: &str = "unresolved-manifest-callback";
pub const REMOTE_FUNCTION_CONTRACT_RULE: &str = "remote-function-contract-mismatch";
pub const THREAD_IN_POLLING_LOOP_RULE: &str = "thread-spawned-inside-polling-loop";
pub const FIND_USED_AS_BOOLEAN_RULE: &str = "find-used-as-boolean";
pub const INVALID_REMOTE_ARGUMENT_TYPE_RULE: &str = "invalid-remote-argument-type";
pub const INVALID_HTTP_REQUEST_OPTIONS_RULE: &str = "invalid-http-request-options";
pub const UNSAFE_FILE_SIZE_QUERY_RULE: &str = "unsafe-file-size-query";
pub const EMPTY_ELSE_RULE: &str = "empty-else";
pub const UNREACHABLE_CODE_RULE: &str = "unreachable-code";
pub const DUPLICATE_SWITCH_CASE_RULE: &str = "duplicate-switch-case";
pub const NO_EFFECT_EXPRESSION_RULE: &str = "no-effect-expression";

/// Every rule ID, for checking the names a config selects or ignores.
pub const RULES: &[&str] = &[
    THREADED_LOOP_RULE,
    INVALID_ENTITY_RULE,
    WAIT_ZERO_RULE,
    UNREGISTERED_SIGNAL_RULE,
    UNCHECKED_ENCODED_EHANDLE_RULE,
    ENTITY_USE_AFTER_YIELD_RULE,
    UNSAFE_ARRAY_INDEX_RULE,
    UNRESOLVED_MANIFEST_CALLBACK_RULE,
    REMOTE_FUNCTION_CONTRACT_RULE,
    THREAD_IN_POLLING_LOOP_RULE,
    FIND_USED_AS_BOOLEAN_RULE,
    INVALID_REMOTE_ARGUMENT_TYPE_RULE,
    INVALID_HTTP_REQUEST_OPTIONS_RULE,
    UNSAFE_FILE_SIZE_QUERY_RULE,
    EMPTY_ELSE_RULE,
    UNREACHABLE_CODE_RULE,
    DUPLICATE_SWITCH_CASE_RULE,
    NO_EFFECT_EXPRESSION_RULE,
    DUPLICATE_DECLARATION_RULE,
    INVALID_MEMBER_RULE,
    CALL_ARITY_RULE,
    ARGUMENT_TYPE_RULE,
    INITIALIZER_TYPE_RULE,
    RETURN_TYPE_RULE,
    REMOTE_FUNCTION_NOT_GLOBAL_RULE,
    CALLBACK_SIGNATURE_MISMATCH_RULE,
    UNUSED_VARIABLE_RULE,
];

#[derive(Clone, Debug, Default)]
pub struct Analysis {
    threaded_functions: HashSet<String>,
    candidates: Vec<Candidate>,
    local_diagnostics: Vec<Diagnostic>,
    registered_signals: HashSet<String>,
    signal_uses: Vec<SignalUse>,
    function_signatures: Vec<FunctionSignature>,
    registered_remote_functions: HashSet<String>,
    remote_calls: Vec<RemoteCall>,
    suppressions: Vec<Suppression>,
    /// `RegisterSignal( NAME )` calls whose argument is an identifier, resolved through
    /// `const string` declarations once the workspace is known.
    registered_signal_constants: HashSet<String>,
    /// File-level `const string NAME = "value"` declarations, visible only in this file.
    string_constants: Vec<(String, String)>,
    /// `global const string NAME = "value"` declarations, visible in every file.
    global_string_constants: Vec<(String, String)>,
    /// For each named function, whether calling it always suspends the thread.
    wait_summaries: Vec<(String, WaitSummary)>,
}

#[derive(Clone, Debug)]
struct Suppression {
    range: Range<usize>,
    rules: HashSet<String>,
}

#[derive(Clone, Debug)]
struct Candidate {
    function: String,
    range: Range<usize>,
    /// Functions the loop body calls; a loop calling one that always waits does suspend.
    callees: Vec<String>,
}

/// Whether a function body always suspends before it can return. `callees` are the functions it
/// calls unconditionally before any branch; the body also waits if any of them always waits.
#[derive(Clone, Debug, Default)]
struct WaitSummary {
    waits: bool,
    callees: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SignalUseKind {
    Emit,
    Consume,
}

#[derive(Clone, Debug)]
struct SignalUse {
    name: String,
    range: Range<usize>,
    kind: SignalUseKind,
}

#[derive(Clone, Debug)]
struct FunctionSignature {
    name: String,
    required: usize,
    maximum: Option<usize>,
}

impl FunctionSignature {
    fn accepts(&self, arguments: usize) -> bool {
        arguments >= self.required && self.maximum.is_none_or(|maximum| arguments <= maximum)
    }
}

#[derive(Clone, Debug)]
struct RemoteCall {
    name: String,
    arguments: usize,
    range: Range<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub range: Range<usize>,
    pub rule: &'static str,
    pub message: String,
}

#[derive(Clone, Debug, Default)]
pub struct LintOptions {
    pub advisory: bool,
    pub select: Option<HashSet<String>>,
    pub extend_select: HashSet<String>,
    pub extend_ignore: HashSet<String>,
    /// Signals registered outside the linted files, such as by scripts that were not selected.
    /// Signals that vanilla Titanfall 2 scripts register are always known.
    pub known_signals: HashSet<String>,
}

impl LintOptions {
    pub fn enables(&self, rule: &str) -> bool {
        if selector_matches(&self.extend_ignore, rule) {
            return false;
        }
        selector_matches(&self.extend_select, rule)
            || self
                .select
                .as_ref()
                .map_or(!is_advisory_rule(rule), |rules| {
                    selector_matches(rules, rule)
                })
            || self.advisory && is_advisory_rule(rule)
    }

    /// Selected or ignored names that are neither a rule ID nor `ALL`, sorted, so a typo in a
    /// config can be reported instead of silently matching nothing.
    pub fn unknown_selectors(&self) -> Vec<&str> {
        let mut unknown = self
            .select
            .iter()
            .flatten()
            .chain(&self.extend_select)
            .chain(&self.extend_ignore)
            .map(String::as_str)
            .filter(|selector| *selector != "ALL" && !RULES.contains(selector))
            .collect::<Vec<_>>();
        unknown.sort_unstable();
        unknown.dedup();
        unknown
    }
}

fn selector_matches(selectors: &HashSet<String>, rule: &str) -> bool {
    selectors.contains("ALL") || selectors.contains(rule)
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ManifestCallback {
    name: String,
    range: Range<usize>,
}

#[derive(Debug, Default)]
pub struct Workspace {
    threaded_functions: HashSet<String>,
    registered_signals: HashSet<String>,
    emitted_signals: HashSet<String>,
    consumed_signals: HashSet<String>,
    registered_remote_functions: HashSet<String>,
    function_signatures: Vec<FunctionSignature>,
    /// Functions every definition of which suspends the calling thread.
    always_waiting_functions: HashSet<String>,
}

impl Workspace {
    pub fn new<'a>(analyses: impl IntoIterator<Item = &'a Analysis>) -> Self {
        let analyses = analyses.into_iter().collect::<Vec<_>>();
        let global_constants = analyses
            .iter()
            .flat_map(|analysis| analysis.global_string_constants.iter())
            .fold(
                std::collections::HashMap::<&str, Vec<&str>>::new(),
                |mut constants, (name, value)| {
                    constants.entry(name).or_default().push(value);
                    constants
                },
            );
        Self {
            threaded_functions: analyses
                .iter()
                .flat_map(|analysis| analysis.threaded_functions.iter().cloned())
                .collect(),
            registered_signals: analyses
                .iter()
                .flat_map(|analysis| {
                    analysis.registered_signals.iter().cloned().chain(
                        analysis
                            .registered_signal_constants
                            .iter()
                            .flat_map(|name| {
                                // A file-level constant shadows a global one of the same name.
                                let local = analysis
                                    .string_constants
                                    .iter()
                                    .filter(|(local, _)| local == name)
                                    .map(|(_, value)| value.as_str())
                                    .collect::<Vec<_>>();
                                if local.is_empty() {
                                    global_constants
                                        .get(name.as_str())
                                        .cloned()
                                        .unwrap_or_default()
                                } else {
                                    local
                                }
                            })
                            .map(|value| value.to_string()),
                    )
                })
                .collect(),
            always_waiting_functions: always_waiting_functions(&analyses),
            emitted_signals: analyses
                .iter()
                .flat_map(|analysis| {
                    analysis
                        .signal_uses
                        .iter()
                        .filter(|use_| use_.kind == SignalUseKind::Emit)
                        .map(|use_| use_.name.clone())
                })
                .collect(),
            consumed_signals: analyses
                .iter()
                .flat_map(|analysis| {
                    analysis
                        .signal_uses
                        .iter()
                        .filter(|use_| use_.kind == SignalUseKind::Consume)
                        .map(|use_| use_.name.clone())
                })
                .collect(),
            registered_remote_functions: analyses
                .iter()
                .flat_map(|analysis| analysis.registered_remote_functions.iter().cloned())
                .collect(),
            function_signatures: analyses
                .iter()
                .flat_map(|analysis| analysis.function_signatures.iter().cloned())
                .collect(),
        }
    }

    fn signal_is_registered(&self, signal: &str, options: &LintOptions) -> bool {
        is_engine_signal(signal)
            || vanilla_signals::is_vanilla_signal(signal)
            || options.known_signals.contains(signal)
            || self.registered_signals.contains(signal)
    }

    pub fn diagnostics(&self, analysis: &Analysis) -> Vec<Diagnostic> {
        self.diagnostics_with_options(analysis, LintOptions::default())
    }

    pub fn diagnostics_with_options(
        &self,
        analysis: &Analysis,
        options: LintOptions,
    ) -> Vec<Diagnostic> {
        let mut diagnostics = analysis.local_diagnostics.clone();
        diagnostics.extend(
            analysis
                .candidates
                .iter()
                .filter(|candidate| {
                    self.threaded_functions.contains(&candidate.function)
                        && !candidate
                            .callees
                            .iter()
                            .any(|callee| self.always_waiting_functions.contains(callee))
                })
                .map(|candidate| Diagnostic {
                    range: candidate.range.clone(),
                    rule: THREADED_LOOP_RULE,
                    message: format!(
                        "loop in threaded function `{}` has no wait [{}]",
                        candidate.function, THREADED_LOOP_RULE
                    ),
                })
                .collect::<Vec<_>>(),
        );
        let mut reported_signals = HashSet::new();
        diagnostics.extend(analysis.signal_uses.iter().filter_map(|use_| {
            if self.signal_is_registered(&use_.name, &options)
                || !self.emitted_signals.contains(&use_.name)
                || !self.consumed_signals.contains(&use_.name)
                || !reported_signals.insert(use_.name.as_str())
            {
                return None;
            }
            Some(Diagnostic {
                range: use_.range.clone(),
                rule: UNREGISTERED_SIGNAL_RULE,
                message: format!(
                    "custom signal `{}` is used without RegisterSignal [{}]",
                    use_.name, UNREGISTERED_SIGNAL_RULE
                ),
            })
        }));
        diagnostics.extend(analysis.remote_calls.iter().filter_map(|call| {
            if !self.registered_remote_functions.contains(&call.name) {
                return None;
            }
            let signatures = self
                .function_signatures
                .iter()
                .filter(|signature| signature.name == call.name)
                .collect::<Vec<_>>();
            if signatures.is_empty()
                || signatures
                    .iter()
                    .any(|signature| signature.accepts(call.arguments))
            {
                return None;
            }
            Some(Diagnostic {
                range: call.range.clone(),
                rule: REMOTE_FUNCTION_CONTRACT_RULE,
                message: format!(
                    "remote call to `{}` passes {} arguments, but no implementation accepts them [{}]",
                    call.name, call.arguments, REMOTE_FUNCTION_CONTRACT_RULE
                ),
            })
        }));
        diagnostics.sort_by(|left, right| {
            left.range
                .start
                .cmp(&right.range.start)
                .then_with(|| left.range.end.cmp(&right.range.end))
                .then_with(|| left.rule.cmp(right.rule))
        });
        diagnostics.dedup();
        diagnostics.retain(|diagnostic| options.enables(diagnostic.rule));
        analysis.retain_unsuppressed(&mut diagnostics);
        diagnostics
    }

    /// Validates Northstar `Before` and `After` manifest callbacks against functions in the
    /// indexed Squirrel workspace. Invalid JSON is left to the manifest loader to report.
    pub fn manifest_diagnostics(&self, source: &str) -> Vec<Diagnostic> {
        manifest_callbacks(source)
            .into_iter()
            .filter(|callback| {
                !self
                    .function_signatures
                    .iter()
                    .any(|signature| signature.name == callback.name)
            })
            .map(|callback| Diagnostic {
                range: callback.range,
                rule: UNRESOLVED_MANIFEST_CALLBACK_RULE,
                message: format!(
                    "manifest callback `{}` does not resolve to a function [{}]",
                    callback.name, UNRESOLVED_MANIFEST_CALLBACK_RULE
                ),
            })
            .collect()
    }
}

impl Analysis {
    pub fn retain_unsuppressed(&self, diagnostics: &mut Vec<Diagnostic>) {
        diagnostics.retain(|diagnostic| {
            !self.suppressions.iter().any(|suppression| {
                suppression.range.contains(&diagnostic.range.start)
                    && suppression.rules.contains(diagnostic.rule)
            })
        });
    }
}

fn is_advisory_rule(rule: &str) -> bool {
    matches!(
        rule,
        ENTITY_USE_AFTER_YIELD_RULE | THREAD_IN_POLLING_LOOP_RULE
    )
}

/// Functions every definition of which suspends the calling thread, either directly or by
/// unconditionally calling another such function. Recursion without a wait does not count.
fn always_waiting_functions(analyses: &[&Analysis]) -> HashSet<String> {
    let mut summaries = std::collections::HashMap::<&str, Vec<&WaitSummary>>::new();
    for (name, summary) in analyses
        .iter()
        .flat_map(|analysis| analysis.wait_summaries.iter())
    {
        summaries.entry(name).or_default().push(summary);
    }
    let mut waiting = HashSet::new();
    loop {
        let newly_waiting = summaries
            .iter()
            .filter(|(name, _)| !waiting.contains(**name))
            .filter(|(_, summaries)| {
                summaries.iter().all(|summary| {
                    summary.waits
                        || summary
                            .callees
                            .iter()
                            .any(|callee| waiting.contains(callee.as_str()))
                })
            })
            .map(|(name, _)| name.to_string())
            .collect::<Vec<_>>();
        if newly_waiting.is_empty() {
            return waiting;
        }
        waiting.extend(newly_waiting);
    }
}

fn is_engine_signal(signal: &str) -> bool {
    signal == "OnDestroy"
}

fn manifest_callbacks(source: &str) -> Vec<ManifestCallback> {
    if serde_json::from_str::<serde_json::Value>(source).is_err() {
        return Vec::new();
    }

    let strings = json_strings(source);
    strings
        .windows(2)
        .filter_map(|pair| {
            let (key, key_range) = &pair[0];
            let (value, value_range) = &pair[1];
            if !matches!(key.as_str(), "Before" | "After")
                || source[key_range.end..value_range.start].trim() != ":"
            {
                return None;
            }
            Some(ManifestCallback {
                name: value.clone(),
                range: value_range.clone(),
            })
        })
        .collect()
}

fn json_strings(source: &str) -> Vec<(String, Range<usize>)> {
    let bytes = source.as_bytes();
    let mut strings = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'"' {
            index += 1;
            continue;
        }
        let start = index;
        index += 1;
        while index < bytes.len() {
            match bytes[index] {
                b'\\' => index = (index + 2).min(bytes.len()),
                b'"' => {
                    index += 1;
                    if let Ok(value) = serde_json::from_str::<String>(&source[start..index]) {
                        strings.push((value, start..index));
                    }
                    break;
                }
                _ => index += 1,
            }
        }
    }
    strings
}

pub fn analyze(source: &str) -> Result<Analysis, String> {
    let tokens = sqparse::tokenize(source, sqparse::Flavor::SquirrelRespawn)
        .map_err(|error| error.display(source, Some("Lexer error")).to_string())?;
    if sqfmt_lib::excessive_nesting(&tokens).is_some() {
        return Err(sqfmt_lib::nesting_error());
    }
    let ast = sqparse::parse(&tokens, sqparse::Flavor::SquirrelRespawn).map_err(|error| {
        error
            .display(source, &tokens, Some("Parse error"))
            .to_string()
    })?;
    let statements = ast.statements.iter().collect::<Vec<_>>();
    let tokens = tokens.iter().map(|item| &item.token).collect::<Vec<_>>();
    Ok(analyze_statements_with_tokens(source, &statements, &tokens))
}

pub fn is_valid_identifier(value: &str) -> bool {
    let Ok(tokens) = sqparse::tokenize(value, sqparse::Flavor::SquirrelRespawn) else {
        return false;
    };
    matches!(
        tokens.as_slice(),
        [item]
            if item.token.range == (0..value.len())
                && matches!(item.token.ty, sqparse::token::TokenType::Identifier(_))
    )
}

/// Collects the lint facts from statements that have already been parsed.
pub fn analyze_statements(statements: &[&Statement<'_>]) -> Analysis {
    let statements = shallow_statements(statements);
    let statements = statements.as_slice();
    let mut analysis = collect_analysis(statements);
    rules::analyze(None, statements, &mut analysis);
    analysis
}

/// The top-level statements shallow enough for the recursive passes; deeper ones are skipped.
pub(crate) fn shallow_statements<'a, 's>(
    statements: &[&'a Statement<'s>],
) -> Vec<&'a Statement<'s>> {
    statements
        .iter()
        .copied()
        .filter(|statement| !sqfmt_lib::exceeds_depth(&statement.ty, MAX_ANALYSIS_DEPTH))
        .collect()
}

fn collect_analysis(statements: &[&Statement<'_>]) -> Analysis {
    let mut analysis = Analysis::default();
    for statement in statements {
        visit_statement(statement, &mut analysis);
        // Only file-level constants are visible where another file registers a signal.
        match &statement.ty {
            StatementType::Const(constant) => {
                if let Some(constant) = string_constant(constant) {
                    analysis.string_constants.push(constant);
                }
            }
            StatementType::Global(global) => {
                if let GlobalDefinition::Const(constant) = &global.definition
                    && let Some(constant) = string_constant(constant)
                {
                    analysis.global_string_constants.push(constant);
                }
            }
            _ => {}
        }
    }
    analysis
}

/// Analyzes parsed statements and applies `// nolint: rule-id` directives found in `tokens`.
pub fn analyze_statements_with_tokens(
    source: &str,
    statements: &[&Statement<'_>],
    tokens: &[&Token<'_>],
) -> Analysis {
    let statements = shallow_statements(statements);
    let statements = statements.as_slice();
    let mut analysis = collect_analysis(statements);
    rules::analyze(Some(source), statements, &mut analysis);
    analysis.suppressions = lint_suppressions(source, tokens);
    analysis
}

fn lint_suppressions(source: &str, tokens: &[&Token<'_>]) -> Vec<Suppression> {
    let mut suppressions = Vec::new();
    for token in tokens {
        let comments = token
            .before_lines
            .iter()
            .flat_map(|line| line.comments.iter())
            .chain(token.comments.iter())
            .chain(token.new_line.iter().flat_map(|line| line.comments.iter()));
        for comment in comments {
            let Comment::SingleLine(value) = comment else {
                continue;
            };
            let Some(rule_list) = value.trim().strip_prefix("nolint:") else {
                continue;
            };
            let rules = rule_list
                .split(|character: char| character == ',' || character.is_whitespace())
                .filter(|rule| !rule.is_empty())
                .map(str::to_owned)
                .collect::<HashSet<_>>();
            if rules.is_empty() {
                continue;
            }

            let value_offset = value.as_ptr() as usize - source.as_ptr() as usize;
            let comment_offset = value_offset.saturating_sub(2);
            let line_start = source[..comment_offset]
                .rfind('\n')
                .map_or(0, |offset| offset + 1);
            let line_end = source[comment_offset..]
                .find('\n')
                .map_or(source.len(), |offset| comment_offset + offset);
            let range = if source[line_start..comment_offset].trim().is_empty() {
                next_code_line(source, line_end.saturating_add(1)).unwrap_or(line_start..line_end)
            } else {
                line_start..line_end
            };
            suppressions.push(Suppression { range, rules });
        }
    }
    suppressions
}

fn next_code_line(source: &str, mut start: usize) -> Option<Range<usize>> {
    let mut in_block_comment = false;
    while start < source.len() {
        let end = source[start..]
            .find('\n')
            .map_or(source.len(), |offset| start + offset);
        if line_has_code(&source[start..end], &mut in_block_comment) {
            return Some(start..end);
        }
        start = end.saturating_add(1);
    }
    None
}

fn line_has_code(line: &str, in_block_comment: &mut bool) -> bool {
    let mut remaining = line.trim_start();
    loop {
        if *in_block_comment {
            let Some(end) = remaining.find("*/") else {
                return false;
            };
            remaining = remaining[end + 2..].trim_start();
            *in_block_comment = false;
            continue;
        }
        if remaining.starts_with("//") || remaining.is_empty() {
            return false;
        }
        if let Some(after_start) = remaining.strip_prefix("/*") {
            remaining = after_start;
            *in_block_comment = true;
            continue;
        }
        return true;
    }
}

pub fn diagnostics(analyses: &[Analysis]) -> Vec<Vec<Diagnostic>> {
    diagnostics_with_options(analyses, LintOptions::default())
}

pub fn diagnostics_with_options(
    analyses: &[Analysis],
    options: LintOptions,
) -> Vec<Vec<Diagnostic>> {
    let workspace = Workspace::new(analyses);
    analyses
        .iter()
        .map(|analysis| workspace.diagnostics_with_options(analysis, options.clone()))
        .collect()
}

fn visit_statement(statement: &Statement<'_>, analysis: &mut Analysis) {
    visit_statement_type(&statement.ty, analysis);
}

fn visit_statement_type(statement: &StatementType<'_>, analysis: &mut Analysis) {
    match statement {
        StatementType::Block(block) => {
            for statement in &block.statements {
                visit_statement(statement, analysis);
            }
        }
        StatementType::If(statement) => match &statement.ty {
            IfStatementType::NoElse { body } => visit_statement_type(body, analysis),
            IfStatementType::Else {
                body, else_body, ..
            } => {
                visit_statement(body, analysis);
                visit_statement_type(else_body, analysis);
            }
        },
        StatementType::While(statement) => visit_statement_type(&statement.body, analysis),
        StatementType::DoWhile(statement) => visit_statement(&statement.body, analysis),
        StatementType::Switch(statement) => {
            for case in &statement.cases {
                for statement in &case.body {
                    visit_statement(statement, analysis);
                }
            }
        }
        StatementType::For(statement) => visit_statement_type(&statement.body, analysis),
        StatementType::Foreach(statement) => visit_statement_type(&statement.body, analysis),
        StatementType::ConstructorDefinition(statement) => {
            visit_function_definition(None, &statement.definition, analysis)
        }
        StatementType::FunctionDefinition(statement) => visit_function_definition(
            Some(statement.name.last_item.value),
            &statement.definition,
            analysis,
        ),
        StatementType::ClassDefinition(statement) => {
            visit_class_definition(&statement.definition, analysis)
        }
        StatementType::TryCatch(statement) => {
            visit_statement(&statement.body, analysis);
            visit_statement_type(&statement.catch_body, analysis);
        }
        StatementType::Thread(statement) => {
            record_thread_call(&statement.value, analysis);
        }
        StatementType::DelayThread(statement) => {
            record_thread_call(&statement.value, analysis);
        }
        StatementType::Global(statement) => {
            if let GlobalDefinition::Class(definition) = &statement.definition {
                visit_class_definition(&definition.definition, analysis);
            }
        }
        _ => {}
    }
}

fn string_constant(statement: &ConstDefinitionStatement<'_>) -> Option<(String, String)> {
    rules::string_literal(&statement.initializer.value)
        .map(|value| (statement.name.value.to_string(), value.to_string()))
}

fn visit_function_definition(
    name: Option<&str>,
    definition: &FunctionDefinition<'_>,
    analysis: &mut Analysis,
) {
    if let Some(name) = name {
        find_bad_loops(&definition.body, name, &mut analysis.candidates);
        let mut summary = WaitSummary::default();
        straight_line_wait(&definition.body, &mut summary);
        analysis.wait_summaries.push((name.to_string(), summary));
    }
    visit_statement_type(&definition.body, analysis);
}

fn visit_class_definition(definition: &ClassDefinition<'_>, analysis: &mut Analysis) {
    for member in &definition.members {
        match &member.slot {
            Slot::Constructor { definition, .. } => {
                visit_function_definition(None, definition, analysis)
            }
            Slot::Function {
                name, definition, ..
            } => visit_function_definition(Some(name.value), definition, analysis),
            _ => {}
        }
    }
}

fn record_thread_call(expression: &Expression<'_>, analysis: &mut Analysis) {
    if let Some(name) = called_function_name(expression) {
        analysis.threaded_functions.insert(name.to_string());
    }
}

fn find_bad_loops(statement: &StatementType<'_>, function: &str, candidates: &mut Vec<Candidate>) {
    match statement {
        StatementType::Block(block) => {
            for statement in &block.statements {
                find_bad_loops(&statement.ty, function, candidates);
            }
        }
        StatementType::If(statement) => match &statement.ty {
            IfStatementType::NoElse { body } => find_bad_loops(body, function, candidates),
            IfStatementType::Else {
                body, else_body, ..
            } => {
                find_bad_loops(&body.ty, function, candidates);
                find_bad_loops(else_body, function, candidates);
            }
        },
        StatementType::While(statement) => {
            if expression_truth(&statement.condition) == Some(true) {
                record_loop(statement.while_, &statement.body, function, candidates);
            }
            find_bad_loops(&statement.body, function, candidates);
        }
        StatementType::DoWhile(statement) => {
            if expression_truth(&statement.condition) == Some(true) {
                record_loop(statement.do_, &statement.body.ty, function, candidates);
            }
            find_bad_loops(&statement.body.ty, function, candidates);
        }
        StatementType::For(statement) => {
            if statement
                .condition
                .as_ref()
                .is_none_or(|condition| expression_truth(condition) == Some(true))
            {
                record_loop(statement.for_, &statement.body, function, candidates);
            }
            find_bad_loops(&statement.body, function, candidates);
        }
        StatementType::Foreach(statement) => {
            find_bad_loops(&statement.body, function, candidates);
        }
        StatementType::Switch(statement) => {
            for case in &statement.cases {
                for statement in &case.body {
                    find_bad_loops(&statement.ty, function, candidates);
                }
            }
        }
        StatementType::TryCatch(statement) => {
            find_bad_loops(&statement.body.ty, function, candidates);
            find_bad_loops(&statement.catch_body, function, candidates);
        }
        StatementType::ConstructorDefinition(_)
        | StatementType::FunctionDefinition(_)
        | StatementType::ClassDefinition(_) => {}
        _ => {}
    }
}

fn record_loop(
    token: &Token<'_>,
    body: &StatementType<'_>,
    function: &str,
    candidates: &mut Vec<Candidate>,
) {
    if !contains_reachable_wait(body) && !contains_reachable_exit(body, true) {
        let mut summary = WaitSummary::default();
        straight_line_wait(body, &mut summary);
        candidates.push(Candidate {
            function: function.to_string(),
            range: token.range.clone(),
            callees: summary.callees,
        });
    }
}

/// Reads a body's leading straight-line statements: those every run executes before reaching
/// any branch, loop, `continue`, `return` or other compound statement. Records whether one of them
/// waits, and the plain function names they call before that. Returns whether the walk got past
/// the whole statement.
fn straight_line_wait(statement: &StatementType<'_>, summary: &mut WaitSummary) -> bool {
    match statement {
        StatementType::Block(block) => block
            .statements
            .iter()
            .all(|statement| straight_line_wait(&statement.ty, summary)),
        StatementType::Wait(_)
        | StatementType::WaitThread(_)
        | StatementType::WaitThreadSolo(_) => {
            summary.waits = true;
            false
        }
        StatementType::Expression(statement) => {
            if is_wait_call(&statement.value) {
                summary.waits = true;
                return false;
            }
            if expression_contains_wait(&statement.value) {
                // It may wait, such as behind `&&`; nothing after it is certain either way.
                return false;
            }
            if let Expression::Call(call) = &*statement.value
                && let Expression::Var(_) | Expression::RootVar(_) = &*call.function
                && let Some(name) = called_expression_name(&call.function)
            {
                summary.callees.push(name.to_string());
            }
            true
        }
        StatementType::VarDefinition(statement) => {
            let initializers = statement
                .definitions
                .items
                .iter()
                .map(|(definition, _)| definition)
                .chain([&*statement.definitions.last_item])
                .filter_map(|definition| definition.initializer.as_ref());
            for initializer in initializers {
                if is_wait_call(&initializer.value) {
                    summary.waits = true;
                    return false;
                }
                if expression_contains_wait(&initializer.value) {
                    return false;
                }
            }
            true
        }
        StatementType::Empty(_) | StatementType::Const(_) => true,
        _ => false,
    }
}

/// A call that always runs and waits: `Wait...()` or `FlagWait...()`, possibly parenthesized.
fn is_wait_call(expression: &Expression<'_>) -> bool {
    match expression {
        Expression::Parens(expression) => is_wait_call(&expression.value),
        Expression::Call(call) => called_expression_name(&call.function)
            .is_some_and(|name| name.starts_with("Wait") || name.starts_with("FlagWait")),
        _ => false,
    }
}

fn contains_reachable_exit(statement: &StatementType<'_>, break_exits: bool) -> bool {
    match statement {
        StatementType::Break(_) => break_exits,
        StatementType::Return(_) => true,
        StatementType::Block(block) => {
            for statement in &block.statements {
                if contains_reachable_exit(&statement.ty, break_exits) {
                    return true;
                }
                if always_exits(&statement.ty) {
                    break;
                }
            }
            false
        }
        StatementType::If(statement) => {
            match (&statement.ty, expression_truth(&statement.condition)) {
                (IfStatementType::NoElse { body }, Some(true)) => {
                    contains_reachable_exit(body, break_exits)
                }
                (IfStatementType::NoElse { .. }, Some(false)) => false,
                (IfStatementType::NoElse { body }, None) => {
                    contains_reachable_exit(body, break_exits)
                }
                (IfStatementType::Else { body, .. }, Some(true)) => {
                    contains_reachable_exit(&body.ty, break_exits)
                }
                (IfStatementType::Else { else_body, .. }, Some(false)) => {
                    contains_reachable_exit(else_body, break_exits)
                }
                (
                    IfStatementType::Else {
                        body, else_body, ..
                    },
                    None,
                ) => {
                    contains_reachable_exit(&body.ty, break_exits)
                        || contains_reachable_exit(else_body, break_exits)
                }
            }
        }
        StatementType::TryCatch(statement) => {
            contains_reachable_exit(&statement.body.ty, break_exits)
                || contains_reachable_exit(&statement.catch_body, break_exits)
        }
        // Breaks inside these constructs do not target the outer loop, but returns still exit it.
        StatementType::While(statement) => contains_reachable_exit(&statement.body, false),
        StatementType::DoWhile(statement) => contains_reachable_exit(&statement.body.ty, false),
        StatementType::Switch(statement) => statement.cases.iter().any(|case| {
            case.body
                .iter()
                .any(|statement| contains_reachable_exit(&statement.ty, false))
        }),
        StatementType::For(statement) => contains_reachable_exit(&statement.body, false),
        StatementType::Foreach(statement) => contains_reachable_exit(&statement.body, false),
        StatementType::ConstructorDefinition(_)
        | StatementType::FunctionDefinition(_)
        | StatementType::ClassDefinition(_) => false,
        _ => false,
    }
}

fn always_exits(statement: &StatementType<'_>) -> bool {
    match statement {
        StatementType::Break(_)
        | StatementType::Continue(_)
        | StatementType::Return(_)
        | StatementType::Throw(_) => true,
        StatementType::Block(block) => block
            .statements
            .iter()
            .any(|statement| always_exits(&statement.ty)),
        StatementType::If(statement) => {
            match (&statement.ty, expression_truth(&statement.condition)) {
                (IfStatementType::NoElse { body }, Some(true)) => always_exits(body),
                (IfStatementType::Else { body, .. }, Some(true)) => always_exits(&body.ty),
                (IfStatementType::Else { else_body, .. }, Some(false)) => always_exits(else_body),
                (
                    IfStatementType::Else {
                        body, else_body, ..
                    },
                    None,
                ) => always_exits(&body.ty) && always_exits(else_body),
                _ => false,
            }
        }
        StatementType::While(statement) => {
            expression_truth(&statement.condition) == Some(true)
                && !contains_reachable_exit(&statement.body, true)
        }
        StatementType::DoWhile(statement) => {
            expression_truth(&statement.condition) == Some(true)
                && !contains_reachable_exit(&statement.body.ty, true)
        }
        StatementType::For(statement) => {
            statement
                .condition
                .as_ref()
                .is_none_or(|condition| expression_truth(condition) == Some(true))
                && !contains_reachable_exit(&statement.body, true)
        }
        _ => false,
    }
}

fn expression_truth(expression: &Expression<'_>) -> Option<bool> {
    match expression {
        Expression::Var(variable) => match variable.name.value {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        Expression::Literal(expression) => match expression.literal {
            LiteralToken::Int(value, _) => Some(value != 0),
            LiteralToken::Float(value) => Some(value != 0.0),
            _ => None,
        },
        Expression::Parens(expression) => expression_truth(&expression.value),
        Expression::Prefix(expression) => match expression.operator {
            sqparse::ast::PrefixOperator::LogicalNot(_) => {
                expression_truth(&expression.value).map(|value| !value)
            }
            _ => None,
        },
        _ => None,
    }
}

fn contains_reachable_wait(statement: &StatementType<'_>) -> bool {
    match statement {
        StatementType::Wait(_)
        | StatementType::WaitThread(_)
        | StatementType::WaitThreadSolo(_) => true,
        StatementType::Block(block) => statements_contain_reachable_wait(&block.statements),
        StatementType::If(statement) => {
            if expression_contains_wait(&statement.condition) {
                return true;
            }
            match (&statement.ty, expression_truth(&statement.condition)) {
                (IfStatementType::NoElse { body }, Some(true)) => contains_reachable_wait(body),
                (IfStatementType::NoElse { .. }, Some(false)) => false,
                (IfStatementType::NoElse { body }, None) => contains_reachable_wait(body),
                (IfStatementType::Else { body, .. }, Some(true)) => {
                    contains_reachable_wait(&body.ty)
                }
                (IfStatementType::Else { else_body, .. }, Some(false)) => {
                    contains_reachable_wait(else_body)
                }
                (
                    IfStatementType::Else {
                        body, else_body, ..
                    },
                    None,
                ) => contains_reachable_wait(&body.ty) || contains_reachable_wait(else_body),
            }
        }
        StatementType::While(statement) => {
            expression_contains_wait(&statement.condition)
                || expression_truth(&statement.condition) != Some(false)
                    && contains_reachable_wait(&statement.body)
        }
        StatementType::DoWhile(statement) => {
            contains_reachable_wait(&statement.body.ty)
                || expression_contains_wait(&statement.condition)
        }
        StatementType::Switch(statement) => {
            expression_contains_wait(&statement.condition)
                || statement
                    .cases
                    .iter()
                    .any(|case| statements_contain_reachable_wait(&case.body))
        }
        StatementType::For(statement) => {
            statement
                .condition
                .as_ref()
                .is_some_and(|condition| expression_contains_wait(condition))
                || statement
                    .condition
                    .as_ref()
                    .is_none_or(|condition| expression_truth(condition) != Some(false))
                    && contains_reachable_wait(&statement.body)
        }
        StatementType::Foreach(statement) => {
            expression_contains_wait(&statement.array) || contains_reachable_wait(&statement.body)
        }
        StatementType::Return(statement) => statement
            .value
            .as_ref()
            .is_some_and(|value| expression_contains_wait(value)),
        StatementType::Yield(statement) => statement
            .value
            .as_ref()
            .is_some_and(|value| expression_contains_wait(value)),
        StatementType::VarDefinition(statement) => var_definition_contains_wait(statement),
        StatementType::TryCatch(statement) => {
            contains_reachable_wait(&statement.body.ty)
                || contains_reachable_wait(&statement.catch_body)
        }
        StatementType::Throw(statement) => expression_contains_wait(&statement.value),
        StatementType::Const(statement) => expression_contains_wait(&statement.initializer.value),
        StatementType::Expression(statement) => expression_contains_wait(&statement.value),
        StatementType::Thread(statement) => expression_contains_wait(&statement.value),
        StatementType::DelayThread(statement) => {
            expression_contains_wait(&statement.duration)
                || expression_contains_wait(&statement.value)
        }
        _ => false,
    }
}

fn statements_contain_reachable_wait(statements: &[Statement<'_>]) -> bool {
    for statement in statements {
        if contains_reachable_wait(&statement.ty) {
            return true;
        }
        if always_exits(&statement.ty) {
            break;
        }
    }
    false
}

fn var_definition_contains_wait(definition: &VarDefinitionStatement<'_>) -> bool {
    definition.definitions.items.iter().any(|(definition, _)| {
        definition
            .initializer
            .as_ref()
            .is_some_and(|initializer| expression_contains_wait(&initializer.value))
    }) || definition
        .definitions
        .last_item
        .initializer
        .as_ref()
        .is_some_and(|initializer| expression_contains_wait(&initializer.value))
}

fn expression_contains_wait(expression: &Expression<'_>) -> bool {
    match expression {
        Expression::Call(expression) => {
            called_expression_name(&expression.function)
                .is_some_and(|name| name.starts_with("Wait") || name.starts_with("FlagWait"))
                || expression_contains_wait(&expression.function)
                || expression
                    .arguments
                    .iter()
                    .any(|argument| expression_contains_wait(&argument.value))
        }
        Expression::Parens(expression) => expression_contains_wait(&expression.value),
        Expression::Index(expression) => {
            expression_contains_wait(&expression.base)
                || expression_contains_wait(&expression.index)
        }
        Expression::Property(expression) => expression_contains_wait(&expression.base),
        Expression::Ternary(expression) => {
            expression_contains_wait(&expression.condition)
                || expression_contains_wait(&expression.true_value)
                || expression_contains_wait(&expression.false_value)
        }
        Expression::Binary(expression) => {
            expression_contains_wait(&expression.left)
                || expression_contains_wait(&expression.right)
        }
        Expression::Prefix(expression) => expression_contains_wait(&expression.value),
        Expression::Postfix(expression) => expression_contains_wait(&expression.value),
        Expression::Comma(expression) => {
            expression
                .values
                .items
                .iter()
                .any(|(value, _)| expression_contains_wait(value))
                || expression_contains_wait(&expression.values.last_item)
        }
        Expression::Table(expression) => expression.slots.iter().any(|slot| match &slot.ty {
            TableSlotType::Slot(Slot::Property { initializer, .. }) => {
                expression_contains_wait(&initializer.value)
            }
            TableSlotType::Slot(Slot::ComputedProperty {
                name, initializer, ..
            }) => expression_contains_wait(name) || expression_contains_wait(&initializer.value),
            TableSlotType::JsonProperty { value, .. } => expression_contains_wait(value),
            TableSlotType::Slot(Slot::Constructor { .. } | Slot::Function { .. }) => false,
        }),
        Expression::Array(expression) => expression
            .values
            .iter()
            .any(|value| expression_contains_wait(&value.value)),
        Expression::Lambda(_) => false,
        Expression::Delegate(expression) => {
            expression_contains_wait(&expression.parent)
                || expression_contains_wait(&expression.value)
        }
        Expression::Vector(expression) => {
            expression_contains_wait(&expression.x)
                || expression_contains_wait(&expression.y)
                || expression_contains_wait(&expression.z)
        }
        Expression::Expect(expression) => expression_contains_wait(&expression.value),
        Expression::Literal(_)
        | Expression::Var(_)
        | Expression::RootVar(_)
        | Expression::Class(_)
        | Expression::Function(_) => false,
    }
}

fn called_function_name<'s>(expression: &Expression<'s>) -> Option<&'s str> {
    match expression {
        Expression::Call(call) => called_expression_name(&call.function),
        _ => None,
    }
}

fn called_expression_name<'s>(expression: &Expression<'s>) -> Option<&'s str> {
    match expression {
        Expression::Var(variable) => Some(variable.name.value),
        Expression::RootVar(variable) => Some(variable.name.value),
        Expression::Property(property) => match &property.property {
            sqparse::ast::MethodIdentifier::Identifier(identifier) => Some(identifier.value),
            sqparse::ast::MethodIdentifier::Constructor(_) => None,
        },
        Expression::Parens(expression) => called_expression_name(&expression.value),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DUPLICATE_SWITCH_CASE_RULE, Diagnostic, EMPTY_ELSE_RULE, ENTITY_USE_AFTER_YIELD_RULE,
        LintOptions, NO_EFFECT_EXPRESSION_RULE, RULES, THREAD_IN_POLLING_LOOP_RULE,
        UNREACHABLE_CODE_RULE, WAIT_ZERO_RULE, analyze, diagnostics, diagnostics_with_options,
    };

    fn lint(sources: &[&str]) -> Vec<String> {
        let analyses: Vec<_> = sources
            .iter()
            .map(|source| analyze(source).unwrap())
            .collect();
        diagnostics_with_options(
            &analyses,
            LintOptions {
                advisory: true,
                ..Default::default()
            },
        )
        .into_iter()
        .flatten()
        .map(|diagnostic| diagnostic.message)
        .collect()
    }

    #[test]
    fn rule_list_matches_documented_rules() {
        let mut documented = include_str!("../../docs/linter.md")
            .lines()
            .filter_map(|line| line.strip_prefix("### `")?.strip_suffix('`'))
            .collect::<Vec<_>>();
        let mut rules = RULES.to_vec();
        documented.sort_unstable();
        rules.sort_unstable();
        assert_eq!(rules, documented);
    }

    #[test]
    fn reports_unknown_rule_selectors() {
        let options = LintOptions {
            select: Some(["ALL".to_string(), "wait-zero".to_string()].into()),
            extend_select: ["unused-variabel".to_string()].into(),
            extend_ignore: ["no-such-rule".to_string(), "empty-else".to_string()].into(),
            ..LintOptions::default()
        };

        assert_eq!(
            options.unknown_selectors(),
            vec!["no-such-rule", "unused-variabel"]
        );
    }

    #[test]
    fn advisory_rules_are_opt_in() {
        let source = r#"
void function Poll( entity ent ) {
	while ( true ) {
		thread Update()
		WaitFrame()
		ent.Show()
	}
}
"#;
        let analyses = [analyze(source).unwrap()];

        assert!(diagnostics(&analyses)[0].is_empty());
        let diagnostics = diagnostics_with_options(
            &analyses,
            LintOptions {
                advisory: true,
                ..Default::default()
            },
        )[0]
        .iter()
        .map(|diagnostic| (diagnostic.rule, &source[diagnostic.range.clone()]))
        .collect::<Vec<_>>();
        assert_eq!(
            diagnostics,
            vec![
                ("thread-spawned-inside-polling-loop", "thread"),
                ("entity-use-after-yield", "ent"),
            ]
        );
    }

    #[test]
    fn lint_options_select_extend_and_ignore_rules() {
        let source = r#"
void function Poll( entity ent ) {
	wait 0
	while ( true ) {
		thread Update()
		WaitFrame()
		ent.Show()
	}
}
"#;
        let analyses = [analyze(source).unwrap()];
        let selected = diagnostics_with_options(
            &analyses,
            LintOptions {
                select: Some([THREAD_IN_POLLING_LOOP_RULE.to_string()].into()),
                ..Default::default()
            },
        )[0]
        .iter()
        .map(|diagnostic| diagnostic.rule)
        .collect::<Vec<_>>();
        assert_eq!(selected, [THREAD_IN_POLLING_LOOP_RULE]);

        let extended = diagnostics_with_options(
            &analyses,
            LintOptions {
                extend_select: [ENTITY_USE_AFTER_YIELD_RULE.to_string()].into(),
                extend_ignore: [WAIT_ZERO_RULE.to_string()].into(),
                ..Default::default()
            },
        )[0]
        .iter()
        .map(|diagnostic| diagnostic.rule)
        .collect::<Vec<_>>();
        assert_eq!(extended, [ENTITY_USE_AFTER_YIELD_RULE]);
    }

    #[test]
    fn all_selector_enables_advisory_rules_and_respects_ignores() {
        let options = LintOptions {
            select: Some(["ALL".to_string()].into()),
            extend_ignore: [ENTITY_USE_AFTER_YIELD_RULE.to_string()].into(),
            ..Default::default()
        };

        assert!(options.enables(WAIT_ZERO_RULE));
        assert!(options.enables(THREAD_IN_POLLING_LOOP_RULE));
        assert!(!options.enables(ENTITY_USE_AFTER_YIELD_RULE));
    }

    #[test]
    fn reports_comment_free_empty_else_branch() {
        assert_diagnostics(
            &[
                "void function Example(bool ready) { if (ready) { Work() } else {} }",
                "void function Documented(bool ready) { if (ready) { Work() } else { // Intentionally ignored.\n} }",
            ],
            LintOptions::default(),
            &[(EMPTY_ELSE_RULE, 0, "else")],
        );
    }

    #[test]
    fn reports_first_statement_in_each_unreachable_region() {
        assert_diagnostics(
            &[
                "void function Example(bool stop) { if (stop) { return; unreachable; Nested() } return; Final() }",
                "void function Sentinel() { unreachable; AfterSentinel() }",
                "void function Constant() { if (true) return; AfterConstant() }",
                "void function Commented() { return; /*\n#else\n*/ AfterComment() }",
            ],
            LintOptions::default(),
            &[
                (UNREACHABLE_CODE_RULE, 0, "Nested()"),
                (UNREACHABLE_CODE_RULE, 0, "Final()"),
                (UNREACHABLE_CODE_RULE, 1, "AfterSentinel()"),
                (UNREACHABLE_CODE_RULE, 2, "AfterConstant()"),
                (UNREACHABLE_CODE_RULE, 3, "AfterComment()"),
            ],
        );
    }

    #[test]
    fn does_not_carry_unreachable_flow_across_conditional_directives() {
        assert_diagnostics(
            &[
                "void function Example() {\n#if SERVER\nreturn\n#else\nWork()\n#endif\nFinal()\n}",
                "void function Aliases() {\n#ifdef SERVER\nreturn\n#elif CLIENT\nWork()\n#endif\nFinal()\n}",
            ],
            LintOptions::default(),
            &[],
        );
    }

    #[test]
    fn reports_duplicate_literal_and_default_switch_cases() {
        assert_diagnostics(
            &[
                "void function Example(int value) { switch (value) { case 1: break; case 0x1: break; default: break; default: break; case VALUE: break; case VALUE: break; case (2): break; case 2: break; case -1: break; case -0x1: break; case \"x\": break; case @\"x\": break } }",
                "void function Conditional(int value) { switch (value) {\n#if SERVER\ncase 1: break; default: break;\n#else\ncase 1: break; default: break;\n#endif\n} }",
                "void function Commented(int value) { switch (value) { case 3: break; /*\n#else\n*/ case 3: break } }",
            ],
            LintOptions::default(),
            &[
                (DUPLICATE_SWITCH_CASE_RULE, 0, "case"),
                (DUPLICATE_SWITCH_CASE_RULE, 0, "default"),
                (DUPLICATE_SWITCH_CASE_RULE, 0, "case"),
                (DUPLICATE_SWITCH_CASE_RULE, 0, "case"),
                (DUPLICATE_SWITCH_CASE_RULE, 0, "case"),
                (DUPLICATE_SWITCH_CASE_RULE, 2, "case"),
            ],
        );
    }

    #[test]
    fn reports_only_expression_statements_with_no_visible_effect() {
        assert_diagnostics(
            &[
                "void function Example(int value, table object) { value; object.member; object[\"member\"]; 1 + 2; Work(); value = 2; value++; delete object.member; clone object; <1, 2, 3>; expect int(value); unreachable }",
            ],
            LintOptions::default(),
            &[
                (NO_EFFECT_EXPRESSION_RULE, 0, "value"),
                (NO_EFFECT_EXPRESSION_RULE, 0, "1 + 2"),
            ],
        );
    }

    fn lint_rules(sources: &[&str]) -> Vec<&'static str> {
        let analyses: Vec<_> = sources
            .iter()
            .map(|source| analyze(source).unwrap())
            .collect();
        diagnostics_with_options(
            &analyses,
            LintOptions {
                advisory: true,
                ..Default::default()
            },
        )
        .into_iter()
        .flatten()
        .map(|diagnostic| diagnostic.rule)
        .collect()
    }

    fn assert_diagnostics(
        sources: &[&str],
        options: LintOptions,
        expected: &[(&str, usize, &str)],
    ) {
        let analyses: Vec<_> = sources
            .iter()
            .map(|source| analyze(source).unwrap())
            .collect();
        let actual = diagnostics_with_options(&analyses, options)
            .into_iter()
            .enumerate()
            .flat_map(|(file, diagnostics)| {
                diagnostics.into_iter().map(move |diagnostic: Diagnostic| {
                    (diagnostic.rule, file, &sources[file][diagnostic.range])
                })
            })
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }

    #[test]
    fn trailing_nolint_suppresses_named_rules_on_its_line() {
        let rules = lint_rules(&[r#"
void function Poll() {
	wait 0 // nolint: unsafe-array-index, wait-zero
	wait 0 // nolint: unsafe-array-index
}
"#]);

        assert_eq!(rules, vec!["wait-zero"]);
    }

    #[test]
    fn standalone_nolint_suppresses_the_next_code_line() {
        let rules = lint_rules(&[r#"
void function Poll() {
	// nolint: wait-zero
	// This explanation is not the suppressed line.

	wait 0
	wait 0
}
"#]);

        assert_eq!(rules, vec!["wait-zero"]);
    }

    #[test]
    fn standalone_nolint_skips_block_comment_lines() {
        let rules = lint_rules(&[r#"
void function Poll() {
	// nolint: wait-zero
	/* The caller intentionally wants no frame delay.
	 * Keep this explanation beside the exception. */
	wait 0
	wait 0
}
"#]);

        assert_eq!(rules, vec!["wait-zero"]);
    }

    #[test]
    fn reports_infinite_loop_without_wait_in_threaded_function() {
        let source = r#"
thread Poll()

void function Poll() {
	while ( true ) {
		DoWork()
	}
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("threaded-loop-without-wait", 0, "while")],
        );
    }

    #[test]
    fn accepts_threaded_loop_with_end_condition() {
        let messages = lint(&[r#"
thread Poll()

void function Poll() {
	while ( !IsFinished() ) {
		DoWork()
	}
}
"#]);

        assert!(messages.is_empty());
    }

    #[test]
    fn accepts_infinite_threaded_loop_with_reachable_break() {
        let messages = lint(&[r#"
thread Poll()

void function Poll() {
	for ( ;; ) {
		if ( IsFinished() )
			break
		DoWork()
	}
}
"#]);

        assert!(messages.is_empty());
    }

    #[test]
    fn accepts_infinite_threaded_loop_with_reachable_return() {
        let messages = lint(&[r#"
thread Poll()

void function Poll() {
	while ( true ) {
		if ( IsFinished() )
			return
		DoWork()
	}
}
"#]);

        assert!(messages.is_empty());
    }

    #[test]
    fn rejects_infinite_threaded_loop_with_unreachable_break() {
        let source = r#"
thread Poll()

void function Poll() {
	while ( 1 ) {
		continue
		break
	}
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[
                ("threaded-loop-without-wait", 0, "while"),
                ("unreachable-code", 0, "break"),
            ],
        );
    }

    #[test]
    fn rejects_break_in_constant_false_branch() {
        let source = r#"
thread Poll()

void function Poll() {
	do {
		if ( false )
			break
		DoWork()
	} while ( true )
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("threaded-loop-without-wait", 0, "do")],
        );
    }

    #[test]
    fn rejects_unreachable_wait() {
        let source = r#"
thread Poll()

void function Poll() {
	while ( true ) {
		continue
		WaitFrame()
	}
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[
                ("threaded-loop-without-wait", 0, "while"),
                ("unreachable-code", 0, "WaitFrame()"),
            ],
        );
    }

    #[test]
    fn rejects_break_after_nested_infinite_loop() {
        let source = r#"
thread Poll()

void function Poll() {
	while ( true ) {
		while ( true ) {
			DoWork()
		}
		break
	}
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[
                ("threaded-loop-without-wait", 0, "while"),
                ("threaded-loop-without-wait", 0, "while"),
            ],
        );
    }

    #[test]
    fn accepts_threaded_loop_with_wait_call() {
        let messages = lint(&[r#"
thread Poll()

void function Poll() {
	while ( true ) {
		DoWork()
		WaitFrame()
	}
}
"#]);

        assert!(messages.is_empty());
    }

    #[test]
    fn accepts_threaded_loop_with_flag_wait_call() {
        let messages = lint(&[r#"
thread Poll( "ready" )

void function Poll( string flag ) {
	while ( true ) {
		FlagWait( flag )
		FlagWaitClear( flag )
	}
}
"#]);

        assert!(messages.is_empty());
    }

    #[test]
    fn accepts_threaded_loop_with_wait_statement() {
        let messages = lint(&[r#"
thread Poll()

void function Poll() {
	while ( true ) {
		wait 0.1
	}
}
"#]);

        assert!(messages.is_empty());
    }

    #[test]
    fn ignores_non_threaded_function() {
        let messages = lint(&[r#"
void function Poll() {
	while ( true ) {
		DoWork()
	}
}
"#]);

        assert!(messages.is_empty());
    }

    #[test]
    fn matches_thread_call_across_files() {
        let sources = [
            "thread Poll()\n",
            r#"
void function Poll() {
	for ( ;; ) {
		DoWork()
	}
}
"#,
        ];
        assert_diagnostics(
            &sources,
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("threaded-loop-without-wait", 1, "for")],
        );
    }

    #[test]
    fn accepts_threaded_loop_calling_function_that_always_waits() {
        let messages = lint(&[
            r#"
thread Poll()

void function Poll() {
	while ( true ) {
		Tick()
	}
}
"#,
            r#"
void function Tick() {
	Pause()
}

void function Pause() {
	WaitFrame()
}
"#,
        ]);

        assert!(messages.is_empty(), "{messages:?}");
    }

    #[test]
    fn reports_threaded_loop_calling_function_that_may_return_early() {
        let messages = lint(&[r#"
thread Poll()

void function Poll() {
	while ( true ) {
		Tick()
	}
}

void function Tick() {
	if ( IsReady() )
		return
	Recurse()
}

void function Recurse() {
	Recurse()
}
"#]);

        assert_eq!(messages.len(), 1, "{messages:?}");
    }

    #[test]
    fn calls_that_only_may_wait_do_not_count() {
        for body in [
            // A conditional wait does not make the callee always wait.
            "while ( true ) {\n\t\tMaybe( false )\n\t}",
            // `continue` can skip the waiting call.
            "while ( true ) {\n\t\tif ( skip )\n\t\t\tcontinue\n\t\tPause()\n\t}",
            // A short-circuited wait does not always run.
            "while ( true ) {\n\t\tShortCircuit()\n\t}",
            // A method call is not the global function of the same name.
            "local t = { Pause = function() {} }\n\twhile ( true ) {\n\t\tt.Pause()\n\t}",
        ] {
            let messages = lint(&[&format!(
                r#"
thread Poll()

void function Poll() {{
	{body}
}}

void function Maybe( bool yes ) {{
	if ( yes )
		wait 1
}}

void function Pause() {{
	WaitFrame()
}}

void function ShortCircuit() {{
	bool ready = false && WaitReady()
}}
"#
            )]);
            assert_eq!(messages.len(), 1, "{body}: {messages:?}");
        }
    }

    #[test]
    fn wait_in_nested_function_does_not_count() {
        let source = r#"
thread Poll()

void function Poll() {
	while ( true ) {
		void function Later() {
			WaitFrame()
		}
	}
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("threaded-loop-without-wait", 0, "while")],
        );
    }

    #[test]
    fn reports_wait_zero() {
        let source = "void function Poll() { wait 0 }";
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("wait-zero", 0, "0")],
        );
    }

    #[test]
    fn reports_unchecked_encoded_ehandle() {
        let source = r#"
void function Show( int handle ) {
	entity ent = GetEntityFromEncodedEHandle( handle )
	ent.Show()
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("unchecked-encoded-ehandle", 0, "ent")],
        );
    }

    #[test]
    fn accepts_encoded_ehandle_after_validity_guard() {
        let rules = lint_rules(&[r#"
void function Show( int handle ) {
	entity ent = GetEntityFromEncodedEHandle( handle )
	if ( !IsValid( ent ) )
		return
	ent.Show()
}
"#]);

        assert!(!rules.contains(&"unchecked-encoded-ehandle"));
    }

    #[test]
    fn ignores_entity_that_is_only_possibly_invalid() {
        let rules = lint_rules(&[r#"
void function Show( entity ornull ent ) {
	if ( ent != null )
		ent.Show()
}
"#]);

        assert!(!rules.contains(&"invalid-entity-use"));
    }

    #[test]
    fn reports_entity_known_to_be_invalid() {
        let source = r#"
void function Show() {
	entity ornull ent = null
	ent.Show()
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("invalid-entity-use", 0, "ent")],
        );
    }

    #[test]
    fn reports_entity_in_failed_validity_branch() {
        let source = r#"
void function Show( entity ornull ent ) {
	if ( !IsValid( ent ) )
		ent.Show()
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("invalid-entity-use", 0, "ent")],
        );
    }

    #[test]
    fn dead_entity_is_not_assumed_invalid() {
        let rules = lint_rules(&[r#"
void function Respawn( entity player ) {
	if ( !IsAlive( player ) )
		player.RespawnPlayer( null )
}
"#]);

        assert!(!rules.contains(&"invalid-entity-use"));
    }

    #[test]
    fn short_circuit_truthiness_does_not_report_unreachable_null_use() {
        let rules = lint_rules(&[r#"
entity function Select( array<entity> players ) {
	entity selected
	foreach ( player in players ) {
		if ( !selected || player.GetTeam() > selected.GetTeam() )
			selected = player
	}
	return selected
}
"#]);

        assert!(!rules.contains(&"invalid-entity-use"));
    }

    #[test]
    fn reports_entity_use_after_destroy() {
        let source = r#"
void function Show( entity ent ) {
	ent.Destroy()
	ent.Show()
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("invalid-entity-use", 0, "ent")],
        );
    }

    #[test]
    fn reports_entity_use_after_yield() {
        let source = r#"
void function Show( entity ent ) {
	WaitFrame()
	ent.Show()
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("entity-use-after-yield", 0, "ent")],
        );
    }

    #[test]
    fn accepts_entity_use_after_yield_with_destroy_signal() {
        let rules = lint_rules(&[r#"
void function Show( entity ent ) {
	ent.EndSignal( "OnDestroy" )
	WaitFrame()
	ent.Show()
}
"#]);

        assert!(!rules.contains(&"entity-use-after-yield"));
    }

    #[test]
    fn reports_find_result_used_as_array_index() {
        let source = r#"
string function Lookup( array<string> values, string wanted ) {
	int index = values.find( wanted )
	return values[index]
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("unsafe-array-index", 0, "[index]")],
        );
    }

    #[test]
    fn accepts_checked_find_result_as_array_index() {
        let rules = lint_rules(&[r#"
string function Lookup( array<string> values, string wanted ) {
	int index = values.find( wanted )
	if ( index == -1 )
		return ""
	return values[index]
}
"#]);

        assert!(!rules.contains(&"unsafe-array-index"));
    }

    #[test]
    fn reports_find_used_as_boolean() {
        let source = r#"
bool function Contains( array<string> values, string wanted ) {
	if ( values.find( wanted ) )
		return true
	return false
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("find-used-as-boolean", 0, "values.find( wanted )")],
        );
    }

    #[test]
    fn reports_thread_spawned_inside_polling_loop() {
        let source = r#"
void function Poll() {
	while ( true ) {
		thread Update()
		WaitFrame()
	}
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("thread-spawned-inside-polling-loop", 0, "thread")],
        );
    }

    #[test]
    fn reports_custom_signal_used_without_registration() {
        let sources = [
            r#"void function Send( entity ent ) { Signal( ent, "CustomDone" ) }"#,
            r#"void function Receive( entity ent ) { WaitSignal( ent, "CustomDone" ) }"#,
        ];
        assert_diagnostics(
            &sources,
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[
                ("unregistered-signal", 0, "\"CustomDone\""),
                ("unregistered-signal", 1, "\"CustomDone\""),
            ],
        );
    }

    #[test]
    fn accepts_registered_custom_signal() {
        let rules = lint_rules(&[
            r#"void function Init() { RegisterSignal( "CustomDone" ) }"#,
            r#"void function Send( entity ent ) { Signal( ent, "CustomDone" ) }"#,
            r#"void function Receive( entity ent ) { WaitSignal( ent, "CustomDone" ) }"#,
        ]);

        assert!(!rules.contains(&"unregistered-signal"));
    }

    #[test]
    fn accepts_signal_registered_through_string_constant() {
        let rules = lint_rules(&[
            r#"
const string CUSTOM_DONE = "CustomDone"
void function Init() { RegisterSignal( CUSTOM_DONE ) }
"#,
            r#"void function Send( entity ent ) { Signal( ent, "CustomDone" ) }"#,
            r#"void function Receive( entity ent ) { WaitSignal( ent, "CustomDone" ) }"#,
        ]);

        assert!(!rules.contains(&"unregistered-signal"));
    }

    #[test]
    fn function_local_constants_do_not_resolve_registrations() {
        let rules = lint_rules(&[
            r#"
void function Init() {
	const string DONE = "Alpha"
	RegisterSignal( DONE )
}
"#,
            r#"void function Send( entity ent ) { Signal( ent, "Alpha" ) }"#,
            r#"void function Receive( entity ent ) { WaitSignal( ent, "Alpha" ) }"#,
        ]);

        assert!(rules.contains(&"unregistered-signal"));
    }

    #[test]
    fn file_level_constants_stay_in_their_file() {
        let rules = lint_rules(&[
            r#"
const string DONE = "Alpha"
void function Init() { RegisterSignal( DONE ) }
"#,
            r#"const string DONE = "Bravo""#,
            r#"void function Send( entity ent ) { Signal( ent, "Bravo" ) }"#,
            r#"void function Receive( entity ent ) { WaitSignal( ent, "Bravo" ) }"#,
        ]);
        assert!(rules.contains(&"unregistered-signal"));

        let rules = lint_rules(&[
            r#"global const string DONE = "Bravo""#,
            r#"void function Init() { RegisterSignal( DONE ) }"#,
            r#"void function Send( entity ent ) { Signal( ent, "Bravo" ) }"#,
            r#"void function Receive( entity ent ) { WaitSignal( ent, "Bravo" ) }"#,
        ]);
        assert!(!rules.contains(&"unregistered-signal"));
    }

    #[test]
    fn accepts_vanilla_and_known_signals() {
        let sources = [
            r#"void function Send( entity ent ) { Signal( ent, "OnDeath" ); Signal( ent, "ProjectSignal" ) }"#,
            r#"void function Receive( entity ent ) { WaitSignal( ent, "OnDeath" ); WaitSignal( ent, "ProjectSignal" ) }"#,
        ];
        let analyses = sources
            .iter()
            .map(|source| analyze(source).unwrap())
            .collect::<Vec<_>>();
        let rules = |options| {
            diagnostics_with_options(&analyses, options)
                .into_iter()
                .flatten()
                .map(|diagnostic| diagnostic.message)
                .collect::<Vec<_>>()
        };

        let unknown = rules(LintOptions::default());
        assert_eq!(unknown.len(), 2, "{unknown:?}");
        assert!(
            unknown
                .iter()
                .all(|message| message.contains("ProjectSignal"))
        );
        assert!(
            rules(LintOptions {
                known_signals: ["ProjectSignal".to_string()].into(),
                ..LintOptions::default()
            })
            .is_empty()
        );
    }

    #[test]
    fn reports_remote_function_argument_mismatch() {
        let sources = [
            r#"
void function Init() {
	Remote_RegisterFunction( "RemoteMessage" )
}

void function RemoteMessage( int value ) {}
"#,
            r#"
void function Send( entity player ) {
	Remote_CallFunction_NonReplay( player, "RemoteMessage", 1, 2 )
}
"#,
        ];
        assert_diagnostics(
            &sources,
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("remote-function-contract-mismatch", 1, "\"RemoteMessage\"")],
        );
    }

    #[test]
    fn reports_invalid_remote_argument_types() {
        let source = r#"
void function Send( entity player ) {
	Remote_CallFunction_NonReplay( player, "RemoteMessage", "text", [], {} )
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[
                ("invalid-remote-argument-type", 0, "\"text\""),
                ("invalid-remote-argument-type", 0, "[]"),
                ("invalid-remote-argument-type", 0, "{}"),
            ],
        );
    }

    #[test]
    fn accepts_supported_or_unknown_remote_argument_types() {
        let rules = lint_rules(&[r#"
void function Send( entity player, var value ) {
	Remote_CallFunction_UI( player, "RemoteMessage", null, true, 1, -1.5, value, GetValue() )
}
"#]);

        assert!(!rules.contains(&"invalid-remote-argument-type"));
    }

    #[test]
    fn reports_invalid_http_request_options() {
        let source = r#"
void function Send() {
	HttpRequest request
	request.method = HttpRequestMethod.GET
	request.body = "{}"
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("invalid-http-request-options", 0, "request.body")],
        );
    }

    #[test]
    fn reports_http_body_combined_with_query_parameters() {
        let source = r#"
void function Send() {
	HttpRequest request
	request.method = HttpRequestMethod.POST
	request.queryParameters["id"] <- ["42"]
	request.body = "{}"
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("invalid-http-request-options", 0, "request.body")],
        );
    }

    #[test]
    fn reports_non_post_method_assigned_after_http_body() {
        let source = r#"
void function Send() {
	HttpRequest request
	request.body = "{}"
	request.method = HttpRequestMethod.GET
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("invalid-http-request-options", 0, "request.method")],
        );
    }

    #[test]
    fn accepts_valid_http_request_options() {
        let rules = lint_rules(&[r#"
void function Send() {
	HttpRequest request
	request.method = HttpRequestMethod.POST
	request.body = "{}"
}
"#]);

        assert!(!rules.contains(&"invalid-http-request-options"));
    }

    #[test]
    fn reports_http_options_invalid_on_one_branch() {
        let source = r#"
void function Send( bool usePost ) {
	HttpRequest request
	if ( usePost )
		request.method = HttpRequestMethod.POST
	else
		request.method = HttpRequestMethod.GET
	request.body = "{}"
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("invalid-http-request-options", 0, "request.body")],
        );
    }

    #[test]
    fn reports_file_size_query_without_existence_guard() {
        let source = r#"
int function Size( string path ) {
	return NSGetFileSize( path )
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("unsafe-file-size-query", 0, "path")],
        );
    }

    #[test]
    fn accepts_file_size_query_after_existence_guard() {
        let rules = lint_rules(&[r#"
int function Size( string path ) {
	if ( !NSDoesFileExist( path ) )
		return 0
	return NSGetFileSize( path )
}
"#]);

        assert!(!rules.contains(&"unsafe-file-size-query"));
    }

    #[test]
    fn reassigned_path_requires_a_new_existence_guard() {
        let source = r#"
int function Size( string path, string otherPath ) {
	if ( NSDoesFileExist( path ) ) {
		path = otherPath
		return NSGetFileSize( path )
	}
	return 0
}
"#;
        assert_diagnostics(
            &[source],
            LintOptions {
                advisory: true,
                ..Default::default()
            },
            &[("unsafe-file-size-query", 0, "path")],
        );
    }

    #[test]
    fn accepts_asserted_and_literal_file_existence_guards() {
        let rules = lint_rules(&[r#"
int function Size( string path ) {
	Assert( NSDoesFileExist( path ) )
	int first = NSGetFileSize( path )
	if ( NSDoesFileExist( "save.json" ) )
		return first + NSGetFileSize( "save.json" )
	return first
}
"#]);

        assert!(!rules.contains(&"unsafe-file-size-query"));
    }

    #[test]
    fn reports_unresolved_manifest_callback() {
        let analysis = analyze("void function Present() {}").unwrap();
        let workspace = super::Workspace::new([&analysis]);
        let manifest = r#"{
  "Scripts": [{
    "Path": "client/example.gnut",
    "ClientCallback": { "Before": "Present", "After": "Missing" }
  }]
}"#;
        let diagnostics = workspace.manifest_diagnostics(manifest);

        assert_eq!(
            diagnostics
                .iter()
                .map(|diagnostic| (diagnostic.rule, &manifest[diagnostic.range.clone()]))
                .collect::<Vec<_>>(),
            vec![("unresolved-manifest-callback", "\"Missing\"")]
        );
    }

    #[test]
    fn ignores_engine_provided_signal() {
        let rules = lint_rules(&[
            r#"void function Send( entity ent ) { Signal( ent, "OnDestroy" ) }"#,
            r#"void function Receive( entity ent ) { EndSignal( ent, "OnDestroy" ) }"#,
        ]);

        assert!(!rules.contains(&"unregistered-signal"));
    }
}
