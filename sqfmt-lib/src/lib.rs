mod combinators;
mod comment;
pub mod config;
mod depth;
mod expression;
mod nesting;
mod operator;
mod shared;
mod statement;
mod token;
mod type_format;
mod writer;

#[cfg(test)]
mod regression_tests;
#[cfg(test)]
mod test_utils;

pub use depth::{MAX_ANALYSIS_DEPTH, exceeds_depth};
pub use nesting::{MAX_NESTING_DEPTH, excessive_nesting, nesting_error};

use config::Format;
use statement::program;
use writer::Writer;

use sqparse::TokenItem;
use sqparse::token::{Comment, LiteralToken, TerminalToken, TokenType};
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

/// Format a Squirrel source string using the given format configuration.
pub fn format_source(source: &str, format: Format) -> Result<String, String> {
    let bom = source.starts_with('\u{feff}');
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let original_len = source.len();
    let crlf = source
        .as_bytes()
        .windows(2)
        .filter(|pair| *pair == b"\r\n")
        .count();
    let lf = source.bytes().filter(|byte| *byte == b'\n').count();
    let line_ending = if crlf > lf - crlf { "\r\n" } else { "\n" };
    // Ensure source ends with a newline so the lexer attaches trailing `// comments`
    // to the preceding token's new_line rather than emitting a synthetic Empty token.
    let owned;
    let source: &str = if source.ends_with('\n') {
        source
    } else {
        owned = format!("{source}{line_ending}");
        &owned
    };
    let tokens = sqparse::tokenize(source, sqparse::Flavor::SquirrelRespawn)
        .map_err(|e| e.display(source, Some("Lexer error")).to_string())?;
    if tokens.iter().any(|item| {
        matches!(item.token.ty,
        TokenType::Literal(LiteralToken::Float(value)) if !value.is_finite())
    }) {
        return Err("Formatting failed: non-finite float literal".to_string());
    }
    if excessive_nesting(&tokens).is_some() {
        return Err(format!("Formatting failed: {}", nesting_error()));
    }
    let mut disabled = format_disabled_regions(source, &tokens);
    for (range, closed) in &mut disabled.regions {
        if !*closed {
            // The lexer-only sentinel newline is not part of an unmatched disabled region.
            range.end = original_len.max(range.start);
        }
    }

    // A newline does not end a call, index, binary expression, or vector comparison.
    // Preserve existing separators before tokens that can continue the preceding value.
    let mut required_separators = HashSet::new();
    let mut next_can_continue = false;
    for item in tokens.iter().rev() {
        match item.token.ty {
            TokenType::Terminal(TerminalToken::Semicolon | TerminalToken::Comma) => {
                if next_can_continue {
                    required_separators.insert(item.token.range.start);
                }
                // Keep a whole semicolon run stable: otherwise the last empty statement's
                // semicolon gets reattached to the preceding expression on the next parse.
                if item.token.ty == TokenType::Terminal(TerminalToken::Comma) {
                    next_can_continue = false;
                }
            }
            ty => {
                next_can_continue = matches!(
                    ty,
                    TokenType::Terminal(
                        TerminalToken::OpenBracket
                            | TerminalToken::OpenSquare
                            | TerminalToken::Subtract
                            | TerminalToken::Add
                            | TerminalToken::Less
                            | TerminalToken::Dot
                            | TerminalToken::Question
                    )
                )
            }
        }
    }

    let ast = sqparse::parse(&tokens, sqparse::Flavor::SquirrelRespawn)
        .map_err(|e| e.display(source, &tokens, Some("Parse error")).to_string())?;
    if ast
        .statements
        .iter()
        .any(|statement| exceeds_depth(&statement.ty, MAX_ANALYSIS_DEPTH))
    {
        return Err(format!(
            "Formatting failed: nesting limit ({MAX_ANALYSIS_DEPTH}) exceeded"
        ));
    }

    let writer = Writer::new(Arc::new(format)).with_source_layout(required_separators, line_ending);
    match program(&ast)(writer) {
        Some(w) => {
            let mut s = w.to_string();
            if !s.ends_with('\n') {
                s.push_str(line_ending);
            }
            if !disabled.directives.is_empty() || s.contains("fmt:") {
                restore_disabled_regions(&mut s, source, &disabled)?;
            }
            if bom {
                s.insert(0, '\u{feff}');
            }
            Ok(s)
        }
        None => Err("Formatting failed: could not fit output within column limit".to_string()),
    }
}

#[derive(Debug, Default)]
struct DisabledRegions {
    directives: Vec<bool>,
    regions: Vec<(Range<usize>, bool)>,
}

fn format_disabled_regions(source: &str, tokens: &[TokenItem<'_>]) -> DisabledRegions {
    let comment_lines = comment_line_starts(source, tokens);
    let mut result = DisabledRegions::default();
    let mut disabled_at = None;
    let mut line_start = 0;

    for line in source.split_inclusive('\n') {
        let line_end = line_start + line.len();
        if !comment_lines.contains(&line_start) {
            line_start = line_end;
            continue;
        }
        match line.trim() {
            "// fmt: off" => {
                result.directives.push(false);
                if disabled_at.is_none() {
                    disabled_at = Some(line_end);
                }
            }
            "// fmt: on" => {
                result.directives.push(true);
                if let Some(start) = disabled_at.take() {
                    result.regions.push((start..line_start, true));
                }
            }
            _ => {}
        }
        line_start = line_end;
    }
    if let Some(start) = disabled_at {
        result.regions.push((start..source.len(), false));
    }
    result
}

/// Start offsets of the lines that hold nothing but one `//` comment, so a marker is recognized
/// only where the lexer saw a comment, not inside a block comment or a multi-line string.
fn comment_line_starts(source: &str, tokens: &[TokenItem<'_>]) -> HashSet<usize> {
    tokens
        .iter()
        .flat_map(|item| &item.token.before_lines)
        .filter_map(|line| match line.comments.as_slice() {
            [Comment::SingleLine(text)] => {
                let offset = text.as_ptr() as usize - source.as_ptr() as usize;
                Some(
                    source[..offset]
                        .rfind('\n')
                        .map_or(0, |newline| newline + 1),
                )
            }
            _ => None,
        })
        .collect()
}

fn restore_disabled_regions(
    formatted: &mut String,
    source: &str,
    original: &DisabledRegions,
) -> Result<(), String> {
    let tokens = sqparse::tokenize(formatted, sqparse::Flavor::SquirrelRespawn)
        .map_err(|e| e.display(formatted, Some("Lexer error")).to_string())?;
    let formatted_regions = format_disabled_regions(formatted, &tokens);
    // Formatting everything rather than what the markers cover would rewrite code the user asked
    // to keep, so a region that cannot be matched up again fails the format instead.
    if formatted_regions.directives != original.directives
        || !formatted_regions
            .regions
            .iter()
            .map(|(_, closed)| closed)
            .eq(original.regions.iter().map(|(_, closed)| closed))
    {
        return Err(
            "Formatting failed: could not find the `// fmt: off` regions in the formatted output"
                .to_string(),
        );
    }

    for ((range, _), (original_range, _)) in formatted_regions
        .regions
        .into_iter()
        .zip(&original.regions)
        .rev()
    {
        formatted.replace_range(range, &source[original_range.clone()]);
    }
    Ok(())
}

/// Format a Squirrel source string using default format configuration.
pub fn format_source_default(source: &str) -> Result<String, String> {
    format_source(source, Format::default())
}
