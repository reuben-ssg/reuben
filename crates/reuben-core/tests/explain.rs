use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::ErrorKind;
use reuben_core::explain::{Entry, Explanation, Made, MadeKind, MadePage, Source};
use reuben_core::site::{LoadOptions, Site};

fn site(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

fn explain(tmp: &TempDir, page: &str) -> Explanation {
    Site::load(tmp.path()).unwrap().explain(page).unwrap()
}

fn entry<'a>(ex: &'a Explanation, name: &str) -> &'a Entry {
    ex.entries
        .iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("no entry {name}: {:?}", ex.entries))
}

const POST: &str = "---\ntitle: Hello\n---\nBody.\n";

#[test]
fn sidecar_url_for_source_links_is_no_error() {
    let tmp = site(&[
        ("content/p.md", POST),
        ("content/p.rhai", "let u = url_for(\"@/q.md\");\n"),
        ("content/q.md", POST),
    ]);
    let ex = explain(&tmp, "content/p.md");
    assert!(ex.errors.is_empty(), "{:?}", ex.errors);
}

#[test]
fn four_layers_show_the_winner() {
    let tmp = site(&[
        (
            "reuben.toml",
            "title = \"T\"\ninclude = [\"config/*.toml\"]\n",
        ),
        ("config/a.toml", "[params]\na = 1\n"),
        ("reuben.production.toml", "# env\n[params]\nb = 2\n"),
        ("content/_dir.toml", "section = \"x\"\n"),
        ("content/blog/_dir.toml", "# folder\n\nsection = \"blog\"\n"),
        ("content/blog/post.md", POST),
    ]);
    let site = Site::load_with(
        tmp.path(),
        &LoadOptions {
            envs: vec!["production".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let ex = site.explain("content/blog/post.md").unwrap();
    let at = |file: &str, line| (tmp.path().join(file), Some(line));
    let file_line = |s: &Source| match s {
        Source::FrontMatter { file, line }
        | Source::DirDefaults { file, line }
        | Source::Config { file, line } => (file.clone(), *line),
        other => panic!("{other:?}"),
    };

    let a = entry(&ex, "site.params.a");
    assert!(matches!(a.source, Source::Config { .. }));
    assert_eq!(file_line(&a.source), at("config/a.toml", 2));
    let b = entry(&ex, "site.params.b");
    assert!(matches!(b.source, Source::Config { .. }));
    assert_eq!(file_line(&b.source), at("reuben.production.toml", 3));
    let section = entry(&ex, "page.section");
    assert!(matches!(section.source, Source::DirDefaults { .. }));
    assert_eq!(section.value, "\"blog\"");
    assert_eq!(file_line(&section.source), at("content/blog/_dir.toml", 3));
    let title = entry(&ex, "page.title");
    assert!(matches!(title.source, Source::FrontMatter { .. }));
    assert_eq!(file_line(&title.source), at("content/blog/post.md", 2));
    assert_eq!(entry(&ex, "site.title").value, "\"T\"");
}

#[test]
fn a_key_from_an_include_table_shows_its_line_in_that_file() {
    let tmp = site(&[
        (
            "reuben.toml",
            "title = \"T\"\n[params]\nmenu = { include = \"config/menu.toml\" }\n",
        ),
        ("config/menu.toml", "# menu\n\n[docs]\nurl = \"/docs/\"\n"),
        ("content/index.md", POST),
    ]);
    let ex = explain(&tmp, "content/index.md");
    let url = entry(&ex, "site.params.menu.docs.url");
    let Source::Config { file, line } = &url.source else {
        panic!("{:?}", url.source);
    };
    assert_eq!(*file, tmp.path().join("config/menu.toml"));
    assert_eq!(*line, Some(4));
}

#[test]
fn names_come_in_the_documented_order() {
    let tmp = site(&[
        ("reuben.toml", "title = \"T\"\n"),
        ("data/info.toml", "name = \"Rye\"\n"),
        ("modules/card.rhai", "fn card(p) {\n    p\n}\n"),
        ("content/_dir.toml", "modules = [\"card\"]\n"),
        ("content/blog/post.md", POST),
        ("content/blog/other.md", "---\ntitle: Other\n---\n"),
    ]);
    let ex = explain(&tmp, "blog/post.md");
    let names: Vec<&str> = ex.entries.iter().map(|e| e.name.as_str()).collect();
    let position = |n: &str| names.iter().position(|x| *x == n).unwrap();
    assert!(position("page.title") < position("page.url"));
    assert!(position("page.toc") < position("site.title"));
    assert!(position("site.base_url") < position("data.info"));
    assert!(position("data.info") < position("collections.blog"));
    assert!(position("collections.blog") < position("card::card/1"));
    assert_eq!(names.last(), Some(&"helpers"));
    assert_eq!(entry(&ex, "collections.blog").value, "2 pages");
    assert_eq!(
        entry(&ex, "collections.blog").source,
        Source::Collection {
            name: "blog".into()
        }
    );
    assert_eq!(entry(&ex, "page.url").source, Source::Computed);
    assert_eq!(entry(&ex, "helpers").source, Source::Helper);
    assert_eq!(
        entry(&ex, "data.info").source,
        Source::Data {
            file: tmp.path().join("data/info.toml"),
            line: None
        }
    );
}

#[test]
fn only_names_in_the_page_scope_are_computed() {
    let tmp = site(&[
        ("content/blog/post.md", POST),
        (
            "content/blog/own.md",
            "---\ntitle: Own\ndraft: true\nsummary: Mine\n---\nBody.\n",
        ),
    ]);
    let ex = explain(&tmp, "blog/post.md");
    let computed: Vec<(&str, &str)> = ex
        .entries
        .iter()
        .filter(|e| e.source == Source::Computed && e.name.starts_with("page."))
        .map(|e| (e.name.as_str(), e.value.as_str()))
        .collect();
    assert_eq!(
        computed,
        [
            ("page.draft", "false"),
            ("page.url", "\"/blog/post/\""),
            ("page.path", "\"blog/post.md\""),
            ("page.slug", "\"post\""),
            ("page.collection", "\"blog\""),
            ("page.collections", "[\"blog\"]"),
            ("page.toc", "[]"),
            ("page.terms", "#{}"),
        ]
    );

    let ex = explain(&tmp, "blog/own.md");
    let own = |line| Source::FrontMatter {
        file: tmp.path().join("content/blog/own.md"),
        line: Some(line),
    };
    let summary = entry(&ex, "page.summary");
    assert_eq!(
        (summary.value.as_str(), &summary.source),
        ("\"Mine\"", &own(4))
    );
    let draft = entry(&ex, "page.draft");
    assert_eq!((draft.value.as_str(), &draft.source), ("true", &own(3)));
}

#[test]
fn sidecar_and_include_origins() {
    let tmp = site(&[
        ("content/blog/post.md", POST),
        (
            "content/blog/post.rhai",
            "// sidecar\nlet a = 1;\nlet posts = [1,2,3];\n",
        ),
        ("modules/card.rhai", "fn card(p) {\n    p\n}\n"),
        ("content/_dir.toml", "modules = [\"card\"]\n"),
    ]);
    let ex = explain(&tmp, "content/blog/post.md");
    let posts = entry(&ex, "posts");
    assert_eq!(posts.value, "[1, 2, 3]");
    assert_eq!(
        posts.source,
        Source::Sidecar {
            file: tmp.path().join("content/blog/post.rhai"),
            line: Some(3)
        }
    );
    assert_eq!(
        entry(&ex, "card::card/1").source,
        Source::Module {
            file: tmp.path().join("modules/card.rhai"),
            line: Some(1)
        }
    );
}

#[test]
fn bound_module_set_is_not_a_sidecar_variable() {
    let tmp = site(&[
        ("content/_dir.toml", "modules = [\"card\"]\n"),
        ("content/blog/post.md", POST),
        ("content/blog/post.rhai", "let a = 1;\n"),
        ("modules/card.rhai", "fn card(p) {\n    p\n}\n"),
    ]);
    let ex = explain(&tmp, "content/blog/post.md");
    assert_eq!(entry(&ex, "a").value, "1");
    assert!(
        ex.entries.iter().all(|e| !e.name.contains('<')),
        "{:?}",
        ex.entries
    );
}

#[test]
fn carried_imports_are_not_a_sidecar_variable() {
    let tmp = site(&[
        ("content/blog/post.md", POST),
        (
            "content/blog/post.rhai",
            "import \"card\" as c;\nlet a = 1;\n",
        ),
        ("modules/card.rhai", "fn card(p) {\n    p\n}\n"),
    ]);
    let ex = explain(&tmp, "content/blog/post.md");
    assert_eq!(entry(&ex, "a").value, "1");
    assert!(
        ex.entries.iter().all(|e| !e.name.contains('<')),
        "{:?}",
        ex.entries
    );
}

#[test]
fn lookup_by_path_or_url() {
    let tmp = site(&[("content/blog/post.md", POST)]);
    let site = Site::load(tmp.path()).unwrap();
    let pages: Vec<_> = ["content/blog/post.md", "blog/post.md", "/blog/post/"]
        .into_iter()
        .map(|q| site.explain(q).unwrap().page)
        .collect();
    assert!(pages.iter().all(|p| *p == pages[0]), "{pages:?}");
    let errors = site.explain("/nope/").unwrap_err();
    assert!(matches!(&errors[0].kind, ErrorKind::PageNotFound(q) if q == "/nope/"));
}

#[test]
fn drafts_can_be_explained() {
    let tmp = site(&[(
        "content/wip.md",
        "---\ntitle: WIP\ndraft: true\n---\nSoon.\n",
    )]);
    assert_eq!(explain(&tmp, "/wip/").url, "/wip/");
}

#[test]
fn long_values_are_cut() {
    let big: Vec<String> = (0..500).map(|i| i.to_string()).collect();
    let tmp = site(&[(
        "content/p.md",
        &format!(
            "---\ntitle: P\nlong: {}\nbig: [{}]\n---\n",
            "x".repeat(200),
            big.join(", ")
        ),
    )]);
    let ex = explain(&tmp, "p.md");
    let long = &entry(&ex, "page.long").value;
    assert_eq!(long.chars().count(), 60);
    assert!(long.ends_with('…'));
    assert_eq!(entry(&ex, "page.big").value, "[500 items]");
}

#[test]
fn sidecar_functions_are_listed_by_arity() {
    let tmp = site(&[
        ("content/a.md", "---\ntitle: A\n---\nA\n"),
        (
            "content/a.rhai",
            "let x = 1;\nfn show(c, d) { c }\nprivate fn hidden() { 1 }\n",
        ),
    ]);
    let ex = explain(&tmp, "a.md");
    let show = entry(&ex, "show/2");
    assert_eq!(show.value, "(c, d)");
    assert!(matches!(
        &show.source,
        Source::Sidecar { line: Some(2), .. }
    ));
    assert_eq!(entry(&ex, "hidden/0").value, "() (private)");
    assert!(ex.entries.iter().all(|e| !e.name.starts_with('<')));
}

#[test]
fn sidecar_functions_named_like_helpers_are_not_listed() {
    let tmp = site(&[
        ("content/a.md", "---\ntitle: A\n---\nA\n"),
        ("content/a.rhai", "fn escape(s) { s }\nfn show(c) { c }\n"),
    ]);
    let ex = explain(&tmp, "a.md");
    assert_eq!(entry(&ex, "show/1").value, "(c)");
    assert!(
        ex.entries.iter().all(|e| e.name != "escape/1"),
        "{:?}",
        ex.entries
    );
}

#[test]
fn a_lazily_broken_relative_module_is_one_of_the_pages_errors() {
    let tmp = site(&[
        ("content/lib/bad.rhai", "fn f( {\n"),
        (
            "content/a.md",
            "---\ntitle: A\n---\n{{ import \"./lib/bad.rhai\" as b; b::f() }}\n",
        ),
    ]);
    let ex = explain(&tmp, "a.md");
    let paths: Vec<_> = ex.errors.iter().map(|e| e.path.clone()).collect();
    assert_eq!(
        paths,
        [tmp.path().join("content/lib/bad.rhai")],
        "{:#?}",
        ex.errors
    );
}

#[test]
fn sidecar_error_is_reported() {
    let tmp = site(&[
        ("content/a.md", "---\ntitle: A\n---\nA\n"),
        ("content/a.rhai", "let x = 1;\nthrow \"boom\";\n"),
        ("content/b.md", "---\ntitle: B\n---\n{{ nope( }}\n"),
    ]);
    let ex = explain(&tmp, "a.md");
    assert_eq!(ex.errors.len(), 1, "{:?}", ex.errors);
    assert!(ex.errors[0].path.ends_with("a.rhai"));
    assert!(
        !ex.entries
            .iter()
            .any(|e| matches!(e.source, Source::Sidecar { .. })),
        "{:?}",
        ex.entries
    );
    assert!(ex.entries.iter().any(|e| e.name == "page.title"));
}

#[test]
fn broken_dir_defaults_and_data_are_the_pages_errors() {
    let tmp = site(&[
        ("content/blog/_dir.toml", "section = \n"),
        ("content/blog/post.md", POST),
        ("data/bad.json", "{"),
        ("content/other/_dir.toml", "also = \n"),
    ]);
    let ex = explain(&tmp, "blog/post.md");
    let paths: Vec<_> = ex.errors.iter().map(|e| e.path.clone()).collect();
    assert_eq!(
        paths,
        [
            tmp.path().join("content/blog/_dir.toml"),
            tmp.path().join("data/bad.json")
        ]
    );
}

#[test]
fn explain_reports_module_and_include_errors_for_a_page() {
    let tmp = site(&[
        ("modules/fail.rhai", "fn fail() {\n    throw \"boom\";\n}\n"),
        ("modules/price.rhai", "fn format(x) { x }\n"),
        ("content/_dir.toml", "modules = [\"fail\"]\n"),
        ("includes/note.md", "Hi {{ include.who }}\n"),
        (
            "content/a.md",
            "---\ntitle: A\n---\n{{ fail::fail() }}\n\n{{ include(\"note.md\") }}\n\n{{ price::format(1) }}\n",
        ),
        ("content/b.md", "---\ntitle: B\n---\n{{ nope( }}\n"),
    ]);
    let ex = explain(&tmp, "a.md");
    let script = |e: &reuben_core::Error| match &e.kind {
        ErrorKind::Script(s) => s.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(ex.errors.len(), 3, "{:#?}", ex.errors);
    let page = tmp.path().join("content/a.md");

    let thrown = ex
        .errors
        .iter()
        .find(|e| e.to_string().contains("boom"))
        .unwrap_or_else(|| panic!("{:#?}", ex.errors));
    assert_eq!(thrown.path, page);
    let frames = script(thrown).stack;
    assert_eq!(frames.len(), 1, "{frames:?}");
    assert_eq!(frames[0].function, "fail");
    assert!(frames[0].file.ends_with("modules/fail.rhai"), "{frames:?}");
    assert_eq!(frames[0].line, 2);

    let missing_fn = ex
        .errors
        .iter()
        .find(|e| e.to_string().contains("price::format"))
        .unwrap_or_else(|| panic!("{:#?}", ex.errors));
    assert_eq!(missing_fn.path, page);
    assert!(missing_fn.to_string().contains("_dir.toml"), "{missing_fn}");

    let include = ex
        .errors
        .iter()
        .find(|e| e.path.ends_with("includes/note.md"))
        .unwrap_or_else(|| panic!("{:#?}", ex.errors));
    let message = script(include).message;
    assert!(message.contains("include.who"), "{message}");
    assert!(message.contains("called from `content/a.md`"), "{message}");
}

#[test]
fn explain_reports_a_broken_module_beside_the_pages_folder() {
    let tmp = site(&[
        (
            "content/shop/_dir.toml",
            "modules = [\"./discounts.rhai\"]\n",
        ),
        ("content/shop/discounts.rhai", "fn off(x) { x +\n"),
        ("content/shop/item.md", POST),
        ("content/other/_dir.toml", "modules = [\"./bad.rhai\"]\n"),
        ("content/other/bad.rhai", "fn bad( {\n"),
        ("content/other/p.md", POST),
    ]);
    let ex = explain(&tmp, "shop/item.md");
    let paths: Vec<_> = ex.errors.iter().map(|e| e.path.clone()).collect();
    assert_eq!(
        paths,
        [tmp.path().join("content/shop/discounts.rhai")],
        "{:#?}",
        ex.errors
    );
}

fn function_rows(ex: &Explanation) -> Vec<&str> {
    ex.entries
        .iter()
        .filter(|e| matches!(e.source, Source::Module { .. }))
        .map(|e| e.name.as_str())
        .collect()
}

#[test]
fn explain_lists_bound_module_functions_by_namespace() {
    let tmp = site(&[
        (
            "modules/price.rhai",
            "fn format(c) { c }\nfn total(items) { 0 }\nprivate fn helper() { 1 }\n",
        ),
        ("modules/card.rhai", "fn card(t, u) { t }\n"),
        ("modules/unused.rhai", "fn nope() { 1 }\n"),
        (
            "content/shop/_dir.toml",
            "modules = [\"price\", { path = \"card\", as = \"cards\" }]\n",
        ),
        ("content/shop/cart.md", POST),
    ]);
    let ex = explain(&tmp, "shop/cart.md");
    assert!(ex.errors.is_empty(), "{:?}", ex.errors);
    assert_eq!(
        function_rows(&ex),
        ["cards::card/2", "price::format/1", "price::total/1"]
    );
    assert_eq!(entry(&ex, "cards::card/2").value, "(t, u)");
}

#[test]
fn same_named_functions_in_two_modules_both_appear() {
    let tmp = site(&[
        ("modules/a.rhai", "fn format(x) { x }\n"),
        ("modules/b.rhai", "fn format(x) { x }\n"),
        ("content/_dir.toml", "modules = [\"a\", \"b\"]\n"),
        ("content/p.md", POST),
    ]);
    let ex = explain(&tmp, "p.md");
    assert_eq!(function_rows(&ex), ["a::format/1", "b::format/1"]);
}

#[test]
fn overridden_theme_function_is_not_listed() {
    let tmp = site(&[
        ("reuben.toml", "theme = \"theme\"\n"),
        (
            "theme/modules/footer.rhai",
            "fn footer() { 1 }\nfn credit() { 2 }\n",
        ),
        ("modules/footer.rhai", "fn footer() { 3 }\n"),
        ("content/_dir.toml", "modules = [\"footer\"]\n"),
        ("content/p.md", POST),
    ]);
    let ex = explain(&tmp, "p.md");
    assert_eq!(function_rows(&ex), ["footer::footer/0"]);
    assert_eq!(
        entry(&ex, "footer::footer/0").source,
        Source::Module {
            file: tmp.path().join("modules/footer.rhai"),
            line: Some(1)
        }
    );
}

#[test]
fn explain_lists_entries_when_a_bound_module_is_broken() {
    let tmp = site(&[
        ("modules/bad.rhai", "fn f( {\n"),
        ("content/_dir.toml", "modules = [\"bad\"]\n"),
        ("content/p.md", POST),
    ]);
    let ex = explain(&tmp, "p.md");
    entry(&ex, "page.title");
    assert!(
        ex.errors.iter().any(|e| e.path.ends_with("bad.rhai")),
        "{:?}",
        ex.errors
    );
}

#[test]
fn explain_lists_private_sidecar_functions_marked() {
    let tmp = site(&[
        ("content/p.md", POST),
        (
            "content/p.rhai",
            "private fn helper(x) { x }\nfn title() { helper(1) }\n",
        ),
    ]);
    let ex = explain(&tmp, "content/p.md");
    assert_eq!(entry(&ex, "helper/1").value, "(x) (private)");
    assert_eq!(entry(&ex, "title/0").value, "()");
}

#[test]
fn explain_leaves_out_private_module_functions() {
    let tmp = site(&[
        ("content/_dir.toml", "modules = [\"price\"]\n"),
        ("content/p.md", POST),
        (
            "modules/price.rhai",
            "private fn cents(c) { c }\nfn format(c) { cents(c) }\n",
        ),
    ]);
    let ex = explain(&tmp, "content/p.md");
    assert!(ex.entries.iter().any(|e| e.name == "price::format/1"));
    assert!(
        !ex.entries.iter().any(|e| e.name.contains("cents")),
        "{:?}",
        ex.entries
    );
}

#[test]
fn explain_leaves_out_a_private_sidecar_function_named_like_a_helper() {
    let tmp = site(&[
        ("content/p.md", POST),
        ("content/p.rhai", "private fn escape(x) { x }\n"),
    ]);
    let ex = explain(&tmp, "content/p.md");
    assert!(
        !ex.entries.iter().any(|e| e.name == "escape/1"),
        "{:?}",
        ex.entries
    );
}

#[test]
fn explain_lists_a_module_bound_twice_under_both_aliases() {
    let tmp = site(&[
        (
            "content/_dir.toml",
            "modules = [\"price\", { path = \"price\", as = \"money\" }]\n",
        ),
        ("modules/price.rhai", "fn format(c) { c }\n"),
        ("content/a.md", POST),
    ]);
    let ex = explain(&tmp, "a.md");
    entry(&ex, "price::format/1");
    entry(&ex, "money::format/1");
}

#[test]
fn explain_lists_each_arity_of_a_function() {
    let tmp = site(&[
        ("content/_dir.toml", "modules = [\"price\"]\n"),
        (
            "modules/price.rhai",
            "fn format(c) { c }\nfn format(c, cur) { c }\n",
        ),
        ("content/a.md", POST),
    ]);
    let ex = explain(&tmp, "a.md");
    entry(&ex, "price::format/1");
    entry(&ex, "price::format/2");
}

#[test]
fn explain_lists_functions_of_a_module_that_fails_to_compile() {
    let tmp = site(&[
        ("content/_dir.toml", "modules = [\"price\"]\n"),
        ("modules/price.rhai", "fn format(c) { c }\nfn broken( {\n"),
        ("content/a.md", POST),
    ]);
    let ex = explain(&tmp, "a.md");
    entry(&ex, "price::format/1");
    assert!(!ex.errors.is_empty(), "{:?}", ex.errors);
}

#[test]
fn a_sidecar_function_with_a_helper_name_but_other_arity_is_listed() {
    let tmp = site(&[
        ("content/a.md", "---\ntitle: A\n---\nA\n"),
        (
            "content/a.rhai",
            "fn escape(text, quote) { text + quote }\n",
        ),
    ]);
    let ex = explain(&tmp, "a.md");
    assert_eq!(entry(&ex, "escape/2").value, "(text, quote)");
}

#[test]
fn explaining_an_ignored_file_names_the_glob() {
    let tmp = site(&[
        ("reuben.toml", "ignore = [\"content/wip\"]\n"),
        ("content/index.md", "---\ntitle: H\n---\nH\n"),
        ("content/wip/a.md", "---\ntitle: A\n---\nA\n"),
        ("content/.b.md", "---\ntitle: B\n---\nB\n"),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    for (query, glob) in [
        ("wip/a.md", "content/wip"),
        ("content/wip/a.md", "content/wip"),
    ] {
        let errors = site.explain(query).unwrap_err();
        assert!(
            matches!(&errors[0].kind, ErrorKind::Ignored { glob: g, .. } if g == glob),
            "{query}: {errors:?}"
        );
    }
    // The default no longer applies once `ignore` is set, so `.b.md` is a page.
    assert!(site.explain(".b.md").is_ok());
}

#[test]
fn a_failing_where_is_among_the_pages_errors() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[collections.w]\nfolders = [\"blog\"]\nwhere = \"page.weight * 2 > 6\"\n",
        ),
        ("content/blog/post.md", POST),
    ]);
    let ex = explain(&tmp, "blog/post.md");
    assert!(
        ex.errors
            .iter()
            .any(|e| e.to_string().contains("`where` of collection `w`")),
        "{:?}",
        ex.errors
    );
}

// ----- folder scripts -----

/// A site with a folder script at the top, one in `blog/`, and `content/blog/a.md`.
fn scripted(extra: &[(&'static str, &'static str)]) -> TempDir {
    let mut files = vec![
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        (
            "content/site.rhai",
            "let who = \"site\";\nfn label() { \"site\" }\nfn common() { 1 }\nprivate fn hidden() { 0 }\n",
        ),
        ("content/blog/_dir.toml", "\nscripts = [\"blog.rhai\"]\n"),
        (
            "content/blog/blog.rhai",
            "// blog helpers\nlet who = who + \"/blog\";\nfn label() { \"blog\" }\n",
        ),
        ("content/blog/a.md", POST),
    ];
    files.extend_from_slice(extra);
    site(&files)
}

fn folder_script(ex: &Explanation, name: &str) -> (String, Option<usize>, String) {
    match &entry(ex, name).source {
        Source::FolderScript {
            file,
            line,
            named_by,
        } => (
            file.display().to_string(),
            *line,
            named_by.display().to_string(),
        ),
        other => panic!("{name}: {other:?}"),
    }
}

#[test]
fn folder_scripts_are_listed_for_each_page() {
    let tmp = scripted(&[]);
    let ex = explain(&tmp, "blog/a.md");
    let root = tmp.path().display().to_string();
    let scripts: Vec<(String, String, String)> = ex
        .entries
        .iter()
        .filter(|e| e.name == "scripts")
        .map(|e| match &e.source {
            Source::FolderScript { file, named_by, .. } => (
                e.value.clone(),
                file.display().to_string().replace(&root, ""),
                named_by.display().to_string().replace(&root, ""),
            ),
            other => panic!("{other:?}"),
        })
        .collect();
    let row = |v: &str, f: &str, n: &str| (v.to_string(), f.to_string(), n.to_string());
    assert_eq!(
        scripts,
        [
            row("1 of 2", "/content/site.rhai", "/content/_dir.toml"),
            row(
                "2 of 2",
                "/content/blog/blog.rhai",
                "/content/blog/_dir.toml"
            ),
        ]
    );
    let about = explain(&scripted(&[("content/about.md", POST)]), "about.md");
    assert_eq!(
        about.entries.iter().filter(|e| e.name == "scripts").count(),
        1
    );
}

#[test]
fn a_variable_shows_the_script_that_set_it_last() {
    let tmp = scripted(&[]);
    let ex = explain(&tmp, "blog/a.md");
    assert_eq!(entry(&ex, "who").value, "\"site/blog\"");
    let (file, line, named_by) = folder_script(&ex, "who");
    assert!(
        file.ends_with("content/blog/blog.rhai") && named_by.ends_with("content/blog/_dir.toml")
    );
    assert_eq!(line, Some(2));

    let tmp = scripted(&[("content/blog/a.rhai", "\nlet who = \"page\";\n")]);
    let ex = explain(&tmp, "blog/a.md");
    assert_eq!(
        entry(&ex, "who").source,
        Source::Sidecar {
            file: tmp.path().join("content/blog/a.rhai"),
            line: Some(2)
        }
    );
}

#[test]
fn an_overridden_function_shows_the_winner() {
    let tmp = scripted(&[]);
    let ex = explain(&tmp, "blog/a.md");
    let (file, line, _) = folder_script(&ex, "label/0");
    assert!(file.ends_with("content/blog/blog.rhai"), "{file}");
    assert_eq!(line, Some(3));
    assert_eq!(ex.entries.iter().filter(|e| e.name == "label/0").count(), 1);
    let (file, line, _) = folder_script(&ex, "common/0");
    assert!(file.ends_with("content/site.rhai"), "{file}");
    assert_eq!(line, Some(3));
    assert_eq!(entry(&ex, "hidden/0").value, "() (private)");
    // A sidecar's function wins over both.
    let tmp = scripted(&[("content/blog/a.rhai", "fn label() { \"page\" }\n")]);
    let ex = explain(&tmp, "blog/a.md");
    assert!(matches!(
        &entry(&ex, "label/0").source,
        Source::Sidecar { line: Some(1), .. }
    ));
}

#[test]
fn a_later_private_function_leaves_the_earlier_public_one() {
    let tmp = scripted(&[("content/blog/a.rhai", "private fn common() { 2 }\n")]);
    let ex = explain(&tmp, "blog/a.md");
    assert_eq!(entry(&ex, "common/0").value, "()");
    assert!(matches!(
        &entry(&ex, "common/0").source,
        Source::FolderScript { .. }
    ));
}

#[test]
fn page_collections_is_computed() {
    let tmp = scripted(&[]);
    let ex = explain(&tmp, "blog/a.md");
    assert_eq!(entry(&ex, "page.collections").source, Source::Computed);
}

#[test]
fn extra_collections_are_listed() {
    let tmp = scripted(&[
        (
            "reuben.toml",
            "[collections.writing]\nfolders = [\"blog\", \"essays\"]\n",
        ),
        ("content/essays/e.md", POST),
    ]);
    let ex = explain(&tmp, "blog/a.md");
    let writing = entry(&ex, "collections.writing");
    assert_eq!(writing.value, "2 pages");
    assert_eq!(
        writing.source,
        Source::Collection {
            name: "writing".to_string()
        }
    );
}

#[test]
fn an_error_in_a_folder_script_is_shown() {
    let tmp = scripted(&[("content/blog/blog.rhai", "let = ;\n")]);
    let ex = explain(&tmp, "blog/a.md");
    assert!(
        ex.errors
            .iter()
            .any(|e| e.path.ends_with("content/blog/blog.rhai")),
        "{:?}",
        ex.errors
    );
}

#[test]
fn explaining_a_folder_script_names_its_dir_toml() {
    let tmp = scripted(&[
        (
            "content/notes/_dir.toml",
            "scripts = [\"../blog/blog.rhai\"]\n",
        ),
        ("content/notes/n.md", POST),
    ]);
    // Each page names the `_dir.toml` above it.
    for (page, dir) in [
        ("blog/a.md", "content/blog/_dir.toml"),
        ("notes/n.md", "content/notes/_dir.toml"),
    ] {
        let ex = explain(&tmp, page);
        let named: Vec<std::path::PathBuf> = ex
            .entries
            .iter()
            .filter_map(|e| match &e.source {
                Source::FolderScript { file, named_by, .. } if file.ends_with("blog/blog.rhai") => {
                    Some(named_by.clone())
                }
                _ => None,
            })
            .collect();
        assert!(
            !named.is_empty() && named.iter().all(|n| n.ends_with(dir)),
            "{page}: {named:?}"
        );
    }
    let site = Site::load(tmp.path()).unwrap();
    for query in ["content/blog/blog.rhai", "blog/blog.rhai"] {
        let errors = site.explain(query).unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            matches!(&errors[0].kind, ErrorKind::FolderScript { named_by, .. }
                if named_by == &["content/blog/_dir.toml", "content/notes/_dir.toml"]),
            "{errors:?}"
        );
        assert!(
            errors[0]
                .to_string()
                .contains("`content/blog/_dir.toml` and `content/notes/_dir.toml` name it,"),
            "{}",
            errors[0]
        );
    }
}

#[test]
fn explaining_a_broken_folder_script_shows_its_error_first() {
    let tmp = scripted(&[("content/blog/blog.rhai", "let w = ;\n")]);
    let errors = Site::load(tmp.path())
        .unwrap()
        .explain("blog/blog.rhai")
        .unwrap_err();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors[0].path.ends_with("content/blog/blog.rhai"),
        "{errors:?}"
    );
    assert!(
        matches!(&errors[1].kind, ErrorKind::FolderScript { .. }),
        "{errors:?}"
    );
}

#[test]
fn a_script_named_only_by_a_failed_list_is_still_a_folder_script() {
    let tmp = scripted(&[
        (
            "content/docs/_dir.toml",
            "scripts = [\"../s.rhai\", \"nope.rhai\"]\n",
        ),
        ("content/notes/_dir.toml", "scripts = [\"../s.rhai\"]\n"),
        ("content/s.rhai", "let s = 1;\n"),
        ("content/docs/d.md", POST),
        ("content/notes/n.md", POST),
    ]);
    let errors = Site::load(tmp.path())
        .unwrap()
        .explain("s.rhai")
        .unwrap_err();
    assert!(
        errors.iter().any(
            |e| matches!(&e.kind, ErrorKind::FolderScript { named_by, .. }
            if named_by == &["content/docs/_dir.toml", "content/notes/_dir.toml"])
        ),
        "{errors:?}"
    );
    let tmp = scripted(&[
        (
            "content/docs/_dir.toml",
            "scripts = [\"../s.rhai\", \"nope.rhai\"]\n",
        ),
        ("content/s.rhai", "let s = 1;\n"),
        ("content/docs/d.md", POST),
    ]);
    let errors = Site::load(tmp.path())
        .unwrap()
        .explain("s.rhai")
        .unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| matches!(&e.kind, ErrorKind::FolderScript { .. })),
        "{errors:?}"
    );
}

#[cfg(unix)]
#[test]
fn explaining_the_target_of_a_linked_folder_script_names_its_dir_toml() {
    let tmp = scripted(&[
        ("content/docs/_dir.toml", "scripts = [\"link.rhai\"]\n"),
        ("content/shared/x.rhai", "let x = 1;\n"),
        ("content/docs/d.md", POST),
    ]);
    std::os::unix::fs::symlink(
        tmp.path().join("content/shared/x.rhai"),
        tmp.path().join("content/docs/link.rhai"),
    )
    .unwrap();
    // Under a relative root only the real path shows the page path and the link's target are one file.
    let cwd = std::env::current_dir().unwrap();
    let up = "../".repeat(cwd.components().count() - 1);
    let root = std::path::PathBuf::from(up).join(tmp.path().strip_prefix("/").unwrap());
    let errors = Site::load(&root)
        .unwrap()
        .explain("shared/x.rhai")
        .unwrap_err();
    assert!(
        errors.iter().any(
            |e| matches!(&e.kind, ErrorKind::FolderScript { named_by, .. }
            if named_by == &["content/docs/_dir.toml"])
        ),
        "{errors:?}"
    );
}

#[test]
fn a_page_beneath_a_failing_script_still_lists_its_scripts() {
    for bad in ["let w = ;\n", "let w = page.nope.len();\n"] {
        let tmp = scripted(&[("content/blog/blog.rhai", bad)]);
        let ex = explain(&tmp, "blog/a.md");
        assert!(!ex.errors.is_empty(), "{bad}");
        let rows = ex.entries.iter().filter(|e| e.name == "scripts").count();
        assert_eq!(rows, 2, "{bad}: {:?}", ex.entries);
    }
}

#[test]
fn script_names_follow_what_blocks_get() {
    let tmp = scripted(&[
        (
            "content/blog/blog.rhai",
            "who = \"changed\";\nfn escape(s) { s }\nfn inner() { let deep = 1; deep }\nlet top = 1;\nif true { let nested = 2; }\n",
        ),
        ("content/blog/a.rhai", "let top = 2;\n"),
    ]);
    let ex = explain(&tmp, "blog/a.md");
    // A reassignment keeps the variable credited to the script that declared it.
    assert_eq!(entry(&ex, "who").value, "\"changed\"");
    assert!(folder_script(&ex, "who").0.ends_with("content/site.rhai"));
    // The sidecar's `top` shadows the folder script's.
    assert_eq!(entry(&ex, "top").value, "2");
    assert!(matches!(&entry(&ex, "top").source, Source::Sidecar { .. }));
    // Blocks get the helper, not the folder script's `escape`; locals stay out.
    for hidden in ["escape/1", "deep", "nested"] {
        assert!(
            !ex.entries.iter().any(|e| e.name == hidden),
            "{hidden}: {:?}",
            ex.entries
        );
    }
}

// ----- `generate` and `paginate` files and their pages -----

const TEAM_DATA: (&str, &str) = (
    "data/team.toml",
    "[alice]\nname = \"Alice\"\n\n[bob]\nname = \"Bob\"\n",
);

const MEMBER: &str = "---\ntitle: T\ngenerate:\n  from: data.team\n  address: /team/:slug/\n  title: name\n---\nmember\n";

fn made(label: &str, url: &str) -> MadePage {
    MadePage {
        label: label.into(),
        url: url.into(),
        draft: false,
    }
}

fn draft(label: &str, url: &str) -> MadePage {
    MadePage {
        draft: true,
        ..made(label, url)
    }
}

#[test]
fn the_home_page_url_never_finds_a_generator() {
    // `a/` sorts before `index.md`, and a generator's own route is empty.
    let tmp = site(&[
        TEAM_DATA,
        ("content/a/member.md", MEMBER),
        ("content/index.md", POST),
    ]);
    let ex = explain(&tmp, "/");
    assert_eq!(ex.page, tmp.path().join("content/index.md"));
    assert_eq!(ex.url, "/");
    assert_eq!(ex.made, None);
}

#[test]
fn a_generated_page_is_explained_by_its_url() {
    let tmp = site(&[TEAM_DATA, ("content/team/member.md", MEMBER)]);
    let ex = explain(&tmp, "/team/bob/");
    assert_eq!(ex.page, tmp.path().join("content/team/member.md"));
    assert_eq!(ex.url, "/team/bob/");
    assert_eq!(ex.made, None);
    assert_eq!(entry(&ex, "page.title").value, "\"Bob\"");
    assert!(ex.errors.is_empty(), "{:?}", ex.errors);
}

#[test]
fn a_generate_file_lists_its_pages_and_explains_the_first() {
    let tmp = site(&[TEAM_DATA, ("content/team/member.md", MEMBER)]);
    let ex = explain(&tmp, "content/team/member.md");
    assert_eq!(
        ex.made,
        Some(Made {
            kind: MadeKind::Generate,
            from: "data.team".into(),
            items: Some(2),
            pages: vec![made("alice", "/team/alice/"), made("bob", "/team/bob/")],
        })
    );
    assert_eq!(ex.page, tmp.path().join("content/team/member.md"));
    assert_eq!(ex.url, "/team/alice/");
    assert_eq!(entry(&ex, "page.title").value, "\"Alice\"");
    assert!(ex.errors.is_empty(), "{:?}", ex.errors);
}

#[test]
fn a_generate_file_with_no_items_is_explained_itself() {
    let tmp = site(&[
        ("data/team.toml", "# nobody yet\n"),
        (
            "content/team/member.md",
            "---\ntitle: T\ngenerate:\n  from: data.team\n  address: /team/:slug/\n  title: name\n---\n{{ item.name }}\n",
        ),
    ]);
    let ex = explain(&tmp, "team/member.md");
    assert_eq!(
        ex.made,
        Some(Made {
            kind: MadeKind::Generate,
            from: "data.team".into(),
            items: Some(0),
            pages: Vec::new(),
        })
    );
    assert_eq!(ex.url, "");
    assert_eq!(entry(&ex, "page.title").value, "\"T\"");
    // A generator is a pattern for pages, so it isn't rendered, and its body can't fail on the `item` it lacks.
    assert!(ex.errors.is_empty(), "{:?}", ex.errors);
}

fn blog(size: u32) -> Vec<(String, String)> {
    let mut files = vec![(
        "content/blog/index.md".to_string(),
        format!(
            "---\ntitle: Blog\npaginate:\n  from: collections.blog\n  size: {size}\n---\nlist\n"
        ),
    )];
    for (n, date) in ["2026-01-01", "2026-01-02", "2026-01-03"]
        .iter()
        .enumerate()
    {
        files.push((
            format!("content/blog/p{n}.md"),
            format!("---\ntitle: P{n}\ndate: {date}\n---\nBody.\n"),
        ));
    }
    files
}

fn site_owned(files: &[(String, String)]) -> TempDir {
    let borrowed: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    site(&borrowed)
}

#[test]
fn a_paginated_file_lists_its_pages_and_explains_page_1() {
    let tmp = site_owned(&blog(1));
    let ex = explain(&tmp, "content/blog/index.md");
    assert_eq!(
        ex.made,
        Some(Made {
            kind: MadeKind::Paginate,
            from: "collections.blog".into(),
            items: None,
            pages: vec![
                made("1", "/blog/"),
                made("2", "/blog/page/2/"),
                made("3", "/blog/page/3/"),
            ],
        })
    );
    assert_eq!(ex.url, "/blog/");
    assert!(ex.errors.is_empty(), "{:?}", ex.errors);

    // By its URL, page 1 is just a page.
    assert_eq!(explain(&tmp, "/blog/").made, None);
}

#[test]
fn a_numbered_page_is_explained_by_its_url() {
    let tmp = site_owned(&blog(1));
    let ex = explain(&tmp, "/blog/page/2/");
    assert_eq!(ex.page, tmp.path().join("content/blog/index.md"));
    assert_eq!(ex.url, "/blog/page/2/");
    assert_eq!(ex.made, None);
    assert!(ex.errors.is_empty(), "{:?}", ex.errors);
}

#[test]
fn an_item_error_is_shown_only_for_its_own_page_or_its_file() {
    let tmp = site(&[
        (
            "data/team.toml",
            "[alice]\nname = \"Alice\"\nn = 1\n\n[bob]\nname = \"Bob\"\nn = \"x\"\n\n[carol]\nn = 3\n",
        ),
        (
            "content/team/member.md",
            "---\ntitle: T\ngenerate:\n  from: data.team\n  address: /team/:slug/\n  title: name\n---\n{{ item.n * 2 }}\n",
        ),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    let shown = |ex: &Explanation| -> Vec<String> {
        ex.errors
            .iter()
            .map(|e| format!("{}{}", reuben_core::error::Item::from(&e.instance), e.kind))
            .collect()
    };
    let carol = |errors: &[String]| errors.iter().any(|e| e.contains("carol"));
    let bob = |errors: &[String]| errors.iter().any(|e| e.contains("Function not found: *"));

    // Carol has no `name`, so she has no page: her error is the file's, shown when the file is explained.
    let file = shown(&site.explain("content/team/member.md").unwrap());
    assert!(carol(&file), "{file:?}");
    assert!(!bob(&file), "{file:?}");

    let alice = shown(&site.explain("/team/alice/").unwrap());
    assert!(alice.is_empty(), "{alice:?}");

    // Bob's own page fails to render on his `n`.
    let bobs = shown(&site.explain("/team/bob/").unwrap());
    assert!(bob(&bobs), "{bobs:?}");
    assert!(!carol(&bobs), "{bobs:?}");
}

#[test]
fn a_draft_generated_page_is_explained_as_a_build_with_drafts_writes_it() {
    let tmp = site(&[
        (
            "content/team/member.md",
            "---\ntitle: T\ngenerate:\n  from: collections.blog\n  address: /team/:slug/\n---\n[{{ page.collection }}] {{ item.title }}\n",
        ),
        (
            "content/team/lead.md",
            "---\ntitle: Lead\ndraft: true\n---\nlead\n",
        ),
        ("content/blog/a.md", "---\ntitle: A\ndraft: true\n---\nA\n"),
        ("content/blog/b.md", "---\ntitle: B\n---\nB\n"),
    ]);
    let ex = explain(&tmp, "/team/a/");
    assert_eq!(entry(&ex, "page.collection").value, "\"team\"");
    // The `team` collection exists only through the draft `lead.md`, as in `reuben build --drafts`.
    assert_eq!(entry(&ex, "collections.team").value, "1 page");
    assert!(ex.errors.is_empty(), "{:?}", ex.errors);

    // A page in a build without drafts sees that build's collections.
    let ex = explain(&tmp, "/team/b/");
    assert_eq!(entry(&ex, "page.collection").value, "\"\"");
    assert!(ex.entries.iter().all(|e| e.name != "collections.team"));
}

#[test]
fn the_home_page_url_never_finds_a_generator_without_trailing_slashes() {
    let tmp = site(&[
        ("reuben.toml", "title = \"S\"\ntrailing_slash = false\n"),
        TEAM_DATA,
        ("content/a/member.md", MEMBER),
        ("content/index.md", POST),
    ]);
    let ex = explain(&tmp, "/");
    assert_eq!(ex.page, tmp.path().join("content/index.md"));
    assert_eq!(ex.made, None);
}

#[test]
fn a_generate_file_lists_its_pages_in_slug_order_and_counts_its_items() {
    let tmp = site(&[
        (
            "data/team.json",
            r#"[{"name": "Zed"}, {"name": "Amy"}, {"nick": "no name"}]"#,
        ),
        (
            "content/team/member.md",
            "---\ntitle: T\ngenerate:\n  from: data.team\n  address: /team/:slug/\n  slug: name\n  title: name\n---\nm\n",
        ),
    ]);
    let ex = explain(&tmp, "team/member.md");
    let made_by = ex.made.unwrap();
    assert_eq!(made_by.items, Some(3));
    assert_eq!(
        made_by.pages,
        vec![made("Amy", "/team/Amy/"), made("Zed", "/team/Zed/")]
    );
    assert_eq!(ex.url, "/team/Amy/");
}

#[test]
fn a_generate_file_marks_draft_pages_and_explains_the_first_a_build_writes() {
    let tmp = site(&[
        (
            "content/team/member.md",
            "---\ntitle: T\ngenerate:\n  from: collections.blog\n  address: /team/:slug/\n---\n{{ item.title }}\n",
        ),
        ("content/blog/a.md", "---\ntitle: A\ndraft: true\n---\nA\n"),
        ("content/blog/b.md", "---\ntitle: B\n---\nB\n"),
    ]);
    let ex = explain(&tmp, "content/team/member.md");
    let made_by = ex.made.as_ref().unwrap();
    assert_eq!(made_by.items, Some(2));
    assert_eq!(
        made_by.pages,
        vec![draft("a", "/team/a/"), made("b", "/team/b/")]
    );
    assert_eq!(ex.url, "/team/b/");
    assert_eq!(entry(&ex, "page.slug").value, "\"b\"");
}

#[test]
fn a_generate_file_whose_pages_are_all_drafts_explains_the_first() {
    let tmp = site(&[
        (
            "content/team/member.md",
            "---\ntitle: T\ngenerate:\n  from: collections.blog\n  address: /team/:slug/\n---\n{{ item.title }}\n",
        ),
        ("content/blog/a.md", "---\ntitle: A\ndraft: true\n---\nA\n"),
    ]);
    let ex = explain(&tmp, "content/team/member.md");
    assert_eq!(ex.made.unwrap().pages, vec![draft("a", "/team/a/")]);
    assert_eq!(ex.url, "/team/a/");
}

#[test]
fn a_paginated_file_marks_the_pages_only_drafts_fill() {
    let mut files = blog(1);
    files[3].1 = "---\ntitle: P2\ndate: 2026-01-03\ndraft: true\n---\nBody.\n".into();
    let tmp = site_owned(&files);
    let ex = explain(&tmp, "content/blog/index.md");
    assert_eq!(
        ex.made.unwrap().pages,
        vec![
            made("1", "/blog/"),
            made("2", "/blog/page/2/"),
            draft("3", "/blog/page/3/"),
        ]
    );
    assert_eq!(ex.url, "/blog/");
}

fn item_source(tmp: &TempDir, from: &str, file: &str) -> Source {
    Source::Item {
        from: from.into(),
        file: tmp.path().join(file),
    }
}

#[test]
fn a_data_map_item_is_shown_with_its_key_and_file() {
    let tmp = site(&[TEAM_DATA, ("content/team/member.md", MEMBER)]);
    let ex = explain(&tmp, "/team/bob/");
    let item = entry(&ex, "item");
    assert_eq!(item.value, "#{\"name\": \"Bob\"}");
    assert_eq!(
        item.source,
        item_source(&tmp, "data.team", "data/team.toml")
    );
    let key = entry(&ex, "item_key");
    assert_eq!(key.value, "\"bob\"");
    assert_eq!(key.source, item_source(&tmp, "data.team", "data/team.toml"));
    // `generate.title` sets the title from the item, over the generator's own `title`.
    let title = entry(&ex, "page.title");
    assert_eq!(title.value, "\"Bob\"");
    assert_eq!(
        title.source,
        item_source(&tmp, "item.name", "data/team.toml")
    );
    assert_eq!(
        ex.entries.iter().filter(|e| e.name == "page.title").count(),
        1
    );
    assert!(ex.entries.iter().all(|e| e.name != "pager"));
    assert!(ex.errors.is_empty(), "{:?}", ex.errors);
}

#[test]
fn an_array_item_is_shown_with_its_index() {
    let tmp = site(&[
        (
            "data/staff.json",
            "[{\"name\": \"ann\"}, {\"name\": \"ben\"}]",
        ),
        (
            "content/staff/member.md",
            "---\ntitle: T\ngenerate:\n  from: data.staff\n  address: /staff/:slug/\n  slug: name\n---\nx\n",
        ),
    ]);
    let ex = explain(&tmp, "/staff/ben/");
    assert_eq!(entry(&ex, "item").value, "#{\"name\": \"ben\"}");
    assert_eq!(
        entry(&ex, "item").source,
        item_source(&tmp, "data.staff", "data/staff.json")
    );
    assert_eq!(entry(&ex, "item_key").value, "1");
    // Without `generate.title`, the title is the generator's own.
    assert!(matches!(
        entry(&ex, "page.title").source,
        Source::FrontMatter { line: Some(2), .. }
    ));
}

#[test]
fn a_nested_data_path_names_the_file_its_first_key_comes_from() {
    let tmp = site(&[
        (
            "data/shop.toml",
            "[products.mug]\nname = \"Mug\"\nwhen = 2026-02-03\n",
        ),
        (
            "content/shop/product.md",
            "---\ntitle: T\ngenerate:\n  from: data.shop.products\n  address: /shop/:slug/\n  title: name\n  date: when\n---\nx\n",
        ),
    ]);
    let ex = explain(&tmp, "/shop/mug/");
    assert_eq!(
        entry(&ex, "item").source,
        item_source(&tmp, "data.shop.products", "data/shop.toml")
    );
    assert_eq!(
        entry(&ex, "page.title").source,
        item_source(&tmp, "item.name", "data/shop.toml")
    );
    assert_eq!(
        entry(&ex, "page.date").source,
        item_source(&tmp, "item.when", "data/shop.toml")
    );
    assert!(ex.errors.is_empty(), "{:?}", ex.errors);
}

#[test]
fn an_item_from_a_folder_of_data_files_names_its_own_file() {
    let tmp = site(&[
        ("data/team/alice.toml", "name = \"Alice\"\n"),
        ("data/team/bob.toml", "name = \"Bob\"\n"),
        ("content/team/member.md", MEMBER),
    ]);
    let ex = explain(&tmp, "/team/bob/");
    assert_eq!(
        entry(&ex, "item").source,
        item_source(&tmp, "data.team", "data/team/bob.toml")
    );
}

#[test]
fn a_data_script_item_names_the_script() {
    let tmp = site(&[
        ("data/team.rhai", "#{ alice: #{ name: \"Alice\" } }\n"),
        ("content/team/member.md", MEMBER),
    ]);
    let ex = explain(&tmp, "/team/alice/");
    assert_eq!(
        entry(&ex, "item").source,
        item_source(&tmp, "data.team", "data/team.rhai")
    );
    assert_eq!(
        entry(&ex, "page.title").source,
        item_source(&tmp, "item.name", "data/team.rhai")
    );
}

const MEMBERS: &str = "---\ntitle: T\ngenerate:\n  from: collections.blog\n  address: /cards/:slug/\n  title: title\n  date: date\n---\n{{ item.title }}\n";

#[test]
fn a_collection_members_item_names_the_member() {
    let tmp = site(&[
        ("content/cards/card.md", MEMBERS),
        (
            "content/blog/post.md",
            "---\ntitle: Post\ndate: 2026-01-02\n---\nBody.\n",
        ),
    ]);
    let ex = explain(&tmp, "/cards/post/");
    let item = entry(&ex, "item");
    assert_ne!(item.value, "()");
    assert_eq!(
        item.source,
        item_source(&tmp, "collections.blog", "content/blog/post.md")
    );
    assert_eq!(entry(&ex, "item_key").value, "\"blog/post.md\"");
    assert_eq!(
        entry(&ex, "page.title").source,
        item_source(&tmp, "item.title", "content/blog/post.md")
    );
    assert_eq!(
        entry(&ex, "page.date").source,
        item_source(&tmp, "item.date", "content/blog/post.md")
    );
    assert!(ex.errors.is_empty(), "{:?}", ex.errors);
}

#[test]
fn a_draft_members_page_shows_its_item() {
    let tmp = site(&[
        ("content/cards/card.md", MEMBERS),
        (
            "content/blog/a.md",
            "---\ntitle: A\ndate: 2026-01-02\ndraft: true\n---\nA\n",
        ),
        (
            "content/blog/b.md",
            "---\ntitle: B\ndate: 2026-01-03\n---\nB\n",
        ),
    ]);
    let ex = explain(&tmp, "/cards/a/");
    let item = entry(&ex, "item");
    // The draft's item is built, as `reuben build --drafts` builds it.
    assert_ne!(item.value, "()");
    assert_eq!(
        item.source,
        item_source(&tmp, "collections.blog", "content/blog/a.md")
    );
    assert_eq!(entry(&ex, "page.title").value, "\"A\"");
    assert!(ex.errors.is_empty(), "{:?}", ex.errors);
}

#[test]
fn a_paginated_page_shows_its_pager() {
    let tmp = site_owned(&blog(1));
    for url in ["/blog/", "/blog/page/2/"] {
        let ex = explain(&tmp, url);
        let pager = entry(&ex, "pager");
        assert_eq!(
            pager.source,
            Source::Pager {
                from: "collections.blog".into()
            }
        );
        assert!(pager.value.starts_with("#{"), "{}", pager.value);
        assert!(ex.entries.iter().all(|e| e.name != "item"));
    }
}

#[test]
fn a_sidecar_on_a_generated_or_paginated_page_keeps_its_names() {
    let sidecar = "let greeting = \"Hi\";\nfn hello() {\n    greeting\n}\n";
    let tmp = site(&[
        TEAM_DATA,
        ("content/team/member.md", MEMBER),
        ("content/team/member.rhai", sidecar),
    ]);
    let mut files = blog(1);
    files.push(("content/blog/index.rhai".into(), sidecar.into()));
    let paged = site_owned(&files);
    for (tmp, url, side) in [
        (&tmp, "/team/bob/", "content/team/member.rhai"),
        (&paged, "/blog/page/2/", "content/blog/index.rhai"),
    ] {
        let ex = explain(tmp, url);
        let file = tmp.path().join(side);
        assert_eq!(
            entry(&ex, "greeting").source,
            Source::Sidecar {
                file: file.clone(),
                line: Some(1)
            }
        );
        assert_eq!(
            entry(&ex, "hello/0").source,
            Source::Sidecar {
                file,
                line: Some(2)
            }
        );
        // The scope's own names are listed once, by where they come from.
        for name in ["item", "item_key", "pager", "page", "site", "data"] {
            assert!(
                ex.entries
                    .iter()
                    .all(|e| e.name != name || !matches!(e.source, Source::Sidecar { .. })),
                "{name}: {:?}",
                ex.entries
            );
        }
        assert!(ex.errors.is_empty(), "{:?}", ex.errors);
    }
}

#[test]
fn a_script_that_shadows_item_is_listed_once_as_the_scripts() {
    let tmp = site(&[
        TEAM_DATA,
        ("content/team/member.md", MEMBER),
        ("content/team/member.rhai", "let item = item.name;\n"),
    ]);
    let ex = explain(&tmp, "/team/alice/");
    let rows: Vec<&Entry> = ex.entries.iter().filter(|e| e.name == "item").collect();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].value, "\"Alice\"");
    assert!(matches!(rows[0].source, Source::Sidecar { .. }), "{rows:?}");
    // `item_key` isn't shadowed, so it keeps its row.
    assert!(matches!(entry(&ex, "item_key").source, Source::Item { .. }));
}

#[test]
fn a_members_title_from_its_folder_is_credited_to_its_dir_toml() {
    let tmp = site(&[
        ("content/cards/card.md", MEMBERS),
        ("content/blog/_dir.toml", "title = \"From the folder\"\n"),
        (
            "content/blog/post.md",
            "---\ndate: 2026-01-02\n---\nBody.\n",
        ),
    ]);
    let ex = explain(&tmp, "/cards/post/");
    assert_eq!(entry(&ex, "page.title").value, "\"From the folder\"");
    assert_eq!(
        entry(&ex, "page.title").source,
        item_source(&tmp, "item.title", "content/blog/_dir.toml")
    );
    assert_eq!(
        entry(&ex, "page.date").source,
        item_source(&tmp, "item.date", "content/blog/post.md")
    );
}

#[test]
fn generate_title_and_date_win_over_front_matter_and_dir_toml() {
    let tmp = site(&[
        (
            "data/team.toml",
            "[alice]\nname = \"Alice\"\njoined = 2026-03-04\n",
        ),
        ("content/team/_dir.toml", "title = \"Folder\"\n"),
        (
            "content/team/member.md",
            "---\ndate: 2026-01-01\ngenerate:\n  from: data.team\n  address: /team/:slug/\n  title: name\n  date: joined\n---\nm\n",
        ),
    ]);
    let ex = explain(&tmp, "/team/alice/");
    assert_eq!(entry(&ex, "page.title").value, "\"Alice\"");
    assert_eq!(entry(&ex, "page.date").value, "\"2026-03-04\"");
    for (key, field) in [("page.title", "item.name"), ("page.date", "item.joined")] {
        let rows: Vec<&Entry> = ex.entries.iter().filter(|e| e.name == key).collect();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].source, item_source(&tmp, field, "data/team.toml"));
    }
}

#[test]
fn a_folder_script_on_a_generated_page_keeps_its_names() {
    let tmp = site(&[
        TEAM_DATA,
        ("content/team/_dir.toml", "scripts = [\"team.rhai\"]\n"),
        ("content/team/team.rhai", "let crew = \"team\";\n"),
        ("content/team/member.md", MEMBER),
    ]);
    let ex = explain(&tmp, "/team/alice/");
    assert_eq!(entry(&ex, "crew").value, "\"team\"");
    assert!(matches!(
        entry(&ex, "crew").source,
        Source::FolderScript { .. }
    ));
    assert!(matches!(entry(&ex, "item").source, Source::Item { .. }));
}

#[test]
fn a_nested_data_script_item_names_the_script() {
    let tmp = site(&[
        ("data/shop/products.rhai", "#{ mug: #{ name: \"Mug\" } }\n"),
        (
            "content/shop/product.md",
            "---\ntitle: T\ngenerate:\n  from: data.shop.products\n  address: /shop/:slug/\n  title: name\n---\nm\n",
        ),
    ]);
    let ex = explain(&tmp, "/shop/mug/");
    assert_eq!(
        entry(&ex, "item").source,
        item_source(&tmp, "data.shop.products", "data/shop/products.rhai")
    );
}

#[test]
fn a_page_paginated_over_data_shows_its_pager() {
    let tmp = site(&[
        ("data/links.toml", "list = [\"a\", \"b\", \"c\"]\n"),
        (
            "content/links.md",
            "---\ntitle: Links\npaginate:\n  from: data.links.list\n  size: 2\n---\nl\n",
        ),
    ]);
    let ex = explain(&tmp, "/links/page/2/");
    assert_eq!(
        entry(&ex, "pager").source,
        Source::Pager {
            from: "data.links.list".into()
        }
    );
}

#[test]
fn a_pages_terms_are_computed() {
    let tmp = site(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        (
            "content/blog/post.md",
            "---\ntitle: Hello\ntags: [X]\n---\nBody.\n",
        ),
    ]);
    let ex = explain(&tmp, "blog/post.md");
    let terms = entry(&ex, "page.terms");
    assert_eq!(
        (terms.value.as_str(), &terms.source),
        (
            "#{\"tags\": [#{\"name\": \"X\", \"slug\": \"x\", \"url\": \"\"}]}",
            &Source::Computed
        )
    );
    // The field itself is the page's own, as written.
    let tags = entry(&ex, "page.tags");
    assert!(
        matches!(tags.source, Source::FrontMatter { .. }),
        "{tags:?}"
    );
}

/// Posts tagged `X`, a page per tag and an index of tags split one to a page.
fn term_site() -> TempDir {
    site(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        (
            "content/blog/a.md",
            "---\ntitle: A\ntags: [X, Y]\n---\nBody.\n",
        ),
        (
            "content/tags/term.md",
            "---\ntitle: Tag\ngenerate: {from: taxonomies.tags, address: /tags/:slug/, title: name}\n---\n{{ item.count }}\n",
        ),
        (
            "content/tags/all.md",
            "---\ntitle: All\npaginate: {from: taxonomies.tags, size: 1}\n---\n{{ pager.items.len() }}\n",
        ),
    ])
}

#[test]
fn a_term_pages_item_is_its_term() {
    let tmp = term_site();
    let ex = explain(&tmp, "/tags/x/");
    let item = entry(&ex, "item");
    // `name`, `slug`, `url`, `count` and `pages`, too long to show whole.
    assert_eq!(item.value, "#{5 keys}");
    assert_eq!(item.source, item_source(&tmp, "taxonomies.tags", "content"));
    assert_eq!(entry(&ex, "item_key").value, "\"x\"");
    assert!(ex.errors.is_empty(), "{:?}", ex.errors);
}

#[test]
fn a_page_paginated_over_a_taxonomy_shows_its_terms_in_its_pager() {
    let tmp = term_site();
    for (url, slug) in [("/tags/all/", "x"), ("/tags/all/page/2/", "y")] {
        let ex = explain(&tmp, url);
        let pager = entry(&ex, "pager");
        assert_eq!(
            pager.source,
            Source::Pager {
                from: "taxonomies.tags".into()
            }
        );
        assert_eq!(pager.value, "#{10 keys}");
        let page = entry(&ex, "page.url");
        assert!(page.value.contains("/tags/all/"), "{slug}: {}", page.value);
        assert!(ex.errors.is_empty(), "{:?}", ex.errors);
    }
}
