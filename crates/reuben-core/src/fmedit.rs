//! Adds addresses to a page's `aliases` in its front matter, in the style the list is written in, and checks the
//! result by parsing it again.

// `mv` calls this when it plans a page move, which comes in the next part of the work.
#![allow(dead_code)]

use std::ops::Range;

use serde_json::Value;

use crate::frontmatter;

/// An insertion into a file: `range` is where (empty, at the insertion point), and `text` what goes there.
pub(crate) type Insert = (Range<usize>, String);

/// The edit that adds each of `aliases` that isn't listed yet to the front matter of `file`, `Ok(None)` when every
/// one is, or why it can't be done safely: the author adds them by hand.
pub(crate) fn add_aliases(file: &str, aliases: &[&str]) -> Result<Option<Insert>, String> {
    let parsed =
        frontmatter::parse_raw(file).map_err(|e| format!("its front matter doesn't parse: {e}"))?;
    let listed: Vec<String> = match parsed.value.get("aliases") {
        None => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or("`aliases` holds something other than text")
            })
            .collect::<Result<_, _>>()?,
        Some(_) => return Err("`aliases` isn't a list".into()),
    };
    let mut new: Vec<&str> = Vec::new();
    for a in aliases {
        if !listed.iter().any(|l| l == a) && !new.contains(a) {
            new.push(a);
        }
    }
    if new.is_empty() {
        return Ok(None);
    }
    let bom = if file.starts_with('\u{feff}') { 3 } else { 0 };
    let text = &file[bom..];
    let first_end = text.find('\n').map_or(text.len(), |i| i + 1);
    let newline = if text[..first_end].ends_with("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let toml = text.starts_with("+++");
    let delimiter = if toml { "+++" } else { "---" };
    // The front matter's own lines, between the delimiters.
    let mut end = first_end;
    let mut lines = Vec::new();
    loop {
        let line_end = text[end..].find('\n').map_or(text.len(), |i| end + i + 1);
        let line = text[end..line_end].trim_end_matches(['\n', '\r']);
        if line == delimiter {
            break;
        }
        if line_end == end {
            return Err("its front matter has no end".into());
        }
        lines.push((end, line));
        end = line_end;
    }
    let quoted: Vec<String> = new.iter().map(|a| quote(a)).collect();
    let insert = match toml {
        true => toml_insert(&lines, first_end, &quoted, newline)?,
        false => yaml_insert(&lines, end, &quoted, newline)?,
    };
    let insert = (insert.0.start + bom..insert.0.end + bom, insert.1);
    let mut edited = file.to_string();
    edited.replace_range(insert.0.clone(), &insert.1);
    // The whole map must be the same, with only the new aliases added at the end of the list.
    let mut want = parsed.value.clone();
    let all: Vec<Value> = listed
        .into_iter()
        .chain(new.iter().map(|a| a.to_string()))
        .map(Value::String)
        .collect();
    want.insert("aliases".into(), Value::Array(all));
    match frontmatter::parse_raw(&edited) {
        Ok(after) if after.value == want => Ok(Some(insert)),
        _ => Err("adding to `aliases` here would change other front matter".into()),
    }
}

/// `s` in double quotes, with `\` and `"` escaped, which YAML and TOML read alike.
fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Where `[` … `]` closes in `text` from the `[` at `open`, skipping quoted strings; `None` when it doesn't, or when
/// `comments` are refused and one is inside.
fn closing_bracket(
    text: &str,
    open: usize,
    refuse_comments: bool,
) -> Result<Option<usize>, String> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = open;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'"' | b'\'' => {
                i += 1;
                while let Some(&c) = bytes.get(i) {
                    if c == b'\\' && b == b'"' {
                        i += 1;
                    } else if c == b {
                        break;
                    }
                    i += 1;
                }
            }
            b'#' if refuse_comments => return Err("its `aliases` list has comments inside".into()),
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(Some(i));
                }
            }
            _ => {}
        }
        i += 1;
    }
    Ok(None)
}

/// Where in `text` to add `items` to the flow list from `open` to `close` (just after its last item, so the spacing
/// around the brackets stays), and what to add.
fn into_flow(text: &str, open: usize, close: usize, items: &[String]) -> (usize, String) {
    let inside = text[open + 1..close].trim_end();
    let at = open + 1 + inside.len();
    let joined = items.join(", ");
    let add = match inside.trim_start() {
        "" => joined,
        s if s.ends_with(',') => format!(" {joined}"),
        _ => format!(", {joined}"),
    };
    (at, add)
}

/// `at` in the joined `text` of some lines, as an offset in the file, from each line's (offset in `text`, start).
fn in_file(offsets: &[(usize, usize)], at: usize) -> Option<usize> {
    offsets
        .iter()
        .rev()
        .find(|(o, _)| *o <= at)
        .map(|(o, s)| s + at - o)
}

/// The insertion for YAML front matter whose lines are `lines` and whose closing delimiter starts at `end`.
fn yaml_insert(
    lines: &[(usize, &str)],
    end: usize,
    items: &[String],
    newline: &str,
) -> Result<Insert, String> {
    // Anchors and aliases tie values together, which an edit could pull apart.
    if lines.iter().any(|(_, l)| has_anchor(l)) {
        return Err("its front matter uses a YAML anchor or alias".into());
    }
    let key = lines.iter().position(|(_, l)| {
        l.strip_prefix("aliases")
            .is_some_and(|r| r.trim_start().starts_with(':'))
    });
    let Some(k) = key else {
        return Ok((
            end..end,
            format!("aliases: [{}]{newline}", items.join(", ")),
        ));
    };
    let line = lines[k].1;
    let after_colon = line.find(':').map_or(line.len(), |c| c + 1);
    let rest = line[after_colon..].trim_start();
    if rest.starts_with('[') {
        // A flow list, which may go on over several lines.
        let mut text = String::new();
        let mut offsets = Vec::new();
        for (s, l) in &lines[k..] {
            offsets.push((text.len(), *s));
            text.push_str(l);
            text.push('\n');
        }
        let open = line.len() - rest.len();
        let close =
            closing_bracket(&text, open, false)?.ok_or("its `aliases` list isn't closed")?;
        let (at, add) = into_flow(&text, open, close, items);
        let at = in_file(&offsets, at).ok_or("its `aliases` list isn't closed")?;
        return Ok((at..at, add));
    }
    if !(rest.is_empty() || rest.starts_with('#')) {
        return Err("`aliases` isn't written as a list".into());
    }
    // A block list: its items, with what they go on to on later lines, are the lines after the key that are blank,
    // comments, `- ` items at the first item's indent, or indented further.
    let mut indent = None;
    let mut last = k;
    for (i, (_, l)) in lines.iter().enumerate().skip(k + 1) {
        let trimmed = l.trim_start();
        let at = l.len() - trimmed.len();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        match indent {
            None if trimmed.starts_with("- ") || trimmed == "-" => {
                indent = Some(at);
                last = i;
            }
            Some(n) if at == n && (trimmed.starts_with("- ") || trimmed == "-") => last = i,
            Some(n) if at > n => last = i,
            _ => break,
        }
    }
    let Some(indent) = indent else {
        return Err("`aliases` has no items to add to".into());
    };
    let after = lines.get(last + 1).map_or(end, |(s, _)| *s);
    let pad = " ".repeat(indent);
    let text: String = items
        .iter()
        .map(|i| format!("{pad}- {i}{newline}"))
        .collect();
    Ok((after..after, text))
}

/// Whether a YAML line defines or uses an anchor (`&name`, `*name`) outside quotes.
fn has_anchor(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut quote = None;
    for (i, &b) in bytes.iter().enumerate() {
        match (quote, b) {
            (None, b'"' | b'\'') => quote = Some(b),
            (Some(q), c) if c == q => quote = None,
            (None, b'#') if i == 0 || bytes[i - 1] == b' ' => return false,
            (None, b'&' | b'*') => {
                let before = i.checked_sub(1).map(|p| bytes[p]);
                let starts =
                    before.is_none_or(|c| matches!(c, b' ' | b'[' | b',' | b'{' | b'-' | b':'));
                if starts
                    && bytes
                        .get(i + 1)
                        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// The insertion for TOML front matter whose lines are `lines`, the first starting at `body_start`.
fn toml_insert(
    lines: &[(usize, &str)],
    body_start: usize,
    items: &[String],
    newline: &str,
) -> Result<Insert, String> {
    // Only the keys before the first table are the page's own.
    let top: Vec<&(usize, &str)> = lines
        .iter()
        .take_while(|(_, l)| !l.trim_start().starts_with('['))
        .collect();
    let key = top.iter().position(|(_, l)| {
        l.trim_start()
            .strip_prefix("aliases")
            .is_some_and(|r| r.trim_start().starts_with('='))
    });
    let Some(k) = key else {
        return Ok((
            body_start..body_start,
            format!("aliases = [{}]{newline}", items.join(", ")),
        ));
    };
    let mut text = String::new();
    let mut offsets = Vec::new();
    for (s, l) in &lines[k..] {
        offsets.push((text.len(), *s));
        text.push_str(l);
        text.push('\n');
    }
    let Some(open) = text.find('[').filter(|&o| text[..o].contains('=')) else {
        return Err("`aliases` isn't written as an inline array".into());
    };
    let close = closing_bracket(&text, open, true)?.ok_or("its `aliases` array isn't closed")?;
    let (at, add) = into_flow(&text, open, close, items);
    let at = in_file(&offsets, at).ok_or("its `aliases` array isn't closed")?;
    Ok((at..at, add))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn added(file: &str, aliases: &[&str]) -> String {
        let (range, text) = add_aliases(file, aliases)
            .unwrap_or_else(|e| panic!("{e} in {file:?}"))
            .unwrap_or_else(|| panic!("nothing to add in {file:?}"));
        let mut out = file.to_string();
        out.replace_range(range, &text);
        out
    }

    #[test]
    fn yaml_without_aliases() {
        assert_eq!(
            added("---\ntitle: T\n---\nbody\n", &["/a/"]),
            "---\ntitle: T\naliases: [\"/a/\"]\n---\nbody\n"
        );
        assert_eq!(
            added("---\ntitle: T\nnote: |\n  line\n---\nb\n", &["/a/"]),
            "---\ntitle: T\nnote: |\n  line\naliases: [\"/a/\"]\n---\nb\n"
        );
    }

    #[test]
    fn yaml_flow_lists() {
        for (before, after) in [
            ("aliases: []", "aliases: [\"/a/\"]"),
            ("aliases: [/x/]", "aliases: [/x/, \"/a/\"]"),
            (
                "aliases: [\"/x/\", '/y/']",
                "aliases: [\"/x/\", '/y/', \"/a/\"]",
            ),
            ("aliases: [/x/, ]", "aliases: [/x/, \"/a/\" ]"),
            ("aliases: [ /x/ ]", "aliases: [ /x/, \"/a/\" ]"),
            (
                "aliases: [\"/]x/\"] # note",
                "aliases: [\"/]x/\", \"/a/\"] # note",
            ),
        ] {
            let file = format!("---\ntitle: T\n{before}\n---\n");
            assert_eq!(
                added(&file, &["/a/"]),
                format!("---\ntitle: T\n{after}\n---\n"),
                "{before}"
            );
        }
        let file = "---\ntitle: T\naliases: [\n  /x/,\n  /y/\n]\n---\n";
        assert_eq!(
            added(file, &["/a/"]),
            "---\ntitle: T\naliases: [\n  /x/,\n  /y/, \"/a/\"\n]\n---\n"
        );
    }

    #[test]
    fn yaml_block_lists() {
        let file = "---\naliases:\n  - /x/ # first\n  - /y/\ntitle: T\n---\n";
        assert_eq!(
            added(file, &["/a/"]),
            "---\naliases:\n  - /x/ # first\n  - /y/\n  - \"/a/\"\ntitle: T\n---\n"
        );
        let file = "---\ntitle: T\naliases:\n- /x/\n---\n";
        assert_eq!(
            added(file, &["/a/"]),
            "---\ntitle: T\naliases:\n- /x/\n- \"/a/\"\n---\n"
        );
        let file = "---\ntitle: T\naliases:\n    - >\n      /x/\n\n    - /y/\n---\n";
        assert_eq!(
            added(file, &["/a/"]),
            "---\ntitle: T\naliases:\n    - >\n      /x/\n\n    - /y/\n    - \"/a/\"\n---\n"
        );
    }

    #[test]
    fn line_endings_marks_and_quotes() {
        let file = "\u{feff}---\r\ntitle: T\r\n---\r\nb\r\n";
        assert_eq!(
            added(file, &["/a/"]),
            "\u{feff}---\r\ntitle: T\r\naliases: [\"/a/\"]\r\n---\r\nb\r\n"
        );
        let file = "---\ntitle: T\n---\n";
        assert_eq!(
            added(file, &["/q\"\\/"]),
            "---\ntitle: T\naliases: [\"/q\\\"\\\\/\"]\n---\n"
        );
        let file = "---\ntitle: T\nlast: |+\n  kept\n\n---\n";
        assert!(add_aliases(file, &["/a/"]).is_ok());
    }

    #[test]
    fn toml() {
        assert_eq!(
            added("+++\ntitle = \"T\"\n\n[extra]\nx = 1\n+++\n", &["/a/"]),
            "+++\naliases = [\"/a/\"]\ntitle = \"T\"\n\n[extra]\nx = 1\n+++\n"
        );
        assert_eq!(
            added("+++\ntitle = \"T\"\naliases = [\"/x/\"]\n+++\n", &["/a/"]),
            "+++\ntitle = \"T\"\naliases = [\"/x/\", \"/a/\"]\n+++\n"
        );
        assert_eq!(
            added(
                "+++\ntitle = \"T\"\naliases = [\n  \"/x/\",\n]\n+++\n",
                &["/a/"]
            ),
            "+++\ntitle = \"T\"\naliases = [\n  \"/x/\", \"/a/\"\n]\n+++\n"
        );
        // A table header inside a string isn't one; the parse of the result confirms the edit.
        assert_eq!(
            added("+++\ntitle = \"\"\"\n[x]\n\"\"\"\n+++\n", &["/a/"]),
            "+++\naliases = [\"/a/\"]\ntitle = \"\"\"\n[x]\n\"\"\"\n+++\n"
        );
        // An `aliases` inside a table isn't the page's.
        assert_eq!(
            added(
                "+++\ntitle = \"T\"\n[extra]\naliases = [\"/x/\"]\n+++\n",
                &["/a/"]
            ),
            "+++\naliases = [\"/a/\"]\ntitle = \"T\"\n[extra]\naliases = [\"/x/\"]\n+++\n"
        );
    }

    #[test]
    fn two_at_once_and_already_listed() {
        assert_eq!(
            added(
                "---\ntitle: T\naliases: [/x/]\n---\n",
                &["/a/", "/b/", "/x/"]
            ),
            "---\ntitle: T\naliases: [/x/, \"/a/\", \"/b/\"]\n---\n"
        );
        assert_eq!(
            add_aliases("---\ntitle: T\naliases: ['/a/']\n---\n", &["/a/"]),
            Ok(None)
        );
        assert_eq!(
            add_aliases("+++\ntitle = \"T\"\naliases = ['/a/']\n+++\n", &["/a/"]),
            Ok(None)
        );
    }

    #[test]
    fn refused() {
        for file in [
            "---\ntitle: &t T\nother: *t\n---\n",
            "---\ntitle: T\naliases: /x/\n---\n",
            "+++\ntitle = \"T\"\naliases = [\n  \"/x/\", # one\n]\n+++\n",
            "---\ntitle: [\n---\n",
            "---\ntitle: T\naliases: [1]\n---\n",
            "+++\ntitle = \"T\"\naliases.x = 1\n+++\n",
            // Only parsing the result shows these would break.
            "---\n{title: T}\n---\n",
            "---\n{title: T,\n aliases: [/x/]}\n---\n",
        ] {
            assert!(add_aliases(file, &["/a/"]).is_err(), "{file:?}");
        }
    }
}
