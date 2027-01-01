//! Front matter: YAML between `---` lines or TOML between `+++` lines, only at the very start of a file.

use std::num::NonZeroU32;
use std::sync::{Arc, LazyLock};

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::merge::toml_to_json;

#[derive(Debug, Clone, PartialEq)]
pub struct FrontMatter {
    pub title: String,
    pub draft: bool,
    pub description: Option<String>,
    pub date: Option<String>,
    pub layout: Option<String>,
    pub weight: Option<i64>,
    /// The last segment of the page's address in place of its file name. Boxed, like `address`, as every page carries
    /// it and a load moves its pages more than once.
    pub slug: Option<Box<str>>,
    /// The page's address, or a pattern of `:token`s that gives it.
    pub address: Option<Box<str>>,
    /// Every field Reuben doesn't recognize, passed through to templates untouched. Shared, so the pages a `generate`
    /// file makes, each with its own title and date, hold one copy.
    pub extra: Arc<Map<String, Value>>,
}

/// The page's `a11y` table, which switches accessibility rules off for it and is read beside the typed fields.
pub(crate) const A11Y_KEY: &str = "a11y";

/// Every front matter field Reuben reads, in a page or a `_dir.toml`, which a taxonomy can't take as its field: those
/// `RawFrontMatter` types or keeps out of `extra`, and those read beside it. A test checks the first against the
/// struct, so a field added there must be added here.
pub(crate) const READ_FIELDS: [&str; 16] = [
    "title",
    "draft",
    "description",
    "date",
    "layout",
    "weight",
    "slug",
    "address",
    crate::script::bindings::KEY,
    "aliases",
    "prev_address",
    "generate",
    "paginate",
    "terms",
    A11Y_KEY,
    crate::dirs::SCRIPTS_KEY,
];

/// Each field Reuben types is a [`Field`], so one bad field doesn't hide another, and every one is reported.
/// `title` is optional here only so a missing title can get its own error instead of a generic one.
#[derive(Deserialize)]
struct RawFrontMatter {
    #[serde(default)]
    title: Field<Option<String>>,
    #[serde(default)]
    draft: Field<bool>,
    #[serde(default)]
    description: Field<Option<String>>,
    #[serde(default)]
    date: Field<Option<String>>,
    #[serde(default)]
    layout: Field<Option<String>>,
    #[serde(default)]
    weight: Field<Option<i64>>,
    #[serde(default)]
    slug: Field<Option<String>>,
    #[serde(default)]
    address: Field<Option<String>>,
    /// Binds the page's modules, so it is kept out of `extra`. The site reads it before typing the front matter.
    #[serde(default, rename = "modules")]
    _modules: Option<serde::de::IgnoredAny>,
    /// Redirects to the page, which the site reads before typing the front matter, so kept out of `extra` too.
    #[serde(default, rename = "aliases")]
    _aliases: Option<serde::de::IgnoredAny>,
    #[serde(default, rename = "prev_address")]
    _prev_address: Option<serde::de::IgnoredAny>,
    /// Makes the file a pattern for pages, which the site reads with [`read_generate`], so kept out of `extra` too.
    #[serde(default, rename = "generate")]
    _generate: Option<serde::de::IgnoredAny>,
    /// Splits the page into numbered pages, which the site reads with [`read_paginate`], so kept out of `extra` too.
    #[serde(default, rename = "paginate")]
    _paginate: Option<serde::de::IgnoredAny>,
    /// Reuben gives a page its terms as `page.terms`, so a page can't set its own; the site reports one that does.
    #[serde(default, rename = "terms")]
    _terms: Option<serde::de::IgnoredAny>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

/// A front matter field typed on its own: a value of the wrong type is kept as its error, with the message serde gives
/// for it, while the rest of the front matter is still typed. Valid front matter is read in the one pass as before.
struct Field<T>(Result<T, String>);

impl<T: Default> Default for Field<T> {
    fn default() -> Self {
        Self(Ok(T::default()))
    }
}

impl<'de, T: serde::de::DeserializeOwned> Deserialize<'de> for Field<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(d)?;
        Ok(Self(
            serde_json::from_value(value).map_err(|e| e.to_string()),
        ))
    }
}

impl<T: Default> Field<T> {
    /// The value, or a default with its error added to `errors`.
    fn take(self, errors: &mut Vec<FrontMatterError>) -> T {
        self.0.unwrap_or_else(|e| {
            errors.push(FrontMatterError::Invalid(e));
            T::default()
        })
    }
}

/// A page's `generate` table: the list to make one page per item of, and how each item's page is placed and named.
/// The file holding it is the pattern for those pages and has no page of its own.
/// A field with no default must also be named in the required keys `read_table` gets, now `from` and `address`, or its
/// missing-field error is lost beside another error.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenerateSpec {
    pub from: Source,
    /// A pattern for each page's address, in the syntax of front matter `address`.
    pub address: Box<str>,
    /// The item field whose value is the item's slug.
    pub slug: Option<Box<str>>,
    /// The item field that is each page's title.
    pub title: Option<Box<str>>,
    /// The item field that is each page's date.
    pub date: Option<Box<str>>,
    /// Patterns for each page's previous addresses; written as one pattern or a list of them.
    #[serde(default, deserialize_with = "patterns")]
    pub prev_address: Option<Vec<Box<str>>>,
}

/// A page's `paginate` table: the list to split across numbered pages, how many of its items each page shows, and
/// where pages 2 onwards are placed. The file's own page is page 1.
/// A field with no default must also be named in the required keys `read_table` gets, now `from` and `size`, or its
/// missing-field error is lost beside another error.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaginateSpec {
    pub from: Source,
    /// How many items each page shows.
    #[serde(deserialize_with = "page_size")]
    pub size: NonZeroU32,
    /// A pattern for the address of pages 2 onwards, holding `:number`; without one they follow page 1's URL.
    pub address: Option<Box<str>>,
}

/// `size` as a whole number of at least 1, which serde's own message for `NonZeroU32` doesn't say plainly.
fn page_size<'de, D: serde::Deserializer<'de>>(d: D) -> Result<NonZeroU32, D::Error> {
    let value = Value::deserialize(d)?;
    value
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .and_then(NonZeroU32::new)
        .ok_or_else(|| {
            serde::de::Error::custom(format!(
                "`size` must be a whole number of at least 1, not `{value}`"
            ))
        })
}

/// The list a `generate` table makes pages from, or a `paginate` table splits. It is a path rather than an expression,
/// so what the file reads is known without running a script.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub enum Source {
    /// A value under `data`, by its keys from `data` down: `data.shop.products` is `["shop", "products"]`.
    Data(Box<[Box<str>]>),
    /// A collection, by its public name.
    Collection(Box<str>),
    /// A declared taxonomy's terms, by the taxonomy's name.
    Taxonomy(Box<str>),
    /// A list in each item of the same file's `generate` source, by its keys from the item down: `item.links.books`
    /// is `["links", "books"]`. Only a `paginate` table beside `generate` may name one.
    Item(Box<[Box<str>]>),
}

impl std::fmt::Display for Source {
    /// As written: `data.shop.products`, `collections.blog`, `taxonomies.tags` or `item.pages`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let path = |f: &mut std::fmt::Formatter<'_>, root: &str, keys: &[Box<str>]| {
            f.write_str(root)?;
            keys.iter().try_for_each(|k| write!(f, ".{k}"))
        };
        match self {
            Self::Data(keys) => path(f, "data", keys),
            Self::Item(keys) => path(f, "item", keys),
            Self::Collection(name) => write!(f, "collections.{name}"),
            Self::Taxonomy(name) => write!(f, "taxonomies.{name}"),
        }
    }
}

impl TryFrom<String> for Source {
    type Error = String;

    fn try_from(written: String) -> Result<Self, String> {
        let name = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
        };
        let mut parts = written.split('.');
        let root = parts.next().unwrap_or_default();
        let rest: Vec<&str> = parts.collect();
        let source = match (root, rest.as_slice()) {
            ("data", keys) if !keys.is_empty() && keys.iter().all(|k| name(k)) => {
                Some(Self::Data(keys.iter().map(|k| Box::from(*k)).collect()))
            }
            ("item", keys) if !keys.is_empty() && keys.iter().all(|k| name(k)) => {
                Some(Self::Item(keys.iter().map(|k| Box::from(*k)).collect()))
            }
            ("collections", [one]) if name(one) => Some(Self::Collection(Box::from(*one))),
            ("taxonomies", [one]) if name(one) => Some(Self::Taxonomy(Box::from(*one))),
            _ => None,
        };
        source.ok_or_else(|| {
            format!(
                "`from` names a list as `data.<key>[.<key>…]`, `collections.<name>`, `taxonomies.<name>` or, in a `paginate` table beside `generate`, `item.<key>[.<key>…]`, each key and name made of letters, digits, `_` and `-`, not `{written}`"
            )
        })
    }
}

/// `prev_address` as one pattern or a list of them.
fn patterns<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Vec<Box<str>>>, D::Error> {
    let wrong =
        || serde::de::Error::custom("`prev_address` must be a pattern or a list of patterns");
    match Value::deserialize(d)? {
        Value::String(one) => Ok(Some(vec![one.into_boxed_str()])),
        Value::Array(items) => items
            .into_iter()
            .map(|item| match item {
                Value::String(s) => Ok(s.into_boxed_str()),
                _ => Err(wrong()),
            })
            .collect::<Result<_, _>>()
            .map(Some),
        _ => Err(wrong()),
    }
}

/// Types a page's `generate` value. Each message names the key, as it becomes one of the page's errors.
pub fn read_generate(value: &Value) -> Result<GenerateSpec, Vec<String>> {
    if !value.is_object() {
        return Err(vec![
            "`generate` makes one page per item of a list, so it must be a table with `from` and `address`; rename a field of your own that uses the name"
                .to_string(),
        ]);
    }
    read_table("generate", value, &["from", "address"])
}

/// Types a page's `paginate` value. Each message names the key, as it becomes one of the page's errors.
pub fn read_paginate(value: &Value) -> Result<PaginateSpec, Vec<String>> {
    if !value.is_object() {
        return Err(vec![
            "`paginate` splits a page's list across numbered pages, so it must be a table with `from` and `size`; rename a field of your own that uses the name"
                .to_string(),
        ]);
    }
    read_table("paginate", value, &["from", "size"])
}

/// Types `table`, the front matter table `name`, whose `required` keys have no default, naming the table in each message.
fn read_table<T: serde::de::DeserializeOwned>(
    name: &str,
    table: &Value,
    required: &[&str],
) -> Result<T, Vec<String>> {
    type_table(table, required).map_err(|errors| {
        errors
            .into_iter()
            .map(|e| format!("`{name}`: {e}"))
            .collect()
    })
}

/// Types the front matter table `table`, whose `required` keys have no default. When it doesn't type, each key is
/// typed on its own and each missing key named, so every problem is returned rather than the first serde meets.
pub(crate) fn type_table<T: serde::de::DeserializeOwned>(
    table: &Value,
    required: &[&str],
) -> Result<T, Vec<String>> {
    let whole = match T::deserialize(table) {
        Ok(spec) => return Ok(spec),
        Err(e) => e,
    };
    let fields = table.as_object().map(|m| m.iter()).into_iter().flatten();
    let mut errors: Vec<String> = fields
        .filter_map(|(key, value)| {
            let alone = Value::Object(Map::from_iter([(key.clone(), value.clone())]));
            // A key on its own lacks the others, which is no fault of its own; a missing key is named below.
            T::deserialize(&alone)
                .err()
                .map(|e| e.to_string())
                .filter(|e| !e.starts_with("missing field `"))
        })
        .chain(
            required
                .iter()
                .filter(|key| table.get(**key).is_none())
                .map(|key| format!("missing field `{key}`")),
        )
        .collect();
    if errors.is_empty() {
        errors.push(whole.to_string());
    }
    Err(errors)
}

#[derive(Debug, PartialEq)]
pub struct Parsed<'a> {
    pub front_matter: FrontMatter,
    pub body: &'a str,
    /// 1-based line in the original file where `body` starts.
    pub body_line: usize,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum FrontMatterError {
    #[error("file must start with front matter between `---` (YAML) or `+++` (TOML) lines")]
    Missing,
    #[error("no closing `{delimiter}` line")]
    Unterminated { delimiter: &'static str },
    #[error("invalid YAML: {0}")]
    Yaml(String),
    #[error("invalid TOML: {0}")]
    Toml(String),
    #[error("invalid front matter: {0}")]
    Invalid(String),
    #[error("`title` is required")]
    MissingTitle,
}

#[derive(Clone, Copy)]
enum Format {
    Yaml,
    Toml,
}

/// Front matter as an untyped map, before folder defaults are layered under it.
#[derive(Debug, PartialEq)]
pub struct RawParsed<'a> {
    pub value: Map<String, Value>,
    pub body: &'a str,
    /// 1-based line in the original file where `body` starts.
    pub body_line: usize,
}

/// Reads and types a file's front matter, returning its first problem: a field of the wrong type before a missing
/// title. With several bad fields the first follows the field order of [`from_value_all`], where 0.8.0 followed the
/// order of the keys in the file. [`parse_all`] returns every problem.
pub fn parse(src: &str) -> Result<Parsed<'_>, FrontMatterError> {
    parse_all(src).map_err(first_problem)
}

/// Reads and types a file's front matter, returning every problem with it.
pub fn parse_all(src: &str) -> Result<Parsed<'_>, Vec<FrontMatterError>> {
    let raw = parse_raw(src).map_err(|e| vec![e])?;
    Ok(Parsed {
        front_matter: from_value_all(raw.value)?,
        body: raw.body,
        body_line: raw.body_line,
    })
}

/// Whether `src` opens with a `---` or `+++` line and has a matching closing line, so it is front matter rather than a
/// thematic break.
pub(crate) fn has_front_matter(src: &str) -> bool {
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let mut lines = LineIter { src, pos: 0 };
    let Some((first @ ("---" | "+++"), _)) = lines.next() else {
        return false;
    };
    lines.any(|(line, _)| line == first)
}

pub fn parse_raw(src: &str) -> Result<RawParsed<'_>, FrontMatterError> {
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let mut lines = LineIter { src, pos: 0 };

    let (first, _) = lines.next().ok_or(FrontMatterError::Missing)?;
    let (delimiter, format) = match first {
        "---" => ("---", Format::Yaml),
        "+++" => ("+++", Format::Toml),
        _ => return Err(FrontMatterError::Missing),
    };

    let start = lines.pos;
    let mut line_no = 1;
    for (line, line_start) in lines.by_ref() {
        line_no += 1;
        if line == delimiter {
            let value = to_map(&src[start..line_start], format)?;
            return Ok(RawParsed {
                value,
                body: &src[lines.pos..],
                body_line: line_no + 1,
            });
        }
    }
    Err(FrontMatterError::Unterminated { delimiter })
}

/// Yields each line without its `\n` or `\r\n`, plus the byte offset where it starts.
struct LineIter<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Iterator for LineIter<'a> {
    type Item = (&'a str, usize);

    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.src.len() {
            return None;
        }
        let start = self.pos;
        let rest = &self.src[start..];
        let (line, advance) = match rest.find('\n') {
            Some(i) => (&rest[..i], i + 1),
            None => (rest, rest.len()),
        };
        self.pos += advance;
        Some((line.strip_suffix('\r').unwrap_or(line), start))
    }
}

fn to_map(text: &str, format: Format) -> Result<Map<String, Value>, FrontMatterError> {
    let err = |e: String| match format {
        Format::Yaml => FrontMatterError::Yaml(e),
        Format::Toml => FrontMatterError::Toml(e),
    };
    let value = match format {
        Format::Yaml => serde_saphyr::from_str_with_options::<Value>(
            text,
            serde_saphyr::options! { strict_booleans: true },
        )
        .map_err(|e| err(e.to_string()))?,
        Format::Toml => toml_to_json(toml::from_str(text).map_err(|e| err(e.to_string()))?),
    };
    match value {
        Value::Null => Ok(Map::new()),
        Value::Object(map) => Ok(map),
        _ => Err(err("front matter must be a mapping".to_string())),
    }
}

/// Types a merged map, returning its first problem: a field of the wrong type before a missing title. With several bad
/// fields the first follows the field order of [`from_value_all`], where 0.8.0 followed the order of the keys in the
/// file. [`from_value_all`] returns every problem.
pub fn from_value(value: Map<String, Value>) -> Result<FrontMatter, FrontMatterError> {
    from_value_all(value).map_err(first_problem)
}

/// The problem [`from_value`] and [`parse`] return: the first field of the wrong type, else the only other problem.
fn first_problem(mut errors: Vec<FrontMatterError>) -> FrontMatterError {
    let at = errors
        .iter()
        .position(|e| matches!(e, FrontMatterError::Invalid(_)))
        .unwrap_or(0);
    errors.swap_remove(at)
}

/// Types a merged map, returning every field of the wrong type and a missing title, each as its own error. The title
/// check lives here so a title supplied only by a folder's `_dir.toml` counts. Fields are typed, and their errors
/// listed, in the order `title`, `draft`, `description`, `date`, `layout`, `weight`, `slug`, `address`, with a
/// missing title in the place of `title`. A key that isn't one of these is kept in `extra` and is never an error.
pub fn from_value_all(value: Map<String, Value>) -> Result<FrontMatter, Vec<FrontMatterError>> {
    let raw: RawFrontMatter = serde_json::from_value(Value::Object(value))
        .map_err(|e| vec![FrontMatterError::Invalid(e.to_string())])?;
    let mut errors = Vec::new();
    let title = match raw.title.0 {
        Ok(Some(t)) if !t.trim().is_empty() => t,
        Ok(_) => {
            errors.push(FrontMatterError::MissingTitle);
            String::new()
        }
        Err(e) => {
            errors.push(FrontMatterError::Invalid(e));
            String::new()
        }
    };
    let front_matter = FrontMatter {
        title,
        draft: raw.draft.take(&mut errors),
        description: raw.description.take(&mut errors),
        date: raw.date.take(&mut errors),
        layout: raw.layout.take(&mut errors),
        weight: raw.weight.take(&mut errors),
        slug: raw.slug.take(&mut errors).map(String::into_boxed_str),
        address: raw.address.take(&mut errors).map(String::into_boxed_str),
        extra: shared_extra(raw.extra),
    };
    if errors.is_empty() {
        Ok(front_matter)
    } else {
        Err(errors)
    }
}

/// `extra` behind an `Arc`, sharing one empty map among every page that has no other fields.
fn shared_extra(extra: Map<String, Value>) -> Arc<Map<String, Value>> {
    static EMPTY: LazyLock<Arc<Map<String, Value>>> = LazyLock::new(Arc::default);
    if extra.is_empty() {
        Arc::clone(&EMPTY)
    } else {
        Arc::new(extra)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaml() {
        let p = parse("---\ntitle: Hi\ndraft: true\ntags: [a]\n---\n# Body\n").unwrap();
        assert_eq!(p.front_matter.title, "Hi");
        assert!(p.front_matter.draft);
        assert_eq!(p.front_matter.extra["tags"], serde_json::json!(["a"]));
        assert_eq!(p.body, "# Body\n");
        assert_eq!(p.body_line, 6);
    }

    #[test]
    fn toml() {
        let p = parse("+++\ntitle = \"Hi\"\nweight = 3\n+++\nText\n").unwrap();
        assert_eq!(p.front_matter.weight, Some(3));
        assert_eq!(p.body_line, 5);
    }

    #[test]
    fn crlf_and_bom() {
        let p = parse("\u{feff}---\r\ntitle: Hi\r\n---\r\nText\r\n").unwrap();
        assert_eq!(p.front_matter.title, "Hi");
        assert_eq!(p.body_line, 4);
    }

    #[test]
    fn later_thematic_break_is_not_front_matter() {
        assert!(matches!(
            parse("Intro\n\n---\ntitle: x\n---\n"),
            Err(FrontMatterError::Missing)
        ));
    }

    #[test]
    fn unterminated() {
        assert!(matches!(
            parse("---\ntitle: Hi\n"),
            Err(FrontMatterError::Unterminated { delimiter: "---" })
        ));
    }

    #[test]
    fn missing_title() {
        assert!(matches!(
            parse("---\ndraft: true\n---\n"),
            Err(FrontMatterError::MissingTitle)
        ));
    }

    #[test]
    fn bad_yaml_is_an_error_not_a_panic() {
        assert!(matches!(
            parse("---\ntitle: [\n---\n"),
            Err(FrontMatterError::Yaml(_))
        ));
    }
}

#[cfg(test)]
mod raw_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn yaml_only_treats_true_and_false_as_booleans() {
        let p = parse("---\ntitle: No\ntags: [on, off]\n---\n").unwrap();
        assert_eq!(p.front_matter.title, "No");
        assert_eq!(p.front_matter.extra["tags"], json!(["on", "off"]));
    }

    #[test]
    fn parse_raw_does_not_validate() {
        let raw = parse_raw("---\ndraft: true\n---\nBody\n").unwrap();
        assert_eq!(raw.value["draft"], json!(true));
        assert!(!raw.value.contains_key("title"));
        assert_eq!(raw.body, "Body\n");
        assert_eq!(raw.body_line, 4);
    }

    #[test]
    fn from_value_requires_a_title() {
        let map = |v: Value| v.as_object().unwrap().clone();
        assert!(matches!(
            from_value(map(json!({"draft": true}))),
            Err(FrontMatterError::MissingTitle)
        ));
        let fm = from_value(map(json!({"title": "Hi"}))).unwrap();
        assert_eq!(fm.title, "Hi");
    }

    /// Each field `RawFrontMatter` names, as its source spells it, is in [`READ_FIELDS`], so a taxonomy can't read it
    /// as terms too.
    #[test]
    fn every_field_the_front_matter_types_is_a_read_field() {
        let source = include_str!("frontmatter.rs");
        let start = source.find("struct RawFrontMatter {").unwrap();
        let body = &source[start..start + source[start..].find("\n}\n").unwrap()];
        let mut renamed = None;
        let mut names = Vec::new();
        for line in body.lines().skip(1).map(str::trim) {
            if let Some(rest) = line.split("rename = \"").nth(1) {
                renamed = rest.split('"').next();
            } else if !line.starts_with("#[") && !line.starts_with("///") {
                let field = line.split(':').next().unwrap();
                if field != "extra" {
                    names.push(renamed.take().unwrap_or(field));
                }
            }
        }
        assert!(names.len() >= 14, "{names:?}");
        for name in names {
            assert!(READ_FIELDS.contains(&name), "`{name}` isn't in READ_FIELDS");
        }
    }

    #[test]
    fn modules_is_reserved() {
        let p = parse("---\ntitle: Hi\nmodules: [price]\n---\n").unwrap();
        assert!(!p.front_matter.extra.contains_key("modules"));
    }

    #[test]
    fn redirect_fields_are_reserved() {
        let p = parse("---\ntitle: Hi\naliases: [/a/]\nprev_address: 3\n---\n").unwrap();
        assert!(p.front_matter.extra.is_empty());
    }

    #[test]
    fn slug_and_address_are_recognised() {
        let p = parse("---\ntitle: Hi\nslug: s\naddress: /a/\n---\n").unwrap();
        assert_eq!(p.front_matter.slug.as_deref(), Some("s"));
        assert_eq!(p.front_matter.address.as_deref(), Some("/a/"));
        assert!(p.front_matter.extra.is_empty());
    }

    #[test]
    fn pages_without_other_fields_share_one_empty_extra() {
        let a = parse("---\ntitle: A\n---\n").unwrap();
        let b = parse("---\ntitle: B\n---\n").unwrap();
        assert!(Arc::ptr_eq(&a.front_matter.extra, &b.front_matter.extra));
    }

    #[test]
    fn terms_is_reserved() {
        let p = parse("---\ntitle: Hi\nterms: [a]\ntags: [a]\n---\n").unwrap();
        assert!(!p.front_matter.extra.contains_key("terms"));
        assert_eq!(p.front_matter.extra["tags"], serde_json::json!(["a"]));
    }

    #[test]
    fn generate_is_reserved() {
        let p = parse("---\ntitle: Hi\ngenerate: {from: data.team, address: /t/:slug/}\n---\n")
            .unwrap();
        assert!(p.front_matter.extra.is_empty());
    }

    #[test]
    fn generate_reads_its_source_and_previous_addresses() {
        let spec = |v: Value| read_generate(&v);
        let read = spec(json!({"from": "data.shop.products", "address": "/p/:slug/"})).unwrap();
        assert_eq!(
            read.from,
            Source::Data(vec!["shop".into(), "products".into()].into())
        );
        assert_eq!(read.prev_address, None);
        let read = spec(json!({
            "from": "collections.blog",
            "address": "/b/:slug/",
            "slug": "id",
            "title": "name",
            "date": "released",
            "prev_address": "/x/:slug/",
        }))
        .unwrap();
        assert_eq!(read.from, Source::Collection("blog".into()));
        assert_eq!(
            (
                read.slug.as_deref(),
                read.title.as_deref(),
                read.date.as_deref()
            ),
            (Some("id"), Some("name"), Some("released"))
        );
        assert_eq!(read.prev_address, Some(vec!["/x/:slug/".into()]));
        let read = spec(json!({"from": "data.t", "address": "/t/:slug/", "prev_address": ["/a/:slug/", "/b/:slug/"]}))
            .unwrap();
        assert_eq!(
            read.prev_address,
            Some(vec!["/a/:slug/".into(), "/b/:slug/".into()])
        );
        for from in [
            "data",
            "data.",
            "data.a..b",
            "collections",
            "collections.a.b",
            "site.t",
            "data.t.len()",
        ] {
            let e = spec(json!({"from": from, "address": "/t/:slug/"})).unwrap_err();
            assert!(e[0].contains("`collections.<name>`"), "{from}: {e:?}");
        }
        let e = spec(json!({"from": "data.t", "address": "/t/:slug/", "prev_address": [1]}))
            .unwrap_err();
        assert!(e[0].contains("`prev_address`"), "{e:?}");
        let e = spec(json!(true)).unwrap_err();
        assert!(e[0].contains("`generate`"), "{e:?}");
        // Every problem in the table, not only the first.
        let e = spec(json!({"from": "site.t", "nope": 1, "title": 3})).unwrap_err();
        assert_eq!(e.len(), 4, "{e:?}");
        let e =
            read_paginate(&json!({"from": "collections.blog", "size": 0, "per": 3})).unwrap_err();
        assert_eq!(
            e,
            [
                "`paginate`: `size` must be a whole number of at least 1, not `0`",
                "`paginate`: unknown field `per`, expected one of `from`, `size`, `address`",
            ],
        );
    }

    #[test]
    fn a_source_may_be_a_taxonomy() {
        let read =
            read_generate(&json!({"from": "taxonomies.tags", "address": "/t/:slug/"})).unwrap();
        assert_eq!(read.from, Source::Taxonomy("tags".into()));
        assert_eq!(read.from.to_string(), "taxonomies.tags");
        for from in [
            "taxonomies",
            "taxonomies.",
            "taxonomies.a.b",
            "taxonomy.tags",
        ] {
            let e = read_generate(&json!({"from": from, "address": "/t/:slug/"})).unwrap_err();
            assert_eq!(
                e,
                [format!(
                    "`generate`: `from` names a list as `data.<key>[.<key>…]`, `collections.<name>`, `taxonomies.<name>` or, in a `paginate` table beside `generate`, `item.<key>[.<key>…]`, each key and name made of letters, digits, `_` and `-`, not `{from}`"
                )],
                "{from}"
            );
        }
    }

    #[test]
    fn a_source_may_be_a_path_in_each_item() {
        let read = read_paginate(&json!({"from": "item.pages", "size": 2})).unwrap();
        assert_eq!(read.from, Source::Item(vec!["pages".into()].into()));
        assert_eq!(read.from.to_string(), "item.pages");
        let read = read_paginate(&json!({"from": "item.links.books", "size": 2})).unwrap();
        assert_eq!(
            read.from,
            Source::Item(vec!["links".into(), "books".into()].into())
        );
        assert_eq!(read.from.to_string(), "item.links.books");
        for from in ["item.", "item", "item.my key", "item.a..b", "items.pages"] {
            let e = read_paginate(&json!({"from": from, "size": 2})).unwrap_err();
            assert_eq!(
                e,
                [format!(
                    "`paginate`: `from` names a list as `data.<key>[.<key>…]`, `collections.<name>`, `taxonomies.<name>` or, in a `paginate` table beside `generate`, `item.<key>[.<key>…]`, each key and name made of letters, digits, `_` and `-`, not `{from}`"
                )],
                "{from}"
            );
        }
    }

    #[test]
    fn from_value_rejects_wrong_types() {
        let map = json!({"title": 5}).as_object().unwrap().clone();
        assert!(matches!(from_value(map), Err(FrontMatterError::Invalid(_))));
    }
}

#[cfg(test)]
mod review_fixes {
    use super::*;

    #[test]
    fn blank_title_is_missing() {
        assert!(matches!(
            parse("---\ntitle: \"  \"\n---\n"),
            Err(FrontMatterError::MissingTitle)
        ));
    }
}

#[cfg(test)]
mod all_problems {
    use super::*;
    use serde_json::json;

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    fn shown(errors: Vec<FrontMatterError>) -> Vec<String> {
        errors.iter().map(ToString::to_string).collect()
    }

    const BAD_DRAFT: &str =
        "invalid front matter: invalid type: string \"maybe\", expected a boolean";
    const BAD_WEIGHT: &str = "invalid front matter: invalid type: string \"heavy\", expected i64";

    #[test]
    fn parse_all_returns_each_problem() {
        assert!(matches!(
            parse_all("Intro\n\n---\ntitle: x\n---\n").unwrap_err()[..],
            [FrontMatterError::Missing]
        ));
        assert!(matches!(
            parse_all("---\ntitle: Hi\n").unwrap_err()[..],
            [FrontMatterError::Unterminated { delimiter: "---" }]
        ));
        assert!(matches!(
            parse_all("---\ntitle: [\n---\n").unwrap_err()[..],
            [FrontMatterError::Yaml(_)]
        ));
        assert!(matches!(
            parse_all("---\ndraft: true\n---\n").unwrap_err()[..],
            [FrontMatterError::MissingTitle]
        ));
        assert!(matches!(
            parse_all("---\ntitle: \"  \"\n---\n").unwrap_err()[..],
            [FrontMatterError::MissingTitle]
        ));
        assert_eq!(
            shown(parse_all("+++\nweight = \"heavy\"\ndraft = \"maybe\"\n+++\n").unwrap_err()),
            ["`title` is required", BAD_DRAFT, BAD_WEIGHT],
        );
        assert_eq!(
            parse_all("---\ntitle: Hi\n---\n")
                .unwrap()
                .front_matter
                .title,
            "Hi"
        );
    }

    #[test]
    fn from_value_all_lists_problems_in_field_order() {
        // `tags` isn't a typed field, so it lands in `extra` and adds no error beside the bad ones.
        let errors = from_value_all(map(
            json!({"weight": "heavy", "tags": "x", "draft": "maybe"}),
        ))
        .unwrap_err();
        assert!(matches!(
            errors[..],
            [
                FrontMatterError::MissingTitle,
                FrontMatterError::Invalid(_),
                FrontMatterError::Invalid(_),
            ]
        ));
        assert_eq!(
            shown(errors),
            ["`title` is required", BAD_DRAFT, BAD_WEIGHT]
        );
        assert!(matches!(
            from_value_all(map(json!({"title": 5}))).unwrap_err()[..],
            [FrontMatterError::Invalid(_)]
        ));
        let fm = from_value_all(map(json!({"title": "Hi", "draft": true, "tags": "x"}))).unwrap();
        assert!(fm.draft);
        assert_eq!(*fm.extra, map(json!({"tags": "x"})));
    }

    #[test]
    fn the_wrappers_return_a_bad_field_before_a_missing_title() {
        let bad = || map(json!({"weight": "heavy", "draft": "maybe"}));
        assert_eq!(from_value(bad()).unwrap_err().to_string(), BAD_DRAFT);
        assert_eq!(
            parse("---\nweight: heavy\ndraft: maybe\n---\n")
                .unwrap_err()
                .to_string(),
            BAD_DRAFT,
        );
        assert!(matches!(
            from_value(map(json!({"title": " ", "weight": "heavy"}))),
            Err(FrontMatterError::Invalid(_))
        ));
    }
}
