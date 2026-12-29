//! Site configuration from `reuben.toml`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};

use reuben_a11y::{Rule, RuleSet};
use serde_json::{Map, Value};

use crate::error::{Error, ErrorKind};
use crate::merge::{Layered, toml_to_json};

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub title: String,
    pub base_url: String,
    pub theme: Option<PathBuf>,
    pub params: toml::Table,
    pub collections: BTreeMap<String, CollectionConfig>,
    /// Each `[taxonomies.<name>]` entry by name, which is the front matter field it reads.
    pub taxonomies: BTreeMap<String, TaxonomyConfig>,
    pub sitemap: bool,
    /// Whether pages are served at `/a/b/` (`true`) or `/a/b` (`false`).
    pub trailing_slash: bool,
    pub css: CssConfig,
    pub markdown: MarkdownConfig,
    pub assets: AssetsConfig,
    pub redirects: RedirectsConfig,
    /// The accessibility rules that are on for every page, before a page's own switches.
    pub a11y: RuleSet,
    /// The file that set each leaf key, by its dotted path.
    pub sources: BTreeMap<String, PathBuf>,
    /// A key's dotted path inside the file that set it, for keys that file supplies through an include table,
    /// where it differs from the key's path in the config.
    pub source_paths: BTreeMap<String, String>,
    /// Every config file read, in the order they were read.
    pub files: Vec<PathBuf>,
    /// The `ignore` globs: site paths no build reads.
    pub ignore: crate::ignore::Ignore,
}

/// The `[markdown]` table: every byte Reuben adds beyond the Markdown's own HTML is opt-in, except the accessibility
/// features `footnote_backlinks` and `focusable_scroll`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MarkdownConfig {
    pub highlight: bool,
    pub math: bool,
    /// Turning this off removes an accessibility feature.
    pub footnote_backlinks: bool,
    /// Makes each code block's `<pre>`, and a `<div class="table-wrap">` around each table, a named
    /// `role="region"` with `tabindex="0"`, so keyboard users can scroll them in every browser. Turning this off
    /// removes an accessibility feature.
    pub focusable_scroll: bool,
}

impl Default for MarkdownConfig {
    fn default() -> Self {
        Self {
            highlight: false,
            math: false,
            footnote_backlinks: true,
            focusable_scroll: true,
        }
    }
}

/// The `[a11y]` table: rules switched on and off site-wide, by id.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(deny_unknown_fields, default)]
#[non_exhaustive]
pub struct A11yConfig {
    /// Rules to switch on that are off by default.
    /// Only the script rules are, and `reuben check` switches them on anyway.
    pub enable: Vec<String>,
    /// Beats `enable` and `reuben check`.
    pub disable: Vec<String>,
}

/// The `[css]` table: how every CSS file in the output is processed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct CssConfig {
    pub minify: bool,
    /// A Browserslist query naming the browsers CSS is lowered for.
    pub targets: String,
    /// Inline local `@import`s.
    pub bundle: bool,
}

impl Default for CssConfig {
    fn default() -> Self {
        Self {
            minify: true,
            targets: "defaults".into(),
            bundle: true,
        }
    }
}

/// The `[redirects]` table: how the redirects from pages' `aliases` and `prev_address` are written. With both off,
/// redirects are still checked.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RedirectsConfig {
    /// Add a `<from> <to> 301` rule per redirect to `_redirects`, after the site's own rules.
    pub rules: bool,
    /// Write an HTML redirect page at each from-address.
    pub pages: bool,
}

impl Default for RedirectsConfig {
    fn default() -> Self {
        Self {
            rules: true,
            pages: true,
        }
    }
}

/// The `[assets]` table: opt-in content-hashed names for static files.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AssetsConfig {
    pub hash: bool,
    /// Emit a `_headers` file with long-lived caching for hashed files; needs `hash`.
    pub headers: bool,
    /// Globs of files that keep their original names.
    pub keep: Vec<String>,
}

impl AssetsConfig {
    /// The `keep` globs that parse; `load` reports the ones that don't.
    pub fn keep_patterns(&self) -> Vec<glob::Pattern> {
        self.keep
            .iter()
            .filter_map(|g| glob::Pattern::new(g).ok())
            .collect()
    }
}

impl Config {
    /// The file that set `key`, or everything under it when that is one file; otherwise `reuben.toml` under `root`.
    pub(crate) fn blame(&self, root: &Path, key: &str) -> PathBuf {
        blame_in(&self.sources, key).unwrap_or_else(|| root.join("reuben.toml"))
    }

    /// The key at `parts` as the file that set it writes it, which differs for a key an include table supplied.
    pub(crate) fn shown(&self, parts: &[&str]) -> String {
        self.source_paths
            .get(&parts.join("."))
            .cloned()
            .unwrap_or_else(|| dotted(parts))
    }
}

#[derive(Debug, Clone, PartialEq, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollectionConfig {
    pub name: Option<String>,
    pub layout: Option<String>,
    pub sort: Option<String>,
    /// The folders under `content/` the collection spans; unset, the collection's own key.
    pub folders: Option<Vec<String>>,
    /// Folders under `content/` left out of the collection, with everything inside them.
    #[serde(default)]
    pub exclude: Vec<String>,
    /// A Rhai expression a page must make `true` to be in the collection, as `where` in TOML.
    #[serde(rename = "where")]
    pub filter: Option<String>,
}

/// A `[taxonomies.<name>]` entry: the front matter field `<name>` is a taxonomy, each of its values a term.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct TaxonomyConfig {
    /// The page field that orders each term's pages, as a collection's `sort` does.
    pub sort: Option<String>,
    /// A term as written to its slug, for a term whose slug `slugify` gets wrong or can't make.
    #[serde(default)]
    pub slugs: BTreeMap<String, String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    title: Option<String>,
    base_url: Option<String>,
    theme: Option<PathBuf>,
    #[serde(default)]
    params: toml::Table,
    #[serde(default)]
    collections: BTreeMap<String, CollectionConfig>,
    #[serde(default)]
    taxonomies: BTreeMap<String, TaxonomyConfig>,
    sitemap: Option<bool>,
    trailing_slash: Option<bool>,
    #[serde(default)]
    css: CssConfig,
    #[serde(default)]
    markdown: MarkdownConfig,
    #[serde(default)]
    assets: AssetsConfig,
    #[serde(default)]
    redirects: RedirectsConfig,
    #[serde(default)]
    a11y: A11yConfig,
    ignore: Option<Vec<String>>,
}

fn read_layer(path: &Path) -> Result<Option<Map<String, Value>>, Error> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::new(path, e)),
    };
    let table = toml::from_str::<toml::Table>(&text)
        .map_err(|e| Error::new(path, ErrorKind::Config(e.to_string())))?;
    match toml_to_json(toml::Value::Table(table)) {
        Value::Object(map) => Ok(Some(map)),
        _ => unreachable!("a TOML table converts to a JSON object"),
    }
}

/// Merges `reuben.toml` and its `include` globs, then each `reuben.<env>.toml` and its globs in order, as `build`
/// and `serve` read it. A missing `reuben.toml` is fine, a missing env file an error; unknown keys in the merged
/// result are errors so typos surface.
pub fn load(root: &Path, envs: &[String]) -> Result<Config, Vec<Error>> {
    load_with(root, envs, false)
}

/// The script rules, which read every script on the site a second time, so only `reuben check` runs them unless the
/// site lists them in `a11y.enable`.
pub const LINT_RULES: [Rule; 2] = [Rule::MissingField, Rule::ShadowedFunction];

/// [`load`], with `lint` saying whether this is `reuben check`, which turns the [`LINT_RULES`] on unless the site
/// disables them. `build` and `serve` leave them off unless the site lists them in `a11y.enable`.
pub fn load_with(root: &Path, envs: &[String], lint: bool) -> Result<Config, Vec<Error>> {
    load_traced(root, envs, lint).0
}

/// The config files a load read, and the include targets it looked for and didn't find, whether or not the load
/// worked, so `serve` can watch them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Trace {
    pub files: Vec<PathBuf>,
    pub missing: Vec<PathBuf>,
}

/// [`load_with`], with the [`Trace`] of what it read.
pub fn load_traced(
    root: &Path,
    envs: &[String],
    lint: bool,
) -> (Result<Config, Vec<Error>>, Trace) {
    let mut reader = Reader::new(root);
    let loaded = load_from(&mut reader, root, envs, lint);
    let trace = Trace {
        files: reader.files,
        missing: reader.missing,
    };
    (loaded, trace)
}

fn load_from(
    reader: &mut Reader,
    root: &Path,
    envs: &[String],
    lint: bool,
) -> Result<Config, Vec<Error>> {
    let path = root.join("reuben.toml");
    let mut layered = Layered::default();
    let mut chain = Vec::new();
    merge_file(reader, &mut layered, root, &path, &mut chain);
    for env in envs {
        // Named on the command line, not in a file, so it's blamed on the site.
        if let Err(message) = env_name(env) {
            reader
                .errors
                .push(Error::new(root, ErrorKind::Config(message)));
            continue;
        }
        let file = root.join(format!("reuben.{env}.toml"));
        if !file.is_file() {
            reader.errors.push(Error::new(
                &file,
                ErrorKind::Config(format!(
                    "there is no `reuben.{env}.toml` for `--env {env}`; create it, or check the name"
                )),
            ));
            continue;
        }
        merge_file(reader, &mut layered, root, &file, &mut chain);
    }
    // A file included at two keys reports its own problems once.
    let mut seen = std::collections::HashSet::new();
    reader
        .errors
        .retain(|e| seen.insert((e.path.clone(), e.kind.to_string())));
    let source_paths = reader.source_paths(&layered);
    let files = reader.files.clone();
    match finish(root, &path, layered, source_paths, files, lint) {
        Ok(config) if reader.errors.is_empty() => Ok(config),
        Ok(_) => Err(std::mem::take(&mut reader.errors)),
        Err(mut errors) => {
            let mut all = std::mem::take(&mut reader.errors);
            all.append(&mut errors);
            Err(all)
        }
    }
}

/// `path` under `root` as given, when it leads inside the site by another path (a full path to a theme in the site),
/// so `ignore` and the names in errors treat it as the site's own.
fn under_root(root: &Path, path: PathBuf) -> PathBuf {
    let plain = path.strip_prefix(root).is_ok_and(|rel| {
        rel.components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    });
    if plain {
        return path;
    }
    let (Ok(real_root), Ok(real)) = (root.canonicalize(), path.canonicalize()) else {
        return path;
    };
    match real.strip_prefix(&real_root) {
        Ok(rel) => root.join(rel),
        Err(_) => path,
    }
}

/// The merged layers, checked and turned into a [`Config`].
fn finish(
    root: &Path,
    path: &Path,
    layered: Layered,
    source_paths: BTreeMap<String, String>,
    files: Vec<PathBuf>,
    lint: bool,
) -> Result<Config, Vec<Error>> {
    let path = path.to_path_buf();
    let mut errors = Vec::new();
    let raw = sections(&layered, &source_paths, &path, &mut errors);
    let theme = raw.theme.map(|t| under_root(root, root.join(t)));
    if let Some(theme) = &theme
        && !theme.is_dir()
    {
        let blamed = layered.sources.get("theme").unwrap_or(&path);
        errors.push(Error::new(
            blamed,
            ErrorKind::Config(format!("theme `{}` is not a directory", theme.display())),
        ));
    }
    if let Err(message) = crate::css::targets(&raw.css.targets) {
        let blamed = layered.sources.get("css.targets").unwrap_or(&path);
        errors.push(Error::new(
            blamed,
            ErrorKind::Config(format!("css.targets: {message}")),
        ));
    }
    let mut defaults = RuleSet::all();
    if !lint {
        for rule in LINT_RULES {
            defaults.disable(rule);
        }
    }
    let (enabled, unknown_enabled) = crate::check::switch_on(defaults, &raw.a11y.enable);
    let (a11y, unknown_disabled) = crate::check::switch_off(enabled, &raw.a11y.disable);
    let unknown = [
        ("a11y.disable", &unknown_disabled),
        ("a11y.enable", &unknown_enabled),
    ];
    if let Some((key, _)) = unknown.iter().find(|(_, ids)| !ids.is_empty()) {
        let blamed = layered.sources.get(*key).unwrap_or(&path);
        let message = unknown
            .iter()
            .flat_map(|(_, ids)| ids.iter())
            .map(|id| format!("unknown accessibility rule `{id}`"))
            .collect::<Vec<_>>()
            .join("; ");
        errors.push(Error::new(blamed, ErrorKind::Config(message)));
    }
    let mut problems = Vec::new();
    if raw.assets.headers && !raw.assets.hash {
        problems.push("assets: `headers = true` needs `hash = true`".to_string());
    }
    if raw.assets.hash && !raw.css.bundle {
        problems.push("assets: `hash = true` needs `[css] bundle = true`".to_string());
    }
    for g in &raw.assets.keep {
        if let Err(e) = glob::Pattern::new(g) {
            problems.push(format!("assets.keep: invalid glob `{g}`: {e}"));
        }
    }
    if !problems.is_empty() {
        let blamed = layered
            .sources
            .get("assets.keep")
            .or_else(|| layered.sources.get("assets.headers"))
            .or_else(|| layered.sources.get("assets.hash"))
            .unwrap_or(&path);
        errors.push(Error::new(blamed, ErrorKind::Config(problems.join("; "))));
    }
    collection_checks(&layered, &source_paths, &path, &mut errors);
    taxonomy_checks(&layered, &source_paths, &path, &mut errors);
    let ignore = match &raw.ignore {
        None => crate::ignore::Ignore::default(),
        Some(globs) => crate::ignore::Ignore::new(globs).unwrap_or_else(|problems| {
            let blamed = blame_at(&layered, "ignore").unwrap_or_else(|| path.clone());
            errors.extend(
                problems
                    .into_iter()
                    .map(|p| Error::new(&blamed, ErrorKind::Config(p))),
            );
            crate::ignore::Ignore::default()
        }),
    };
    if !errors.is_empty() {
        // A config that loads has its clashes reported with the collections; one that doesn't still gets them.
        errors.extend(raw_clashes(&layered, &path));
        return Err(errors);
    }
    Ok(Config {
        title: raw.title.unwrap_or_default(),
        base_url: raw.base_url.unwrap_or_else(|| "/".into()),
        theme,
        params: raw.params,
        collections: raw.collections,
        taxonomies: raw.taxonomies,
        sitemap: raw.sitemap.unwrap_or(false),
        trailing_slash: raw.trailing_slash.unwrap_or(true),
        css: raw.css,
        markdown: raw.markdown,
        assets: raw.assets,
        redirects: raw.redirects,
        a11y,
        sources: layered.sources,
        source_paths,
        files,
        ignore,
    })
}

const SECTIONS: [&str; 14] = [
    "title",
    "base_url",
    "theme",
    "params",
    "collections",
    "taxonomies",
    "sitemap",
    "trailing_slash",
    "css",
    "markdown",
    "assets",
    "redirects",
    "a11y",
    "ignore",
];

/// The merged config as a [`Raw`], each top-level section checked on its own so one bad section hides no other; a
/// section with an error is left at its default.
fn sections(
    layered: &Layered,
    source_paths: &BTreeMap<String, String>,
    path: &Path,
    errors: &mut Vec<Error>,
) -> Raw {
    let blamed = |key: &str| blame_at(layered, key).unwrap_or_else(|| path.to_path_buf());
    let expected = SECTIONS.map(|s| format!("`{s}`")).join(", ");
    let mut parsed = Map::new();
    for (name, value) in &layered.value {
        if !SECTIONS.contains(&name.as_str()) {
            errors.push(Error::new(
                blamed(name),
                ErrorKind::Config(format!(
                    "unknown field `{name}`, expected one of {expected}"
                )),
            ));
            continue;
        }
        if let Err(e) = probe(&[name.as_str()], value) {
            for (at, e) in failures(vec![name.clone()], value, e) {
                let key = at.join(".");
                // Named as the blamed file writes it, which differs for a key an include table supplied.
                let shown = source_paths.get(&key).unwrap_or(&key);
                errors.push(Error::new(
                    blamed(&key),
                    ErrorKind::Config(format!("`{shown}`: {e}")),
                ));
            }
            continue;
        }
        parsed.insert(name.clone(), value.clone());
    }
    serde_json::from_value(Value::Object(parsed)).expect("each section parsed on its own")
}

/// Deserializes `value` as if it were the only thing set in the config, at `at`.
fn probe(at: &[&str], value: &Value) -> Result<Raw, serde_json::Error> {
    let mut nested = value.clone();
    for key in at.iter().rev() {
        let mut map = Map::new();
        map.insert((*key).to_string(), nested);
        nested = Value::Object(map);
    }
    serde_json::from_value(nested)
}

/// Each deepest key under `at` that fails on its own, with its error, so each error blames the file that set it;
/// `at` itself, with `error`, when no key under it fails alone.
fn failures(
    at: Vec<String>,
    value: &Value,
    error: serde_json::Error,
) -> Vec<(Vec<String>, serde_json::Error)> {
    let mut found = Vec::new();
    if let Value::Object(map) = value {
        for (key, child) in map {
            let mut deeper = at.clone();
            deeper.push(key.clone());
            let keys: Vec<&str> = deeper.iter().map(String::as_str).collect();
            if let Err(e) = probe(&keys, child) {
                found.extend(failures(deeper, child, e));
            }
        }
    }
    if found.is_empty() {
        found.push((at, error));
    }
    found
}

/// Two `[collections]` entries with one public name, read from the merged values, so an entry that fails to parse
/// hides no clash.
fn raw_clashes(layered: &Layered, path: &Path) -> Vec<Error> {
    let Some(Value::Object(collections)) = layered.value.get("collections") else {
        return Vec::new();
    };
    let mut first: HashMap<&str, &String> = HashMap::new();
    let mut out = Vec::new();
    for (key, entry) in collections {
        let named = entry.get("name").and_then(Value::as_str);
        let name = named.unwrap_or(key);
        let Some(prev) = first.get(name).copied() else {
            first.insert(name, key);
            continue;
        };
        let at = if named.is_some() { key } else { prev };
        let blamed = blame_at(layered, &format!("collections.{at}.name"))
            .unwrap_or_else(|| path.to_path_buf());
        out.push(Error::new(
            blamed,
            crate::collections::clash_message(
                name,
                &crate::collections::entry_shown(prev),
                &crate::collections::entry_shown(key),
            ),
        ));
    }
    out
}

/// The checks on `[collections]` that need no files: each `folders` and `exclude` entry is a plain path under
/// `content/`, listed once, `folders` isn't empty, and `where` isn't blank. They read the merged values directly, so
/// a key that fails to parse elsewhere in the same entry hides none of them.
fn collection_checks(
    layered: &Layered,
    source_paths: &BTreeMap<String, String>,
    path: &Path,
    errors: &mut Vec<Error>,
) {
    let Some(Value::Object(collections)) = layered.value.get("collections") else {
        return;
    };
    for (key, entry) in collections {
        let Value::Object(entry) = entry else {
            continue;
        };
        let mut push = |field: &str, message: String| {
            let at = format!("collections.{key}.{field}");
            let shown = source_paths
                .get(&at)
                .cloned()
                .unwrap_or_else(|| dotted(&["collections", key, field]));
            let blamed = blame_at(layered, &at).unwrap_or_else(|| path.to_path_buf());
            errors.push(Error::new(
                blamed,
                ErrorKind::Config(format!("`{shown}`: {message}")),
            ));
        };
        for field in ["folders", "exclude"] {
            let Some(Value::Array(items)) = entry.get(field) else {
                continue;
            };
            if field == "folders" && items.is_empty() {
                push(
                    field,
                    "an empty list: free-form collections aren't supported yet, so name at least one folder under content/"
                        .to_string(),
                );
            }
            let mut seen = std::collections::HashSet::new();
            for item in items {
                let Value::String(text) = item else {
                    continue;
                };
                match crate::collections::content_path(text) {
                    Err(problem) => push(field, problem),
                    Ok(p) => {
                        if !seen.insert(p) {
                            push(field, format!("`{text}` is listed twice"));
                        }
                    }
                }
            }
        }
        if let Some(Value::String(filter)) = entry.get("where")
            && filter.trim().is_empty()
        {
            push(
                "where",
                "`where` is empty; remove it or give an expression".to_string(),
            );
        }
    }
}

/// The checks on `[taxonomies]` that serde can't make: each name is a field name Reuben doesn't read, and each
/// `slugs` value is a valid slug that is already slugified, so a mapped slug can't hold what an address can't. They
/// read the merged values directly, so an unknown key in the same entry hides none of them.
fn taxonomy_checks(
    layered: &Layered,
    source_paths: &BTreeMap<String, String>,
    path: &Path,
    errors: &mut Vec<Error>,
) {
    let Some(Value::Object(taxonomies)) = layered.value.get("taxonomies") else {
        return;
    };
    let mut push = |parts: &[&str], message: String| {
        let at = parts.join(".");
        let shown = source_paths
            .get(&at)
            .cloned()
            .unwrap_or_else(|| dotted(parts));
        let blamed = blame_at(layered, &at).unwrap_or_else(|| path.to_path_buf());
        errors.push(Error::new(
            blamed,
            ErrorKind::Config(format!("`{shown}`: {message}")),
        ));
    };
    for (name, entry) in taxonomies {
        let named = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '-');
        if !named {
            push(
                &["taxonomies", name],
                format!("a taxonomy name must be letters, digits, `_` and `-`, not `{name}`"),
            );
        } else if crate::frontmatter::READ_FIELDS.contains(&name.as_str()) {
            push(
                &["taxonomies", name],
                format!("`{name}` is a front matter field Reuben reads, so it can't be a taxonomy"),
            );
        }
        let Some(Value::Object(slugs)) = entry.get("slugs") else {
            continue;
        };
        for (term, slug) in slugs {
            let at = ["taxonomies", name, "slugs", term];
            let trimmed = term.trim();
            if trimmed.is_empty() {
                push(&at, "a term can't be empty".to_string());
            } else if trimmed != term {
                push(
                    &at,
                    format!(
                        "each page's terms are trimmed, so one with spaces around it never matches; use `{}`",
                        dotted(&[trimmed])
                    ),
                );
            }
            let Value::String(slug) = slug else {
                continue;
            };
            if let Err(problem) = slug_value(slug) {
                push(&at, problem);
            }
        }
    }
}

/// A `slugs` value must be a slug as `slugify` makes it, so it is one segment of an address.
fn slug_value(slug: &str) -> Result<(), String> {
    if slug.is_empty() {
        return Err("a slug can't be empty".to_string());
    }
    if let Some(c) = slug
        .chars()
        .find(|c| matches!(c, '/' | '?' | '#' | '\\' | '\0'))
    {
        return Err(format!(
            "`{}` isn't a valid slug, as a slug can't contain `{}`",
            as_written(slug),
            c.escape_default()
        ));
    }
    let max = crate::taxonomy::MAX_SLUG;
    if slug.len() > max {
        return Err(format!(
            "`{}` is {} bytes, over the {max} a slug can be",
            as_written(slug),
            slug.len()
        ));
    }
    let slugified = crate::address::slugify(slug);
    if slugified == slug {
        Ok(())
    } else if slugified.is_empty() {
        Err(format!(
            "`{}` isn't slugified, and slugifies to nothing; use ASCII letters, digits and `-`",
            as_written(slug)
        ))
    } else {
        Err(format!(
            "`{}` isn't slugified; use `{slugified}`",
            as_written(slug)
        ))
    }
}

/// `text` as the file has it, with only control characters escaped, so a tab or newline in it shows.
fn as_written(text: &str) -> String {
    text.chars()
        .map(|c| match c.is_control() {
            true => toml_escape(c),
            false => c.to_string(),
        })
        .collect()
}

/// A control character as a TOML basic string writes it.
fn toml_escape(c: char) -> String {
    match c {
        '\t' => "\\t".to_string(),
        '\n' => "\\n".to_string(),
        '\r' => "\\r".to_string(),
        '\u{8}' => "\\b".to_string(),
        '\u{c}' => "\\f".to_string(),
        c => format!("\\u{:04X}", u32::from(c)),
    }
}

/// `parts` as a dotted TOML key, each part quoted when it isn't a bare key.
pub(crate) fn dotted(parts: &[&str]) -> String {
    parts
        .iter()
        .map(|part| {
            let bare = !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            match bare {
                true => (*part).to_string(),
                false => {
                    let mut quoted = String::from('"');
                    for c in part.chars() {
                        match c {
                            '"' | '\\' => {
                                quoted.push('\\');
                                quoted.push(c);
                            }
                            c if c.is_control() => quoted.push_str(&toml_escape(c)),
                            c => quoted.push(c),
                        }
                    }
                    quoted.push('"');
                    quoted
                }
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// The file that set `key`, or everything under it when that is a single file.
fn blame_at(layered: &Layered, key: &str) -> Option<PathBuf> {
    blame_in(&layered.sources, key)
}

fn blame_in(sources: &BTreeMap<String, PathBuf>, key: &str) -> Option<PathBuf> {
    let nested = format!("{key}.");
    let mut files = sources
        .iter()
        .filter(|(k, _)| **k == key || k.starts_with(&nested))
        .map(|(_, file)| file);
    let first = files.next()?;
    files.all(|f| f == first).then(|| first.clone())
}

/// `--env`'s value names a file beside `reuben.toml`, so it can't be a path.
fn env_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\']) {
        return Err(format!(
            "`--env {name}`: `{name}` isn't an environment name: it names `reuben.<name>.toml`, so it can't be empty, start with `.` or hold `/` or `\\`"
        ));
    }
    Ok(())
}

/// Merges one layer, then the files its top-level `include` globs match, each followed by its own, depth first.
/// `chain` holds the layers being merged, so a file that includes itself is a cycle.
fn merge_file(
    reader: &mut Reader,
    layered: &mut Layered,
    root: &Path,
    file: &Path,
    chain: &mut Vec<PathBuf>,
) {
    let canonical = reader.canonical(file);
    if chain.contains(&canonical) {
        let message = reader.cycle(chain, &canonical);
        reader
            .errors
            .push(Error::new(file, ErrorKind::Config(message)));
        return;
    }
    let mut layer = match reader.read(file, chain) {
        Ok(Some(layer)) => layer,
        Ok(None) => return,
        Err(mut errors) => {
            reader.errors.append(&mut errors);
            return;
        }
    };
    let globs = match layer.remove("include") {
        None => Vec::new(),
        Some(globs) => serde_json::from_value::<Vec<String>>(globs).unwrap_or_else(|e| {
            reader.errors.push(Error::new(
                file,
                ErrorKind::Config(format!("{TOP_INCLUDE}: {e}; {INCLUDE_HINT}")),
            ));
            Vec::new()
        }),
    };
    reader.merge(layered, layer, file);
    chain.push(canonical);
    for pattern in &globs {
        let (files, mut errors) = expand_glob(root, pattern, file);
        reader.errors.append(&mut errors);
        for f in files {
            merge_file(reader, layered, root, &f, chain);
        }
    }
    chain.pop();
}

const TOP_INCLUDE: &str = "`include` at the top level must be a list of globs";
const INCLUDE_HINT: &str =
    "to include a file as a value, use a table such as `menu = { include = \"menu.toml\" }`";

/// `path` with its `.` and `..` parts resolved by name, so one file reached two ways is one path.
fn normalize(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(out.components().next_back(), Some(Component::Normal(_))) =>
            {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// Each leaf of an expanded value: its dotted path in the config, the file that set it, and its path in that file.
type Leaves = Vec<(String, PathBuf, String)>;

/// Reads config files, expanding include tables, and keeps every file read, every problem, and where each leaf came
/// from.
struct Reader {
    root: PathBuf,
    /// The root as the caller gave it, for the paths errors and the trace name.
    given: PathBuf,
    files: Vec<PathBuf>,
    /// Include targets looked for and not found, for the watcher.
    missing: Vec<PathBuf>,
    errors: Vec<Error>,
    /// The last layer's leaves, for `merge`.
    leaves: Leaves,
    /// Included leaves' paths inside their files, by config path, as of the last merge.
    paths: BTreeMap<String, String>,
    /// Included files that couldn't be read, by canonical path.
    failed: std::collections::HashSet<PathBuf>,
}

impl Reader {
    fn new(root: &Path) -> Self {
        Reader {
            root: root.canonicalize().unwrap_or_else(|_| root.to_path_buf()),
            given: root.to_path_buf(),
            files: Vec::new(),
            missing: Vec::new(),
            errors: Vec::new(),
            leaves: Vec::new(),
            paths: BTreeMap::new(),
            failed: std::collections::HashSet::new(),
        }
    }

    /// One layer, its include tables expanded; a missing file is `None`, and an unreadable one an error. Problems
    /// inside the layer are kept in `errors`, leaving the rest of it to merge.
    fn read(
        &mut self,
        path: &Path,
        layers: &[PathBuf],
    ) -> Result<Option<Map<String, Value>>, Vec<Error>> {
        self.note(path);
        let Some(layer) = read_layer(path).map_err(|e| vec![e])? else {
            return Ok(None);
        };
        // The layers being merged, so a value include back to one of them reads as the whole cycle.
        let mut chain = layers.to_vec();
        chain.push(self.canonical(path));
        let (map, leaves) = self.expand_map(layer, path, "", "", &mut chain);
        self.leaves = leaves;
        Ok(Some(map))
    }

    /// Merges a layer, then gives each leaf an include table supplied its own file.
    fn merge(&mut self, layered: &mut Layered, layer: Map<String, Value>, file: &Path) {
        layered.merge(layer, file);
        for (key, source, in_file) in std::mem::take(&mut self.leaves) {
            self.paths.remove(&key);
            if source != file && layered.sources.contains_key(&key) {
                if in_file != key {
                    self.paths.insert(key.clone(), in_file);
                }
                layered.sources.insert(key, source);
            }
        }
    }

    fn source_paths(&self, layered: &Layered) -> BTreeMap<String, String> {
        self.paths
            .iter()
            .filter(|(k, _)| layered.sources.contains_key(*k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    fn expand_map(
        &mut self,
        map: Map<String, Value>,
        file: &Path,
        key: &str,
        in_file: &str,
        chain: &mut Vec<PathBuf>,
    ) -> (Map<String, Value>, Leaves) {
        let mut out = Map::new();
        let mut leaves = Vec::new();
        for (k, v) in map {
            let key = join_key(key, &k);
            let in_file = join_key(in_file, &k);
            // A failed include table's key is left out, so it adds no type error of its own.
            if let Some((v, mut l)) = self.expand(v, file, &key, &in_file, chain) {
                leaves.append(&mut l);
                out.insert(k, v);
            }
        }
        (out, leaves)
    }

    /// `value`, set at `key` in the config and at `in_file` in `file`, with its include tables replaced; `None` when
    /// it is an include table that failed.
    fn expand(
        &mut self,
        value: Value,
        file: &Path,
        key: &str,
        in_file: &str,
        chain: &mut Vec<PathBuf>,
    ) -> Option<(Value, Leaves)> {
        let leaf = || vec![(key.to_string(), file.to_path_buf(), in_file.to_string())];
        match value {
            Value::Object(map) => match include_of(&map) {
                Some(Ok(target)) => {
                    let (map, leaves) = self.include(file, key, in_file, &target, chain)?;
                    let leaves = if map.is_empty() {
                        // An empty included table is a leaf of the file that holds it.
                        leaf()
                    } else {
                        leaves
                    };
                    Some((Value::Object(map), leaves))
                }
                Some(Err(())) => {
                    self.errors.push(Error::new(
                        file,
                        ErrorKind::Config(format!(
                            "`{in_file}`: an include table's `include` is a file path, such as `{{ include = \"menu.toml\" }}`"
                        )),
                    ));
                    None
                }
                None if map.is_empty() => Some((Value::Object(map), leaf())),
                None => {
                    let (map, leaves) = self.expand_map(map, file, key, in_file, chain);
                    Some((Value::Object(map), leaves))
                }
            },
            // A list is one leaf, of the file that holds it.
            Value::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    let target = match &item {
                        Value::Object(map) => match include_of(map) {
                            Some(Ok(target)) => Some(target),
                            _ => None,
                        },
                        _ => None,
                    };
                    let Some(target) = target else {
                        if let Some((item, _)) = self.expand(item, file, key, in_file, chain) {
                            out.push(item);
                        }
                        continue;
                    };
                    let Some((mut table, _)) = self.include(file, key, in_file, &target, chain)
                    else {
                        continue;
                    };
                    match table.remove("items") {
                        Some(Value::Array(spliced)) if table.is_empty() => out.extend(spliced),
                        Some(_) => {
                            let named =
                                normalize(&file.parent().unwrap_or(Path::new("")).join(&target));
                            self.errors.push(Error::new(
                                named,
                                ErrorKind::Config(
                                    "`items` supplies list items only when it is the file's only key and holds a list; move the other keys into an item"
                                        .into(),
                                ),
                            ));
                        }
                        None => out.push(Value::Object(table)),
                    }
                }
                Some((Value::Array(out), leaf()))
            }
            value => Some((value, leaf())),
        }
    }

    /// The table the file an include table in `file`, at `key`, names, expanded; `None` after an error.
    fn include(
        &mut self,
        file: &Path,
        key: &str,
        in_file: &str,
        target: &str,
        chain: &mut Vec<PathBuf>,
    ) -> Option<(Map<String, Value>, Leaves)> {
        let named = normalize(&file.parent().unwrap_or(Path::new("")).join(target));
        let Ok(canonical) = named.canonicalize() else {
            self.missing.push(named);
            return self.fail(
                file,
                format!("`{in_file}`: the included `{target}` doesn't exist"),
            );
        };
        if !canonical.starts_with(&self.root) {
            return self.fail(
                file,
                format!("`{in_file}`: the included `{target}` is outside the site"),
            );
        }
        let at = format!("`{in_file}` in `{}`", self.shown(file));
        self.load_value(&at, &named, canonical, key, chain)
    }

    /// Reads `named` as a value at `key`, merging the files its own `include` globs match into it. `at` says where
    /// it was included, for errors in the file itself.
    fn load_value(
        &mut self,
        at: &str,
        named: &Path,
        canonical: PathBuf,
        key: &str,
        chain: &mut Vec<PathBuf>,
    ) -> Option<(Map<String, Value>, Leaves)> {
        if chain.contains(&canonical) {
            let cycle = self.cycle(chain, &canonical);
            let first = self.given.join(self.shown(&canonical));
            return self.fail(&first, cycle);
        }
        self.note(named);
        let mut table = match read_layer(named) {
            Ok(Some(table)) => table,
            // A file included at several keys reports its own failure once, where it was first included.
            Ok(None) | Err(_) if !self.failed.insert(canonical.clone()) => return None,
            Ok(None) => {
                self.missing.push(named.to_path_buf());
                let shown = self.shown(named);
                return self.fail(
                    named,
                    format!("included as {at}, but `{shown}` doesn't exist"),
                );
            }
            Err(e) => {
                let why = match e.kind {
                    ErrorKind::Config(why) => why,
                    kind => kind.to_string(),
                };
                return self.fail(named, format!("included as {at}: {why}"));
            }
        };
        let globs = match table.remove("include") {
            None => Vec::new(),
            Some(globs) => match serde_json::from_value::<Vec<String>>(globs) {
                Ok(globs) => globs,
                Err(e) => {
                    return self.fail(named, format!("{}: {e}; {INCLUDE_HINT}", TOP_INCLUDE));
                }
            },
        };
        chain.push(canonical);
        let mut parts = vec![self.expand_map(table, named, key, "", chain)];
        for pattern in &globs {
            let (matched, mut errors) = expand_glob(&self.given.clone(), pattern, named);
            self.errors.append(&mut errors);
            let at = format!("a match of `{pattern}` in `{}`", self.shown(named));
            for m in matched {
                let c = self.canonical(&m);
                if let Some(part) = self.load_value(&at, &m, c, key, chain) {
                    parts.push(part);
                }
            }
        }
        chain.pop();
        if parts.len() == 1 {
            return parts.pop();
        }
        // Tables merge, other values replace, as layers do; each surviving leaf keeps the file that set it.
        let mut merged = Layered::default();
        let mut by_part = Vec::new();
        for (n, (map, leaves)) in parts.into_iter().enumerate() {
            merged.merge(map, Path::new(&n.to_string()));
            by_part.push(leaves);
        }
        let prefix = if key.is_empty() {
            String::new()
        } else {
            format!("{key}.")
        };
        let mut leaves = Vec::new();
        for (rel, part) in &merged.sources {
            let n: usize = part.to_string_lossy().parse().unwrap_or(0);
            let full = format!("{prefix}{rel}");
            if let Some(found) = by_part[n].iter().find(|(k, _, _)| *k == full) {
                leaves.push(found.clone());
            }
        }
        Some((merged.value, leaves))
    }

    /// The message for `again` closing a cycle in `chain`, starting at its first time there, so it reads as the
    /// cycle itself.
    fn cycle(&self, chain: &[PathBuf], again: &Path) -> String {
        let first = chain.iter().position(|p| p == again).unwrap_or(0);
        let names: Vec<String> = chain[first..]
            .iter()
            .chain(std::iter::once(&again.to_path_buf()))
            .map(|p| self.shown(p))
            .collect();
        format!("includes form a cycle: {}", names.join(" -> "))
    }

    /// Keeps `path` in the trace, once, even when it doesn't parse, so `serve` watches the file to fix.
    fn note(&mut self, path: &Path) {
        if path.exists() && !self.files.iter().any(|f| f == path) {
            self.files.push(path.to_path_buf());
        }
    }

    fn fail<T>(&mut self, path: &Path, message: String) -> Option<T> {
        self.errors
            .push(Error::new(path, ErrorKind::Config(message)));
        None
    }

    fn canonical(&self, path: &Path) -> PathBuf {
        path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
    }

    /// A path as the site's author writes it: relative to the root, with `/`.
    fn shown(&self, path: &Path) -> String {
        let path = self.canonical(path);
        path.strip_prefix(&self.root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/")
    }
}

/// A table's include target: `Some(Ok(path))` for an include table, `Some(Err(()))` for a table whose only key is
/// `include` with a value that isn't a string, `None` for any other table.
fn include_of(map: &Map<String, Value>) -> Option<Result<String, ()>> {
    if map.len() != 1 {
        return None;
    }
    match map.get("include")? {
        Value::String(s) => Some(Ok(s.clone())),
        _ => Some(Err(())),
    }
}

fn join_key(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_string()
    } else {
        format!("{prefix}.{key}")
    }
}

/// Matches are sorted by path so merge order doesn't depend on the filesystem. A match outside the site is an
/// error, and the matches inside it still merge.
fn expand_glob(root: &Path, pattern: &str, config: &Path) -> (Vec<PathBuf>, Vec<Error>) {
    match glob_matches(root, pattern, config) {
        Ok(found) => found,
        Err(e) => (Vec::new(), vec![e]),
    }
}

fn glob_matches(
    root: &Path,
    pattern: &str,
    config: &Path,
) -> Result<(Vec<PathBuf>, Vec<Error>), Error> {
    let bad = |msg: String| Error::new(config, ErrorKind::Config(msg));
    if Path::new(pattern)
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(bad(format!(
            "the include glob `{pattern}` has a `..`; globs are relative to the site root and stay inside it"
        )));
    }
    if Path::new(pattern).is_absolute() {
        return Err(bad(format!(
            "the include glob `{pattern}` is absolute; globs are relative to the site root"
        )));
    }
    // Only the user's pattern is a glob; the root may contain `[` or `*`.
    let full = format!(
        "{}/{pattern}",
        glob::Pattern::escape(&root.to_string_lossy())
    );
    let paths =
        glob::glob(&full).map_err(|e| bad(format!("invalid include glob `{pattern}`: {e}")))?;
    let inside = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut files = Vec::new();
    let mut errors = Vec::new();
    for entry in paths {
        let file = entry.map_err(|e| bad(format!("reading include `{pattern}`: {e}")))?;
        if !file.is_file() {
            continue;
        }
        // A link can lead a match out of the site.
        if !file.canonicalize().is_ok_and(|c| c.starts_with(&inside)) {
            errors.push(bad(format!(
                "the include glob `{pattern}` matches `{}`, which is outside the site",
                file.display()
            )));
            continue;
        }
        files.push(file);
    }
    files.sort();
    Ok((files, errors))
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::TempDir;
    use assert_fs::prelude::*;

    fn config_errors(files: &[(&str, &str)]) -> Vec<String> {
        let tmp = TempDir::new().unwrap();
        for (path, text) in files {
            tmp.child(path).write_str(text).unwrap();
        }
        load(tmp.path(), &[])
            .unwrap_err()
            .iter()
            .map(|e| {
                format!(
                    "{}: {e}",
                    e.path.strip_prefix(tmp.path()).unwrap().display()
                )
            })
            .collect()
    }

    #[test]
    fn collection_folders_exclude_and_where_parse() {
        let tmp = TempDir::new().unwrap();
        tmp.child("reuben.toml")
            .write_str("[collections.writing]\nfolders = [\"blog\", \"essays/\"]\nexclude = [\"./blog/archived\"]\nwhere = \"page.featured == true\"\n")
            .unwrap();
        let c = load(tmp.path(), &[]).unwrap();
        let w = &c.collections["writing"];
        assert_eq!(
            w.folders.as_deref(),
            Some(&["blog".to_string(), "essays/".to_string()][..])
        );
        assert_eq!(w.exclude, ["./blog/archived"]);
        assert_eq!(w.filter.as_deref(), Some("page.featured == true"));
    }

    #[test]
    fn empty_folders_is_an_error() {
        let errors = config_errors(&[("reuben.toml", "[collections.w]\nfolders = []\n")]);
        assert_eq!(errors.len(), 1, "{errors:#?}");
        assert!(
            errors[0].contains("free-form collections aren't supported yet"),
            "{errors:#?}"
        );
    }

    #[test]
    fn bad_collection_paths_are_all_reported() {
        let errors = config_errors(&[(
            "reuben.toml",
            "[collections.w]\nfolders = [\"/a\", \"../b\", \"\", \"c\", \"c/\"]\nexclude = [\"../x\"]\nsrot = \"date\"\n",
        )]);
        assert_eq!(errors.len(), 6, "{errors:#?}");
        for needle in ["`/a`", "`../b`", "empty", "`c/`", "`../x`", "srot"] {
            assert!(
                errors.iter().any(|e| e.contains(needle)),
                "{needle}: {errors:#?}"
            );
        }
        assert!(
            errors.iter().all(|e| e.starts_with("reuben.toml: ")),
            "{errors:#?}"
        );
        assert!(
            errors
                .iter()
                .any(|e| e.contains("`/a`") && e.contains("no leading `/`")),
            "{errors:#?}"
        );
        assert!(
            errors
                .iter()
                .any(|e| e.contains("`../b`") && e.contains("without `..`")),
            "{errors:#?}"
        );
    }

    #[test]
    fn slash_only_and_doubled_slash_entries_are_each_named() {
        let errors = config_errors(&[(
            "reuben.toml",
            "[collections.w]\nfolders = [\"/\", \"./\", \"a//b\"]\n",
        )]);
        assert_eq!(errors.len(), 3, "{errors:#?}");
        assert!(
            errors
                .iter()
                .any(|e| e.contains("`/`") && e.contains("no leading `/`")),
            "{errors:#?}"
        );
        assert!(
            errors
                .iter()
                .any(|e| e.contains("`./`") && e.contains("empty")),
            "{errors:#?}"
        );
        assert!(
            errors
                .iter()
                .any(|e| e.contains("`a//b`") && e.contains("empty name")),
            "{errors:#?}"
        );
    }

    #[test]
    fn empty_where_is_an_error() {
        let errors = config_errors(&[(
            "reuben.toml",
            "[collections.w]\nfolders = [\"a\"]\nwhere = \"  \"\n",
        )]);
        assert_eq!(errors.len(), 1, "{errors:#?}");
        assert!(errors[0].contains("`where`"), "{errors:#?}");
    }

    #[test]
    fn a_collection_from_an_included_file_blames_it() {
        let errors = config_errors(&[
            (
                "reuben.toml",
                "[collections]\nwriting = { include = \"w.toml\" }\n",
            ),
            ("w.toml", "folders = [\"../b\"]\nwhere = \"\"\n"),
        ]);
        assert_eq!(errors.len(), 2, "{errors:#?}");
        assert!(
            errors.iter().all(|e| e.starts_with("w.toml: ")),
            "{errors:#?}"
        );
        // Named as the included file writes it.
        assert!(
            errors.iter().any(|e| e.contains("`folders`")),
            "{errors:#?}"
        );
    }

    #[test]
    fn css_config_defaults_and_validation() {
        let tmp = TempDir::new().unwrap();
        let c = load(tmp.path(), &[]).unwrap();
        assert_eq!(c.css, CssConfig::default());
        assert!(c.css.minify && c.css.bundle);
        assert_eq!(c.css.targets, "defaults");

        tmp.child("reuben.toml")
            .write_str("[css]\nminify = false\ntargets = \"last 2 versions\"\n")
            .unwrap();
        let c = load(tmp.path(), &[]).unwrap();
        assert!(!c.css.minify && c.css.bundle);
        assert_eq!(c.css.targets, "last 2 versions");

        tmp.child("reuben.toml")
            .write_str("[css]\ntargets = \"not a query ###\"\n")
            .unwrap();
        let err = load(tmp.path(), &[]).unwrap_err().remove(0);
        assert!(err.path.ends_with("reuben.toml"), "{err}");
        assert!(err.to_string().contains("targets"), "{err}");

        tmp.child("reuben.toml")
            .write_str("[css]\nminfy = true\n")
            .unwrap();
        assert!(load(tmp.path(), &[]).is_err());
    }

    #[test]
    fn missing_file_gives_defaults() {
        let tmp = TempDir::new().unwrap();
        let c = load(tmp.path(), &[]).unwrap();
        assert_eq!(c.title, "");
        assert_eq!(c.base_url, "/");
        assert_eq!(c.theme, None);
        assert!(c.params.is_empty());
    }

    #[test]
    fn reads_keys_and_resolves_theme() {
        let tmp = TempDir::new().unwrap();
        tmp.child("themes/a").create_dir_all().unwrap();
        tmp.child("reuben.toml")
            .write_str("title = \"T\"\nbase_url = \"/x/\"\ntheme = \"themes/a\"\n[params]\nk = 1\n")
            .unwrap();
        let c = load(tmp.path(), &[]).unwrap();
        assert_eq!(c.title, "T");
        assert_eq!(c.base_url, "/x/");
        assert_eq!(c.theme, Some(tmp.path().join("themes/a")));
        assert_eq!(c.params["k"].as_integer(), Some(1));
    }

    #[test]
    fn unknown_key_names_it() {
        let tmp = TempDir::new().unwrap();
        tmp.child("reuben.toml")
            .write_str("titel = \"x\"\n")
            .unwrap();
        let err = load(tmp.path(), &[]).unwrap_err().remove(0);
        assert!(err.to_string().contains("titel"), "{err}");
    }

    #[test]
    fn redirects_default_on() {
        let tmp = TempDir::new().unwrap();
        let c = load(tmp.path(), &[]).unwrap();
        assert!(c.redirects.rules && c.redirects.pages);
        write(&tmp, "reuben.toml", "[redirects]\npages = false\n");
        let c = load(tmp.path(), &[]).unwrap();
        assert!(c.redirects.rules && !c.redirects.pages);
    }

    #[test]
    fn unknown_redirects_key_is_an_error() {
        let tmp = TempDir::new().unwrap();
        write(&tmp, "reuben.toml", "[redirects]\npage = true\n");
        let err = load(tmp.path(), &[]).unwrap_err().remove(0);
        assert!(err.to_string().contains("page"), "{err}");
    }

    fn write(tmp: &TempDir, name: &str, text: &str) {
        tmp.child(name).write_str(text).unwrap();
    }

    #[test]
    fn includes_merge_in_order_after_base() {
        let tmp = TempDir::new().unwrap();
        write(
            &tmp,
            "reuben.toml",
            "title = \"A\"\ninclude = [\"config/*.toml\"]\n[params]\na = 1\n",
        );
        write(&tmp, "config/1.toml", "[params]\na = 2\nb = 1\n");
        write(&tmp, "config/2.toml", "[params]\nb = 2\n");
        let c = load(tmp.path(), &[]).unwrap();
        assert_eq!(c.params["a"].as_integer(), Some(2));
        assert_eq!(c.params["b"].as_integer(), Some(2));
        assert!(c.sources["params.a"].ends_with("config/1.toml"));
        assert!(c.sources["params.b"].ends_with("config/2.toml"));
    }

    #[test]
    fn env_overlay_merges_last() {
        let tmp = TempDir::new().unwrap();
        write(&tmp, "reuben.toml", "base_url = \"/\"\n");
        write(
            &tmp,
            "reuben.production.toml",
            "base_url = \"https://x.dev/\"\n",
        );
        assert_eq!(
            load(tmp.path(), &["production".into()]).unwrap().base_url,
            "https://x.dev/"
        );
        assert_eq!(load(tmp.path(), &[]).unwrap().base_url, "/");
    }

    #[test]
    fn collection_settings_parse() {
        let tmp = TempDir::new().unwrap();
        write(
            &tmp,
            "reuben.toml",
            "[collections.writing-guide]\nname = \"guide\"\nlayout = \"doc\"\nsort = \"-date\"\n",
        );
        let c = load(tmp.path(), &[]).unwrap();
        let g = &c.collections["writing-guide"];
        assert_eq!(g.name.as_deref(), Some("guide"));
        assert_eq!(g.layout.as_deref(), Some("doc"));
        assert_eq!(g.sort.as_deref(), Some("-date"));
    }

    #[test]
    fn unknown_collection_key_is_an_error() {
        let tmp = TempDir::new().unwrap();
        write(&tmp, "reuben.toml", "[collections.blog]\nsrot = \"date\"\n");
        let err = load(tmp.path(), &[]).unwrap_err().remove(0);
        assert!(err.to_string().contains("srot"), "{err}");
    }

    #[test]
    fn glob_metacharacters_in_the_root_are_literal() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.child("my[site]");
        root.create_dir_all().unwrap();
        root.child("reuben.toml")
            .write_str("include = [\"config/*.toml\"]\n")
            .unwrap();
        root.child("config/1.toml")
            .write_str("[params]\na = 1\n")
            .unwrap();
        let c = load(root.path(), &[]).unwrap();
        assert_eq!(c.params["a"].as_integer(), Some(1));
    }

    #[test]
    fn unknown_key_in_included_file_blames_that_file() {
        let tmp = TempDir::new().unwrap();
        write(&tmp, "reuben.toml", "include = [\"config/*.toml\"]\n");
        write(&tmp, "config/1.toml", "titel = \"x\"\n");
        let err = load(tmp.path(), &[]).unwrap_err().remove(0);
        assert!(err.path.ends_with("config/1.toml"), "{err}");
        assert!(err.to_string().contains("titel"), "{err}");
    }

    #[test]
    fn unknown_collection_key_in_env_file_blames_that_file() {
        let tmp = TempDir::new().unwrap();
        write(&tmp, "reuben.toml", "title = \"A\"\n");
        write(
            &tmp,
            "reuben.production.toml",
            "[collections.blog]\nsrot = \"date\"\n",
        );
        let err = load(tmp.path(), &["production".into()])
            .unwrap_err()
            .remove(0);
        assert!(err.path.ends_with("reuben.production.toml"), "{err}");
        assert!(err.to_string().contains("srot"), "{err}");
    }

    #[test]
    fn sitemap_defaults_off() {
        let tmp = TempDir::new().unwrap();
        assert!(!load(tmp.path(), &[]).unwrap().sitemap);
        write(&tmp, "reuben.toml", "sitemap = true\n");
        assert!(load(tmp.path(), &[]).unwrap().sitemap);
    }

    #[test]
    fn trailing_slash_defaults_on() {
        let tmp = TempDir::new().unwrap();
        assert!(load(tmp.path(), &[]).unwrap().trailing_slash);
        write(&tmp, "reuben.toml", "trailing_slash = false\n");
        assert!(!load(tmp.path(), &[]).unwrap().trailing_slash);
    }

    #[test]
    fn mistyped_trailing_slash_blames_the_env_file() {
        let tmp = TempDir::new().unwrap();
        write(&tmp, "reuben.toml", "title = \"A\"\n");
        write(&tmp, "reuben.prod.toml", "trailing_slash = \"no\"\n");
        let err = load(tmp.path(), &["prod".into()]).unwrap_err().remove(0);
        assert!(err.path.ends_with("reuben.prod.toml"), "{err}");
    }

    #[test]
    fn markdown_defaults() {
        let tmp = TempDir::new().unwrap();
        assert_eq!(
            load(tmp.path(), &[]).unwrap().markdown,
            MarkdownConfig {
                highlight: false,
                math: false,
                footnote_backlinks: true,
                focusable_scroll: true,
            }
        );
    }

    #[test]
    fn markdown_table_parses() {
        let tmp = TempDir::new().unwrap();
        write(
            &tmp,
            "reuben.toml",
            "[markdown]\nhighlight = true\nmath = true\nfootnote_backlinks = false\nfocusable_scroll = false\n",
        );
        assert_eq!(
            load(tmp.path(), &[]).unwrap().markdown,
            MarkdownConfig {
                highlight: true,
                math: true,
                footnote_backlinks: false,
                focusable_scroll: false,
            }
        );
    }

    #[test]
    fn markdown_unknown_key_is_an_error() {
        let tmp = TempDir::new().unwrap();
        write(&tmp, "reuben.toml", "[markdown]\nmaths = true\n");
        let err = load(tmp.path(), &[]).unwrap_err().remove(0);
        assert!(matches!(err.kind, ErrorKind::Config(_)), "{err}");
        assert!(err.path.ends_with("reuben.toml"), "{err}");
        assert!(err.to_string().contains("maths"), "{err}");
    }

    #[test]
    fn unknown_markdown_key_in_env_file_blames_that_file() {
        let tmp = TempDir::new().unwrap();
        write(&tmp, "reuben.toml", "title = \"A\"\n");
        write(&tmp, "reuben.production.toml", "[markdown]\nmaths = true\n");
        let err = load(tmp.path(), &["production".into()])
            .unwrap_err()
            .remove(0);
        assert!(err.path.ends_with("reuben.production.toml"), "{err}");
        assert!(err.to_string().contains("maths"), "{err}");
    }

    #[test]
    fn unknown_markdown_key_in_included_file_blames_that_file() {
        let tmp = TempDir::new().unwrap();
        write(&tmp, "reuben.toml", "include = [\"config/*.toml\"]\n");
        write(&tmp, "config/1.toml", "[markdown]\nmaths = true\n");
        let err = load(tmp.path(), &[]).unwrap_err().remove(0);
        assert!(err.path.ends_with("config/1.toml"), "{err}");
    }

    #[test]
    fn assets_defaults_off() {
        let tmp = TempDir::new().unwrap();
        let c = load(tmp.path(), &[]).unwrap();
        assert!(!c.assets.hash && !c.assets.headers && c.assets.keep.is_empty());
        assert!(c.assets.keep_patterns().is_empty());
    }

    #[test]
    fn assets_table_parses() {
        let tmp = TempDir::new().unwrap();
        write(
            &tmp,
            "reuben.toml",
            "[assets]\nhash = true\nheaders = true\nkeep = [\"favicon.*\"]\n",
        );
        let c = load(tmp.path(), &[]).unwrap();
        assert!(c.assets.hash && c.assets.headers);
        assert_eq!(c.assets.keep_patterns().len(), 1);
        assert!(c.assets.keep_patterns()[0].matches("favicon.ico"));
    }

    #[test]
    fn assets_headers_without_hash_is_an_error() {
        let tmp = TempDir::new().unwrap();
        write(&tmp, "reuben.toml", "[assets]\nheaders = true\n");
        let err = load(tmp.path(), &[]).unwrap_err().remove(0);
        assert!(matches!(err.kind, ErrorKind::Config(_)), "{err}");
        assert!(
            err.to_string()
                .contains("`headers = true` needs `hash = true`"),
            "{err}"
        );
    }

    #[test]
    fn assets_hash_needs_css_bundle() {
        let tmp = TempDir::new().unwrap();
        write(
            &tmp,
            "reuben.toml",
            "[css]\nbundle = false\n[assets]\nhash = true\n",
        );
        let err = load(tmp.path(), &[]).unwrap_err().remove(0);
        assert!(
            err.to_string()
                .contains("`hash = true` needs `[css] bundle = true`"),
            "{err}"
        );
    }

    #[test]
    fn assets_bad_keep_glob_is_an_error() {
        let tmp = TempDir::new().unwrap();
        write(&tmp, "reuben.toml", "[assets]\nkeep = [\"[x\"]\n");
        let err = load(tmp.path(), &[]).unwrap_err().remove(0);
        assert!(err.to_string().contains("[x"), "{err}");
    }

    #[test]
    fn assets_errors_are_all_reported() {
        let tmp = TempDir::new().unwrap();
        write(
            &tmp,
            "reuben.toml",
            "[assets]\nheaders = true\nkeep = [\"[x\"]\n",
        );
        let text = load(tmp.path(), &[]).unwrap_err().remove(0).to_string();
        assert!(
            text.contains("`headers = true` needs `hash = true`"),
            "{text}"
        );
        assert!(text.contains("[x"), "{text}");
    }

    #[test]
    fn unknown_css_and_a11y_keys_blame_the_file_that_set_them() {
        let tmp = TempDir::new().unwrap();
        write(&tmp, "reuben.toml", "title = \"A\"\n");
        write(&tmp, "reuben.production.toml", "[css]\ntargts = []\n");
        let err = load(tmp.path(), &["production".into()])
            .unwrap_err()
            .remove(0);
        assert!(err.path.ends_with("reuben.production.toml"), "{err}");
        write(&tmp, "reuben.production.toml", "[a11y]\ndisabel = []\n");
        let err = load(tmp.path(), &["production".into()])
            .unwrap_err()
            .remove(0);
        assert!(err.path.ends_with("reuben.production.toml"), "{err}");
    }

    #[test]
    fn enable_lists_rule_ids() {
        let tmp = TempDir::new().unwrap();
        write(&tmp, "reuben.toml", "title = \"A\"\n");
        write(
            &tmp,
            "reuben.production.toml",
            "[a11y]\nenable = [\"missing-field\", \"nope\"]\n",
        );
        let err = load(tmp.path(), &["production".into()])
            .unwrap_err()
            .remove(0);
        assert!(err.path.ends_with("reuben.production.toml"), "{err}");
        assert!(
            err.to_string()
                .contains("unknown accessibility rule `nope`"),
            "{err}"
        );
        assert!(!err.to_string().contains("missing-field"), "{err}");
    }

    #[test]
    fn script_rule_defaults_depend_on_lint() {
        let tmp = TempDir::new().unwrap();
        write(&tmp, "reuben.toml", "title = \"A\"\n");
        let build = load(tmp.path(), &[]).unwrap().a11y;
        let check = load_with(tmp.path(), &[], true).unwrap().a11y;
        for rule in LINT_RULES {
            assert!(!build.is_on(rule), "{rule:?}");
            assert!(check.is_on(rule), "{rule:?}");
        }
        // Every other rule is on either way.
        for rule in Rule::ALL.into_iter().filter(|r| !LINT_RULES.contains(r)) {
            assert!(build.is_on(rule) && check.is_on(rule), "{rule:?}");
        }

        for rule in LINT_RULES {
            let id = rule.id();
            write(
                &tmp,
                "reuben.toml",
                &format!("[a11y]\nenable = [\"{id}\"]\n"),
            );
            let enabled = load(tmp.path(), &[]).unwrap().a11y;
            for other in LINT_RULES {
                assert_eq!(
                    enabled.is_on(other),
                    other == rule,
                    "{id} enables {other:?}"
                );
            }

            // `disable` beats both `enable` and `lint`.
            write(
                &tmp,
                "reuben.toml",
                &format!("[a11y]\nenable = [\"{id}\"]\ndisable = [\"{id}\"]\n"),
            );
            assert!(!load(tmp.path(), &[]).unwrap().a11y.is_on(rule), "{id}");
            let checked = load_with(tmp.path(), &[], true).unwrap().a11y;
            assert!(!checked.is_on(rule), "{id}");
        }
    }

    #[test]
    fn taxonomies_parse() {
        let tmp = TempDir::new().unwrap();
        write(
            &tmp,
            "reuben.toml",
            "[taxonomies.tags]\n\n[taxonomies.categories]\nsort = \"-date\"\n\n[taxonomies.tags.slugs]\n\"C++\" = \"cpp\"\n",
        );
        let c = load(tmp.path(), &[]).unwrap();
        assert_eq!(
            c.taxonomies.keys().collect::<Vec<_>>(),
            ["categories", "tags"]
        );
        assert_eq!(c.taxonomies["tags"].slugs["C++"], "cpp");
        assert_eq!(c.taxonomies["tags"].sort, None);
        assert_eq!(c.taxonomies["categories"].sort.as_deref(), Some("-date"));
        assert!(c.taxonomies["categories"].slugs.is_empty());
    }

    #[test]
    fn an_empty_taxonomies_table_declares_none() {
        let tmp = TempDir::new().unwrap();
        write(&tmp, "reuben.toml", "[taxonomies]\n");
        assert!(load(tmp.path(), &[]).unwrap().taxonomies.is_empty());
        write(&tmp, "reuben.toml", "title = \"A\"\n");
        assert!(load(tmp.path(), &[]).unwrap().taxonomies.is_empty());
    }

    #[test]
    fn every_bad_taxonomy_entry_is_reported() {
        let errors = config_errors(&[(
            "reuben.toml",
            concat!(
                "[taxonomies.\"my tags\"]\n",
                "[taxonomies.title]\n",
                "[taxonomies.terms]\n",
                "[taxonomies.scripts]\n",
                "[taxonomies.a11y]\n",
                "[taxonomies.tags]\n",
                "feed = true\n",
                "[taxonomies.tags.slugs]\n",
                "\"Go\" = \"Go Lang\"\n",
                "\"X\" = \"\"\n",
                "\"Y\" = \"a/b\"\n",
                "\"Long\" = \"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"\n",
                "\"Edge\" = \"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"\n",
                "[taxonomies.cats]\n",
                "slugs = 3\n",
            ),
        )]);
        assert_eq!(errors.len(), 11, "{errors:#?}");
        assert!(
            errors
                .iter()
                .all(|e| e.starts_with("reuben.toml: ") && e.contains(" config: `taxonomies.")),
            "{errors:#?}"
        );
        let has = |key: &str, words: &str| {
            assert!(
                errors
                    .iter()
                    .any(|e| e.contains(&format!("`{key}`: ")) && e.contains(words)),
                "no error naming {key} with {words:?} in {errors:#?}"
            );
        };
        has("taxonomies.\"my tags\"", "letters, digits, `_` and `-`");
        has(
            "taxonomies.title",
            "`title` is a front matter field Reuben reads",
        );
        has(
            "taxonomies.terms",
            "`terms` is a front matter field Reuben reads",
        );
        has(
            "taxonomies.scripts",
            "`scripts` is a front matter field Reuben reads",
        );
        has(
            "taxonomies.a11y",
            "`a11y` is a front matter field Reuben reads",
        );
        has("taxonomies.tags.feed", "expected `sort` or `slugs`");
        has("taxonomies.tags.slugs.Go", "use `go-lang`");
        has("taxonomies.tags.slugs.X", "can't be empty");
        has("taxonomies.tags.slugs.Y", "can't contain `/`");
        has(
            "taxonomies.tags.slugs.Long",
            "is 201 bytes, over the 200 a slug can be",
        );
        has("taxonomies.cats.slugs", "expected a map");
    }

    #[test]
    fn no_read_field_can_be_a_taxonomy() {
        let read = crate::frontmatter::READ_FIELDS;
        let text: String = read.iter().map(|f| format!("[taxonomies.{f}]\n")).collect();
        let errors = config_errors(&[("reuben.toml", &text)]);
        assert_eq!(errors.len(), read.len(), "{errors:#?}");
        for field in read {
            let said =
                format!("`taxonomies.{field}`: `{field}` is a front matter field Reuben reads");
            assert!(
                errors.iter().any(|e| e.contains(&said)),
                "{said} not in {errors:#?}"
            );
        }
    }

    #[test]
    fn a_taxonomy_slug_that_slugifies_to_nothing_says_so() {
        let errors = config_errors(&[(
            "reuben.toml",
            "[taxonomies.tags.slugs]\n\"日本\" = \"日本\"\n\"C++\" = \"--\"\n",
        )]);
        assert_eq!(errors.len(), 2, "{errors:#?}");
        assert!(
            errors
                .iter()
                .all(|e| e.contains("isn't slugified") && e.contains("slugifies to nothing")),
            "{errors:#?}"
        );
    }

    #[test]
    fn taxonomy_slugs_from_an_include_or_an_env_file_blame_it() {
        let errors = config_errors(&[
            (
                "reuben.toml",
                "include = [\"config/*.toml\"]\n[taxonomies.tags]\nsort = \"title\"\n",
            ),
            (
                "config/tax.toml",
                "[taxonomies.tags.slugs]\n\"Go\" = \"Go Lang\"\n",
            ),
        ]);
        assert_eq!(errors.len(), 1, "{errors:#?}");
        assert!(
            errors[0].starts_with("config/tax.toml: ")
                && errors[0].contains("`taxonomies.tags.slugs.Go`"),
            "{errors:#?}"
        );

        // An include table supplies the slugs, named as that file writes them.
        let errors = config_errors(&[
            (
                "reuben.toml",
                "[taxonomies.tags]\nslugs = { include = \"slugs.toml\" }\n",
            ),
            ("slugs.toml", "\"Go\" = \"Go Lang\"\n\"Rust\" = \"rust\"\n"),
        ]);
        assert_eq!(errors.len(), 1, "{errors:#?}");
        assert!(
            errors[0].starts_with("slugs.toml: ") && errors[0].contains("`Go`: "),
            "{errors:#?}"
        );

        let tmp = TempDir::new().unwrap();
        write(
            &tmp,
            "reuben.toml",
            "[taxonomies.tags.slugs]\n\"C++\" = \"cpp\"\n",
        );
        write(
            &tmp,
            "reuben.prod.toml",
            "[taxonomies.tags.slugs]\n\"Go\" = \"a/b\"\n[taxonomies.title]\n",
        );
        let errors = load(tmp.path(), &["prod".into()]).unwrap_err();
        assert_eq!(errors.len(), 2, "{errors:#?}");
        assert!(
            errors.iter().all(|e| e.path.ends_with("reuben.prod.toml")),
            "{errors:#?}"
        );
        assert!(load(tmp.path(), &[]).is_ok());
    }

    #[test]
    fn a_bad_taxonomy_slug_is_shown_as_written() {
        let errors = config_errors(&[(
            "reuben.toml",
            "[taxonomies.tags.slugs]\n\"A\" = \"日本/x\"\n\"B\" = \"a\\tb\"\n\"C\" = \"日本 x\"\n",
        )]);
        assert_eq!(errors.len(), 3, "{errors:#?}");
        let has = |words: &str| {
            assert!(
                errors.iter().any(|e| e.contains(words)),
                "{words:?}: {errors:#?}"
            );
        };
        has("`taxonomies.tags.slugs.A`: `日本/x` isn't a valid slug, as a slug can't contain `/`");
        has("`taxonomies.tags.slugs.B`: `a\\tb` isn't slugified; use `a-b`");
        has("`taxonomies.tags.slugs.C`: `日本 x` isn't slugified; use `x`");
    }

    #[test]
    fn a_taxonomy_slugs_term_that_no_page_can_write_is_an_error() {
        let errors = config_errors(&[(
            "reuben.toml",
            "[taxonomies.tags.slugs]\n\"\" = \"empty\"\n\" Go \" = \"go\"\n\" 日本\\t\" = \"ja\"\n\"Rust\" = \"rust\"\n",
        )]);
        assert_eq!(errors.len(), 3, "{errors:#?}");
        let has = |words: &str| {
            assert!(
                errors.iter().any(|e| e.contains(words)),
                "{words:?}: {errors:#?}"
            );
        };
        has("`taxonomies.tags.slugs.\"\"`: a term can't be empty");
        has("never matches; use `\"日本\"`");
        has(
            "`taxonomies.tags.slugs.\" Go \"`: each page's terms are trimmed, so one with spaces around it never matches; use `Go`",
        );
    }

    #[test]
    fn a_taxonomy_slugs_suggestion_is_a_toml_key_as_written() {
        let errors = config_errors(&[(
            "reuben.toml",
            "[taxonomies.tags.slugs]\n\" C++ \" = \"cpp\"\n\" a\\u0001b \" = \"ab\"\n\"X\" = \"a\\u0001b\"\n",
        )]);
        assert_eq!(errors.len(), 3, "{errors:#?}");
        let has = |words: &str| {
            assert!(
                errors.iter().any(|e| e.contains(words)),
                "{words:?}: {errors:#?}"
            );
        };
        has(
            "`taxonomies.tags.slugs.\" C++ \"`: each page's terms are trimmed, so one with spaces around it never matches; use `\"C++\"`",
        );
        has(
            "`taxonomies.tags.slugs.\" a\\u0001b \"`: each page's terms are trimmed, so one with spaces around it never matches; use `\"a\\u0001b\"`",
        );
        has("`taxonomies.tags.slugs.X`: `a\\u0001b` isn't slugified; use `a-b`");
    }
}
