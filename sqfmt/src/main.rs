use clap::Parser;
use rayon::prelude::*;
use similar::{ChangeTag, TextDiff};
use std::collections::HashSet;
use std::io::{self, IsTerminal, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sqfmt_lib::config::{self, FileConfig, Format};

/// Squirrel code formatter and linter.
///
/// If no files are given, reads from stdin and writes formatted code to stdout.
/// If files are given, writes formatted output to stdout (or edits in-place with -i).
#[derive(Parser, Debug)]
#[clap(author, version)]
struct Args {
    /// Scan Squirrel code for bad patterns. Exits with 1 if any are found.
    #[clap(short = 'l', long, conflicts_with_all = ["inplace", "check", "diff"])]
    lint: bool,

    /// Include advisory checks that may rely on programmer-known lifetime or scheduling guarantees.
    #[clap(long, requires = "lint")]
    advisory_lints: bool,

    /// Emit GitHub Actions warning and error annotations.
    #[clap(long, requires = "lint")]
    github_actions: bool,

    /// Edit files in-place (only valid with file arguments).
    #[clap(short, long, conflicts_with = "check")]
    inplace: bool,

    /// Check if files are formatted without writing changes. Exits with 1 if any file would change.
    #[clap(short, long)]
    check: bool,

    /// Show a unified diff of changes. Exits with 1 if any file would change.
    #[clap(short, long)]
    diff: bool,

    /// Recursively format directories (lint always recurses).
    #[clap(short, long)]
    recursive: bool,

    /// Suppress progress and summary output.
    #[clap(short, long, conflicts_with = "verbose")]
    quiet: bool,

    /// Show per-file progress for all modes, including single files.
    #[clap(short, long)]
    verbose: bool,

    /// Column limit (overrides config file).
    #[clap(long, value_name = "N")]
    column_limit: Option<usize>,

    /// Indent style: tab or space (overrides config file).
    #[clap(long, value_name = "STYLE")]
    indent_style: Option<String>,

    /// Columns per indent level (overrides config file).
    #[clap(long, value_name = "N")]
    indent_width: Option<usize>,

    /// Add spaces inside expression brackets (overrides config file).
    #[clap(long, num_args = 0..=1, default_missing_value = "true")]
    spaces_in_expr_brackets: Option<bool>,

    /// Add spaces inside array literals (overrides config file).
    #[clap(long, num_args = 0..=1, default_missing_value = "true")]
    array_spaces: Option<bool>,

    /// Add leading commas on multiline arrays (overrides config file).
    #[clap(long, num_args = 0..=1, default_missing_value = "true")]
    array_multiline_commas: Option<bool>,

    /// Add trailing commas on multiline arrays (overrides config file).
    #[clap(long, num_args = 0..=1, default_missing_value = "true")]
    array_multiline_trailing_commas: Option<bool>,

    /// Add trailing commas on single-line arrays (overrides config file).
    #[clap(long, num_args = 0..=1, default_missing_value = "true")]
    array_singleline_trailing_commas: Option<bool>,

    /// Path to config file (default: .sqformat.toml, searched from current directory upward).
    #[clap(long, value_name = "PATH")]
    config: Option<String>,

    /// Filename to use when reading from stdin (for error messages and diffs).
    #[clap(long, value_name = "NAME")]
    stdin_filename: Option<String>,

    /// Files or directories to process.
    files: Vec<String>,
}

const SQUIRREL_EXTENSIONS: &[&str] = &["nut", "gnut"];

fn is_squirrel_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| SQUIRREL_EXTENSIONS.contains(&ext))
}

/// Symlinks are followed, but each real directory is walked once, so a link cycle or two links to
/// the same folder cannot repeat files.
fn collect_lint_files(
    dir: &Path,
    visited: &mut HashSet<PathBuf>,
    squirrel: &mut Vec<String>,
    manifests: &mut Vec<String>,
    errors: &mut Vec<(String, String)>,
) {
    if !visited.insert(canonical_path(dir)) {
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            errors.push((dir.to_string_lossy().into_owned(), error.to_string()));
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                errors.push((dir.to_string_lossy().into_owned(), error.to_string()));
                continue;
            }
        };
        let path = entry.path();
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                errors.push((path.to_string_lossy().into_owned(), error.to_string()));
                continue;
            }
        };
        if metadata.is_dir() {
            collect_lint_files(&path, visited, squirrel, manifests, errors);
        } else if is_squirrel_file(&path) {
            squirrel.push(path.to_string_lossy().into_owned());
        } else if path.file_name().is_some_and(|name| name == "mod.json") {
            manifests.push(path.to_string_lossy().into_owned());
        }
    }
}

/// The path with links and `.` components resolved, or as given when it cannot be resolved.
fn canonical_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Sorted paths, keeping only the first spelling of each file so `. ./a.nut` lints it once.
fn unique_paths(mut paths: Vec<String>) -> Vec<String> {
    paths.sort();
    let mut seen = HashSet::new();
    paths.retain(|path| seen.insert(canonical_path(Path::new(path))));
    paths
}

/// The format to use: the discovered or named `.sqformat.toml`, with command-line flags on top.
///
/// Discovery lives in `sqfmt_lib::config` so the language server finds the same file the same way.
fn build_format(args: &Args) -> Format {
    let file = read_file_config(args);
    let mut format = exit_on_error(file.apply(Format::default()));
    if let Some(column_limit) = args.column_limit {
        format.column_limit = column_limit;
    }
    if args.indent_style.is_some() || args.indent_width.is_some() {
        let style = args
            .indent_style
            .as_deref()
            .unwrap_or_else(|| format.indent_style());
        let width = args.indent_width.unwrap_or(format.indent_columns);
        exit_on_error(format.set_indent(style, width));
    }
    if let Some(value) = args.spaces_in_expr_brackets {
        format.spaces_in_expr_brackets = value;
    }
    if let Some(value) = args.array_spaces {
        format.array_spaces = value;
    }
    if let Some(value) = args.array_multiline_commas {
        format.array_multiline_commas = value;
    }
    if let Some(value) = args.array_multiline_trailing_commas {
        format.array_multiline_trailing_commas = value;
    }
    if let Some(value) = args.array_singleline_trailing_commas {
        format.array_singleline_trailing_commas = value;
    }
    format
}

fn read_file_config(args: &Args) -> FileConfig {
    match &args.config {
        // A named config must exist; a discovered one is optional.
        Some(path) => exit_on_error(FileConfig::read(Path::new(path))),
        None => config::find(&std::env::current_dir().unwrap_or_default())
            .map_or_else(FileConfig::default, |path| {
                exit_on_error(FileConfig::read(&path))
            }),
    }
}

fn exit_on_error<T>(result: Result<T, config::ConfigError>) -> T {
    match result {
        Ok(value) => value,
        Err(error) => {
            eprintln!("error: {error}");
            std::process::exit(1);
        }
    }
}

fn print_diff(filename: &str, original: &str, formatted: &str) {
    let diff = TextDiff::from_lines(original, formatted);
    let color = std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();

    print!("--- a/{filename}\n+++ b/{filename}\n");
    for hunk in diff.unified_diff().iter_hunks() {
        if color {
            println!("\x1b[36m{}\x1b[0m", hunk.header());
        } else {
            println!("{}", hunk.header());
        }
        for change in hunk.iter_changes() {
            match change.tag() {
                ChangeTag::Delete if color => print!("\x1b[31m-{}\x1b[0m", change.value()),
                ChangeTag::Insert if color => print!("\x1b[32m+{}\x1b[0m", change.value()),
                ChangeTag::Delete => print!("-{}", change.value()),
                ChangeTag::Insert => print!("+{}", change.value()),
                ChangeTag::Equal => print!(" {}", change.value()),
            }
            if change.missing_newline() {
                println!("\\ No newline at end of file");
            }
        }
    }
}

fn summary_line(reformatted: usize, unchanged: usize, check_mode: bool) {
    let verb = if check_mode {
        "would be reformatted"
    } else {
        "reformatted"
    };
    let files = |n: usize| if n == 1 { "file" } else { "files" };
    match (reformatted, unchanged) {
        (0, 0) => {}
        (r, 0) => eprintln!("{} {} {}.", r, files(r), verb),
        (0, u) => eprintln!("{} {} left unchanged.", u, files(u)),
        (r, u) => eprintln!(
            "{} {} {}, {} {} left unchanged.",
            r,
            files(r),
            verb,
            u,
            files(u)
        ),
    }
}

enum FileOutcome {
    Processed { original: String, formatted: String },
    IoError(String),
    FormatError(String),
}

fn process_file(file: &str, format: &Format) -> FileOutcome {
    let source = match std::fs::read_to_string(file) {
        Ok(s) => s,
        Err(e) => return FileOutcome::IoError(e.to_string()),
    };
    match sqfmt_lib::format_source(&source, format.clone()) {
        Ok(formatted) => FileOutcome::Processed {
            original: source,
            formatted,
        },
        Err(e) => FileOutcome::FormatError(e),
    }
}

/// A panic in one source file must be reported like any other per-file failure.
fn catch_file<T>(work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(work)).map_err(|panic| {
        let message = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("unknown panic");
        format!("processing failed: {message}")
    })?
}

fn diagnostic_text(error: &str, github_actions: bool) -> String {
    if !github_actions
        && io::stderr().is_terminal()
        && io::stdout().is_terminal()
        && std::env::var_os("NO_COLOR").is_none()
    {
        return error.to_string();
    }
    let mut plain = String::new();
    let mut chars = error.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for code in chars.by_ref() {
                if ('@'..='~').contains(&code) {
                    break;
                }
            }
        } else {
            plain.push(character);
        }
    }
    plain
}

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TemporaryFile(PathBuf);

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Resolve symlinks first so replacing their target leaves the link itself intact.
fn atomic_write(path: &Path, contents: &[u8]) -> io::Result<()> {
    let target = std::fs::canonicalize(path)?;
    let permissions = std::fs::metadata(&target)?.permissions();
    if permissions.readonly() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "file is read-only",
        ));
    }
    let parent = target
        .parent()
        .ok_or_else(|| io::Error::other("file has no parent directory"))?;
    let (temporary, mut file) = loop {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(".sqformat-{}-{id}.tmp", std::process::id()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(file) => break (TemporaryFile(path), file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    file.set_permissions(permissions)?;
    file.write_all(contents)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temporary.0, &target)
}

fn line_column(source: &str, offset: usize) -> (usize, usize) {
    let before = &source[..offset];
    let line = before.bytes().filter(|byte| *byte == b'\n').count() + 1;
    let column = before
        .rsplit_once('\n')
        .map_or(before, |(_, line)| line)
        .chars()
        .count()
        + 1;
    (line, column)
}

fn github_escape_data(value: &str) -> String {
    value
        .replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

fn github_escape_property(value: &str) -> String {
    github_escape_data(value)
        .replace(':', "%3A")
        .replace(',', "%2C")
}

fn github_annotation(
    level: &str,
    file: &str,
    position: Option<(usize, usize)>,
    title: &str,
    message: &str,
) -> String {
    let mut properties = format!("file={}", github_escape_property(file));
    if let Some((line, column)) = position {
        properties.push_str(&format!(",line={line},col={column}"));
    }
    properties.push_str(&format!(",title={}", github_escape_property(title)));
    format!("::{level} {properties}::{}", github_escape_data(message))
}

fn lint_message(diagnostic: &sqfmt_lint::Diagnostic) -> String {
    let suffix = format!("[{}]", diagnostic.rule);
    if diagnostic.message.ends_with(&suffix) {
        diagnostic.message.clone()
    } else {
        format!("{} {suffix}", diagnostic.message)
    }
}

fn print_lint_diagnostic(
    github_actions: bool,
    file: &str,
    source: &str,
    diagnostic: &sqfmt_lint::Diagnostic,
) {
    let (line, column) = line_column(source, diagnostic.range.start);
    let message = lint_message(diagnostic);
    if github_actions {
        println!(
            "{}",
            github_annotation(
                "warning",
                file,
                Some((line, column)),
                diagnostic.rule,
                &message,
            )
        );
    } else {
        eprintln!("{}:{}:{}: {}", file, line, column, message);
    }
}

fn print_lint_error(github_actions: bool, file: &str, error: &str) {
    let error = diagnostic_text(error, github_actions);
    if github_actions {
        println!(
            "{}",
            github_annotation("error", file, None, "sqformat", &error)
        );
    } else {
        eprintln!("{}: {}", file, error);
    }
}

fn run_lint(args: &Args) -> bool {
    let config = read_file_config(args);
    let mut files = Vec::new();
    let mut manifests = Vec::new();
    let mut discovery_errors = Vec::new();
    let mut visited = HashSet::new();
    let paths: Vec<&str> = if args.files.is_empty() {
        vec!["."]
    } else {
        args.files.iter().map(String::as_str).collect()
    };

    for path in paths {
        if Path::new(path).is_dir() {
            collect_lint_files(
                Path::new(path),
                &mut visited,
                &mut files,
                &mut manifests,
                &mut discovery_errors,
            );
        } else if Path::new(path)
            .file_name()
            .is_some_and(|name| name == "mod.json")
        {
            manifests.push(path.to_string());
        } else {
            files.push(path.to_string());
        }
    }
    let files = unique_paths(files);
    let manifests = unique_paths(manifests);
    let script_targets = manifests
        .iter()
        .flat_map(|manifest| sqfmt_lint::read_manifest(Path::new(manifest)))
        .map(|(path, entry)| (canonical_path(&path), entry.targets))
        .collect::<std::collections::HashMap<_, _>>();

    let results: Vec<_> = files
        .par_iter()
        .map(|file| {
            let analysis = catch_file(|| {
                std::fs::read_to_string(file)
                    .map_err(|error| error.to_string())
                    .and_then(|source| {
                        sqfmt_lint::analyze(&source).map(|analysis| {
                            let semantic = sqfmt_lint::semantic::analyze(&source);
                            (source, analysis, semantic)
                        })
                    })
            });
            (file.clone(), analysis)
        })
        .collect();

    discovery_errors.sort();
    discovery_errors.dedup();
    let mut had_error = !discovery_errors.is_empty();
    for (path, error) in discovery_errors {
        print_lint_error(args.github_actions, &path, &error);
    }
    let mut successful_files = Vec::new();
    let mut analyses = Vec::new();
    let mut semantics = Vec::new();
    for (file, result) in results {
        match result {
            Ok((source, analysis, semantic)) => {
                successful_files.push((file, source));
                analyses.push(analysis);
                semantics.push(semantic);
            }
            Err(error) => {
                print_lint_error(args.github_actions, &file, &error);
                had_error = true;
            }
        }
    }

    let workspace = sqfmt_lint::Workspace::new(&analyses);
    let semantic_workspace = sqfmt_lint::SemanticWorkspace::new(
        successful_files
            .iter()
            .zip(&semantics)
            .map(|((file, _), semantic)| sqfmt_lint::SemanticFile {
                id: file.clone(),
                document: semantic,
                targets: script_targets
                    .get(&canonical_path(Path::new(file)))
                    .copied()
                    .unwrap_or(sqfmt_lint::VmTargets::ALL),
            }),
    );
    let lint_options = sqfmt_lint::LintOptions {
        advisory: args.advisory_lints,
        select: config.lint.select.map(|rules| rules.into_iter().collect()),
        extend_select: config.lint.extend_select.into_iter().collect(),
        extend_ignore: config.lint.extend_ignore.into_iter().collect(),
        known_signals: config.lint.known_signals.into_iter().collect(),
    };
    for selector in lint_options.unknown_selectors() {
        eprintln!("warning: unknown lint rule `{selector}` in config");
    }
    let mut finding_count = 0;
    for ((file, source), analysis) in successful_files.iter().zip(&analyses) {
        let diagnostics = catch_file(|| {
            let mut diagnostics =
                workspace.diagnostics_with_options(analysis, lint_options.clone());
            diagnostics.extend(
                semantic_workspace
                    .diagnostics(file)
                    .into_iter()
                    .filter(|diagnostic| lint_options.enables(diagnostic.rule)),
            );
            Ok(diagnostics)
        });
        let mut diagnostics = match diagnostics {
            Ok(diagnostics) => diagnostics,
            Err(error) => {
                print_lint_error(args.github_actions, file, &error);
                had_error = true;
                continue;
            }
        };
        analysis.retain_unsuppressed(&mut diagnostics);
        diagnostics.sort_by(|left, right| {
            left.range
                .start
                .cmp(&right.range.start)
                .then_with(|| left.range.end.cmp(&right.range.end))
                .then_with(|| left.rule.cmp(right.rule))
        });
        diagnostics.dedup();
        for diagnostic in diagnostics {
            print_lint_diagnostic(args.github_actions, file, source, &diagnostic);
            finding_count += 1;
        }
    }

    let mut manifest_count = 0;
    for manifest in manifests {
        match std::fs::read_to_string(&manifest) {
            Ok(source) => {
                manifest_count += 1;
                for diagnostic in workspace.manifest_diagnostics(&source) {
                    if !lint_options.enables(diagnostic.rule) {
                        continue;
                    }
                    print_lint_diagnostic(args.github_actions, &manifest, &source, &diagnostic);
                    finding_count += 1;
                }
            }
            Err(error) => {
                print_lint_error(args.github_actions, &manifest, &error.to_string());
                had_error = true;
            }
        }
    }

    if !args.quiet {
        let files = successful_files.len() + manifest_count;
        eprintln!(
            "Scanned {} {}, found {} {}.",
            files,
            if files == 1 { "file" } else { "files" },
            finding_count,
            if finding_count == 1 {
                "problem"
            } else {
                "problems"
            }
        );
    }

    had_error || finding_count > 0
}

fn main() {
    let args = Args::parse();

    // Both parser/AST destruction and semantic checks can recurse thousands of levels.
    // Run the coordinator here too, not just the parallel file analysis workers.
    // Bound default stack reservations on high-core hosts; an explicit Rayon setting wins.
    let workers = if std::env::var_os("RAYON_NUM_THREADS").is_some() {
        0
    } else {
        std::thread::available_parallelism().map_or(1, |count| count.get().min(8))
    };
    let pool = match rayon::ThreadPoolBuilder::new()
        .num_threads(workers)
        .stack_size(64 * 1024 * 1024)
        .build()
    {
        Ok(pool) => pool,
        Err(error) => {
            eprintln!("error: could not start worker threads: {error}");
            std::process::exit(1);
        }
    };
    pool.install(|| run(args));
}

fn run(args: Args) {
    if args.lint {
        if run_lint(&args) {
            std::process::exit(1);
        }
        return;
    }

    let format = build_format(&args);

    if args.files.is_empty() {
        let display_name = args.stdin_filename.as_deref().unwrap_or("<stdin>");
        let mut source = String::new();
        if let Err(error) = io::stdin().read_to_string(&mut source) {
            eprintln!("{display_name}: {error}");
            std::process::exit(1);
        }

        match catch_file(|| sqfmt_lib::format_source(&source, format)) {
            Ok(formatted) => {
                if args.diff {
                    if formatted != source {
                        print_diff(display_name, &source, &formatted);
                        std::process::exit(1);
                    }
                } else if args.check {
                    if formatted != source {
                        eprintln!("{}: would reformat", display_name);
                        std::process::exit(1);
                    }
                } else {
                    print!("{}", formatted);
                }
            }
            Err(e) => {
                eprintln!("{}: {}", display_name, diagnostic_text(&e, false));
                std::process::exit(1);
            }
        }
    } else {
        let mut had_error = false;
        let mut files: Vec<String> = Vec::new();
        let mut visited = HashSet::new();
        let mut discovery_errors = Vec::new();

        for path in &args.files {
            if Path::new(path).is_dir() {
                if !args.recursive {
                    eprintln!("{}: is a directory (use -r to format recursively)", path);
                    had_error = true;
                    continue;
                }
                collect_lint_files(
                    Path::new(path),
                    &mut visited,
                    &mut files,
                    &mut Vec::new(),
                    &mut discovery_errors,
                );
            } else {
                files.push(path.clone());
            }
        }

        for (path, error) in discovery_errors {
            eprintln!("{path}: {error}");
            had_error = true;
        }
        let files = unique_paths(files);

        let total = files.len();
        let tracking = args.inplace || args.check || args.diff;
        let show_progress = !args.quiet && (args.verbose || (total > 1 && tracking));
        let mut reformatted = 0usize;
        let mut unchanged = 0usize;

        let outcomes: Vec<(String, FileOutcome)> = files
            .par_iter()
            .map(|file| {
                let outcome = catch_file(|| Ok(process_file(file, &format)))
                    .unwrap_or_else(FileOutcome::FormatError);
                (file.clone(), outcome)
            })
            .collect();

        for (i, (file, outcome)) in outcomes.into_iter().enumerate() {
            if show_progress {
                eprintln!("[{}/{}] {}", i + 1, total, file);
            }
            match outcome {
                FileOutcome::IoError(e) => {
                    eprintln!("{}: {}", file, diagnostic_text(&e, false));
                    had_error = true;
                }
                FileOutcome::FormatError(e) => {
                    eprintln!("{}: {}", file, diagnostic_text(&e, false));
                    had_error = true;
                }
                FileOutcome::Processed {
                    original,
                    formatted,
                } => {
                    let changed = original != formatted;
                    if args.diff && changed {
                        print_diff(&file, &original, &formatted);
                    }
                    if args.check {
                        if changed {
                            eprintln!("{}: would reformat", file);
                            reformatted += 1;
                        } else {
                            unchanged += 1;
                        }
                    } else if args.inplace {
                        if changed {
                            if let Err(e) = atomic_write(Path::new(&file), formatted.as_bytes()) {
                                eprintln!("{}: {}", file, e);
                                had_error = true;
                                continue;
                            }
                            reformatted += 1;
                        } else {
                            unchanged += 1;
                        }
                    } else if args.diff {
                        if changed {
                            reformatted += 1;
                        } else {
                            unchanged += 1;
                        }
                    } else {
                        print!("{}", formatted);
                    }
                }
            }
        }

        let dry_run = args.check || (args.diff && !args.inplace);
        if tracking && !args.quiet {
            summary_line(reformatted, unchanged, dry_run);
        }

        if dry_run && reformatted > 0 {
            had_error = true;
        }

        if had_error {
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{catch_file, github_annotation};

    #[test]
    fn a_per_file_panic_does_not_stop_other_files() {
        let outcomes = [0, 1, 2].map(|file| {
            catch_file(|| {
                assert_ne!(file, 1, "bad file");
                Ok(file)
            })
        });
        assert_eq!(outcomes[0], Ok(0));
        assert!(outcomes[1].as_ref().unwrap_err().contains("bad file"));
        assert_eq!(outcomes[2], Ok(2));
    }

    #[test]
    fn github_annotations_escape_untrusted_command_data_and_titles() {
        assert_eq!(
            github_annotation(
                "warning",
                "script.gnut",
                None,
                "rule,group:100%",
                "first%\r\nsecond",
            ),
            "::warning file=script.gnut,title=rule%2Cgroup%3A100%25::first%25%0D%0Asecond"
        );
    }
}
