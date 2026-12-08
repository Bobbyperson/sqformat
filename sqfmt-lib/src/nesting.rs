//! A guard against input nested deeply enough to overflow the parser's stack.
//!
//! `sqparse` and the passes over its tree recurse once per nesting level, so a small adversarial
//! file such as four thousand nested `{` aborts the whole process. Checking the token stream first
//! needs no recursion, so callers can reject such a file before parsing it.

use sqparse::TokenItem;
use std::ops::Range;

/// The deepest bracket nesting, or longest run of prefix operators, the parser is given.
pub const MAX_NESTING_DEPTH: usize = 256;

/// The most control-flow keywords allowed on one line with no `{` or `}` between them. Brace-less
/// bodies such as `if ( a ) if ( b ) ...` nest without brackets; real scripts stay far below this.
/// Line breaks reset the count so that formatted output, one statement per line, is never refused.
const MAX_KEYWORD_RUN: usize = 4 * MAX_NESTING_DEPTH;

/// The range of the first token past [`MAX_NESTING_DEPTH`], if any.
pub fn excessive_nesting(tokens: &[TokenItem<'_>]) -> Option<Range<usize>> {
    let mut depth = 0usize;
    let mut prefixes = 0usize;
    let mut keywords = 0usize;
    for item in tokens {
        let text = match &item.token.ty {
            sqparse::token::TokenType::Terminal(terminal) => terminal.as_str(),
            _ => "",
        };
        match text {
            "(" | "[" | "{" | "</" => depth += 1,
            ")" | "]" | "}" | "/>" => depth = depth.saturating_sub(1),
            _ => {}
        }
        if matches!(
            text,
            "!" | "~"
                | "-"
                | "+"
                | "++"
                | "--"
                | "&"
                | "&&"
                | "ornull"
                | "typeof"
                | "clone"
                | "delete"
                | "resume"
        ) {
            prefixes += 1;
        } else {
            prefixes = 0;
        }
        match text {
            "{" | "}" => keywords = 0,
            "if" | "else" | "while" | "for" | "foreach" | "do" | "try" | "catch" => keywords += 1,
            _ => {}
        }
        if item.token.new_line.is_some() {
            keywords = 0;
        }
        if depth > MAX_NESTING_DEPTH || prefixes > MAX_NESTING_DEPTH || keywords > MAX_KEYWORD_RUN {
            return Some(item.token.range.clone());
        }
    }
    None
}

/// The error message for input that [`excessive_nesting`] rejects.
pub fn nesting_error() -> String {
    format!("nesting limit ({MAX_NESTING_DEPTH}) exceeded")
}

#[cfg(test)]
mod tests {
    use super::excessive_nesting;

    fn rejected(source: &str) -> bool {
        let tokens = sqparse::tokenize(source, sqparse::Flavor::SquirrelRespawn).unwrap();
        excessive_nesting(&tokens).is_some()
    }

    #[test]
    fn rejects_deep_brackets_braceless_chains_and_reference_runs() {
        assert!(rejected(&format!("{}{}", "{".repeat(300), "}".repeat(300))));
        assert!(rejected(&format!("{}foo()", "if ( x ) ".repeat(2000))));
        assert!(rejected(&format!(
            "if ( a ) b() {}c()",
            "else if ( a ) b() ".repeat(2000)
        )));
        assert!(rejected(&format!("int{} x", "&".repeat(600))));
        assert!(rejected(&format!("int{} x", " ornull".repeat(300))));
        assert!(rejected(&"if ( a ) ; else ".repeat(2000)));
    }

    #[test]
    fn accepts_ordinary_code() {
        assert!(!rejected(&"if ( x ) { y() }\n".repeat(5000)));
        assert!(!rejected(&"if ( x ) y()\nelse z()\n".repeat(100)));
        assert!(!rejected("local x = a && b & c - -d"));
        // Formatted output has one statement per line.
        assert!(!rejected(&"if ( a ) f()\n".repeat(5000)));
    }
}
