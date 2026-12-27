//! Helper functions exposed to scripts: `raw`, `escape`, `markdown`, `sort_by`, `load_data`, `url_for` and `format_date`.

use std::path::{Path, PathBuf};

use rhai::{Array, Dynamic, Engine, EvalAltResult, NativeCallContext};

use super::include::relative_link_message;
use super::{
    Html, IncludeFiles, Native, Natives, collection, current_file, in_include, record_asset_miss,
    with_current_link,
};
use crate::config::MarkdownConfig;
use crate::doc::{Document, Origin};
use crate::headings;
use crate::html::{HtmlOptions, escape_text, render_opts};
use crate::ignore::Ignore;
use crate::links::{parse_source_link, relative_links, resolve_tree, source_links};
use crate::markdown::parse_with;
use crate::math::render_math;
use crate::splice::Output;

type RhaiResult<T> = Result<T, Box<EvalAltResult>>;

/// The module file and line a native function was called from, or `None` when the caller isn't a module.
fn origin_of(ctx: &NativeCallContext, files: &IncludeFiles) -> Option<Origin> {
    let source = ctx.call_source()?;
    let known = files.read().is_ok_and(|f| f.contains_key(source));
    known.then(|| Origin {
        file: PathBuf::from(source),
        line: ctx.call_position().line().unwrap_or(0),
    })
}

/// Whether a sidecar function of this name and number of parameters would stand in for one of Reuben's helpers, which
/// blocks must keep. A different number of parameters is a function of its own.
pub(crate) fn clashes_with_helper(natives: &Natives, name: &str, arity: usize) -> bool {
    NAMES.contains(&name) && natives.get(&(name.to_string(), arity)) == Some(&Native::Helper)
}

/// The helper functions `register` and `register_url_for` add, for `reuben explain`.
pub const NAMES: [&str; 8] = [
    "raw",
    "escape",
    "markdown",
    "sort_by",
    "load_data",
    "url_for",
    "format_date",
    "asset",
];

pub fn register(engine: &mut Engine, site_root: &Path, include_files: &IncludeFiles) {
    let root: PathBuf = site_root.to_path_buf();
    let raw_files = include_files.clone();
    engine
        .register_fn("raw", move |ctx: NativeCallContext, s: &str| {
            Html::made_by(s.to_string(), origin_of(&ctx, &raw_files))
        })
        .register_fn("escape", |s: &str| escape_text(s).into_owned())
        .register_fn("sort_by", |items: &mut Array, key: &str| {
            collection::sorted(items, key)
        })
        .register_fn("format_date", format_date);
    register_load_data(engine, &root, Ignore::default());
    register_markdown(engine, include_files, MarkdownConfig::default());
    register_url_for(engine, "/");
    register_asset(engine, include_files);
}

/// `asset(path)`: the URL a static file is served at, hashed when `[assets] hash` is on.
/// An unknown path comes back unchanged and is recorded with its call site, so the build reports every miss.
fn register_asset(engine: &mut Engine, include_files: &IncludeFiles) {
    let files = include_files.clone();
    engine.register_fn(
        "asset",
        move |ctx: NativeCallContext, path: &str| -> RhaiResult<String> {
            let url = with_current_link(|link| {
                link.map(|c| c.assets.url(path))
                    .ok_or_else(|| "asset() only works while a page renders".to_string())
            })?;
            Ok(url.unwrap_or_else(|miss| {
                record_asset_miss(&ctx, &files, miss);
                path.to_string()
            }))
        },
    );
}

/// Registering again replaces the earlier `markdown`, so this is also how the site's `[markdown]` is applied.
/// `default` is what a call outside a page render uses, such as one from a data script.
pub fn register_markdown(
    engine: &mut Engine,
    include_files: &IncludeFiles,
    default: MarkdownConfig,
) {
    let markdown_files = include_files.clone();
    engine
        // Never runs `{{ }}` blocks: it only parses and renders Markdown.
        .register_fn(
            "markdown",
            move |ctx: NativeCallContext, s: &str| -> RhaiResult<Html> {
                let config = fragment_config(&default);
                let doc = parse_with(s, 1, config.math);
                let html = render_fragment_with_headings(doc, &mut [], &config)?;
                Ok(Html {
                    headings: html.headings,
                    ..Html::made_by(html.markup, origin_of(&ctx, &markdown_files))
                })
            },
        );
}

/// The `[markdown]` settings a fragment renders with: the page's while one renders, otherwise `default`.
pub(crate) fn fragment_config(default: &MarkdownConfig) -> MarkdownConfig {
    with_current_link(|ctx| ctx.map_or_else(|| default.clone(), |c| c.markdown.clone()))
}

/// [`render_markdown_fragment`] with ids for the fragment's headings and those of the includes in `outputs`, which
/// the page it lands on renames to keep them unique there.
pub(crate) fn render_fragment_with_headings(
    mut doc: Document,
    outputs: &mut [Output],
    config: &MarkdownConfig,
) -> Result<Html, String> {
    let toc = headings::assign_ids_with_includes(&mut doc, outputs, true);
    let html = render_markdown_fragment(doc, config)?;
    Ok(headings::unmark(&html, &toc))
}

/// Renders a parsed fragment of Markdown to HTML with `config`: its math, and its source links resolved against the
/// page being built.
pub(crate) fn render_markdown_fragment(
    mut doc: Document,
    config: &MarkdownConfig,
) -> Result<String, String> {
    if config.math {
        render_math(&mut doc).map_err(|errors| {
            let (span, message) = &errors[0];
            format!("math at {}:{}: {message}", span.line, span.column)
        })?;
    }
    // An include's output is shared by every page that uses it, so a link in it can't depend on which page that is.
    if in_include() {
        let messages: Vec<String> = relative_links(&doc)
            .into_iter()
            .map(|(_, url)| format!("markdown: {}", relative_link_message(&url)))
            .collect();
        if !messages.is_empty() {
            return Err(messages.join("; "));
        }
    }
    // Anchors aren't checked here: the output may land anywhere on the page.
    let messages: Vec<String> = with_current_link(|ctx| match ctx {
        Some(ctx) => resolve_tree(&mut doc, &ctx.page_rel, &ctx.index, &ctx.base_path, false)
            .0
            .iter()
            .map(|(_, p)| p.to_string())
            .collect(),
        None => source_links(&doc)
            .into_iter()
            .map(|dest| format!("markdown: `{dest}` needs a page being built"))
            .collect(),
    });
    if !messages.is_empty() {
        return Err(messages.join("; "));
    }
    Ok(render_opts(&doc, &HtmlOptions::from(config)))
}

/// Registering again replaces the earlier `url_for`, so this is also how the real `base_url` is applied.
pub fn register_url_for(engine: &mut Engine, base_url: &str) {
    let base = base_url.to_string();
    engine.register_fn("url_for", move |path: &str| -> RhaiResult<String> {
        let Some(parsed) = parse_source_link(path) else {
            return Ok(url_for(&base, path));
        };
        // An include's output is shared by every page that uses it, so it has no page to resolve against.
        if in_include() {
            match &parsed {
                Err(problem) => {
                    let file = current_file().map_or_else(String::new, |f| f.display().to_string());
                    return Err(format!("url_for: {problem} (in the include `{file}`)").into());
                }
                Ok(link) if !link.rooted => {
                    return Err(format!("url_for: {}", relative_link_message(path)).into());
                }
                Ok(_) => {}
            }
        }
        let resolved = with_current_link(|ctx| {
            let ctx = ctx.ok_or_else(|| format!("url_for: `{path}` needs a page being built"))?;
            parsed
                .and_then(|link| ctx.index.resolve(&ctx.page_rel, &link))
                .map_err(|problem| format!("url_for: {problem}"))
        })?;
        Ok(format!(
            "{}{}",
            url_for(&base, &resolved.route_url),
            resolved.suffix
        ))
    });
}

pub fn url_for(base_url: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base_url.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

fn format_date(date: &str, fmt: &str) -> RhaiResult<String> {
    let fail = |e: jiff::Error| -> Box<EvalAltResult> {
        format!("format_date(\"{date}\", \"{fmt}\"): {e}").into()
    };
    let bad = || -> Box<EvalAltResult> {
        format!("format_date: can't read \"{date}\" as an RFC 3339 timestamp, datetime or date")
            .into()
    };
    let parsed = crate::address::ParsedDate::parse(date).ok_or_else(bad)?;
    parsed.format(fmt).map_err(fail)
}

/// Makes `load_data` refuse what `ignore` matches, and editor temp files, as every other read of the site does.
pub fn register_load_data(engine: &mut Engine, site_root: &Path, ignore: Ignore) {
    let root = site_root.to_path_buf();
    engine.register_fn("load_data", move |path: &str| {
        load_data(&root, &ignore, path)
    });
}

/// Why a build never reads `rel`, a path under the site: an `ignore` glob matches it, or it's an editor temp file.
fn unread(ignore: &Ignore, rel: &Path) -> Option<String> {
    if let Some(glob) = ignore.ignores(rel) {
        let path = rel.display();
        return Some(format!(
            "`{path}` is ignored by `ignore` (`{glob}`), so the build never reads it"
        ));
    }
    crate::site::is_junk(rel).then(|| {
        format!(
            "`{}` is an editor temp file, so the build never reads it",
            rel.display()
        )
    })
}

fn load_data(root: &Path, ignore: &Ignore, path: &str) -> RhaiResult<Dynamic> {
    let fail = |msg: String| -> Box<EvalAltResult> { msg.into() };
    // Refused before anything is recorded: `ignore` is part of the config, so changing it voids every reuse anyway.
    if let Some(why) = unread(ignore, Path::new(path)) {
        return Err(fail(format!("load_data(\"{path}\"): {why}")));
    }
    // Recorded before the checks, so a file that's missing now counts as changed once it appears. Only a path that
    // stays inside the site: anything else fails below, and never becomes a dependency.
    let inside = Path::new(path).components().all(|c| {
        matches!(
            c,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )
    });
    if inside && crate::incremental::record::recording() {
        crate::incremental::record::note_file(&root.join(path));
    }
    let canonical_root = root
        .canonicalize()
        .map_err(|e| fail(format!("load_data: can't read the site root: {e}")))?;
    let full = canonical_root
        .join(path)
        .canonicalize()
        .map_err(|e| fail(format!("load_data(\"{path}\"): {e}")))?;
    if !full.starts_with(&canonical_root) {
        return Err(fail(format!(
            "load_data(\"{path}\"): path is outside the site"
        )));
    }
    // A link inside the site can still lead into an ignored folder.
    if let Some(why) = full
        .strip_prefix(&canonical_root)
        .ok()
        .and_then(|rel| unread(ignore, rel))
    {
        return Err(fail(format!("load_data(\"{path}\"): {why}")));
    }
    crate::incremental::record::note_file(&full);
    let text =
        std::fs::read_to_string(&full).map_err(|e| fail(format!("load_data(\"{path}\"): {e}")))?;
    let parse_err = |e: String| fail(format!("load_data(\"{path}\"): {e}"));
    let value: serde_json::Value = match crate::data::extension(&full).as_deref() {
        Some("json") => serde_json::from_str(&text).map_err(|e| parse_err(e.to_string()))?,
        Some("toml") => toml::from_str(&text).map_err(|e| parse_err(e.to_string()))?,
        Some("yaml" | "yml") => serde_saphyr::from_str_with_options(
            &text,
            serde_saphyr::options! { strict_booleans: true },
        )
        .map_err(|e| parse_err(e.to_string()))?,
        _ => {
            return Err(fail(format!(
                "load_data(\"{path}\"): only .json, .toml, .yaml and .yml files can be loaded"
            )));
        }
    };
    rhai::serde::to_dynamic(value)
}

#[cfg(test)]
mod tests {
    use assert_fs::prelude::*;
    use rhai::Dynamic;
    use std::path::Path;

    use crate::script::ScriptEngine;

    fn run(engine: &ScriptEngine, src: &str) -> Result<Dynamic, Box<rhai::EvalAltResult>> {
        engine.engine.eval::<Dynamic>(src)
    }

    #[test]
    fn markdown_helper_renders_and_does_not_run_blocks() {
        let engine = ScriptEngine::new(Path::new("."));
        let v = run(&engine, "markdown(\"*a* {{ 1 }}\").to_string()").unwrap();
        assert_eq!(v.into_string().unwrap(), "<p><em>a</em> {{ 1 }}</p>\n");
    }

    #[test]
    fn load_data_reads_inside_root() {
        let dir = assert_fs::TempDir::new().unwrap();
        dir.child("data/x.json").write_str("{\"n\": 1}").unwrap();
        let engine = ScriptEngine::new(dir.path());
        let v = run(&engine, "load_data(\"data/x.json\").n").unwrap();
        assert_eq!(v.as_int().unwrap(), 1);
    }

    #[test]
    fn load_data_reads_an_extension_in_any_case() {
        let dir = assert_fs::TempDir::new().unwrap();
        dir.child("data/x.JSON").write_str("{\"n\": 1}").unwrap();
        dir.child("data/y.TOML").write_str("n = 2\n").unwrap();
        dir.child("data/z.Yml").write_str("n: 3\n").unwrap();
        let engine = ScriptEngine::new(dir.path());
        for (file, n) in [("x.JSON", 1), ("y.TOML", 2), ("z.Yml", 3)] {
            let v = run(&engine, &format!("load_data(\"data/{file}\").n")).unwrap();
            assert_eq!(v.as_int().unwrap(), n, "{file}");
        }
    }

    #[test]
    fn load_data_yaml_only_treats_true_and_false_as_booleans() {
        let dir = assert_fs::TempDir::new().unwrap();
        dir.child("data/x.yaml").write_str("answer: yes\n").unwrap();
        let engine = ScriptEngine::new(dir.path());
        let v = run(&engine, "load_data(\"data/x.yaml\").answer").unwrap();
        assert_eq!(v.into_string().unwrap(), "yes");
    }

    #[test]
    fn load_data_refuses_outside_root() {
        let dir = assert_fs::TempDir::new().unwrap();
        dir.child("site").create_dir_all().unwrap();
        dir.child("secret.json").write_str("{\"n\": 1}").unwrap();
        let engine = ScriptEngine::new(&dir.path().join("site"));
        let err = run(&engine, "load_data(\"../secret.json\")").unwrap_err();
        assert!(err.to_string().contains("outside the site"), "{err}");
        let abs = dir.path().join("secret.json");
        let src = format!("load_data({:?})", abs.to_str().unwrap());
        let err = run(&engine, &src).unwrap_err();
        assert!(err.to_string().contains("outside the site"), "{err}");
    }

    #[test]
    fn url_for_keeps_plain_paths() {
        let mut engine = ScriptEngine::new(Path::new("."));
        engine.set_base_url("https://x.dev/");
        for (arg, want) in [
            ("/a.css", "https://x.dev/a.css"),
            ("https://y.dev/a.md", "https://x.dev/https://y.dev/a.md"),
        ] {
            let got = run(&engine, &format!("url_for(\"{arg}\")")).unwrap();
            assert_eq!(got.into_string().unwrap(), want);
        }
    }

    #[test]
    fn url_for_joins_base_url() {
        let mut engine = ScriptEngine::new(Path::new("."));
        assert_eq!(
            run(&engine, "url_for(\"/about/\")")
                .unwrap()
                .into_string()
                .unwrap(),
            "/about/"
        );
        engine.set_base_url("https://x.dev/");
        assert_eq!(
            run(&engine, "url_for(\"/about/\")")
                .unwrap()
                .into_string()
                .unwrap(),
            "https://x.dev/about/"
        );
    }

    #[test]
    fn format_date_formats_dates() {
        let engine = ScriptEngine::new(Path::new("."));
        let v = run(&engine, "format_date(\"2024-03-01\", \"%B %Y\")").unwrap();
        assert_eq!(v.into_string().unwrap(), "March 2024");
        let v = run(&engine, "format_date(\"2024-03-01T10:00:00Z\", \"%Y\")").unwrap();
        assert_eq!(v.into_string().unwrap(), "2024");
    }

    #[test]
    fn format_date_keeps_the_offset() {
        let engine = ScriptEngine::new(Path::new("."));
        let v = run(
            &engine,
            "format_date(\"2024-03-01T01:00:00+02:00\", \"%d\")",
        )
        .unwrap();
        assert_eq!(v.into_string().unwrap(), "01");
        let v = run(
            &engine,
            "format_date(\"2024-03-01T23:30:00-05:00\", \"%Y-%m-%d\")",
        )
        .unwrap();
        assert_eq!(v.into_string().unwrap(), "2024-03-01");
    }

    #[test]
    fn format_date_bad_format_names_it() {
        let engine = ScriptEngine::new(Path::new("."));
        let err = run(&engine, "format_date(\"2024-03-01\", \"%Q\")").unwrap_err();
        assert!(err.to_string().contains("%Q"), "{err}");
    }

    #[test]
    fn format_date_rejects_garbage() {
        let engine = ScriptEngine::new(Path::new("."));
        let err = run(&engine, "format_date(\"soon\", \"%Y\")").unwrap_err();
        assert!(err.to_string().contains("soon"), "{err}");
    }

    fn with_assets<R>(f: impl FnOnce() -> R) -> R {
        use crate::assets::AssetMap;
        use crate::config::MarkdownConfig;
        use crate::links::PageIndex;
        use crate::script::{LinkContext, with_link_context};
        let mut map = AssetMap::new(true, "/");
        map.insert("css/a.css".into(), "css/a.1234abcd.css".into());
        let ctx = LinkContext {
            index: std::sync::Arc::new(PageIndex::default()),
            page_rel: "p.md".into(),
            base_path: "/".into(),
            markdown: MarkdownConfig::default(),
            assets: std::sync::Arc::new(map),
        };
        with_link_context(ctx, f)
    }

    #[test]
    fn asset_returns_the_mapped_url() {
        let engine = ScriptEngine::new(Path::new("."));
        let v = with_assets(|| run(&engine, "asset(\"css/a.css\")")).unwrap();
        assert_eq!(v.into_string().unwrap(), "/css/a.1234abcd.css");
    }

    #[test]
    fn asset_records_every_miss() {
        let engine = ScriptEngine::new(Path::new("."));
        crate::script::take_asset_misses();
        let v = with_assets(|| run(&engine, "asset(\"x.css\") + asset(\"y.png\")")).unwrap();
        assert_eq!(v.into_string().unwrap(), "x.cssy.png");
        let specs: Vec<_> = crate::script::take_asset_misses()
            .into_iter()
            .map(|m| m.miss.spec)
            .collect();
        assert_eq!(specs, ["x.css", "y.png"]);
    }

    #[test]
    fn asset_outside_a_page_render_is_an_error() {
        let engine = ScriptEngine::new(Path::new("."));
        let err = run(&engine, "asset(\"css/a.css\")").unwrap_err();
        assert!(
            err.to_string()
                .contains("asset() only works while a page renders"),
            "{err}"
        );
    }
}
