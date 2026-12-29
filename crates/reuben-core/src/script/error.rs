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
/// key; Rhai's wording doesn't say how to get a value that can change.
/// Rhai names no constant for `this` in a function called on part of one, nor for a script's own constant the
/// optimizer folded, so a write with no name says only that the value is read-only.
/// `written` is the write as the code has it, when the error is in that code.
fn constant_message(name: &str, pos: rhai::Position, written: Option<&Written>) -> String {
    let at = if pos.is_none() {
        String::new()
    } else {
        format!(" ({pos})")
    };
    let copy = written.and_then(Written::copy_first);
    if name.is_empty() {
        let example = copy.unwrap_or_else(|| "let team = data.team; team.f()".to_string());
        format!(
            "Cannot modify a read-only value{at}: it's a constant or part of one, such as `data`, or `this` in a function called on one; copy it first and change the copy, as in `{example}`"
        )
    } else {
        let example = copy.unwrap_or_else(|| format!("let part = {name}.part; part.key = 1;"));
        format!(
            "Cannot modify constant {name}{at}; it's read-only, so copy the part it changes first and change the copy, as in `{example}`"
        )
    }
}

/// The message for a method that changes the value it's called on, called on a constant or part of one.
fn non_pure_message(err: &rhai::EvalAltResult, written: Option<&Written>) -> String {
    // Only a collection has an indexer that writes, so a write through one into a constant is a write into a
    // collection's pages, which a copy of the constant can't change either.
    if matches!(err, rhai::EvalAltResult::ErrorNonPureMethodCallOnConstant(name, _) if name == "index$set$")
    {
        return format!("{err}; {}", super::collection::READ_ONLY);
    }
    let example = written
        .and_then(Written::copy_receiver)
        .unwrap_or_else(|| "let tags = data.tags; tags.push(x);".to_string());
    format!(
        "{err}; the value is read-only, so copy it first and call the method on the copy, as in `{example}`"
    )
}

/// The line of code an error is at, and where on it.
pub(super) struct Written {
    line: Vec<char>,
    at: usize,
}

/// How long the rest of a statement may be to be shown in a hint.
const SHOWN: usize = 40;

impl Written {
    /// The code at `pos` in `source`.
    fn at(source: &str, pos: rhai::Position) -> Option<Self> {
        let line: Vec<char> = source
            .lines()
            .nth(pos.line()?.checked_sub(1)?)?
            .chars()
            .collect();
        let at = pos.position()?.checked_sub(1)?;
        // A position past the end of the line, which a prefix put before the code can give, has nothing to show.
        (at < line.len()).then_some(Self { line, at })
    }

    /// `let part = <part>; part<last> <rest>`, for an assignment such as `data.team.extra = 1;` starting here, which
    /// changes the part `data.team` of a constant. A part that's the constant itself is named `copy`.
    fn copy_first(&self) -> Option<String> {
        let segments = chain_forward(&self.line, self.at)?;
        let [.., last] = segments[..] else {
            return None;
        };
        if segments.len() < 2 {
            return None;
        }
        let end = last.1;
        let rest = rest_of_statement(&self.line, end)?;
        let op = ASSIGNMENTS.iter().find(|op| {
            rest.strip_prefix(**op)
                .is_some_and(|value| !value.starts_with('='))
        })?;
        let value = rest[op.len()..].trim();
        if value.is_empty() {
            return None;
        }
        let part = &segments[..segments.len() - 1];
        let name = copy_name(&self.line, part);
        Some(format!(
            "let {name} = {}; {name}{} {op} {value};",
            text(&self.line, self.at, last.0),
            text(&self.line, last.0, end),
        ))
    }

    /// `let part = <receiver>; part.<call>;`, for a method call such as `data.tags.push(x)` whose name starts here.
    fn copy_receiver(&self) -> Option<String> {
        let dot = self.at.checked_sub(1)?;
        if self.line.get(dot) != Some(&'.') {
            return None;
        }
        let start = chain_backward(&self.line, dot)?;
        let segments = chain_forward(&self.line, start)?;
        if segments.last()?.1 != dot {
            return None;
        }
        let call_end = closing(
            &self.line,
            self.line[self.at..].iter().position(|c| *c == '(')? + self.at,
        )?;
        let call = text(&self.line, self.at, call_end + 1);
        if call.chars().count() > SHOWN {
            return None;
        }
        let name = copy_name(&self.line, &segments);
        Some(format!(
            "let {name} = {}; {name}.{call};",
            text(&self.line, start, dot)
        ))
    }
}

/// The name a hint gives the copy of the chain `segments`: its last property, or `copy`.
fn copy_name(line: &[char], segments: &[(usize, usize)]) -> String {
    match segments {
        [_, .., (start, end)] if line[*start] == '.' => text(line, start + 1, *end),
        _ => "copy".to_string(),
    }
}

fn text(line: &[char], start: usize, end: usize) -> String {
    line[start..end].iter().collect()
}

fn is_ident(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// The pieces of the chain starting at `start`, as `data`, `.team` and `["x"]`, each as its start and end.
fn chain_forward(line: &[char], start: usize) -> Option<Vec<(usize, usize)>> {
    let ident_end = |from: usize| {
        let len = line[from..].iter().take_while(|c| is_ident(**c)).count();
        (len > 0).then_some(from + len)
    };
    let mut segments = vec![(start, ident_end(start)?)];
    loop {
        let from = segments.last()?.1;
        let end = match line.get(from) {
            Some('.') => ident_end(from + 1),
            Some('[') => closing(line, from).map(|close| close + 1),
            _ => None,
        };
        let Some(end) = end else {
            return Some(segments);
        };
        // A method call isn't part of the chain it's called on.
        if line.get(end) == Some(&'(') {
            return Some(segments);
        }
        segments.push((from, end));
    }
}

/// Where the chain that ends at `end` starts.
fn chain_backward(line: &[char], end: usize) -> Option<usize> {
    let mut at = end;
    loop {
        if at > 0 && line[at - 1] == ']' {
            at = opening(line, at - 1)?;
            continue;
        }
        let len = line[..at]
            .iter()
            .rev()
            .take_while(|c| is_ident(**c))
            .count();
        if len == 0 {
            return None;
        }
        at -= len;
        if at > 0 && line[at - 1] == '.' {
            at -= 1;
            continue;
        }
        return Some(at);
    }
}

/// The `]` or `)` that closes the bracket at `open`, past any in a string.
fn closing(line: &[char], open: usize) -> Option<usize> {
    let mut depth = 0;
    let mut quote = None;
    for (i, c) in line.iter().enumerate().skip(open) {
        match (quote, c) {
            (Some(q), c) if *c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => quote = Some(*c),
            (None, '[' | '(') => depth += 1,
            (None, ']' | ')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// The `[` that the `]` at `close` closes.
fn opening(line: &[char], close: usize) -> Option<usize> {
    let mut depth = 0;
    for i in (0..=close).rev() {
        match line[i] {
            ']' => depth += 1,
            '[' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Rhai's assignment operators, each before any it ends with.
const ASSIGNMENTS: [&str; 12] = [
    "**=", "<<=", ">>=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "=",
];

/// The rest of the statement from `from`, when it's short enough to show: up to its `;`, the `}` closing the block
/// it's in, a comment or the end of the line, past any of them in brackets or a string.
fn rest_of_statement(line: &[char], from: usize) -> Option<String> {
    let mut depth = 0_usize;
    let mut quote = None;
    let mut end = line.len();
    let mut i = from;
    while i < line.len() {
        let c = line[i];
        match (quote, c) {
            (Some(_), '\\') => i += 1,
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '(' | '[' | '{') => depth += 1,
            (None, ')' | ']' | '}') if depth > 0 => depth -= 1,
            (None, ')' | ']' | '}') => {
                end = i;
                break;
            }
            (None, ';') if depth == 0 => {
                end = i;
                break;
            }
            (None, '/') if matches!(line.get(i + 1), Some('/' | '*')) => {
                end = i;
                break;
            }
            _ => {}
        }
        i += 1;
    }
    let rest: String = line[from..end].iter().collect();
    let rest = rest.trim();
    (!rest.is_empty() && rest.chars().count() <= SHOWN).then(|| rest.to_string())
}

/// Splits a runtime error into the failing call site, the innermost message and the module call chain.
/// `map_pos` maps the outermost position (the caller's own source); frame positions are within module files.
/// `source` is the code that raised the error, which a hint can quote.
pub(super) fn runtime_error(
    mut err: rhai::EvalAltResult,
    map_pos: impl Fn(rhai::Position) -> Option<Span>,
    source: Option<&str>,
) -> ScriptError {
    // Only an error raised by the code itself, not inside a function it called, is at a place in `source`.
    let written = source.and_then(|source| Written::at(source, err.position()));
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
        rhai::EvalAltResult::ErrorAssignmentToConstant(ref name, pos) => {
            constant_message(name, pos, written.as_ref().filter(|_| stack.is_empty()))
        }
        ref method @ rhai::EvalAltResult::ErrorNonPureMethodCallOnConstant(..) => {
            non_pure_message(method, written.as_ref().filter(|_| stack.is_empty()))
        }
        // Every race gets the hint, but a page or include that wasn't using copies renders again with them and drops this
        // error, so the hint is seen for a race the copies can't avoid, or for one in a data script or `where`, which
        // isn't rendered again.
        race @ rhai::EvalAltResult::ErrorDataRace(..) => format!(
            "{race}; the closure reads a value the method call is using, so copy what it reads into its own variable first, as in `let owner = data.site.owner; data.posts.filter(|p| p.author == owner)`"
        ),
        // A collection has no `pages` setter, as Rhai would write a method call's result on `pages` back through it.
        rhai::EvalAltResult::ErrorDotExpr(ref text, _)
            if text.starts_with("No writable property 'pages'") && text.contains("type 'Collection'") =>
        {
            format!("{inner}; {}", super::collection::READ_ONLY)
        }
        other => other.to_string(),
    };
    ScriptError {
        message,
        location,
        stack,
        pages: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_past_the_end_of_its_line_gives_no_hint() {
        for col in [2, 3, 9] {
            let written = Written::at("x", rhai::Position::new(1, col));
            assert!(
                written.is_none_or(|w| w.copy_first().is_none() && w.copy_receiver().is_none())
            );
        }
    }
}
