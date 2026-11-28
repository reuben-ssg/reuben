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
            "`includes/a.rhai` is a module now: move it to `modules/a.rhai`; a script include goes in a subfolder, like `includes/scripts/table.rhai`",
            "`includes/b.rhai` is a module now: move it to `modules/b.rhai`; a script include goes in a subfolder, like `includes/scripts/table.rhai`",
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
fn a_bad_entry_does_not_hide_a_broken_sibling_module() {
    let tmp = site(&[
        (
            "content/shop/_dir.toml",
            "modules = [\"nope\", \"./disc.rhai\"]\n",
        ),
        ("content/shop/disc.rhai", "let y = ;\n"),
        ("content/shop/a.md", "---\ntitle: A\n---\nA\n"),
        (
            "content/b.md",
            "---\ntitle: B\nmodules: [\"nope2\", \"./_fm.rhai\"]\n---\nB\n",
        ),
        ("content/_fm.rhai", "fn f() {\n  1 +\n}\n"),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    let mut errors: Vec<&Error> = site.load_errors.iter().collect();
    errors.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(errors.len(), 4, "{errors:#?}");
    assert!(errors[0].path.ends_with("content/_fm.rhai"), "{errors:#?}");
    assert!(errors[1].path.ends_with("content/b.md"), "{errors:#?}");
    assert!(
        errors[1].kind.to_string().contains("`nope2`"),
        "{errors:#?}"
    );
    assert!(
        errors[2].path.ends_with("content/shop/_dir.toml"),
        "{errors:#?}"
    );
    assert!(errors[2].kind.to_string().contains("`nope`"), "{errors:#?}");
    assert!(
        errors[3].path.ends_with("content/shop/disc.rhai"),
        "{errors:#?}"
    );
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

#[test]
fn sidecar_top_level_code_calls_a_bound_module() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { `$${x}.00` }"),
        ("content/_dir.toml", "modules = [\"price\"]\n"),
        ("content/index.rhai", "let shown = price::format(3);\n"),
        ("content/index.md", "---\ntitle: Home\n---\n{{ shown }}\n"),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("<p>$3.00</p>"), "{html}");
}

#[test]
fn sidecar_errors_on_its_first_line_point_past_the_bound_imports() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { `$${x}.00` }"),
        ("content/_dir.toml", "modules = [\"price\"]\n"),
        ("content/index.rhai", "let s = price::format(3); nope()\n"),
        ("content/index.md", "---\ntitle: Home\n---\n{{ s }}\n"),
    ]);
    let errors = render(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(errors[0].path.ends_with("content/index.rhai"));
    match &errors[0].kind {
        ErrorKind::Script(e) => assert_eq!(
            e.location.map(|l| (l.line, l.column)),
            Some((1, 27)),
            "{e:?}"
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn sidecar_call_to_an_unbound_module_names_the_module() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { `$${x}.00` }"),
        ("content/_dir.toml", "title = \"x\"\n"),
        ("content/index.rhai", "\nlet shown = price::format(3);\n"),
        ("content/index.md", "---\ntitle: Home\n---\n{{ shown }}\n"),
    ]);
    let errors = render(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(errors[0].path.ends_with("content/index.rhai"));
    assert_eq!(script_line(&errors[0]), Some(2));
    let text = errors[0].kind.to_string();
    assert!(
        text.starts_with("`price::format` isn't available here: `modules/price.rhai` has it"),
        "{text}"
    );
}

/// Every error of a full render, sorted by file.
fn render_errors(tmp: &TempDir) -> Vec<Error> {
    let site = Site::load(tmp.path()).unwrap();
    assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
    let Err(failed) = site.render(&RenderOptions {
        drafts: false,
        jobs: None,
    }) else {
        panic!("render succeeded");
    };
    let mut errors = failed.errors;
    errors.sort_by(|a, b| a.path.cmp(&b.path));
    errors
}

const CART: (&str, &str) = (
    "content/shop/cart.md",
    "---\ntitle: Cart\n---\n{{ price::format(3) }}\n",
);

const HINT: &str = "`price::format` isn't available here: `modules/price.rhai` has it, but no `_dir.toml` above `content/shop/cart.md` lists `price`";

#[test]
fn unbound_function_names_the_module_and_the_dir_toml() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { `$${x}` }"),
        ("modules/tax.rhai", "fn rate() { 1 }"),
        ("content/shop/_dir.toml", "modules = [\"tax\"]\n"),
        CART,
    ]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_eq!(errors[0].kind.to_string(), HINT);
    assert_eq!(script_span(&errors[0]), Some((4, 4)));
}

#[test]
fn no_dir_toml_above_the_page_says_where_to_create_one() {
    let tmp = site(&[("modules/price.rhai", "fn format(x) { `$${x}` }"), CART]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_eq!(
        errors[0].kind.to_string(),
        "`price::format` isn't available here: `modules/price.rhai` has it, but there's no `_dir.toml` above `content/shop/cart.md`: create `content/shop/_dir.toml` and list `price` in its `modules`"
    );
}

#[test]
fn wrong_arity_gets_no_hint() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { `$${x}` }"),
        (
            "content/shop/cart.md",
            "---\ntitle: Cart\n---\n{{ price::format(3, 4) }}\n",
        ),
    ]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let text = errors[0].kind.to_string();
    assert!(!text.contains("isn't available here"), "{text}");
    assert!(text.contains("price"), "{text}");
}

#[test]
fn two_modules_with_the_function_list_both() {
    let tmp = site(&[
        ("reuben.toml", "theme = \"t\"\n"),
        ("t/modules/money.rhai", "fn format(x) { x }"),
        ("modules/price.rhai", "fn format(x) { `$${x}` }"),
        (
            "modules/shop/price.rhai",
            "fn format(y) { y }\nfn format(a, b) { a }",
        ),
        ("modules/other.rhai", "fn format(a, b) { a }"),
        ("content/shop/_dir.toml", "title = \"Shop\"\n"),
        CART,
    ]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_eq!(
        errors[0].kind.to_string(),
        "`price::format` isn't available here: `modules/price.rhai`, `modules/shop/price.rhai` and `t/modules/money.rhai` have it, but no `_dir.toml` above `content/shop/cart.md` lists `price`, `shop/price` or `{ path = \"money\", as = \"price\" }`"
    );
}

#[test]
fn namespace_unlike_the_file_stem_is_listed_with_as() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { x }"),
        ("content/shop/_dir.toml", "title = \"Shop\"\n"),
        (
            "content/shop/cart.md",
            "---\ntitle: Cart\n---\n{{ x::format(3) }}\n",
        ),
    ]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_eq!(
        errors[0].kind.to_string(),
        "`x::format` isn't available here: `modules/price.rhai` has it, but no `_dir.toml` above `content/shop/cart.md` lists `{ path = \"price\", as = \"x\" }`"
    );
}

#[test]
fn nested_module_is_listed_by_its_path() {
    let tmp = site(&[
        ("modules/shop/price.rhai", "fn format(x) { x }"),
        ("content/shop/_dir.toml", "title = \"Shop\"\n"),
        CART,
    ]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_eq!(
        errors[0].kind.to_string(),
        "`price::format` isn't available here: `modules/shop/price.rhai` has it, but no `_dir.toml` above `content/shop/cart.md` lists `shop/price`"
    );
}

#[test]
fn closure_argument_counts_once() {
    let tmp = site(&[
        (
            "modules/list.rhai",
            "fn sort_by(f) { f }\nfn sort_by(f, g) { f }",
        ),
        ("modules/two.rhai", "fn sort_by(f, g) { f }"),
        ("content/_dir.toml", "title = \"x\"\n"),
        (
            "content/index.md",
            "---\ntitle: Home\n---\n{{ list::sort_by(|a, b| a < b) }}\n",
        ),
    ]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_eq!(
        errors[0].kind.to_string(),
        "`list::sort_by` isn't available here: `modules/list.rhai` has it, but no `_dir.toml` above `content/index.md` lists `list`"
    );
}

#[test]
fn private_functions_are_not_offered() {
    let tmp = site(&[("modules/other.rhai", "private fn format(x) { x }"), CART]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let text = errors[0].kind.to_string();
    assert!(!text.contains("isn't available here"), "{text}");
}

#[test]
fn errors_across_pages_are_all_reported() {
    let page = "---\ntitle: P\n---\n{{ price::format(1) }}\n";
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { `$${x}` }"),
        ("content/_dir.toml", "title = \"x\"\n"),
        ("content/a.md", page),
        ("content/shop/b.md", page),
        ("content/shop/deep/c.md", page),
    ]);
    let errors = render_errors(&tmp);
    let messages: Vec<String> = errors.iter().map(|e| e.kind.to_string()).collect();
    let expected: Vec<String> = [
        "content/a.md",
        "content/shop/b.md",
        "content/shop/deep/c.md",
    ]
    .iter()
    .map(|p| HINT.replace("content/shop/cart.md", p))
    .collect();
    assert_eq!(messages, expected);
}

#[test]
fn bound_namespace_without_the_function_gets_no_hint() {
    let tmp = site(&[
        ("modules/price.rhai", "fn total(x) { x }"),
        ("modules/shop/price.rhai", "fn format(x) { x }"),
        ("content/shop/_dir.toml", "modules = [\"price\"]\n"),
        CART,
    ]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let text = errors[0].kind.to_string();
    assert!(
        text.starts_with("Function not found: price::format"),
        "{text}"
    );
}

#[test]
fn a_miss_inside_a_module_gets_no_hint() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { x }"),
        ("modules/cart.rhai", "fn total(x) { price::format(x) }"),
        ("content/shop/_dir.toml", "modules = [\"cart\"]\n"),
        (
            "content/shop/cart.md",
            "---\ntitle: Cart\n---\n{{ cart::total(3) }}\n",
        ),
    ]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let text = errors[0].kind.to_string();
    assert!(!text.contains("isn't available here"), "{text}");
}

#[test]
fn static_page_hint_points_at_its_front_matter() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { x }"),
        (
            "static/x.html",
            "---\ntitle: X\n---\n{{ price::format(1) }}\n",
        ),
        ("content/index.md", "---\ntitle: Home\n---\nHi\n"),
    ]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_eq!(
        errors[0].kind.to_string(),
        "`price::format` isn't available here: `modules/price.rhai` has it, but `static/x.html` doesn't list `price` in its front matter `modules`"
    );
}

#[test]
fn layout_hint_names_the_page() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { `$${x}` }"),
        (
            "layouts/default.html",
            "<main>{{ content }}</main>{{ price::format(9) }}",
        ),
        ("content/_dir.toml", "title = \"x\"\n"),
        ("content/shop/cart.md", "---\ntitle: Cart\n---\nHi\n"),
    ]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(errors[0].path.ends_with("layouts/default.html"));
    assert_eq!(errors[0].kind.to_string(), HINT);
}
