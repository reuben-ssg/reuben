//! The string literals of a Rhai script, with their lines, skipping comments, as `locate.rs`'s tokenizer reads them.

/// One string literal: its text with escapes decoded, the line it starts on (counted from 1), and the name just before
/// it, ignoring `(` and spaces (`include` for `include("x")`, `import` for `import "x"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Literal {
    pub text: String,
    pub line: usize,
    pub callee: Option<String>,
}

/// Every `"…"` and `` `…` `` literal in `src`. A backtick string is taken as written, interpolations and all.
pub(crate) fn literals(src: &str) -> Vec<Literal> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let (mut i, mut line) = (0, 1);
    // The last name seen, and whether only `(` and spaces have come since.
    let mut last_name: Option<String> = None;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            '\n' => line += 1,
            ' ' | '\t' | '\r' | '(' => {}
            '/' if next == Some('/') => {
                while i + 1 < chars.len() && chars[i + 1] != '\n' {
                    i += 1;
                }
            }
            '/' if next == Some('*') => {
                let mut nesting = 1;
                i += 2;
                while i < chars.len() && nesting > 0 {
                    match (chars[i], chars.get(i + 1)) {
                        ('/', Some('*')) => {
                            nesting += 1;
                            i += 1;
                        }
                        ('*', Some('/')) => {
                            nesting -= 1;
                            i += 1;
                        }
                        ('\n', _) => line += 1,
                        _ => {}
                    }
                    i += 1;
                }
                last_name = None;
                continue;
            }
            '\'' => {
                // A character literal.
                i += 1;
                while i < chars.len() && chars[i] != '\'' && chars[i] != '\n' {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                last_name = None;
            }
            '"' | '`' => {
                let start_line = line;
                let mut inner_literals = Vec::new();
                let mut text = String::new();
                i += 1;
                while i < chars.len() && chars[i] != c {
                    let ch = chars[i];
                    if ch == '\n' {
                        line += 1;
                    }
                    if ch == '\\' && c == '"' {
                        i += 1;
                        match chars.get(i) {
                            Some('n') => text.push('\n'),
                            Some('t') => text.push('\t'),
                            Some('r') => text.push('\r'),
                            Some('0') => text.push('\0'),
                            Some('\n') => line += 1,
                            // `\xHH`, `\uHHHH` and `\UHHHHHHHH`.
                            Some(&kind @ ('x' | 'u' | 'U')) => {
                                let digits = match kind {
                                    'x' => 2,
                                    'u' => 4,
                                    _ => 8,
                                };
                                let hex: String = chars[i + 1..].iter().take(digits).collect();
                                match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                                    Some(decoded) if hex.len() == digits => {
                                        text.push(decoded);
                                        i += digits;
                                    }
                                    _ => text.push(kind),
                                }
                            }
                            Some(&other) => text.push(other),
                            None => {}
                        }
                    } else if ch == '$' && c == '`' && chars.get(i + 1) == Some(&'{') {
                        // An interpolation is code: its literals are read too, on their own lines.
                        let start = i + 2;
                        let mut depth = 1;
                        let mut end = start;
                        while end < chars.len() {
                            match chars[end] {
                                '{' => depth += 1,
                                '}' => {
                                    depth -= 1;
                                    if depth == 0 {
                                        break;
                                    }
                                }
                                _ => {}
                            }
                            end += 1;
                        }
                        let code: String = chars[start..end.min(chars.len())].iter().collect();
                        for mut inner in literals(&code) {
                            inner.line += line - 1;
                            inner_literals.push(inner);
                        }
                        text.extend(&chars[i..(end + 1).min(chars.len())]);
                        line += code.matches('\n').count();
                        i = end;
                    } else {
                        text.push(ch);
                    }
                    i += 1;
                }
                out.push(Literal {
                    text,
                    line: start_line,
                    callee: last_name.take(),
                });
                out.append(&mut inner_literals);
            }
            c if c.is_alphabetic() || c == '_' => {
                let start = i;
                while i + 1 < chars.len() && (chars[i + 1].is_alphanumeric() || chars[i + 1] == '_')
                {
                    i += 1;
                }
                last_name = Some(chars[start..=i].iter().collect());
            }
            _ => last_name = None,
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(src: &str) -> Vec<(String, usize, Option<String>)> {
        literals(src)
            .into_iter()
            .map(|l| (l.text, l.line, l.callee))
            .collect()
    }

    #[test]
    fn literals_have_their_text_line_and_callee() {
        let src = "import \"../x\" as x;\n// \"not this\"\n/* \"nor\n this\" */ let a = include( \"./_c.md\");\nlet b = 'q'; let c = `t\"${1}`;\nf(\"a\\\"b\\\\c\\n\", 1)";
        assert_eq!(
            texts(src),
            [
                ("../x".into(), 1, Some("import".into())),
                ("./_c.md".into(), 4, Some("include".into())),
                ("t\"${1}".into(), 5, None),
                ("a\"b\\c\n".into(), 6, Some("f".into())),
            ]
        );
    }

    #[test]
    fn a_literal_after_other_tokens_has_no_callee() {
        assert_eq!(texts("x + \"a\""), [("a".into(), 1, None)]);
        assert_eq!(texts("f(1, \"a\")"), [("a".into(), 1, None)]);
        assert_eq!(
            texts("\"a\nb\" \"c\""),
            [("a\nb".into(), 1, None), ("c".into(), 2, None)]
        );
    }

    #[test]
    fn interpolations_and_escapes_are_read() {
        assert_eq!(
            texts("`a ${include(\"./_c.md\")}\n${ {1} } b`\n\"\\x41\\u00e9\\xZ\""),
            [
                ("a ${include(\"./_c.md\")}\n${ {1} } b".into(), 1, None),
                ("./_c.md".into(), 1, Some("include".into())),
                ("A\u{e9}xZ".into(), 3, None),
            ]
        );
    }

    #[test]
    fn an_unclosed_literal_runs_to_the_end() {
        assert_eq!(texts("f(\"abc"), [("abc".into(), 1, Some("f".into()))]);
    }
}
