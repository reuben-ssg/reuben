//! Adds addresses to a page's `aliases`, and sets a `generate` file's `generate.prev_address`, in its front matter,
//! in the style each is written in, and checks the result by parsing it again.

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

/// The edits that make `generate.prev_address` in the front matter of `file` the list `list`, whose first items are
/// the ones written now, each written again only where it differs, or why it can't be done safely: the author sets it
/// by hand. A pattern written as one string becomes a list. No edits when the list is as written.
pub(crate) fn set_generate_prev_address(
    file: &str,
    list: &[String],
) -> Result<Vec<Insert>, String> {
    let parsed =
        frontmatter::parse_raw(file).map_err(|e| format!("its front matter doesn't parse: {e}"))?;
    let Some(Value::Object(generate)) = parsed.value.get("generate") else {
        return Err("`generate` isn't a table".into());
    };
    let current: Vec<String> = match generate.get("prev_address") {
        None => Vec::new(),
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| v.as_str().map(str::to_string))
            .collect::<Option<_>>()
            .ok_or("`generate.prev_address` holds something other than text")?,
        Some(_) => return Err("`generate.prev_address` isn't a pattern or a list".into()),
    };
    if current == list {
        return Ok(Vec::new());
    }
    if current.len() > list.len() {
        return Err("`generate.prev_address` can only gain patterns".into());
    }
    let bom = if file.starts_with('\u{feff}') { 3 } else { 0 };
    let text = &file[bom..];
    let (lines, body_start, end, newline) = front_lines(text)?;
    let edits = match text.starts_with("+++") {
        true => {
            crate::tomledit::set_list(&text[body_start..end], &["generate"], "prev_address", list)?
                .into_iter()
                .map(|(r, t)| (r.start + body_start..r.end + body_start, t))
                .collect()
        }
        false => yaml_prev_edits(&lines, end, &current, list, newline)?,
    };
    let edits: Vec<Insert> = edits
        .into_iter()
        .map(|(r, t)| (r.start + bom..r.end + bom, t))
        .collect();
    let edited = crate::tomledit::applied(file, &edits);
    let mut want = parsed.value.clone();
    if let Some(Value::Object(g)) = want.get_mut("generate") {
        g.insert(
            "prev_address".into(),
            Value::Array(list.iter().cloned().map(Value::String).collect()),
        );
    }
    match frontmatter::parse_raw(&edited) {
        Ok(after) if after.value == want => Ok(edits),
        _ => Err("setting `generate.prev_address` here would change other front matter".into()),
    }
}

/// The front matter's own lines in `text` (without a byte order mark), each with its offset; where the first starts;
/// where the closing delimiter starts; and the newline the file uses.
#[allow(clippy::type_complexity)]
fn front_lines(text: &str) -> Result<(Vec<(usize, &str)>, usize, usize, &'static str), String> {
    let first_end = text.find('\n').map_or(text.len(), |i| i + 1);
    let newline = if text[..first_end].ends_with("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let delimiter = if text.starts_with("+++") {
        "+++"
    } else {
        "---"
    };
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
    Ok((lines, first_end, end, newline))
}

/// Where the value of the YAML key `name` starts in `line`, a line or an entry of a flow map that starts with the
/// key, plain or quoted.
fn yaml_key(line: &str, name: &str) -> Option<usize> {
    let rest = [name.to_string(), format!("\"{name}\""), format!("'{name}'")]
        .iter()
        .find_map(|k| line.strip_prefix(k.as_str()))?;
    let after = rest.trim_start().strip_prefix(':')?;
    if !(after.is_empty() || after.starts_with([' ', '\t'])) {
        return None;
    }
    Some(line.len() - after.len())
}

/// The lines from `lines[k]` on joined with `\n`, with each line's (offset in the joined text, offset in the file).
#[allow(clippy::type_complexity)]
fn joined_from(lines: &[(usize, &str)], k: usize) -> (String, Vec<(usize, usize)>) {
    let mut text = String::new();
    let mut offsets = Vec::new();
    for (s, l) in &lines[k..] {
        offsets.push((text.len(), *s));
        text.push_str(l);
        text.push('\n');
    }
    (text, offsets)
}

/// Where the bracket or brace opened at `open` closes in `text`, skipping quoted strings and comments.
fn closing(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = open;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'"' | b'\'' => i = quoted_end(bytes, i),
            b'#' if i == 0 || bytes[i - 1].is_ascii_whitespace() => {
                i = text[i..].find('\n').map_or(bytes.len(), |n| i + n);
            }
            b'[' | b'{' => depth += 1,
            b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The index of the quote that closes the string opened at `open`.
fn quoted_end(bytes: &[u8], open: usize) -> usize {
    let q = bytes[open];
    let mut i = open + 1;
    while let Some(&c) = bytes.get(i) {
        if c == b'\\' && q == b'"' {
            i += 1;
        } else if c == q {
            // In single quotes, `''` is one quote.
            if q == b'\'' && bytes.get(i + 1) == Some(&b'\'') {
                i += 1;
            } else {
                return i;
            }
        }
        i += 1;
    }
    bytes.len()
}

/// The items of the flow collection from `open` to `close` in `text`, each trimmed, split at the commas outside any
/// nested collection or string.
fn flow_items(text: &str, open: usize, close: usize) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = open + 1;
    let mut i = open + 1;
    let mut push = |from: usize, to: usize| {
        let item = &text[from..to];
        let lead = item.len() - item.trim_start().len();
        let trimmed = item.trim();
        if !trimmed.is_empty() {
            out.push(from + lead..from + lead + trimmed.len());
        }
    };
    while i < close {
        match bytes[i] {
            b'"' | b'\'' => i = quoted_end(bytes, i),
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                push(start, i);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    push(start, close);
    out
}

/// A scalar value at the start of `rest`: its length, without a comment after it.
fn scalar_len(rest: &str) -> usize {
    let bytes = rest.as_bytes();
    if matches!(bytes.first(), Some(b'"' | b'\'')) {
        return (quoted_end(bytes, 0) + 1).min(rest.len());
    }
    let end = rest.find(" #").unwrap_or(rest.len());
    rest[..end].trim_end().len()
}

/// The edits that make a list whose items are `current`, written as the flow list with `items` (in the file, the
/// `[` at `open`), into `new`.
fn flow_list_edits(
    open: usize,
    items: &[Range<usize>],
    current: &[String],
    new: &[String],
) -> Vec<Insert> {
    let mut out: Vec<Insert> = current
        .iter()
        .zip(new)
        .zip(items)
        .filter(|((prev, item), _)| prev != item)
        .map(|((_, item), at)| (at.clone(), quote(item)))
        .collect();
    let added: Vec<String> = new[current.len()..].iter().map(|a| quote(a)).collect();
    if !added.is_empty() {
        match items.last() {
            Some(last) => out.push((last.end..last.end, format!(", {}", added.join(", ")))),
            None => out.push((open + 1..open + 1, added.join(", "))),
        }
    }
    out
}

/// The edits for a value written as the one string at `span` in the file, whose items are `current`, to become the
/// list `new`.
fn string_edits(span: Range<usize>, current: &[String], new: &[String]) -> Vec<Insert> {
    let all: Vec<String> = new.iter().map(|a| quote(a)).collect();
    match current.first() == new.first() {
        true => vec![
            (span.start..span.start, "[".into()),
            (span.end..span.end, format!(", {}]", all[1..].join(", "))),
        ],
        false => vec![(span, format!("[{}]", all.join(", ")))],
    }
}

/// The edits to the value written from `at` in the joined text, up to `limit` at most, flow list or string, mapped to
/// the file by `offsets`.
fn value_edits(
    text: &str,
    offsets: &[(usize, usize)],
    (at, limit): (usize, usize),
    current: &[String],
    new: &[String],
) -> Result<Vec<Insert>, String> {
    let file = |i: usize| in_file(offsets, i).ok_or("`generate.prev_address` isn't closed");
    let rest = &text[at..limit];
    if rest.starts_with('[') {
        let close = closing(text, at).ok_or("its `generate.prev_address` list isn't closed")?;
        let mut items = Vec::new();
        for r in flow_items(text, at, close) {
            items.push(file(r.start)?..file(r.end)?);
        }
        if items.len() != current.len() {
            return Err("`generate.prev_address` isn't written as its items".into());
        }
        return Ok(flow_list_edits(file(at)?, &items, current, new));
    }
    if current.len() != 1 {
        return Err("`generate.prev_address` isn't written as a list".into());
    }
    let len = scalar_len(rest.lines().next().unwrap_or(""));
    Ok(string_edits(file(at)?..file(at + len)?, current, new))
}

/// The edits for YAML front matter whose lines are `lines` and whose closing delimiter starts at `end`.
fn yaml_prev_edits(
    lines: &[(usize, &str)],
    end: usize,
    current: &[String],
    new: &[String],
    newline: &str,
) -> Result<Vec<Insert>, String> {
    let all = |items: &[String]| {
        items
            .iter()
            .map(|a| quote(a))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (k, after) = lines
        .iter()
        .enumerate()
        .find_map(|(i, (_, l))| yaml_key(l, "generate").map(|a| (i, a)))
        .ok_or("`generate` isn't written as a key of its own")?;
    let line = lines[k].1;
    let rest = line[after..].trim_start();
    if rest.starts_with('{') {
        // A flow map, which may go on over several lines.
        let (text, offsets) = joined_from(lines, k);
        let open = line.len() - rest.len();
        let close = closing(&text, open).ok_or("its `generate` map isn't closed")?;
        let entries = flow_items(&text, open, close);
        let found = entries
            .iter()
            .find_map(|r| yaml_key(&text[r.clone()], "prev_address").map(|a| (r.start + a, r.end)));
        return match found {
            Some((at, limit)) => {
                let at = at + text[at..limit].len() - text[at..limit].trim_start().len();
                value_edits(&text, &offsets, (at, limit), current, new)
            }
            None => {
                let at = entries.last().map_or(open + 1, |r| r.end);
                let at = in_file(&offsets, at).ok_or("its `generate` map isn't closed")?;
                let sep = if entries.is_empty() { "" } else { ", " };
                Ok(vec![(at..at, format!("{sep}prev_address: [{}]", all(new)))])
            }
        };
    }
    if !(rest.is_empty() || rest.starts_with('#')) {
        return Err("`generate` isn't written as a map".into());
    }
    // A block map: the lines after the key that are blank, comments, or indented.
    let mut indent = None;
    let mut last = k;
    for (i, (_, l)) in lines.iter().enumerate().skip(k + 1) {
        let trimmed = l.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let at = l.len() - trimmed.len();
        if at == 0 {
            break;
        }
        indent.get_or_insert(at);
        last = i;
    }
    let indent = indent.ok_or("`generate` has no keys")?;
    let key = (k + 1..=last).find_map(|i| {
        let l = lines[i].1;
        let trimmed = l.trim_start();
        (l.len() - trimmed.len() == indent)
            .then(|| yaml_key(trimmed, "prev_address").map(|a| (i, indent + a)))
            .flatten()
    });
    let Some((j, after)) = key else {
        let at = lines.get(last + 1).map_or(end, |(s, _)| *s);
        let pad = " ".repeat(indent);
        return Ok(vec![(
            at..at,
            format!("{pad}prev_address: [{}]{newline}", all(new)),
        )]);
    };
    let line = lines[j].1;
    let rest = line[after..].trim_start();
    if !(rest.is_empty() || rest.starts_with('#')) {
        let (text, offsets) = joined_from(lines, j);
        let at = line.len() - rest.len();
        return value_edits(&text, &offsets, (at, text.len()), current, new);
    }
    // A block list: `- ` items indented further than the key, with what they go on to on later lines.
    let mut item_indent = None;
    let mut items: Vec<Range<usize>> = Vec::new();
    let mut last_item = j;
    for (i, (s, l)) in lines.iter().enumerate().skip(j + 1) {
        let trimmed = l.trim_start();
        let at = l.len() - trimmed.len();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let dash = trimmed == "-" || trimmed.starts_with("- ");
        match item_indent {
            None if dash && at >= indent => item_indent = Some(at),
            Some(n) if dash && at == n => {}
            Some(n) if at > n => {
                // A value that goes on over lines can't be rewritten.
                items.push(0..0);
                last_item = i;
                continue;
            }
            _ => break,
        }
        let value = trimmed[1..].trim_start();
        let start = s + l.len() - value.len();
        items.push(start..start + scalar_len(value));
        last_item = i;
    }
    let item_indent = item_indent.ok_or("`generate.prev_address` has no items to add to")?;
    if items.len() != current.len() {
        return Err("`generate.prev_address` has items written over several lines".into());
    }
    let mut out: Vec<Insert> = current
        .iter()
        .zip(new)
        .zip(&items)
        .filter(|((prev, item), _)| prev != item)
        .map(|((_, item), at)| (at.clone(), quote(item)))
        .collect();
    let added = &new[current.len()..];
    if !added.is_empty() {
        let at = lines.get(last_item + 1).map_or(end, |(s, _)| *s);
        let pad = " ".repeat(item_indent);
        let text: String = added
            .iter()
            .map(|a| format!("{pad}- {}{newline}", quote(a)))
            .collect();
        out.push((at..at, text));
    }
    Ok(out)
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
            // An anchor on the list ties another value to it.
            "---\ntitle: T\naliases: &a [/x/]\nother: *a\n---\n",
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

    #[test]
    fn emphasis_and_anchors_elsewhere_are_fine() {
        assert_eq!(
            added(
                "---\ntitle: The *best* guide\ndescription: |\n  Use *this* & that\n---\n",
                &["/a/"]
            ),
            "---\ntitle: The *best* guide\ndescription: |\n  Use *this* & that\naliases: [\"/a/\"]\n---\n"
        );
        assert_eq!(
            added("---\ntitle: &t T\nextra:\n  name: *t\n---\n", &["/a/"]),
            "---\ntitle: &t T\nextra:\n  name: *t\naliases: [\"/a/\"]\n---\n"
        );
    }

    fn set(file: &str, list: &[&str]) -> String {
        let list: Vec<String> = list.iter().map(|s| s.to_string()).collect();
        let edits =
            set_generate_prev_address(file, &list).unwrap_or_else(|e| panic!("{e} in {file:?}"));
        assert!(!edits.is_empty(), "nothing to set in {file:?}");
        crate::tomledit::applied(file, &edits)
    }

    const TWO: &[&str] = &["/a/:slug/", "/b/:slug/"];

    #[test]
    fn prev_address_in_a_yaml_block_map() {
        let head = "---\ntitle: T\ngenerate:\n  from: data.team\n  address: /:path/:slug/\n";
        // No key: one is added after the table's last line.
        assert_eq!(
            set(&format!("{head}draft: false\n---\nb\n"), &["/b/:slug/"]),
            format!("{head}  prev_address: [\"/b/:slug/\"]\ndraft: false\n---\nb\n")
        );
        for (before, after) in [
            // A string becomes a list.
            (
                "  prev_address: /a/:slug/ # first\n",
                "  prev_address: [/a/:slug/, \"/b/:slug/\"] # first\n",
            ),
            (
                "  prev_address: '/a/:slug/'\n",
                "  prev_address: ['/a/:slug/', \"/b/:slug/\"]\n",
            ),
            (
                "  prev_address: [\"/a/:slug/\"]\n",
                "  prev_address: [\"/a/:slug/\", \"/b/:slug/\"]\n",
            ),
            (
                "  prev_address:\n    - /a/:slug/\n",
                "  prev_address:\n    - /a/:slug/\n    - \"/b/:slug/\"\n",
            ),
            (
                "  prev_address:\n  - /a/:slug/\n",
                "  prev_address:\n  - /a/:slug/\n  - \"/b/:slug/\"\n",
            ),
        ] {
            assert_eq!(
                set(&format!("{head}{before}---\n"), TWO),
                format!("{head}{after}---\n"),
                "{before}"
            );
        }
        // An earlier pattern is written again where it changes.
        assert_eq!(
            set(
                &format!("{head}  prev_address:\n    - /:section/x/:slug/ # kept\n---\n"),
                &["/team/x/:slug/"]
            ),
            format!("{head}  prev_address:\n    - \"/team/x/:slug/\" # kept\n---\n")
        );
        assert_eq!(
            set(
                &format!("{head}  prev_address: [/:section/x/:slug/, /z/:slug/]\n---\n"),
                &["/team/x/:slug/", "/z/:slug/", "/c/:slug/"]
            ),
            format!("{head}  prev_address: [\"/team/x/:slug/\", /z/:slug/, \"/c/:slug/\"]\n---\n")
        );
        assert_eq!(
            set(
                &format!("{head}  prev_address: /:section/x/:slug/\n---\n"),
                &["/team/x/:slug/", "/b/:slug/"]
            ),
            format!("{head}  prev_address: [\"/team/x/:slug/\", \"/b/:slug/\"]\n---\n")
        );
    }

    #[test]
    fn prev_address_in_a_yaml_flow_map_and_quoted_keys() {
        assert_eq!(
            set(
                "---\ntitle: T\ngenerate: {from: data.team, address: \"/:path/:slug/\"}\n---\n",
                &["/a/:slug/"]
            ),
            "---\ntitle: T\ngenerate: {from: data.team, address: \"/:path/:slug/\", prev_address: [\"/a/:slug/\"]}\n---\n"
        );
        assert_eq!(
            set(
                "---\ntitle: T\ngenerate: {from: data.team,\n  address: /:path/:slug/, prev_address: /a/:slug/ }\n---\n",
                TWO
            ),
            "---\ntitle: T\ngenerate: {from: data.team,\n  address: /:path/:slug/, prev_address: [/a/:slug/, \"/b/:slug/\"] }\n---\n"
        );
        assert_eq!(
            set(
                "---\ntitle: T\ngenerate: { from: data.team, address: /:path/:slug/, prev_address: [/a/:slug/] }\n---\n",
                TWO
            ),
            "---\ntitle: T\ngenerate: { from: data.team, address: /:path/:slug/, prev_address: [/a/:slug/, \"/b/:slug/\"] }\n---\n"
        );
        assert_eq!(
            set(
                "---\ntitle: T\n\"generate\":\n  'from': data.team\n  \"address\": /:path/:slug/\n  \"prev_address\": [/a/:slug/]\n---\n",
                TWO
            ),
            "---\ntitle: T\n\"generate\":\n  'from': data.team\n  \"address\": /:path/:slug/\n  \"prev_address\": [/a/:slug/, \"/b/:slug/\"]\n---\n"
        );
    }

    #[test]
    fn prev_address_in_toml() {
        let table =
            "+++\ntitle = \"T\"\n\n[generate]\nfrom = \"data.team\"\naddress = \"/:path/:slug/\"\n";
        assert_eq!(
            set(&format!("{table}+++\nb\n"), &["/a/:slug/"]),
            "+++\ntitle = \"T\"\n\n[generate]\nprev_address = [\"/a/:slug/\"]\nfrom = \"data.team\"\naddress = \"/:path/:slug/\"\n+++\nb\n"
        );
        assert_eq!(
            set(&format!("{table}prev_address = '/a/:slug/'\n+++\n"), TWO),
            format!("{table}prev_address = ['/a/:slug/', \"/b/:slug/\"]\n+++\n")
        );
        assert_eq!(
            set(
                &format!("{table}prev_address = [\n  '/:section/x/:slug/', # kept\n]\n+++\n"),
                &["/team/x/:slug/", "/b/:slug/"]
            ),
            format!("{table}prev_address = [\n  '/team/x/:slug/', \"/b/:slug/\", # kept\n]\n+++\n")
        );
        assert_eq!(
            set(
                "+++\ntitle = \"T\"\ngenerate = { from = \"data.team\", address = \"/:path/:slug/\" }\n+++\n",
                &["/a/:slug/"]
            ),
            "+++\ntitle = \"T\"\ngenerate = { from = \"data.team\", address = \"/:path/:slug/\", prev_address = [\"/a/:slug/\"] }\n+++\n"
        );
        assert_eq!(
            set(
                "+++\ntitle = \"T\"\ngenerate.from = \"data.team\"\ngenerate.address = \"/:path/:slug/\"\n+++\n",
                &["/a/:slug/"]
            ),
            "+++\ntitle = \"T\"\ngenerate.prev_address = [\"/a/:slug/\"]\ngenerate.from = \"data.team\"\ngenerate.address = \"/:path/:slug/\"\n+++\n"
        );
    }

    #[test]
    fn prev_address_in_crlf_files() {
        assert_eq!(
            set(
                "\u{feff}---\r\ntitle: T\r\ngenerate:\r\n  from: data.team\r\n  address: /:path/:slug/\r\n---\r\nb\r\n",
                &["/a/:slug/"]
            ),
            "\u{feff}---\r\ntitle: T\r\ngenerate:\r\n  from: data.team\r\n  address: /:path/:slug/\r\n  prev_address: [\"/a/:slug/\"]\r\n---\r\nb\r\n"
        );
        assert_eq!(
            set(
                "---\r\ntitle: T\r\ngenerate:\r\n  from: data.team\r\n  address: /:path/:slug/\r\n  prev_address:\r\n    - /a/:slug/\r\n---\r\n",
                TWO
            ),
            "---\r\ntitle: T\r\ngenerate:\r\n  from: data.team\r\n  address: /:path/:slug/\r\n  prev_address:\r\n    - /a/:slug/\r\n    - \"/b/:slug/\"\r\n---\r\n"
        );
        assert_eq!(
            set(
                "+++\r\ntitle = \"T\"\r\n[generate]\r\nfrom = \"data.team\"\r\naddress = \"/:path/:slug/\"\r\n+++\r\n",
                &["/a/:slug/"]
            ),
            "+++\r\ntitle = \"T\"\r\n[generate]\r\nprev_address = [\"/a/:slug/\"]\r\nfrom = \"data.team\"\r\naddress = \"/:path/:slug/\"\r\n+++\r\n"
        );
    }

    #[test]
    fn prev_address_already_set_or_refused() {
        let file = "---\ntitle: T\ngenerate:\n  from: data.team\n  address: /:path/:slug/\n  prev_address: /a/:slug/\n---\n";
        assert_eq!(
            set_generate_prev_address(file, &["/a/:slug/".to_string()]),
            Ok(Vec::new())
        );
        for file in [
            // An anchor ties another value to the list.
            "---\ntitle: T\ngenerate:\n  from: data.team\n  address: /:path/:slug/\n  prev_address: &p [/a/:slug/]\nextra: *p\n---\n",
            // A pattern written over two lines.
            "---\ntitle: T\ngenerate:\n  from: data.team\n  address: /:path/:slug/\n  prev_address:\n    - >\n      /a/:slug/\n---\n",
            "---\ntitle: T\ngenerate: data.team\n---\n",
            "---\n{title: T, generate: {from: data.team, address: /:path/:slug/}}\n---\n",
        ] {
            assert!(
                set_generate_prev_address(file, &["/a/:slug/".into(), "/b/:slug/".into()]).is_err(),
                "{file:?}"
            );
        }
    }
}
