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

enum Frame {
    /// The top level, a `[table]`'s body or an inline table: its path, the dotted key being read, and the key the
    /// next value is set at.
    Table {
        path: Vec<String>,
        keys: Vec<String>,
        value: Option<Vec<String>>,
    },
    /// A list: the path it is set at, and the index of the item being read.
    Array { path: Vec<String>, index: usize },
}

/// Walks the parser's events, keeping where each key and scalar is.
struct Walk<'s> {
    text: &'s str,
    /// The header being read, as `[a.b]` or `[[a.b]]`.
    header: Option<Vec<String>>,
    stack: Vec<Frame>,
    keys: Vec<KeyAt>,
    scalars: Vec<ScalarAt>,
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
            }],
            keys: Vec::new(),
            scalars: Vec::new(),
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
            Some(Frame::Array { path, index }) => (path.clone(), Some(*index)),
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
        }];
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

    fn inline_table_open(&mut self, _: Span, _: &mut dyn ErrorSink) -> bool {
        let path = self.opened();
        self.stack.push(Frame::Table {
            path,
            keys: Vec::new(),
            value: None,
        });
        true
    }

    fn inline_table_close(&mut self, _: Span, _: &mut dyn ErrorSink) {
        self.stack.pop();
    }

    fn array_open(&mut self, _: Span, _: &mut dyn ErrorSink) -> bool {
        let path = self.opened();
        self.stack.push(Frame::Array { path, index: 0 });
        true
    }

    fn array_close(&mut self, _: Span, _: &mut dyn ErrorSink) {
        self.stack.pop();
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
        if let Some(Frame::Table { path, keys, value }) = self.stack.last_mut() {
            let mut at = path.clone();
            at.append(keys);
            *value = Some(at);
        }
    }

    fn scalar(&mut self, span: Span, encoding: Option<Encoding>, _: &mut dyn ErrorSink) {
        let (path, index) = self.place();
        let string = encoding.map(|_| self.decoded(span, encoding, false));
        self.scalars.push(ScalarAt {
            path,
            index,
            span: span.start()..span.end(),
            encoding,
            string,
        });
    }

    fn value_sep(&mut self, _: Span, _: &mut dyn ErrorSink) {
        if let Some(Frame::Array { index, .. }) = self.stack.last_mut() {
            *index += 1;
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
    let walk = Walk::of(text)?;
    let mut expected = parse(text)?;
    let mut out = Vec::new();
    for (path, index, new) in edits {
        let shown = crate::config::dotted(&path.iter().map(String::as_str).collect::<Vec<_>>());
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let Some(list) = value_at_mut(&mut expected, &refs).and_then(toml::Value::as_array_mut)
        else {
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
    verified(text, &out, &expected)?;
    Ok(out)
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
