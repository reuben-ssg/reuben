//! Script errors, and turning Rhai's into them.

use std::path::PathBuf;

use crate::doc::Span;
use crate::error::ErrorKind;
use crate::site::PageKey;

#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub function: String,
    pub file: PathBuf,
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScriptError {
    pub message: String,
    pub location: Option<Span>,
    pub stack: Vec<Frame>,
    /// The pages that ran into the error, for one in a file that several pages run.
    pub pages: Vec<PageKey>,
}

impl std::fmt::Display for ScriptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Where `pos`, in code that starts at `start` in its file, is in the file. `prefix` characters were put before the
/// code's first line, so a position there is counted from after them.
pub(super) fn in_file(start: Span, prefix: usize, pos: rhai::Position) -> Option<Span> {
    let (line, col) = (pos.line()?, pos.position().unwrap_or(1));
    Some(Span {
        line: start.line + line - 1,
        column: if line == 1 {
            // A position inside the prefix (a failing import) is reported at the block's start.
            start.column + col.saturating_sub(prefix).max(1) - 1
        } else {
            col
        },
    })
}

pub(super) fn script_message(message: String) -> ErrorKind {
    ErrorKind::Script(Box::new(ScriptError {
        message,
        location: None,
        stack: Vec::new(),
        pages: Vec::new(),
    }))
}

/// The message for a Rhai parse error; Rhai's wording for the disabled `eval` doesn't say why it's disabled.
pub(super) fn parse_message(err: &rhai::ParseError) -> String {
    match err.err_type() {
        rhai::ParseErrorType::BadInput(rhai::LexError::ImproperSymbol(symbol, _)) if symbol == "eval" => {
            "`eval` isn't available in Reuben scripts, so that every script that runs is visible in the site's files; write the code directly instead".to_string()
        }
        other => other.to_string(),
    }
}

pub(super) fn file_span(pos: rhai::Position) -> Option<Span> {
    pos.line().map(|line| Span {
        line,
        column: pos.position().unwrap_or(1),
    })
}

/// The message for a write into a constant, such as `data`, `page` or `site`, which Rhai refuses even for adding a
/// key; Rhai's wording doesn't say how to get a value that can change, and names no constant for `this`.
fn constant_message(name: &str, pos: rhai::Position) -> String {
    let at = if pos.is_none() {
        String::new()
    } else {
        format!(" ({pos})")
    };
    if name.is_empty() {
        format!(
            "Cannot modify `this`{at}: the function was called on a read-only value, such as part of `data`; copy the value first and call the function on the copy, as in `let copy = data.team; copy.f()`"
        )
    } else {
        format!(
            "Cannot modify constant {name}{at}; it's read-only, so copy it first and change the copy, as in `let copy = {name}; copy.key = 1;`"
        )
    }
}

/// Splits a runtime error into the failing call site, the innermost message and the module call chain.
/// `map_pos` maps the outermost position (the caller's own source); frame positions are within module files.
pub(super) fn runtime_error(
    mut err: rhai::EvalAltResult,
    map_pos: impl Fn(rhai::Position) -> Option<Span>,
) -> ScriptError {
    let location = map_pos(err.take_position());
    let mut calls: Vec<(String, String, rhai::Position)> = Vec::new();
    let mut inner = err;
    while let rhai::EvalAltResult::ErrorInFunctionCall(name, source, next, _) = inner {
        calls.push((name, source, next.position()));
        inner = *next;
    }
    let overflowed = matches!(inner, rhai::EvalAltResult::ErrorStackOverflow(_));
    if matches!(inner, rhai::EvalAltResult::ErrorDataRace(..)) {
        super::retry::note_race();
    }
    let stack = if overflowed {
        Vec::new()
    } else {
        calls
            .into_iter()
            .map(|(function, file, pos)| Frame {
                function,
                file: PathBuf::from(file),
                line: pos.line().unwrap_or(0),
                column: pos.position().unwrap_or(1),
            })
            .collect()
    };
    let message = match inner {
        rhai::EvalAltResult::ErrorStackOverflow(_) => {
            "call depth limit (32) exceeded; a function probably calls itself, directly or through others".to_string()
        }
        rhai::EvalAltResult::ErrorAssignmentToConstant(name, pos) => constant_message(&name, pos),
        // Only a race the render's own copies can't avoid is reported.
        race @ rhai::EvalAltResult::ErrorDataRace(..) => format!(
            "{race}; the closure reads a value the method call is using, so copy what it reads into its own variable first, as in `let owner = data.site.owner; data.posts.filter(|p| p.author == owner)`"
        ),
        other => other.to_string(),
    };
    ScriptError {
        message,
        location,
        stack,
        pages: Vec::new(),
    }
}
