//! Edits to TOML text at the bytes of a string or a key, each checked by parsing the result again, so nothing else in
//! the file changes. Used by `reuben mv`.

use std::ops::Range;

use toml_parser::decoder::Encoding;
use toml_parser::parser::EventReceiver;
use toml_parser::{ErrorSink, Raw, Source, Span};

/// One change to the text: the bytes it replaces, and what replaces them.
pub(crate) type TextEdit = (Range<usize>, String);

/// A key as written: the path of the table it names, its bytes, and how it is quoted.
struct KeyAt {
    path: Vec<String>,
    span: Range<usize>,
    encoding: Option<Encoding>,
}

/// A value that isn't a table or a list: the key it is set at, its place in the list that holds it, its bytes, and
/// the string it decodes to, if it is one.
struct ScalarAt {
    path: Vec<String>,
    index: Option<usize>,
    span: Range<usize>,
    encoding: Option<Encoding>,
    string: Option<String>,
}

/// A list as written: the key it is set at, each item's bytes, and the bytes of the `,` after each item, if any.
struct ArrayAt {
    path: Vec<String>,
    items: Vec<Range<usize>>,
    commas: Vec<Option<Range<usize>>>,
    /// Where its `[` and its `]` are.
    open: usize,
    close: usize,
}

enum Frame {
    /// The top level, a `[table]`'s body or an inline table: its path, the dotted key being read, the key the next
    /// value is set at, and where an inline table opened.
    Table {
        path: Vec<String>,
        keys: Vec<String>,
        value: Option<Vec<String>>,
        open: usize,
    },
    /// A list: the path it is set at, the index of the item being read, where it opened, and its items so far.
    Array {
        path: Vec<String>,
        index: usize,
        open: usize,
        items: Vec<Range<usize>>,
        commas: Vec<Option<Range<usize>>>,
    },
}

/// Walks the parser's events, keeping where each key and scalar is.
struct Walk<'s> {
    text: &'s str,
    /// The header being read, as `[a.b]` or `[[a.b]]`.
    header: Option<Vec<String>>,
    stack: Vec<Frame>,
    keys: Vec<KeyAt>,
    scalars: Vec<ScalarAt>,
    arrays: Vec<ArrayAt>,
    /// Each inline table: its path, and its bytes from `{` to `}`.
    inline_tables: Vec<(Vec<String>, Range<usize>)>,
}

impl<'s> Walk<'s> {
    fn of(text: &'s str) -> Result<Walk<'s>, String> {
        let source = Source::new(text);
        let tokens = source.lex().into_vec();
        let mut walk = Walk {
            text,
            header: None,
            stack: vec![Frame::Table {
                path: Vec::new(),
                keys: Vec::new(),
                value: None,
                open: 0,
            }],
            keys: Vec::new(),
            scalars: Vec::new(),
            arrays: Vec::new(),
            inline_tables: Vec::new(),
        };
        let mut errors: Vec<toml_parser::ParseError> = Vec::new();
        toml_parser::parser::parse_document(&tokens, &mut walk, &mut errors);
        match errors.first() {
            Some(e) => Err(format!("it doesn't parse: {}", e.description())),
            None => Ok(walk),
        }
    }

    fn decoded(&self, span: Span, encoding: Option<Encoding>, key: bool) -> String {
        let raw = Raw::new_unchecked(&self.text[span.start()..span.end()], encoding, span);
        let mut out = String::new();
        match key {
            true => raw.decode_key(&mut out, &mut ()),
            false => {
                let _ = raw.decode_scalar(&mut out, &mut ());
            }
        }
        out
    }

    /// Where the value now being read goes: the key it is set at, and its index in a list.
    fn place(&mut self) -> (Vec<String>, Option<usize>) {
        match self.stack.last_mut() {
            Some(Frame::Array { path, index, .. }) => (path.clone(), Some(*index)),
            Some(Frame::Table { value, .. }) => (value.take().unwrap_or_default(), None),
            None => (Vec::new(), None),
        }
    }

    /// The path of a list or inline table opened here: a list's item takes its index as a name.
    fn opened(&mut self) -> Vec<String> {
        let (mut path, index) = self.place();
        if let Some(i) = index {
            path.push(i.to_string());
        }
        path
    }

    fn header_closed(&mut self) {
        let path = self.header.take().unwrap_or_default();
        self.stack = vec![Frame::Table {
            path,
            keys: Vec::new(),
            value: None,
            open: 0,
        }];
    }

    /// Notes `span` as an item of the list being read, if a list is.
    fn item(&mut self, span: Range<usize>) {
        if let Some(Frame::Array { items, commas, .. }) = self.stack.last_mut() {
            items.push(span);
            commas.push(None);
        }
    }
}

impl EventReceiver for Walk<'_> {
    fn std_table_open(&mut self, _: Span, _: &mut dyn ErrorSink) {
        self.header = Some(Vec::new());
    }

    fn std_table_close(&mut self, _: Span, _: &mut dyn ErrorSink) {
        self.header_closed();
    }

    fn array_table_open(&mut self, _: Span, _: &mut dyn ErrorSink) {
        self.header = Some(Vec::new());
    }

    fn array_table_close(&mut self, _: Span, _: &mut dyn ErrorSink) {
        self.header_closed();
    }

    fn inline_table_open(&mut self, span: Span, _: &mut dyn ErrorSink) -> bool {
        let path = self.opened();
        self.stack.push(Frame::Table {
            path,
            keys: Vec::new(),
            value: None,
            open: span.start(),
        });
        true
    }

    fn inline_table_close(&mut self, span: Span, _: &mut dyn ErrorSink) {
        if let Some(Frame::Table { path, open, .. }) = self.stack.pop() {
            self.inline_tables.push((path, open..span.end()));
            self.item(open..span.end());
        }
    }

    fn array_open(&mut self, span: Span, _: &mut dyn ErrorSink) -> bool {
        let path = self.opened();
        self.stack.push(Frame::Array {
            path,
            index: 0,
            open: span.start(),
            items: Vec::new(),
            commas: Vec::new(),
        });
        true
    }

    fn array_close(&mut self, span: Span, _: &mut dyn ErrorSink) {
        if let Some(Frame::Array {
            path,
            open,
            items,
            commas,
            ..
        }) = self.stack.pop()
        {
            self.arrays.push(ArrayAt {
                path,
                items,
                commas,
                open,
                close: span.start(),
            });
            self.item(open..span.end());
        }
    }

    fn simple_key(&mut self, span: Span, encoding: Option<Encoding>, _: &mut dyn ErrorSink) {
        let name = self.decoded(span, encoding, true);
        let path = match (&mut self.header, self.stack.last_mut()) {
            (Some(header), _) => {
                header.push(name);
                header.clone()
            }
            (None, Some(Frame::Table { path, keys, .. })) => {
                keys.push(name);
                path.iter().chain(keys.iter()).cloned().collect()
            }
            _ => return,
        };
        self.keys.push(KeyAt {
            path,
            span: span.start()..span.end(),
            encoding,
        });
    }

    fn key_val_sep(&mut self, _: Span, _: &mut dyn ErrorSink) {
        if let Some(Frame::Table {
            path, keys, value, ..
        }) = self.stack.last_mut()
        {
            let mut at = path.clone();
            at.append(keys);
            *value = Some(at);
        }
    }

    fn scalar(&mut self, span: Span, encoding: Option<Encoding>, _: &mut dyn ErrorSink) {
        let (path, index) = self.place();
        let string = encoding.map(|_| self.decoded(span, encoding, false));
        self.item(span.start()..span.end());
        self.scalars.push(ScalarAt {
            path,
            index,
            span: span.start()..span.end(),
            encoding,
            string,
        });
    }

    fn value_sep(&mut self, span: Span, _: &mut dyn ErrorSink) {
        if let Some(Frame::Array { index, commas, .. }) = self.stack.last_mut() {
            *index += 1;
            if let Some(last) = commas.last_mut() {
                *last = Some(span.start()..span.end());
            }
        }
    }
}

/// The items of the list set at `path` in `text`, each the string it is or `None` for anything else; `None` when
/// there is no list there or the text doesn't parse. A list inside the list counts as an item that isn't a string.
pub(crate) fn strings_at(text: &str, path: &[&str]) -> Option<Vec<Option<String>>> {
    let parsed = parse(text).ok()?;
    let list = value_at(&parsed, path)?.as_array()?;
    Some(
        list.iter()
            .map(|v| v.as_str().map(str::to_string))
            .collect(),
    )
}

/// The line, from 1, that item `index` of the list set at `path` is written on.
pub(crate) fn item_line(text: &str, path: &[String], index: usize) -> Option<usize> {
    let walk = Walk::of(text).ok()?;
    let found = walk
        .scalars
        .iter()
        .find(|s| s.path == path && s.index == Some(index))?;
    Some(text[..found.span.start].matches('\n').count() + 1)
}

/// Whether anything is set at `path` in `text`.
pub(crate) fn is_set(text: &str, path: &[&str]) -> bool {
    parse(text).is_ok_and(|v| value_at(&v, path).is_some())
}

/// Replaces each string in a list, given as (the key the list is set at, the item's index, its new value), at its
/// bytes, written with the quotes it had where the new value allows them.
pub(crate) fn replace_strings(
    text: &str,
    edits: &[(Vec<String>, usize, String)],
) -> Result<Vec<TextEdit>, String> {
    edit_lists(text, edits, &[])
}

/// Replaces strings in lists as [`replace_strings`] does and removes items, given as (the key the list is set at, the
/// item's index), with the `,` that goes with each: an item on lines of its own goes with its lines, comments on them
/// included. The edits are made at once, so the result is checked as a whole. Indexes are those of the text as it is.
pub(crate) fn edit_lists(
    text: &str,
    replace: &[(Vec<String>, usize, String)],
    remove: &[(Vec<String>, usize)],
) -> Result<Vec<TextEdit>, String> {
    let walk = Walk::of(text)?;
    let mut expected = parse(text)?;
    let mut out = replace_into(&walk, &mut expected, replace)?;
    out.extend(remove_into(text, &walk, &mut expected, remove)?);
    verified(text, &out, &expected)?;
    Ok(out)
}

fn replace_into(
    walk: &Walk,
    expected: &mut toml::Value,
    edits: &[(Vec<String>, usize, String)],
) -> Result<Vec<TextEdit>, String> {
    let mut out = Vec::new();
    for (path, index, new) in edits {
        let shown = crate::config::dotted(&path.iter().map(String::as_str).collect::<Vec<_>>());
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let Some(list) = value_at_mut(expected, &refs).and_then(toml::Value::as_array_mut) else {
            return Err(format!("`{shown}` isn't a list here"));
        };
        let Some(item) = list.get_mut(*index) else {
            return Err(format!("`{shown}` has no item {}", index + 1));
        };
        if !item.is_str() {
            return Err(format!("item {} of `{shown}` isn't a string", index + 1));
        }
        *item = toml::Value::String(new.clone());
        let found = walk
            .scalars
            .iter()
            .find(|s| s.path == *path && s.index == Some(*index) && s.string.is_some())
            .ok_or_else(|| format!("item {} of `{shown}` isn't written here", index + 1))?;
        out.push((found.span.clone(), quoted(new, found.encoding)));
    }
    Ok(out)
}

fn remove_into(
    text: &str,
    walk: &Walk,
    expected: &mut toml::Value,
    removals: &[(Vec<String>, usize)],
) -> Result<Vec<TextEdit>, String> {
    let mut paths: Vec<&Vec<String>> = removals.iter().map(|(p, _)| p).collect();
    paths.sort();
    paths.dedup();
    let mut out = Vec::new();
    for path in paths {
        let shown = crate::config::dotted(&path.iter().map(String::as_str).collect::<Vec<_>>());
        let mut gone: Vec<usize> = removals
            .iter()
            .filter(|(p, _)| p == path)
            .map(|(_, i)| *i)
            .collect();
        gone.sort();
        gone.dedup();
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let Some(list) = value_at_mut(expected, &refs).and_then(toml::Value::as_array_mut) else {
            return Err(format!("`{shown}` isn't a list here"));
        };
        let array = walk
            .arrays
            .iter()
            .find(|a| a.path == *path && a.items.len() == list.len())
            .ok_or_else(|| format!("`{shown}` isn't written here"))?;
        for i in gone.iter().rev() {
            if *i >= list.len() {
                return Err(format!("`{shown}` has no item {}", i + 1));
            }
            list.remove(*i);
        }
        // Each run of neighbouring items goes in one edit.
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for &i in &gone {
            match runs.last_mut() {
                Some((_, end)) if *end + 1 == i => *end = i,
                _ => runs.push((i, i)),
            }
        }
        for (first, last) in runs {
            out.push((removed_range(text, array, first, last), String::new()));
        }
    }
    Ok(out)
}

/// The bytes that removing items `first` to `last` of `array` takes out of `text`.
fn removed_range(text: &str, array: &ArrayAt, first: usize, last: usize) -> Range<usize> {
    let start = array.items[first].start;
    let end = array.commas[last]
        .as_ref()
        .map_or(array.items[last].end, |c| c.end);
    // On lines of their own, the whole lines go, with any comment after them.
    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[end..].find('\n').map(|i| end + i + 1);
    let rest = line_end.map_or(&text[end..], |e| &text[end..e]);
    let alone = text[line_start..start].trim().is_empty()
        && (rest.trim().is_empty() || rest.trim_start().starts_with('#'));
    if alone
        && array.commas[last].is_some()
        && let Some(line_end) = line_end
    {
        return line_start..line_end;
    }
    match (array.items.get(last + 1), first.checked_sub(1)) {
        // Up to the next item.
        (Some(next), _) => start..next.start,
        // The last items go with the `,` before them.
        (None, Some(prev)) => array.items[prev].end..end,
        (None, None) => start..end,
    }
}

/// Renames the table at `path` to `new`, its last name, wherever its key is written: in `[a.b]` headers, the headers
/// of tables inside it, dotted keys and inline tables.
pub(crate) fn rename_table(text: &str, path: &[&str], new: &str) -> Result<Vec<TextEdit>, String> {
    let (last, parent) = path.split_last().ok_or("no key to rename")?;
    let walk = Walk::of(text)?;
    let mut expected = parse(text)?;
    let shown = crate::config::dotted(path);
    let table = match value_at_mut(&mut expected, parent) {
        Some(toml::Value::Table(table)) => table,
        _ => return Err(format!("`{shown}` isn't set here")),
    };
    if table.contains_key(new) {
        let mut renamed: Vec<&str> = parent.to_vec();
        renamed.push(new);
        return Err(format!(
            "`{}` is set already",
            crate::config::dotted(&renamed)
        ));
    }
    let Some(value) = table.remove(*last) else {
        return Err(format!("`{shown}` isn't set here"));
    };
    table.insert(new.to_string(), value);
    let out: Vec<TextEdit> = walk
        .keys
        .iter()
        .filter(|k| k.path.iter().map(String::as_str).eq(path.iter().copied()))
        .map(|k| (k.span.clone(), key_text(new, k.encoding)))
        .collect();
    if out.is_empty() {
        return Err(format!("`{shown}` isn't written here"));
    }
    verified(text, &out, &expected)?;
    Ok(out)
}

/// Sets `key` of the table at `table` to the list of strings `new`, in place: the key as one string or a list
/// whose items are `new`'s first ones, written again where they differ, or missing, which a list of none stands for.
/// Items are added after the last one, a string becomes a list, and a missing key is written beside the table's
/// first key, in a `[table]`, as a dotted key or in an inline table, in the form that key is written in.
pub(crate) fn set_list(
    text: &str,
    table: &[&str],
    key: &str,
    new: &[String],
) -> Result<Vec<TextEdit>, String> {
    let walk = Walk::of(text)?;
    let mut expected = parse(text)?;
    let mut path: Vec<String> = table.iter().map(|s| s.to_string()).collect();
    let shown_table = crate::config::dotted(table);
    let Some(toml::Value::Table(at)) = value_at_mut(&mut expected, table) else {
        return Err(format!("`{shown_table}` isn't a table"));
    };
    let shown = format!("{shown_table}.{key}");
    let current: Vec<String> = match at.get(key) {
        None => Vec::new(),
        Some(toml::Value::String(s)) => vec![s.clone()],
        Some(toml::Value::Array(items)) => items
            .iter()
            .map(|v| v.as_str().map(str::to_string))
            .collect::<Option<_>>()
            .ok_or_else(|| format!("`{shown}` holds something other than text"))?,
        Some(_) => return Err(format!("`{shown}` isn't text or a list")),
    };
    if current == new {
        return Ok(Vec::new());
    }
    if current.len() > new.len() {
        return Err(format!("`{shown}` can only gain items here"));
    }
    at.insert(
        key.to_string(),
        toml::Value::Array(new.iter().cloned().map(toml::Value::String).collect()),
    );
    let joined = |items: &[String]| {
        items
            .iter()
            .map(|s| basic(s))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut out: Vec<TextEdit> = Vec::new();
    path.push(key.to_string());
    let string = walk
        .scalars
        .iter()
        .find(|s| s.path == path && s.index.is_none() && s.string.is_some());
    if let Some(string) = string {
        let span = string.span.clone();
        match new[0] == current[0] {
            true => {
                out.push((span.start..span.start, "[".into()));
                out.push((span.end..span.end, format!(", {}]", joined(&new[1..]))));
            }
            false => out.push((span, format!("[{}]", joined(new)))),
        }
    } else if let Some(array) = walk.arrays.iter().find(|a| a.path == path) {
        for (i, (prev, item)) in current.iter().zip(new).enumerate() {
            if prev == item {
                continue;
            }
            let found = walk
                .scalars
                .iter()
                .find(|s| s.path == path && s.index == Some(i) && s.string.is_some())
                .ok_or_else(|| format!("item {} of `{shown}` isn't written here", i + 1))?;
            out.push((found.span.clone(), quoted(item, found.encoding)));
        }
        let added = &new[current.len()..];
        if !added.is_empty() {
            match array.items.last() {
                Some(last) => out.push((last.end..last.end, format!(", {}", joined(added)))),
                None => {
                    let at = array.open + 1;
                    debug_assert!(at <= array.close);
                    out.push((at..at, joined(added)));
                }
            }
        }
    } else if !current.is_empty() {
        return Err(format!("`{shown}` isn't written here"));
    } else if let Some((_, span)) = walk
        .inline_tables
        .iter()
        .find(|(p, _)| p.iter().map(String::as_str).eq(table.iter().copied()))
    {
        // Just inside its `}`, after the last key's value.
        let inside = text[span.start + 1..span.end - 1].trim_end();
        let at = span.start + 1 + inside.len();
        let sep = if inside.trim().is_empty() { " " } else { ", " };
        out.push((
            at..at,
            format!("{sep}{} = [{}]", key_text(key, None), joined(new)),
        ));
    } else {
        // Beside the first key set in the table, in the same form: indented alike, or after the same dotted prefix.
        let first = walk
            .keys
            .iter()
            .filter(|k| {
                k.path.len() == table.len() + 1
                    && k.path
                        .iter()
                        .map(String::as_str)
                        .take(table.len())
                        .eq(table.iter().copied())
            })
            .min_by_key(|k| k.span.start)
            .ok_or_else(|| format!("`{shown_table}` isn't written here"))?;
        let line_start = text[..first.span.start].rfind('\n').map_or(0, |i| i + 1);
        let prefix = &text[line_start..first.span.start];
        let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
        out.push((
            line_start..line_start,
            format!(
                "{prefix}{} = [{}]{newline}",
                key_text(key, None),
                joined(new)
            ),
        ));
    }
    verified(text, &out, &expected)?;
    Ok(out)
}

fn parse(text: &str) -> Result<toml::Value, String> {
    toml::from_str::<toml::Table>(text)
        .map(toml::Value::Table)
        .map_err(|e| format!("it doesn't parse: {}", e.message()))
}

/// `text` with `edits` made.
pub(crate) fn applied(text: &str, edits: &[TextEdit]) -> String {
    let mut sorted: Vec<&TextEdit> = edits.iter().collect();
    sorted.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut out = text.to_string();
    for (range, new) in sorted {
        out.replace_range(range.clone(), new);
    }
    out
}

/// That the edited text parses to `expected`, so the edits changed nothing else.
fn verified(text: &str, edits: &[TextEdit], expected: &toml::Value) -> Result<(), String> {
    match parse(&applied(text, edits)) {
        Ok(got) if got == *expected => Ok(()),
        Ok(_) => Err("editing it would change more than that value".into()),
        Err(e) => Err(format!("once edited, {e}")),
    }
}

fn value_at<'v>(value: &'v toml::Value, path: &[&str]) -> Option<&'v toml::Value> {
    path.iter().try_fold(value, |v, name| match v {
        toml::Value::Table(t) => t.get(*name),
        toml::Value::Array(items) => items.get(name.parse::<usize>().ok()?),
        _ => None,
    })
}

fn value_at_mut<'v>(value: &'v mut toml::Value, path: &[&str]) -> Option<&'v mut toml::Value> {
    path.iter().try_fold(value, |v, name| match v {
        toml::Value::Table(t) => t.get_mut(*name),
        toml::Value::Array(items) => items.get_mut(name.parse::<usize>().ok()?),
        _ => None,
    })
}

/// `new` as a string written like one in `encoding`, or as a basic string when that can't hold it.
fn quoted(new: &str, encoding: Option<Encoding>) -> String {
    let literal_ok = !new.contains('\'') && !new.chars().any(|c| c.is_control() && c != '\t');
    match encoding {
        Some(Encoding::LiteralString) if literal_ok => format!("'{new}'"),
        Some(Encoding::MlLiteralString) if literal_ok => format!("'''{new}'''"),
        _ => basic(new),
    }
}

fn basic(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `new` as a key written like one in `encoding`: bare when it was and `new` can be.
fn key_text(new: &str, encoding: Option<Encoding>) -> String {
    let bare = !new.is_empty()
        && new
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    match encoding {
        None if bare => new.to_string(),
        Some(Encoding::LiteralString) => quoted(new, encoding),
        _ => basic(new),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replaced(text: &str, edits: &[(&[&str], usize, &str)]) -> Result<String, String> {
        let edits: Vec<(Vec<String>, usize, String)> = edits
            .iter()
            .map(|(p, i, n)| (p.iter().map(|s| s.to_string()).collect(), *i, n.to_string()))
            .collect();
        replace_strings(text, &edits).map(|e| applied(text, &e))
    }

    fn renamed(text: &str, path: &[&str], new: &str) -> Result<String, String> {
        rename_table(text, path, new).map(|e| applied(text, &e))
    }

    const FOLDERS: &[&str] = &["collections", "writing", "folders"];

    #[test]
    fn basic_and_literal_strings_keep_their_quotes() {
        let text = "[collections.writing]\nfolders = [\"blog\", 'essays'] # mine\n";
        assert_eq!(
            replaced(text, &[(FOLDERS, 0, "posts"), (FOLDERS, 1, "notes/essays")]).unwrap(),
            "[collections.writing]\nfolders = [\"posts\", 'notes/essays'] # mine\n"
        );
        // A literal string can't hold `'`.
        assert_eq!(
            replaced("a = ['x']\n", &[(&["a"], 0, "it's")]).unwrap(),
            "a = [\"it's\"]\n"
        );
        assert_eq!(
            replaced("a = [\"x\"]\n", &[(&["a"], 0, "say \"hi\"")]).unwrap(),
            "a = [\"say \\\"hi\\\"\"]\n"
        );
    }

    #[test]
    fn a_multi_line_list_with_a_trailing_comma() {
        let text =
            "[collections.writing]\nfolders = [\n  \"essays\",\n  # the blog\n  \"blog/\",\n]\n";
        assert_eq!(
            replaced(text, &[(FOLDERS, 1, "posts/")]).unwrap(),
            "[collections.writing]\nfolders = [\n  \"essays\",\n  # the blog\n  \"posts/\",\n]\n"
        );
    }

    #[test]
    fn an_inline_table_entry() {
        let text = "collections = { writing = { folders = [\"blog\"] } }\n";
        assert_eq!(
            replaced(text, &[(FOLDERS, 0, "posts")]).unwrap(),
            "collections = { writing = { folders = [\"posts\"] } }\n"
        );
        let text = "[collections]\nwriting.folders = [\"blog\"]\nwriting.exclude = [\"blog/x\"]\n";
        assert_eq!(
            replaced(
                text,
                &[
                    (FOLDERS, 0, "posts"),
                    (&["collections", "writing", "exclude"], 0, "posts/x")
                ]
            )
            .unwrap(),
            "[collections]\nwriting.folders = [\"posts\"]\nwriting.exclude = [\"posts/x\"]\n"
        );
    }

    #[test]
    fn a_header_rename_beside_a_dotted_one() {
        let text = "[collections.blog]\nname = \"journal\"\n\n[collections.blog.extra]\nx = 1\n";
        assert_eq!(
            renamed(text, &["collections", "blog"], "posts").unwrap(),
            "[collections.posts]\nname = \"journal\"\n\n[collections.posts.extra]\nx = 1\n"
        );
        let text = "[collections]\nblog.sort = \"title\"\nother.sort = \"date\"\n\n[collections.blog.extra]\nx = 1\n";
        assert_eq!(
            renamed(text, &["collections", "blog"], "posts").unwrap(),
            "[collections]\nposts.sort = \"title\"\nother.sort = \"date\"\n\n[collections.posts.extra]\nx = 1\n"
        );
        let text = "collections.blog.sort = \"date\"\ncollections.'blog'.name = \"j\"\n";
        assert_eq!(
            renamed(text, &["collections", "blog"], "my posts").unwrap(),
            "collections.\"my posts\".sort = \"date\"\ncollections.'my posts'.name = \"j\"\n"
        );
        // A key set inside an inline table is renamed there.
        let text = "collections = { blog = { sort = \"date\" } }\n";
        assert_eq!(
            renamed(text, &["collections", "blog"], "posts").unwrap(),
            "collections = { posts = { sort = \"date\" } }\n"
        );
        // Only that key, not one of the same name elsewhere.
        let text = "[collections.blog]\nsort = \"date\"\n[menu.blog]\nx = 1\n";
        assert_eq!(
            renamed(text, &["collections", "blog"], "posts").unwrap(),
            "[collections.posts]\nsort = \"date\"\n[menu.blog]\nx = 1\n"
        );
    }

    #[test]
    fn a_crlf_file() {
        let text = "[collections.blog]\r\nfolders = [\r\n  \"blog\",\r\n]\r\n";
        assert_eq!(
            replaced(text, &[(&["collections", "blog", "folders"], 0, "posts")]).unwrap(),
            "[collections.blog]\r\nfolders = [\r\n  \"posts\",\r\n]\r\n"
        );
        assert_eq!(
            renamed(text, &["collections", "blog"], "posts").unwrap(),
            "[collections.posts]\r\nfolders = [\r\n  \"blog\",\r\n]\r\n"
        );
    }

    #[test]
    fn what_cant_be_edited_is_refused() {
        // An item that isn't a string, or isn't there.
        let err = replaced(
            "[c]\nfolders = [1, \"a\"]\n",
            &[(&["c", "folders"], 0, "b")],
        )
        .unwrap_err();
        assert!(err.contains("isn't a string"), "{err}");
        let err = replaced("[c]\nfolders = [\"a\"]\n", &[(&["c", "folders"], 3, "b")]).unwrap_err();
        assert!(err.contains("no item 4"), "{err}");
        // A string an include supplies isn't written in this file.
        let err = replaced("a = []\n", &[(&["a"], 0, "b")]).unwrap_err();
        assert!(err.contains("no item 1"), "{err}");
        // A list in a list is one item.
        let err = replaced("a = [[\"x\"], \"y\"]\n", &[(&["a"], 0, "z")]).unwrap_err();
        assert!(err.contains("isn't a string"), "{err}");
        assert_eq!(
            replaced("a = [[\"x\"], \"y\"]\n", &[(&["a"], 1, "z")]).unwrap(),
            "a = [[\"x\"], \"z\"]\n"
        );
        // A rename onto a key that's set, or of one that isn't.
        let err = renamed(
            "[c.blog]\nx = 1\n[c.posts]\ny = 2\n",
            &["c", "blog"],
            "posts",
        )
        .unwrap_err();
        assert!(err.contains("`c.posts` is set already"), "{err}");
        let err = renamed("[c.other]\nx = 1\n", &["c", "blog"], "posts").unwrap_err();
        assert!(err.contains("isn't set here"), "{err}");
        // Text that doesn't parse.
        let err = replaced("a = [\"x\"\n", &[(&["a"], 0, "y")]).unwrap_err();
        assert!(err.contains("doesn't parse"), "{err}");
    }

    #[test]
    fn an_edit_that_changes_more_is_refused() {
        let text = "a = [\"x\"]\nb = 1\n";
        let mut expected = parse(text).unwrap();
        *value_at_mut(&mut expected, &["a", "0"]).unwrap() = toml::Value::String("y".into());
        assert!(verified(text, &[(5..8, "\"y\"".into())], &expected).is_ok());
        // An edit past the string also changes `b`.
        let err = verified(text, &[(5..15, "\"y\"]\nb = 2".into())], &expected).unwrap_err();
        assert!(err.contains("more than that value"), "{err}");
        let err = verified(text, &[(5..8, "\"y".into())], &expected).unwrap_err();
        assert!(err.contains("once edited"), "{err}");
    }

    fn removed(text: &str, removals: &[(&[&str], usize)]) -> Result<String, String> {
        let removals: Vec<(Vec<String>, usize)> = removals
            .iter()
            .map(|(p, i)| (p.iter().map(|s| s.to_string()).collect(), *i))
            .collect();
        edit_lists(text, &[], &removals).map(|e| applied(text, &e))
    }

    #[test]
    fn items_are_removed_with_their_commas() {
        let text = "a = [\"x\", \"y\", \"z\"]\n";
        assert_eq!(
            removed(text, &[(&["a"], 0)]).unwrap(),
            "a = [\"y\", \"z\"]\n"
        );
        assert_eq!(
            removed(text, &[(&["a"], 1)]).unwrap(),
            "a = [\"x\", \"z\"]\n"
        );
        assert_eq!(
            removed(text, &[(&["a"], 2)]).unwrap(),
            "a = [\"x\", \"y\"]\n"
        );
        assert_eq!(
            removed(text, &[(&["a"], 1), (&["a"], 2)]).unwrap(),
            "a = [\"x\"]\n"
        );
        assert_eq!(
            removed(text, &[(&["a"], 0), (&["a"], 2)]).unwrap(),
            "a = [\"y\"]\n"
        );
        assert_eq!(
            removed(text, &[(&["a"], 0), (&["a"], 1), (&["a"], 2)]).unwrap(),
            "a = []\n"
        );
        assert_eq!(removed("a = ['x',]\n", &[(&["a"], 0)]).unwrap(), "a = []\n");
        // A list inside the list is an item too.
        assert_eq!(
            removed("a = [[1], \"y\"]\n", &[(&["a"], 0)]).unwrap(),
            "a = [\"y\"]\n"
        );
    }

    #[test]
    fn an_item_on_its_own_line_goes_with_the_line() {
        let text = "[c]\nexclude = [\n  \"x\", # the first\n  # about y\n  \"y\",\n]\nb = 1\n";
        assert_eq!(
            removed(text, &[(&["c", "exclude"], 0)]).unwrap(),
            "[c]\nexclude = [\n  # about y\n  \"y\",\n]\nb = 1\n"
        );
        assert_eq!(
            removed(text, &[(&["c", "exclude"], 1)]).unwrap(),
            "[c]\nexclude = [\n  \"x\", # the first\n  # about y\n]\nb = 1\n"
        );
        // Without a trailing `,`, the last item takes the one before it.
        let text = "a = [\n  \"x\",\n  \"y\"\n]\n";
        assert_eq!(
            removed(text, &[(&["a"], 1)]).unwrap(),
            "a = [\n  \"x\"\n]\n"
        );
        let text = "a = [\r\n  \"x\",\r\n  \"y\",\r\n]\r\n";
        assert_eq!(
            removed(text, &[(&["a"], 0)]).unwrap(),
            "a = [\r\n  \"y\",\r\n]\r\n"
        );
    }

    #[test]
    fn a_removal_that_cant_be_made_is_refused() {
        let err = removed("a = [\"x\"]\n", &[(&["a"], 1)]).unwrap_err();
        assert!(err.contains("no item 2"), "{err}");
        let err = removed("a = 1\n", &[(&["a"], 0)]).unwrap_err();
        assert!(err.contains("isn't a list"), "{err}");
    }

    #[test]
    fn strings_at_reads_a_list() {
        let text = "[c]\nfolders = [\"a\", 2, './b/']\n";
        assert_eq!(
            strings_at(text, &["c", "folders"]),
            Some(vec![Some("a".into()), None, Some("./b/".into())])
        );
        assert_eq!(strings_at(text, &["c", "exclude"]), None);
    }
}
