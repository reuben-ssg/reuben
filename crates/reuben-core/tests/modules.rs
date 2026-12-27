use std::path::Path;

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::error::Error;
use reuben_core::site::{LoadOptions, RenderOptions, Site};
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
        Some(OutputFile::Bytes(b)) => Ok(String::from_utf8(b.to_vec()).unwrap()),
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
fn top_level_script_include_works() {
    let tmp = site(&[
        ("includes/table.rhai", "\"T\""),
        (
            "content/index.md",
            "---\ntitle: Home\n---\n{{ include(\"table.rhai\") }}\n",
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("<p>T</p>"), "{html}");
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

/// A sidecar can alias a shared function for the page's blocks.
#[test]
fn sidecar_functions_are_visible_to_blocks() {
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
    let html = render(&tmp).unwrap();
    assert!(html.contains("$2.00"), "{html}");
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
    assert_eq!(
        errors[0].kind.to_string(),
        format!("{HINT}; add it to the `modules` in `content/shop/_dir.toml`")
    );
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
        "`price::format` isn't available here: `modules/price.rhai`, `modules/shop/price.rhai` and `t/modules/money.rhai` have it, but no `_dir.toml` above `content/shop/cart.md` lists `price`, `shop/price` or `{ path = \"money\", as = \"price\" }`; add it to the `modules` in `content/shop/_dir.toml`"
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
        "`x::format` isn't available here: `modules/price.rhai` has it, but no `_dir.toml` above `content/shop/cart.md` lists `{ path = \"price\", as = \"x\" }`; add it to the `modules` in `content/shop/_dir.toml`"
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
        "`price::format` isn't available here: `modules/shop/price.rhai` has it, but no `_dir.toml` above `content/shop/cart.md` lists `shop/price`; add it to the `modules` in `content/shop/_dir.toml`"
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
        "`list::sort_by` isn't available here: `modules/list.rhai` has it, but no `_dir.toml` above `content/index.md` lists `list`; add it to the `modules` in `content/_dir.toml`"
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
fn a_private_module_function_stays_in_its_module_however_often_it_runs() {
    let tmp = site(&[
        (
            "modules/m.rhai",
            "private fn secret() { 1 }\nfn open() { secret() + 1 }\n",
        ),
        ("content/_dir.toml", "modules = [\"m\"]\n"),
        (
            "content/index.md",
            "---\ntitle: Home\n---\n{{ let v = m::open() + m::open(); `${v} ${is_def_fn(\"secret\", 0)}` }}\n",
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("4 false"), "{html}");
}

#[test]
fn a_frame_in_a_one_line_module_function_is_placed_where_the_file_has_it() {
    let line = "fn f(x) { x.nope() }";
    let tmp = site(&[
        ("modules/m.rhai", &format!("// m\n{line}\n")),
        ("content/_dir.toml", "modules = [\"m\"]\n"),
        ("content/index.md", "---\ntitle: Home\n---\n{{ m::f(1) }}\n"),
    ]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let ErrorKind::Script(script) = &errors[0].kind else {
        panic!("{errors:#?}");
    };
    let frame = script.stack.last().unwrap();
    assert!(frame.file.ends_with("modules/m.rhai"), "{script:?}");
    assert_eq!(frame.line, 2, "{script:?}");
    let nope = line.find("nope").unwrap() + 1;
    assert!(
        (nope - 2..=nope).contains(&frame.column),
        "column {} for `nope` at {nope}: {script:?}",
        frame.column
    );
}

#[test]
fn a_module_error_after_a_one_line_function_is_placed_where_the_file_has_it() {
    let line = "fn f() { 1 } let x = nope();";
    let tmp = site(&[
        ("modules/m.rhai", &format!("{line}\n")),
        ("content/_dir.toml", "modules = [\"m\"]\n"),
        ("content/index.md", "---\ntitle: Home\n---\n{{ m::f() }}\n"),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    let error = site
        .load_errors
        .iter()
        .find(|e| e.path.ends_with("modules/m.rhai"))
        .unwrap_or_else(|| panic!("{:#?}", site.load_errors));
    let ErrorKind::Script(script) = &error.kind else {
        panic!("{error:#?}");
    };
    let nope = line.find("nope").unwrap() + 1;
    assert_eq!(
        script.location,
        Some(reuben_core::doc::Span {
            line: 1,
            column: nope
        }),
        "{script:?}"
    );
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
    .map(|p| {
        format!(
            "{}; add it to the `modules` in `content/_dir.toml`",
            HINT.replace("content/shop/cart.md", p)
        )
    })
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

/// Every error of loading and rendering the site with `jobs` threads, in the order the render reports them, each as
/// its path relative to the site and its message.
fn all_errors(tmp: &TempDir, jobs: usize) -> Vec<(String, String)> {
    let (_, rendered) = Site::load_and_render(
        tmp.path(),
        &LoadOptions::default(),
        &RenderOptions {
            drafts: false,
            jobs: Some(jobs),
        },
    )
    .unwrap();
    let Err(failed) = rendered else {
        panic!("render succeeded");
    };
    failed
        .errors
        .iter()
        .map(|e| {
            let rel = e.path.strip_prefix(tmp.path()).unwrap_or(&e.path);
            let rel = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            (rel, e.kind.to_string())
        })
        .collect()
}

fn paths(errors: &[(String, String)]) -> Vec<&str> {
    errors.iter().map(|(p, _)| p.as_str()).collect()
}

#[test]
fn unused_broken_module_does_not_hide_other_pages_errors() {
    let tmp = site(&[
        ("reuben.toml", "theme = \"t\"\n"),
        ("t/modules/unused.rhai", "let y = ;\n"),
        ("content/index.md", "---\ntitle: Home\n---\n{{ nope() }}\n"),
        ("content/about.md", "---\ntitle: About\n---\n{{ 1 + 1 }}\n"),
    ]);
    let errors = all_errors(&tmp, 1);
    assert_eq!(
        paths(&errors),
        ["content/index.md", "t/modules/unused.rhai"],
        "{errors:#?}"
    );
    assert!(errors[0].1.contains("nope"), "{errors:#?}");
}

#[test]
fn page_that_uses_a_broken_module_is_skipped_and_the_module_reported_once() {
    let tmp = site(&[
        ("modules/bad.rhai", "fn f() { 1 }\nlet y = ;\n"),
        ("content/shop/_dir.toml", "modules = [\"bad\"]\n"),
        ("content/shop/a.md", "---\ntitle: A\n---\n{{ bad::f() }}\n"),
        // Bound through its folder, so skipped; its own mistake would only follow the module's.
        ("content/shop/b.md", "---\ntitle: B\n---\n{{ nope() }}\n"),
        (
            "content/c.md",
            "---\ntitle: C\nmodules: [bad]\n---\n{{ bad::f() }}\n",
        ),
        (
            "content/d.md",
            "---\ntitle: D\n---\n{{ import \"bad\" as b; b::f() }}\n",
        ),
        (
            "layouts/special.html",
            "{{ import \"bad\" as b; }}<main>{{ content }}</main>",
        ),
        ("content/e.md", "---\ntitle: E\nlayout: special\n---\nHi\n"),
        ("content/f.md", "---\ntitle: F\n---\n{{ also_nope() }}\n"),
    ]);
    let errors = all_errors(&tmp, 1);
    assert_eq!(
        paths(&errors),
        ["content/f.md", "modules/bad.rhai"],
        "{errors:#?}"
    );
}

#[test]
fn broken_folder_module_does_not_stop_sibling_folders() {
    let tmp = site(&[
        ("content/shop/_dir.toml", "modules = [\"./disc.rhai\"]\n"),
        ("content/shop/disc.rhai", "let y = ;\n"),
        ("content/shop/a.md", "---\ntitle: A\n---\n{{ disc::f() }}\n"),
        (
            "content/blog/post.md",
            "---\ntitle: Post\n---\n{{ nope() }}\n",
        ),
        ("content/index.md", "---\ntitle: Home\n---\n{{ 1 }}\n"),
    ]);
    let errors = all_errors(&tmp, 1);
    assert_eq!(
        paths(&errors),
        ["content/blog/post.md", "content/shop/disc.rhai"],
        "{errors:#?}"
    );
}

#[test]
fn errors_beside_a_broken_module_are_the_same_at_any_job_count() {
    let mut files = vec![
        ("modules/bad.rhai".to_string(), "let y = ;\n".to_string()),
        (
            "content/shop/_dir.toml".to_string(),
            "modules = [\"bad\"]\n".to_string(),
        ),
        (
            "layouts/special.html".to_string(),
            "{{ import \"bad\" as b; }}<main>{{ content }}</main>".to_string(),
        ),
        // Bound nowhere, so first compiled by whichever page imports it first, while others wait for it.
        (
            "content/docs/h.rhai".to_string(),
            "import \"bad\" as b;\nfn f() { 1 }\n".to_string(),
        ),
    ];
    for i in 0..24 {
        let (dir, text) = match i % 4 {
            0 => ("shop", format!("{{{{ bad::f({i}) }}}}")),
            1 => ("blog", format!("{{{{ nope{i}() }}}}")),
            2 => ("docs", "{{ import \"./h\" as h; h::f() }}".to_string()),
            _ => ("blog", "Hi".to_string()),
        };
        let layout = if i % 8 == 2 { "layout: special\n" } else { "" };
        files.push((
            format!("content/{dir}/p{i:02}.md"),
            format!("---\ntitle: P{i}\n{layout}---\n{text}\n"),
        ));
    }
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let tmp = site(&refs);
    let one = all_errors(&tmp, 1);
    assert!(one.iter().any(|(p, _)| p == "modules/bad.rhai"), "{one:#?}");
    assert_eq!(
        one.iter()
            .filter(|(p, _)| p.starts_with("content/blog/"))
            .count(),
        6,
        "{one:#?}"
    );
    assert!(
        !one.iter()
            .any(|(p, _)| p.starts_with("content/shop/") || p.starts_with("content/docs/")),
        "{one:#?}"
    );
    for _ in 0..4 {
        assert_eq!(all_errors(&tmp, 8), one);
    }
}

#[test]
fn reading_data_from_a_script_that_imports_a_broken_module_adds_no_cascade() {
    let tmp = site(&[
        ("modules/menu.rhai", "fn items() { 1 }\nlet y = ;\n"),
        (
            "data/nav.rhai",
            "import \"menu\" as m;\n#{ title: m::items() }\n",
        ),
        ("data/site.toml", "name = \"S\"\n"),
        (
            "layouts/default.html",
            "<nav>{{ data.nav.title }}</nav><main>{{ content }}</main>",
        ),
        ("content/a.md", "---\ntitle: A\n---\nA\n"),
        (
            "content/b.md",
            "---\ntitle: B\n---\n{{ data[\"nav\"][\"title\"] }}\n",
        ),
        ("content/c.md", "---\ntitle: C\n---\n{{ nope() }}\n"),
    ]);
    for jobs in [1, 8] {
        let errors = all_errors(&tmp, jobs);
        assert_eq!(
            paths(&errors),
            ["content/c.md", "data/nav.rhai", "modules/menu.rhai"],
            "{errors:#?}"
        );
    }
}

#[test]
fn include_that_imports_a_broken_module_adds_no_error_per_call() {
    let mut files = vec![
        (
            "modules/bad.rhai".to_string(),
            "fn f() { 1 }\nlet y = ;\n".to_string(),
        ),
        (
            "includes/card.md".to_string(),
            "{{ import \"bad\" as b; }}Card {{ include.n }} {{ b::f() }}\n".to_string(),
        ),
        (
            "includes/outer.md".to_string(),
            "Outer {{ include(\"card.md\", #{ n: include.n }) }}\n".to_string(),
        ),
        (
            "content/z.md".to_string(),
            "---\ntitle: Z\n---\n{{ nope() }}\n".to_string(),
        ),
    ];
    for i in 0..16 {
        let name = if i % 2 == 0 { "card.md" } else { "outer.md" };
        files.push((
            format!("content/p{i:02}.md"),
            format!("---\ntitle: P{i}\n---\n{{{{ include(\"{name}\", #{{ n: {i} }}) }}}}\n"),
        ));
    }
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let tmp = site(&refs);
    let one = all_errors(&tmp, 1);
    assert_eq!(
        paths(&one),
        ["content/z.md", "modules/bad.rhai"],
        "{one:#?}"
    );
    for _ in 0..4 {
        assert_eq!(all_errors(&tmp, 8), one);
    }
}

#[test]
fn caught_failure_from_a_broken_module_keeps_the_pages_own_error() {
    let tmp = site(&[
        ("modules/bad.rhai", "let y = ;\n"),
        ("includes/card.md", "{{ import \"bad\" as b; }}Card\n"),
        (
            "content/a.md",
            "---\ntitle: A\n---\n{{ try { include(\"card.md\") } catch { \"\" } }}\n\n{{ nope() }}\n",
        ),
    ]);
    let errors = all_errors(&tmp, 1);
    assert_eq!(
        paths(&errors),
        ["content/a.md", "modules/bad.rhai"],
        "{errors:#?}"
    );
}

#[test]
fn explain_reports_a_pages_own_error_beside_an_unused_broken_module() {
    let tmp = site(&[
        ("modules/unused.rhai", "let y = ;\n"),
        ("modules/bad.rhai", "let y = ;\n"),
        ("content/index.md", "---\ntitle: Home\n---\n{{ nope() }}\n"),
        (
            "content/shop/a.md",
            "---\ntitle: A\nmodules: [bad]\n---\n{{ nope() }}\n",
        ),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    let ex = site.explain("content/index.md").unwrap();
    let files: Vec<_> = ex
        .errors
        .iter()
        .map(|e| e.path.strip_prefix(tmp.path()).unwrap().to_path_buf())
        .collect();
    assert!(files.contains(&"content/index.md".into()), "{files:?}");
    let ex = site.explain("content/shop/a.md").unwrap();
    assert!(
        !ex.errors
            .iter()
            .any(|e| e.path.ends_with("content/shop/a.md")),
        "{:#?}",
        ex.errors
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
    assert_eq!(
        errors[0].kind.to_string(),
        format!("{HINT}; add it to the `modules` in `content/_dir.toml`")
    );
}

#[test]
fn setup_block_import_serves_later_blocks() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(c) { `$${c / 100}` }"),
        (
            "content/index.md",
            "---\ntitle: T\n---\n{% import \"price\" as p; %}\n\nA {{ p::format(450) }}\n",
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("A $4"), "{html}");
}

#[test]
fn sidecar_import_serves_the_page_blocks() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(c) { `$${c / 100}` }"),
        ("content/index.rhai", "import \"price\" as p;\n"),
        (
            "content/index.md",
            "---\ntitle: T\n---\nB {{ p::format(100) }}\n",
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("B $1"), "{html}");
}

#[test]
fn page_imports_do_not_reach_the_layout() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(c) { `$${c / 100}` }"),
        (
            "layouts/default.html",
            "<main>{{ content }}</main>{{ p::format(1) }}",
        ),
        (
            "content/index.md",
            "---\ntitle: T\n---\n{% import \"price\" as p; %}\n\nA {{ p::format(450) }}\n",
        ),
    ]);
    let errors = render(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].path.ends_with("layouts/default.html"),
        "{errors:#?}"
    );
    let text = errors[0].kind.to_string();
    assert!(text.contains("`p::format` isn't available here"), "{text}");
}

#[test]
fn sidecar_relative_import_serves_its_fn_in_the_layout() {
    let tmp = site(&[
        ("content/util.rhai", "fn f(x) { `<${x}>` }"),
        (
            "content/index.rhai",
            "import \"./util.rhai\" as u;\nfn show(x) { u::f(x) }\n",
        ),
        ("content/index.md", "---\ntitle: T\n---\nA {{ show(1) }}\n"),
        (
            "layouts/default.html",
            "<main>{{ content }}</main>{{ page.title }}{{ show(2) }}",
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(
        html.contains("&lt;1&gt;") && html.contains("&lt;2&gt;"),
        "{html}"
    );
}

#[test]
fn page_block_relative_import_serves_later_blocks() {
    let tmp = site(&[
        ("content/util.rhai", "fn f(x) { x * 2 }"),
        (
            "content/index.md",
            "---\ntitle: T\n---\n{% import \"./util.rhai\" as u; %}\n\nA {{ u::f(21) }}\n",
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("A 42"), "{html}");
}

#[test]
fn sidecar_import_without_fns_reaches_the_layout() {
    let tmp = site(&[
        ("modules/price.rhai", "fn ok(c) { `ok${c}` }"),
        ("content/index.rhai", "import \"price\" as p;\n"),
        ("content/index.md", "---\ntitle: T\n---\nHi\n"),
        (
            "layouts/default.html",
            "<main>{{ content }}</main><b>{{ p::ok(1) }}</b>",
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("<b>ok1</b>"), "{html}");
}

#[test]
fn a_data_only_sidecar_still_hands_its_imports_to_the_layout() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(c) { `$${c}` }"),
        (
            "content/index.rhai",
            "import \"price\" as p;\nlet greeting = \"hi\";\n",
        ),
        ("content/index.md", "---\ntitle: T\n---\n{{ greeting }}\n"),
        ("layouts/default.html", "{{ content }}{{ p::format(5) }}"),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("hi"), "{html}");
    assert!(html.contains("$5"), "{html}");
}

#[test]
fn layout_import_serves_later_layout_blocks() {
    let tmp = site(&[
        ("modules/price.rhai", "fn ok(c) { `ok${c}` }"),
        ("content/index.md", "---\ntitle: T\n---\nHi\n"),
        (
            "layouts/default.html",
            "{% import \"price\" as p; %}<main>{{ content }}</main><b>{{ p::ok(3) }}</b>",
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("<b>ok3</b>"), "{html}");
}

#[test]
fn nested_import_is_not_carried() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(c) { `$${c / 100}` }"),
        (
            "content/index.md",
            "---\ntitle: T\n---\n{% if true { import \"price\" as p; } %}\n\nA {{ p::format(1) }}\n",
        ),
    ]);
    let errors = render(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_eq!(script_line(&errors[0]), Some(6), "{errors:#?}");
}

#[test]
fn a_failed_block_still_carries_its_imports() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(c) { `$${c / 100}` }"),
        (
            "content/index.md",
            "---\ntitle: T\n---\n{% import \"price\" as p; throw \"boom\"; %}\n\nA {{ p::format(1) }}\n",
        ),
    ]);
    let errors = render(&tmp).unwrap_err();
    let lines: Vec<_> = errors.iter().map(script_line).collect();
    assert_eq!(lines, [Some(4)], "{errors:#?}");
}

#[test]
fn a_failed_layout_block_still_carries_its_imports() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(c) { `$${c / 100}` }"),
        (
            "layouts/default.html",
            "{% import \"price\" as p; throw \"boom\"; %}<p>{{ p::format(100) }}</p>{{ content }}",
        ),
        ("content/index.md", "---\ntitle: T\n---\nHi\n"),
    ]);
    let errors = render(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].path.ends_with("layouts/default.html"),
        "{errors:#?}"
    );
    let ErrorKind::Script(e) = &errors[0].kind else {
        panic!("{errors:#?}");
    };
    assert!(e.message.contains("boom"), "{errors:#?}");
}

#[test]
fn a_failed_block_with_a_broken_import_carries_nothing() {
    let tmp = site(&[(
        "content/index.md",
        "---\ntitle: T\n---\n{% import \"nope\" as n; throw \"boom\"; %}\n\nA {{ n::f() }}\n",
    )]);
    let errors = render(&tmp).unwrap_err();
    let lines: Vec<_> = errors.iter().map(script_line).collect();
    assert_eq!(lines, [Some(4), Some(6)], "{errors:#?}");
    let mentioning_nope = errors
        .iter()
        .filter(|e| matches!(&e.kind, ErrorKind::Script(s) if s.message.contains("nope")))
        .count();
    assert_eq!(mentioning_nope, 1, "{errors:#?}");
}

#[test]
fn errors_after_a_carried_page_import_keep_their_columns() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(c) { `$${c / 100}` }"),
        (
            "content/index.md",
            "---\ntitle: T\n---\n{% import \"price\" as p; %}\n\nX {{ p::format(1) + nope() }}\n",
        ),
    ]);
    let errors = render(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let ErrorKind::Script(e) = &errors[0].kind else {
        panic!("{errors:#?}");
    };
    let at = e.location.unwrap();
    assert_eq!((at.line, at.column), (6, 21), "{errors:#?}");
}

fn price_site(page: &str, layout: &str) -> TempDir {
    site(&[
        ("modules/price.rhai", "fn format(c) { `$${c / 100}` }"),
        ("content/_dir.toml", "modules = [\"price\"]\n"),
        (
            "content/index.rhai",
            "fn format_price(c) { price::format(c) }\nfn label() { \"sidecar\" }\n",
        ),
        ("content/index.md", page),
        ("layouts/default.html", layout),
    ])
}

#[test]
fn sidecar_fn_is_callable_from_a_block() {
    let tmp = price_site(
        "---\ntitle: T\n---\nA {{ format_price(450) }}\n",
        "{{ content }}",
    );
    let html = render(&tmp).unwrap();
    assert!(html.contains("$4"), "{html}");
}

#[test]
fn sidecar_fn_is_callable_from_the_layout() {
    let tmp = price_site(
        "---\ntitle: T\n---\nHi\n",
        "{{ content }}<b>{{ format_price(100) }}</b>",
    );
    let html = render(&tmp).unwrap();
    assert!(html.contains("<b>$1</b>"), "{html}");
}

#[test]
fn sidecar_fn_never_replaces_a_builtin_helper() {
    let tmp = site(&[
        (
            "content/index.rhai",
            "fn escape(s) { \"SIDECAR\" }\nlet own = escape(\"x\");\n",
        ),
        (
            "content/index.md",
            "---\ntitle: T\n---\n{{ escape(\"<\") }} {{ own }}\n",
        ),
        (
            "layouts/default.html",
            "{{ content }}<i>{{ escape(\"&\") }}</i>",
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(
        html.contains("&amp;lt;") && html.contains("<i>&amp;amp;</i>"),
        "{html}"
    );
    assert!(
        html.contains("SIDECAR"),
        "top-level sidecar code keeps its own fn: {html}"
    );
    assert_eq!(html.matches("SIDECAR").count(), 1, "{html}");
}

#[test]
fn error_inside_a_sidecar_fn_points_into_the_sidecar() {
    let tmp = site(&[
        (
            "content/index.rhai",
            "let a = 1;\nfn bad() {\n    missing_var + 1\n}\n",
        ),
        (
            "content/index.md",
            "---\ntitle: T\n---\n\n\n\n\nX {{ bad() }}\n",
        ),
    ]);
    let errors = render(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let ErrorKind::Script(e) = &errors[0].kind else {
        panic!("{errors:#?}");
    };
    assert_eq!(e.location.map(|l| l.line), Some(8), "{errors:#?}");
    let frame = &e.stack[0];
    assert_eq!(frame.function, "bad");
    assert!(frame.file.ends_with("index.rhai"), "{errors:#?}");
    assert_eq!(frame.line, 3, "{errors:#?}");
}

#[test]
fn block_fn_beats_sidecar_fn() {
    let tmp = price_site(
        "---\ntitle: T\n---\n{{ fn label() { \"block\" } label() }}\n",
        "{{ content }}",
    );
    let html = render(&tmp).unwrap();
    assert!(
        html.contains("block") && !html.contains("sidecar"),
        "{html}"
    );
}

#[test]
fn no_hint_after_an_explicit_import() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(c) { c }"),
        (
            "content/shop/cart.md",
            "---\ntitle: Cart\n---\n{{ import \"price\" as price; price::nope(1) }}\n",
        ),
    ]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let text = errors[0].kind.to_string();
    assert!(text.contains("Function not found"), "{text}");
    assert!(!text.contains("isn't available here"), "{text}");
}

#[test]
fn no_hint_when_the_explicit_import_is_another_module() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(c) { c }"),
        ("modules/other.rhai", "fn rate(c) { c }"),
        (
            "content/shop/cart.md",
            "---\ntitle: Cart\n---\n{{ import \"other\" as price; price::format(1) }}\n",
        ),
    ]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let text = errors[0].kind.to_string();
    assert!(text.contains("Function not found"), "{text}");
    assert!(!text.contains("isn't available here"), "{text}");
}

#[test]
fn no_hint_after_a_carried_import_of_another_module() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(c) { c }"),
        ("modules/other.rhai", "fn rate(c) { c }"),
        (
            "content/shop/cart.md",
            "---\ntitle: Cart\n---\n{% import \"other\" as price; %}\n\n{{ price::format(1) }}\n",
        ),
    ]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let text = errors[0].kind.to_string();
    assert!(text.contains("Function not found"), "{text}");
    assert!(!text.contains("isn't available here"), "{text}");
}

#[test]
fn no_hint_after_a_sidecar_import_of_another_module() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(c) { c }"),
        ("modules/other.rhai", "fn rate(c) { c }"),
        ("content/shop/cart.rhai", "import \"other\" as price;\n"),
        (
            "content/shop/cart.md",
            "---\ntitle: Cart\n---\n{{ price::format(1) }}\n",
        ),
    ]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let text = errors[0].kind.to_string();
    assert!(text.contains("Function not found"), "{text}");
    assert!(!text.contains("isn't available here"), "{text}");
}

#[test]
fn overridden_theme_module_is_not_a_second_provider() {
    let tmp = site(&[
        ("reuben.toml", "theme = \"t\"\n"),
        ("t/modules/price.rhai", "fn format(c) { c }"),
        ("modules/price.rhai", "fn format(c) { c }"),
        CART,
    ]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let text = errors[0].kind.to_string();
    assert!(text.contains("`modules/price.rhai` has it,"), "{text}");
    assert!(!text.contains("t/modules/price.rhai"), "{text}");
}

#[test]
fn hint_names_the_nearest_dir_toml() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(c) { c }"),
        ("content/_dir.toml", "title = \"x\"\n"),
        ("content/shop/_dir.toml", "title = \"Shop\"\n"),
        CART,
    ]);
    let errors = render_errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_eq!(
        errors[0].kind.to_string(),
        "`price::format` isn't available here: `modules/price.rhai` has it, but no `_dir.toml` above `content/shop/cart.md` lists `price`; add it to the `modules` in `content/shop/_dir.toml`"
    );
}

#[test]
fn reading_a_module_constant_directly_hints_global() {
    let tmp = site(&[
        (
            "modules/price.rhai",
            "const CURRENCY = \"$\";\nfn format(c) { `${CURRENCY}${c}` }\n",
        ),
        ("content/_dir.toml", "modules = [\"price\"]\n"),
        (
            "content/index.md",
            "---\ntitle: Home\n---\n{{ price::format(3) }}\n",
        ),
    ]);
    let errors = render(&tmp).unwrap_err();
    let ErrorKind::Script(e) = &errors[0].kind else {
        panic!("{errors:#?}")
    };
    assert!(
        e.message
            .ends_with("so read the constant as `global::CURRENCY`"),
        "{}",
        e.message
    );
    assert!(e.message.starts_with("Variable not found: CURRENCY"));
}

#[test]
fn reading_an_undeclared_or_let_variable_gets_no_global_hint() {
    for module in [
        "fn format(c) { `${CURRENCY}${c}` }\n",
        "let CURRENCY = \"$\";\nfn format(c) { `${CURRENCY}${c}` }\n",
    ] {
        let tmp = site(&[
            ("modules/price.rhai", module),
            ("content/_dir.toml", "modules = [\"price\"]\n"),
            (
                "content/index.md",
                "---\ntitle: Home\n---\n{{ price::format(3) }}\n",
            ),
        ]);
        let errors = render(&tmp).unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:#?}");
        let ErrorKind::Script(e) = &errors[0].kind else {
            panic!("{errors:#?}")
        };
        assert!(
            e.message.starts_with("Variable not found: CURRENCY"),
            "{}",
            e.message
        );
        assert!(!e.message.contains("global::"), "{}", e.message);
    }
}

#[test]
fn broken_lazy_module_is_reported_once_for_all_its_importers() {
    let mut files = vec![
        ("content/shop/bad.rhai".to_string(), "fn f( {".to_string()),
        (
            "includes/x.md".to_string(),
            "{{ import \"../content/shop/bad.rhai\" as b; }}\n".to_string(),
        ),
    ];
    for i in 1..=8 {
        let include = if i == 1 {
            "\n{{ include(\"x.md\") }}\n"
        } else {
            ""
        };
        files.push((
            format!("content/shop/p{i}.md"),
            format!("---\ntitle: P{i}\n---\n{{{{ import \"./bad.rhai\" as b; 1 }}}}\n{include}"),
        ));
    }
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let tmp = site(&refs);
    let one = all_errors(&tmp, 1);
    assert_eq!(paths(&one), ["content/shop/bad.rhai"], "{one:#?}");
    for _ in 0..4 {
        assert_eq!(all_errors(&tmp, 8), one);
    }
}

#[test]
fn module_importing_a_loop_reports_the_same_errors_whichever_page_goes_first() {
    let mut counts = Vec::new();
    for loop_page in ["content/shop/a0.md", "content/shop/z9.md"] {
        let tmp = site(&[
            (
                "content/shop/a.rhai",
                "import \"./b.rhai\" as b;\nfn h() { 1 }\n",
            ),
            (
                "content/shop/b.rhai",
                "import \"./c.rhai\" as c;\nfn f() { 1 }\n",
            ),
            (
                "content/shop/c.rhai",
                "import \"./b.rhai\" as b;\nfn g() { 1 }\n",
            ),
            (
                loop_page,
                "---\ntitle: L\n---\n{{ import \"./b.rhai\" as b; 1 }}\n",
            ),
            (
                "content/shop/m1.md",
                "---\ntitle: M1\n---\n{{ import \"./a.rhai\" as a; 1 }}\n",
            ),
            (
                "content/shop/m2.md",
                "---\ntitle: M2\n---\n{{ import \"./a.rhai\" as a; 1 }}\n",
            ),
            (
                "content/shop/m3.md",
                "---\ntitle: M3\n---\n{{ import \"./a.rhai\" as a; 1 }}\n",
            ),
        ]);
        let one = all_errors(&tmp, 1);
        for _ in 0..4 {
            assert_eq!(all_errors(&tmp, 8), one);
        }
        counts.push(one.len());
    }
    // A loop's error depends on which of its modules was asked for first, so every importer reports its own.
    assert_eq!(counts, [4, 4]);
}

#[test]
fn a_sidecar_frame_names_the_sidecar_when_a_block_shadows_the_name() {
    let tmp = site(&[
        ("content/index.rhai", "fn label() { throw \"x\" }\n"),
        (
            "content/index.md",
            "---\ntitle: T\n---\n{{ fn label(x) { x } label() }}\n",
        ),
    ]);
    let errors = render(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let ErrorKind::Script(e) = &errors[0].kind else {
        panic!("{errors:#?}");
    };
    let frame = e.stack.last().unwrap_or_else(|| panic!("{errors:#?}"));
    // Rhai names the sidecar in the frame itself, whatever the block defines.
    assert!(frame.file.ends_with("content/index.rhai"), "{errors:#?}");
}

#[test]
fn a_sidecar_frame_inside_a_layout_names_the_sidecar() {
    let tmp = site(&[
        ("content/index.rhai", "fn boom() { throw \"x\" }\n"),
        ("content/index.md", "---\ntitle: T\n---\nHi\n"),
        ("layouts/default.html", "{{ boom() }}"),
    ]);
    let errors = render(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(errors[0].path.ends_with("layouts/default.html"));
    let ErrorKind::Script(e) = &errors[0].kind else {
        panic!("{errors:#?}");
    };
    let frame = e.stack.last().unwrap_or_else(|| panic!("{errors:#?}"));
    assert!(frame.file.ends_with("content/index.rhai"), "{errors:#?}");
}

#[test]
fn a_sidecar_function_with_a_helper_name_and_arity_is_never_callable() {
    let tmp = site(&[
        ("content/index.rhai", "fn escape(a) { \"mine\" }\n"),
        (
            "content/index.md",
            "---\ntitle: T\n---\n[{{ escape(\"x\") }}]\n",
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("[x]"), "{html}");
}

fn sidecar_site(sidecar: &str, page: &str, layout: &str) -> TempDir {
    site(&[
        ("modules/price.rhai", "fn format(c) { `$${c}` }"),
        ("content/index.rhai", sidecar),
        ("content/index.md", page),
        ("layouts/default.html", layout),
    ])
}

const CUR_SIDECAR: &str = "const CUR = \"EUR\";\nfn money(c) { global::CUR + c }\n";
const PRIVATE_SIDECAR: &str = "private fn cents(c) { c * 100 }\nfn total(c) { cents(c) }\n";

fn assert_fn_not_found(tmp: &TempDir, name: &str) {
    let errors = render_errors(tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let ErrorKind::Script(e) = &errors[0].kind else {
        panic!("{errors:#?}");
    };
    assert!(
        e.message
            .starts_with(&format!("Function not found: {name}")),
        "{errors:#?}"
    );
}

#[test]
fn a_sidecar_constant_is_seen_from_a_block() {
    let tmp = sidecar_site(
        CUR_SIDECAR,
        "---\ntitle: T\n---\n{{ money(\"5\") }}\n",
        "{{ content }}",
    );
    let html = render(&tmp).unwrap();
    assert!(html.contains("EUR5"), "{html}");
}

#[test]
fn a_sidecar_constant_is_seen_from_the_layout() {
    let tmp = sidecar_site(CUR_SIDECAR, "---\ntitle: T\n---\nx\n", "{{ money(\"7\") }}");
    let html = render(&tmp).unwrap();
    assert!(html.contains("EUR7"), "{html}");
}

#[test]
fn a_sidecar_constant_from_the_page_reaches_the_layout() {
    let tmp = sidecar_site(
        "const T = page.title;\nfn heading() { global::T }\n",
        "---\ntitle: Hello\n---\nx\n",
        "<h1>{{ heading() }}</h1>",
    );
    let html = render(&tmp).unwrap();
    assert!(html.contains("<h1>Hello</h1>"), "{html}");
}

#[test]
fn a_sidecar_call_resolves_in_the_sidecar() {
    let tmp = sidecar_site(
        "fn label() { \"sidecar\" }\nfn title() { label() }\n",
        "---\ntitle: T\n---\n{{ fn label() { \"block\" } title() }}\n",
        "{{ content }}",
    );
    let html = render(&tmp).unwrap();
    assert!(
        html.contains("sidecar") && !html.contains("block"),
        "{html}"
    );
}

#[test]
fn a_sidecar_import_serves_its_functions_from_the_layout() {
    let tmp = sidecar_site(
        "import \"price\" as p;\nfn cost(c) { p::format(c) }\n",
        "---\ntitle: T\n---\nx\n",
        "{{ cost(3) }}",
    );
    let html = render(&tmp).unwrap();
    assert!(html.contains("$3"), "{html}");
}

#[test]
fn a_private_sidecar_function_serves_the_sidecar() {
    let tmp = sidecar_site(
        PRIVATE_SIDECAR,
        "---\ntitle: T\n---\n{{ total(2) }}\n",
        "{{ content }}",
    );
    let html = render(&tmp).unwrap();
    assert!(html.contains("200"), "{html}");
}

#[test]
fn a_private_sidecar_function_is_not_callable_from_a_block() {
    let tmp = sidecar_site(
        PRIVATE_SIDECAR,
        "---\ntitle: T\n---\n{{ cents(2) }}\n",
        "{{ content }}",
    );
    assert_fn_not_found(&tmp, "cents");
}

#[test]
fn a_private_sidecar_function_is_not_callable_from_the_layout() {
    let tmp = sidecar_site(PRIVATE_SIDECAR, "---\ntitle: T\n---\nx\n", "{{ cents(2) }}");
    assert_fn_not_found(&tmp, "cents");
}

#[test]
fn a_sidecar_with_only_private_functions_hands_over_no_functions() {
    let sidecar = "import \"price\" as p;\nconst X = 1;\nprivate fn f() { 1 }\n";
    let tmp = sidecar_site(sidecar, "---\ntitle: T\n---\nx\n", "{{ p::format(4) }}");
    let html = render(&tmp).unwrap();
    assert!(html.contains("$4"), "{html}");

    let tmp = sidecar_site(sidecar, "---\ntitle: T\n---\nx\n", "{{ f() }}");
    assert_fn_not_found(&tmp, "f");
}

#[test]
fn only_constants_the_sidecar_adds_are_captured() {
    let tmp = site(&[
        ("content/_dir.toml", ""),
        (
            "content/index.rhai",
            "let a = 1;\nconst A = 2;\nconst B = a + A;\nfn sum() { global::A + global::B }\n",
        ),
        (
            "content/index.md",
            "---\ntitle: T\n---\n{{ sum() }} {{ a }}\n",
        ),
        ("layouts/default.html", "{{ content }}"),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("5 1"), "{html}");
}

#[test]
fn site_scope_survives_loading_modules() {
    let tmp = site(&[
        ("reuben.toml", "title = \"My Site\"\n"),
        ("modules/price.rhai", "fn f() { 1 }\n"),
        ("includes/t.md", "{{ site.title }}\n"),
        (
            "content/index.md",
            "---\ntitle: T\n---\n{{ include(\"t.md\") }}\n",
        ),
        ("layouts/default.html", "{{ content }}"),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("My Site"), "{html}");
}

#[test]
fn error_in_a_lazily_compiled_relative_module_shows_a_site_relative_path() {
    let tmp = site(&[
        ("content/shop/bad.rhai", "fn f( {"),
        (
            "modules/a.rhai",
            "import \"../content/shop/bad.rhai\" as b;\nfn g() { 1 }",
        ),
        ("content/index.md", "---\ntitle: Home\n---\nHi\n"),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    let messages = site
        .load_errors
        .iter()
        .map(|e| e.kind.to_string())
        .collect::<String>();
    let abs = tmp.path().display().to_string();
    assert!(messages.contains("content/shop/bad.rhai"), "{messages}");
    assert!(!messages.contains(&abs), "{messages}");
}

#[cfg(unix)]
#[test]
fn relative_module_under_a_symlinked_content_folder_loads() {
    let outside = TempDir::new().unwrap();
    outside.child("m.rhai").write_str("fn f() { 42 }").unwrap();
    outside
        .child("index.md")
        .write_str("---\ntitle: Home\n---\n{{ import \"./m.rhai\" as m; m::f() }}\n")
        .unwrap();
    let tmp = TempDir::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), tmp.path().join("content")).unwrap();
    let out = render(&tmp).unwrap();
    assert!(out.contains("42"), "{out}");
}

#[cfg(unix)]
#[test]
fn dotdot_under_a_symlinked_content_folder_means_the_site_folder() {
    let tmp = TempDir::new().unwrap();
    tmp.child("m.rhai").write_str("fn f() { 222 }").unwrap();
    tmp.child("site/m.rhai")
        .write_str("fn f() { 111 }")
        .unwrap();
    tmp.child("outside/index.md")
        .write_str("---\ntitle: Home\n---\n{{ import \"../m.rhai\" as m; m::f() }}\n")
        .unwrap();
    std::os::unix::fs::symlink(tmp.path().join("outside"), tmp.path().join("site/content"))
        .unwrap();
    let site = TempDirView(tmp.path().join("site"));
    let out = site.render().unwrap();
    assert!(out.contains("111") && !out.contains("222"), "{out}");
}

#[cfg(unix)]
struct TempDirView(std::path::PathBuf);

#[cfg(unix)]
impl TempDirView {
    fn render(&self) -> Result<String, Vec<Error>> {
        let site = Site::load(&self.0)?;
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
            Some(OutputFile::Bytes(b)) => Ok(String::from_utf8(b.to_vec()).unwrap()),
            other => panic!("{other:?}"),
        }
    }
}

/// A site whose `content/` links to a sibling folder, with the page at `content/index.md` importing `import`.
#[cfg(unix)]
fn linked_content_site(import: &str) -> (TempDir, TempDirView) {
    let tmp = TempDir::new().unwrap();
    tmp.child("outside/index.md")
        .write_str(&format!(
            "---\ntitle: Home\n---\n{{{{ import \"{import}\" as m; m::f() }}}}\n"
        ))
        .unwrap();
    std::fs::create_dir_all(tmp.path().join("site")).unwrap();
    std::os::unix::fs::symlink(tmp.path().join("outside"), tmp.path().join("site/content"))
        .unwrap();
    let view = TempDirView(tmp.path().join("site"));
    (tmp, view)
}

#[cfg(unix)]
#[test]
fn a_symlink_inside_the_site_pointing_outside_is_rejected_under_a_linked_content() {
    let (tmp, site) = linked_content_site("../evil/secret.rhai");
    let elsewhere = TempDir::new().unwrap();
    elsewhere
        .child("secret.rhai")
        .write_str("fn f() { 999 }")
        .unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), tmp.path().join("site/evil")).unwrap();
    let errors = site.render().unwrap_err();
    assert!(
        errors[0].to_string().contains("leaves the site"),
        "{errors:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_nested_link_in_the_linked_content_folder_pointing_outside_is_rejected() {
    let (tmp, site) = linked_content_site("./sub/secret.rhai");
    let elsewhere = TempDir::new().unwrap();
    elsewhere
        .child("secret.rhai")
        .write_str("fn f() { 999 }")
        .unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), tmp.path().join("outside/sub")).unwrap();
    let errors = site.render().unwrap_err();
    assert!(
        errors[0].to_string().contains("leaves the site"),
        "{errors:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_leaf_link_to_a_sibling_in_the_linked_content_folder_loads() {
    let (tmp, site) = linked_content_site("./link.rhai");
    tmp.child("outside/real.rhai")
        .write_str("fn f() { 777 }")
        .unwrap();
    std::os::unix::fs::symlink("real.rhai", tmp.path().join("outside/link.rhai")).unwrap();
    let out = site.render().unwrap();
    assert!(out.contains("777"), "{out}");
}

#[cfg(unix)]
#[test]
fn a_module_under_a_symlinked_content_folder_imports_its_sibling() {
    let outside = TempDir::new().unwrap();
    outside
        .child("a.rhai")
        .write_str("import \"./b.rhai\" as b;\nfn f() { b::g() }")
        .unwrap();
    outside
        .child("b.rhai")
        .write_str("fn g() { \"sibling-b\" }")
        .unwrap();
    outside
        .child("index.md")
        .write_str("---\ntitle: Home\n---\n{{ import \"./a.rhai\" as a; a::f() }}\n")
        .unwrap();
    let tmp = TempDir::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), tmp.path().join("content")).unwrap();
    let out = render(&tmp).unwrap();
    assert!(out.contains("sibling-b"), "{out}");
}
