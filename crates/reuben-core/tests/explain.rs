use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::ErrorKind;
use reuben_core::explain::{Entry, Explanation, Source};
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
