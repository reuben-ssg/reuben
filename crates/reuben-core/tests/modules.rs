use std::path::Path;

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::error::Error;
use reuben_core::site::{RenderOptions, Site};
use reuben_core::{ErrorKind, output::OutputFile};

fn site(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

fn render(tmp: &TempDir) -> Result<String, Vec<Error>> {
    let site = Site::load(tmp.path())?;
    if !site.load_errors.is_empty() {
        return Err(site.load_errors);
    }
    let (output, _) = site
        .render(&RenderOptions {
            drafts: false,
            jobs: None,
        })
        .map_err(|f| f.errors)?;
    match output.files.get(Path::new("index.html")) {
        Some(OutputFile::Bytes(b)) => Ok(String::from_utf8(b.clone()).unwrap()),
        other => panic!("{other:?}"),
    }
}

fn script_line(err: &Error) -> Option<usize> {
    match &err.kind {
        ErrorKind::Script(e) => e.location.map(|l| l.line),
        other => panic!("{other:?}"),
    }
}

#[test]
fn leftover_include_rhai_files_each_report_one_error() {
    let tmp = site(&[
        ("includes/a.rhai", "fn a() { 1 }"),
        ("includes/b.rhai", "fn b() { 2 }"),
        ("content/index.md", "---\ntitle: Home\n---\nHi\n"),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    let messages: Vec<String> = site
        .load_errors
        .iter()
        .map(|e| e.kind.to_string())
        .collect();
    assert_eq!(
        messages,
        [
            "`includes/a.rhai` is a module now: move it to `modules/a.rhai`",
            "`includes/b.rhai` is a module now: move it to `modules/b.rhai`",
        ]
    );
    assert!(site.load_errors[0].path.ends_with("includes/a.rhai"));
}

#[test]
fn broken_module_is_reported_at_load_with_its_line() {
    let tmp = site(&[
        ("modules/bad.rhai", "let x = 1;\nlet y = ;\n"),
        ("modules/shop/worse.rhai", "fn f() {\n    1 +\n}\n"),
        ("modules/good.rhai", "fn ok() { 1 }"),
        ("content/index.md", "---\ntitle: Home\n---\nHi\n"),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    let errors = &site.load_errors;
    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert!(errors[0].path.ends_with("modules/bad.rhai"), "{errors:#?}");
    assert_eq!(script_line(&errors[0]), Some(2));
    assert!(
        errors[1].path.ends_with("modules/shop/worse.rhai"),
        "{errors:#?}"
    );
    assert_eq!(script_line(&errors[1]), Some(3));
}

#[test]
fn theme_module_is_overridden_by_site_module_of_the_same_path() {
    let tmp = site(&[
        ("reuben.toml", "theme = \"t\"\n"),
        (
            "t/modules/shop/price.rhai",
            "fn label() { \"theme\" }\nlet broken = ;\n",
        ),
        ("t/modules/tax.rhai", "fn rate() { \"theme tax\" }"),
        ("modules/shop/price.rhai", "fn label() { \"site\" }"),
        ("content/_dir.toml", "modules = [\"shop/price\", \"tax\"]\n"),
        (
            "content/index.md",
            "---\ntitle: Home\n---\n{{ price::label() }} {{ tax::rate() }}\n",
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("site theme tax"), "{html}");
}

#[test]
fn site_with_no_modules_folder_loads_clean() {
    let tmp = site(&[("content/index.md", "---\ntitle: Home\n---\n{{ 1 + 1 }}\n")]);
    let html = render(&tmp).unwrap();
    assert!(html.contains('2'), "{html}");

    tmp.child("modules").create_dir_all().unwrap();
    tmp.child("includes").create_dir_all().unwrap();
    render(&tmp).unwrap();
}

#[test]
fn a_module_is_not_global() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { `$${x}` }"),
        (
            "content/index.md",
            "---\ntitle: Home\n---\n{{ format(1) }}\n",
        ),
    ]);
    let errors = render(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let text = errors[0].kind.to_string();
    assert!(text.contains("Function not found"), "{text}");
}

#[test]
fn modules_key_is_not_an_ordinary_front_matter_value() {
    let tmp = site(&[
        ("modules/price.rhai", "fn f() { 1 }"),
        ("modules/tax.rhai", "fn g() { 2 }"),
        ("content/_dir.toml", "modules = [\"price\"]\n"),
        (
            "content/index.md",
            "---\ntitle: Home\nmodules: [tax]\n---\n[{{ type_of(page.modules) }}]\n",
        ),
    ]);
    let loaded = Site::load(tmp.path()).unwrap();
    assert!(loaded.load_errors.is_empty(), "{:#?}", loaded.load_errors);
    let extra = &loaded.pages[0].front_matter.extra;
    assert!(!extra.contains_key("modules"), "{extra:?}");
    let html = render(&tmp).unwrap();
    assert!(html.contains("[()]"), "{html}");
}

#[test]
fn bad_dir_toml_entry_is_reported_once_for_all_its_pages() {
    let tmp = site(&[
        ("content/shop/_dir.toml", "modules = [\"nope\"]\n"),
        ("content/shop/a.md", "---\ntitle: A\n---\nA\n"),
        ("content/shop/deep/b.md", "---\ntitle: B\n---\nB\n"),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    let errors = &site.load_errors;
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(errors[0].path.ends_with("content/shop/_dir.toml"));
    assert!(errors[0].kind.to_string().contains("no module `nope`"));
}

#[test]
fn bad_front_matter_entry_names_the_page() {
    let tmp = site(&[
        ("content/a.md", "---\ntitle: A\nmodules: nope\n---\nA\n"),
        ("static/x.html", "---\nmodules: [\"nope\"]\n---\nX\n"),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    let errors = &site.load_errors;
    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert!(errors[0].path.ends_with("content/a.md"), "{errors:#?}");
    assert!(errors[1].path.ends_with("static/x.html"), "{errors:#?}");
}

#[test]
fn broken_bound_module_is_reported_once_naming_its_file() {
    let tmp = site(&[
        ("content/shop/_dir.toml", "modules = [\"./bad.rhai\"]\n"),
        ("content/shop/bad.rhai", "let x = 1;\nlet y = ;\n"),
        ("content/shop/a.md", "---\ntitle: A\n---\nA\n"),
        (
            "content/shop/b.md",
            "---\ntitle: B\nmodules: [\"./bad.rhai\"]\n---\nB\n",
        ),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    let errors = &site.load_errors;
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].path.ends_with("content/shop/bad.rhai"),
        "{errors:#?}"
    );
    assert_eq!(script_line(&errors[0]), Some(2));
}

#[test]
fn broken_module_in_modules_folder_is_not_reported_again_when_bound() {
    let tmp = site(&[
        ("modules/bad.rhai", "let y = ;\n"),
        ("content/_dir.toml", "modules = [\"bad\"]\n"),
        (
            "content/index.md",
            "---\ntitle: Home\nmodules: [bad]\n---\nHi\n",
        ),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    assert_eq!(site.load_errors.len(), 1, "{:#?}", site.load_errors);
    assert!(site.load_errors[0].path.ends_with("modules/bad.rhai"));
}

#[test]
fn page_calls_a_bound_module_function() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { `$${x}.00` }"),
        ("content/_dir.toml", "modules = [\"price\"]\n"),
        (
            "content/index.md",
            "---\ntitle: Home\n---\n{{ price::format(3) }}\n",
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("$3.00"), "{html}");
}

fn script_span(err: &Error) -> Option<(usize, usize)> {
    match &err.kind {
        ErrorKind::Script(e) => e.location.map(|l| (l.line, l.column)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn error_columns_are_unchanged_by_the_prefix() {
    let tmp = site(&[
        (
            "modules/price.rhai",
            "fn boom() { throw \"price exploded\" }\nfn format(x) { x }",
        ),
        ("content/_dir.toml", "modules = [\"price\"]\n"),
        (
            "content/index.md",
            "---\ntitle: Home\n---\nab {{ price::boom() }} {{ price::format(1 +) }}\n",
        ),
    ]);
    let errors = render(&tmp).unwrap_err();
    let thrown = errors
        .iter()
        .any(|e| e.kind.to_string().contains("price exploded"));
    assert!(thrown, "{errors:#?}");
    let mut spans: Vec<_> = errors.iter().map(script_span).collect();
    spans.sort();
    // `boom` is at column 14 and the stray `)` at column 44, counted in the page's own text.
    assert_eq!(spans, [Some((4, 14)), Some((4, 44))], "{errors:#?}");
}

#[test]
fn layout_uses_the_pages_module_set() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { `$${x}.00` }"),
        (
            "layouts/default.html",
            "<main>{{ content }}</main><footer>{{ price::format(9) }}</footer>",
        ),
        ("content/_dir.toml", "modules = [\"price\"]\n"),
        ("content/index.md", "---\ntitle: Home\n---\nHi\n"),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("<footer>$9.00</footer>"), "{html}");
}

#[test]
fn template_page_calls_a_bound_module_function() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { `$${x}.00` }"),
        ("content/_dir.toml", "modules = [\"price\"]\n"),
        (
            "content/index.html",
            "---\ntitle: Home\n---\n<p>{{ price::format(5) }}</p>\n",
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("<p>$5.00</p>"), "{html}");
}

#[test]
fn sidecar_variables_stay_flat() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { `$${x}.00` }"),
        ("content/_dir.toml", "modules = [\"price\"]\n"),
        ("content/index.rhai", "let total = 7;\n"),
        (
            "content/index.md",
            "---\ntitle: Home\n---\n{{ total }} {{ price::format(total) }}\n",
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("7 $7.00"), "{html}");
}

/// A sidecar's functions don't reach the page's blocks today, so it can't alias a shared function for them.
#[test]
fn sidecar_functions_are_not_visible_to_blocks() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { `$${x}.00` }"),
        ("content/_dir.toml", "modules = [\"price\"]\n"),
        (
            "content/index.rhai",
            "fn format_price(x) { price::format(x) }\n",
        ),
        (
            "content/index.md",
            "---\ntitle: Home\n---\n{{ format_price(2) }}\n",
        ),
    ]);
    let errors = render(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let text = errors[0].kind.to_string();
    assert!(text.contains("Function not found"), "{text}");
}
