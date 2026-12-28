use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::site::{BuildOptions, Failure, Site};

fn build(drafts: bool) -> (TempDir, String) {
    let tmp = TempDir::new().unwrap();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sites/collections");
    tmp.copy_from(src, &["**"]).unwrap();
    let site = Site::load(tmp.path()).unwrap();
    site.build(&BuildOptions {
        drafts,
        out: tmp.path().join("dist"),
        jobs: None,
    })
    .unwrap();
    let html = fs::read_to_string(tmp.path().join("dist/index.html")).unwrap();
    (tmp, html)
}

#[test]
fn collections_sort_rename_and_exclude_drafts() {
    let (_tmp, html) = build(false);
    assert!(html.contains("BAC|3|"), "{html}");
}

#[test]
fn tree_has_dirs_and_leaves() {
    let (_tmp, html) = build(false);
    assert!(html.contains("|StyleZ|"), "{html}");
}

#[test]
fn array_sort_by_ascending() {
    let (_tmp, html) = build(false);
    assert!(html.contains("|ZStyleGuideVoice"), "{html}");
}

#[test]
fn collection_default_layout_applies() {
    let (tmp, _) = build(false);
    let html = fs::read_to_string(tmp.path().join("dist/posts/a/index.html")).unwrap();
    assert!(html.contains("<article>"), "{html}");
}

#[test]
fn drafts_flag_adds_drafts_to_collections() {
    let (_tmp, html) = build(true);
    assert!(html.contains("DBAC|4|"), "{html}");
}

fn build_with_page(body: &str) -> Failure {
    let tmp = TempDir::new().unwrap();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sites/collections");
    tmp.copy_from(src, &["**"]).unwrap();
    tmp.child("content/bad.md").write_str(body).unwrap();
    let site = Site::load(tmp.path()).unwrap();
    site.build(&BuildOptions {
        drafts: false,
        out: tmp.path().join("dist"),
        jobs: None,
    })
    .unwrap_err()
}

#[test]
fn error_in_map_closure_names_page_and_line() {
    let errs = build_with_page(
        "---\ntitle: Bad\n---\n\nintro\n\n{{ collections.blog.map(|p| p.nope.x) }}\n",
    );
    let e = errs.iter().find(|e| e.path.ends_with("bad.md")).unwrap();
    let reuben_core::ErrorKind::Script(s) = &e.kind else {
        panic!("{e:?}")
    };
    assert_eq!(s.location.unwrap().line, 7, "{s:?}");
}

#[test]
fn array_sort_by_helper_orders_filtered_collection() {
    let tmp = TempDir::new().unwrap();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sites/collections");
    tmp.copy_from(src, &["**"]).unwrap();
    tmp.child("content/sorted.md")
        .write_str("---\ntitle: S\n---\n{{ collections.blog.filter(|p| true).sort_by(\"date\").map(|p| p.title) }}|{{ [#{d: 2, path: \"b\"}, #{d: 1, path: \"a\"}].sort_by(\"d\").map(|p| p.path) }}\n")
        .unwrap();
    let site = Site::load(tmp.path()).unwrap();
    site.build(&BuildOptions {
        drafts: false,
        out: tmp.path().join("dist"),
        jobs: None,
    })
    .unwrap();
    let html = fs::read_to_string(tmp.path().join("dist/sorted/index.html")).unwrap();
    assert!(html.contains("ABC|ab"), "{html}");
}

/// The errors of a build of a site with two collections named alike and a member page whose block fails, with or
/// without a script that names `collections`.
fn duplicate_name_errors(names_collections: bool) -> Vec<String> {
    let tmp = TempDir::new().unwrap();
    tmp.child("reuben.toml")
        .write_str("[collections.a]\nname = \"same\"\n[collections.b]\nname = \"same\"\n")
        .unwrap();
    tmp.child("content/a/x.md")
        .write_str("---\ntitle: X\n---\n{{ nope( }}\n")
        .unwrap();
    tmp.child("content/b/y.md")
        .write_str("---\ntitle: Y\n---\ny\n")
        .unwrap();
    if names_collections {
        tmp.child("layouts/unused.html")
            .write_str("{{ collections.len() }}")
            .unwrap();
    }
    let failure = Site::load(tmp.path())
        .unwrap()
        .build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap_err();
    let root = tmp.path().to_string_lossy().into_owned();
    failure
        .errors
        .iter()
        .map(|e| e.to_string().replace(&root, ""))
        .collect()
}

#[test]
fn duplicate_collection_names_are_reported_once_whether_or_not_a_script_reads_collections() {
    for names_collections in [false, true] {
        let errors = duplicate_name_errors(names_collections);
        let duplicates = errors
            .iter()
            .filter(|e| e.contains("two collections are named \"same\""))
            .count();
        assert_eq!(duplicates, 1, "{names_collections}: {errors:?}");
        let page = errors.iter().filter(|e| e.contains("a/x.md")).count();
        assert_eq!(page, 1, "{names_collections}: {errors:?}");
    }
    assert_eq!(duplicate_name_errors(false), duplicate_name_errors(true));
}

fn load_site(files: &[(&str, &str)]) -> (TempDir, Site) {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    let site = Site::load(tmp.path()).unwrap();
    (tmp, site)
}

fn md(title: &str) -> String {
    format!("---\ntitle: {title}\n---\nx\n")
}

fn load_messages(tmp: &TempDir, site: &Site) -> Vec<String> {
    site.load_errors
        .iter()
        .map(|e| {
            format!(
                "{}: {e}",
                e.path.strip_prefix(tmp.path()).unwrap_or(&e.path).display()
            )
        })
        .collect()
}

#[test]
fn every_top_folder_is_a_collection() {
    let (_tmp, site) = load_site(&[
        ("content/blog/a.md", &md("A")),
        ("content/docs/b.md", &md("B")),
        ("content/index.md", &md("H")),
    ]);
    let keys: Vec<(&str, bool)> = site
        .collections
        .iter()
        .map(|d| (d.key.as_str(), d.configured))
        .collect();
    assert_eq!(keys, [("blog", false), ("docs", false)]);
    assert_eq!(
        site.collections.get("blog").unwrap().folders,
        [Path::new("blog")]
    );
}

#[test]
fn an_entry_for_a_top_folder_configures_it() {
    let (_tmp, site) = load_site(&[
        (
            "reuben.toml",
            "[collections.blog]\nname = \"posts\"\nsort = \"-date\"\nexclude = [\"blog/archived\"]\n",
        ),
        ("content/blog/a.md", &md("A")),
        ("content/blog/archived/b.md", &md("B")),
    ]);
    assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
    let blog = site.collections.get("blog").unwrap();
    assert!(blog.configured);
    assert_eq!((blog.name.as_str(), blog.sort.as_str()), ("posts", "-date"));
    assert_eq!(blog.folders, [Path::new("blog")]);
    assert_eq!(blog.exclude, [Path::new("blog/archived")]);
}

#[test]
fn an_extra_entry_spans_its_folders() {
    let (_tmp, site) = load_site(&[
        (
            "reuben.toml",
            "[collections.writing]\nfolders = [\"blog\", \"./essays/\"]\n",
        ),
        ("content/blog/a.md", &md("A")),
        ("content/essays/b.md", &md("B")),
    ]);
    assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
    let writing = site.collections.get("writing").unwrap();
    assert_eq!(writing.folders, [Path::new("blog"), Path::new("essays")]);
    assert!(site.collections.get("blog").is_some() && site.collections.get("essays").is_some());
}

#[test]
fn a_stale_entry_fails_the_build() {
    let (tmp, site) = load_site(&[
        ("reuben.toml", "[collections.typo]\nsort = \"date\"\n"),
        ("content/blog/a.md", &md("A")),
    ]);
    let errors = load_messages(&tmp, &site);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(errors[0].starts_with("reuben.toml: "), "{errors:#?}");
    assert!(
        errors[0].contains("`[collections.typo]` isn't a folder under content/; add `folders`"),
        "{errors:#?}"
    );
}

#[test]
fn an_extra_with_layout_is_an_error() {
    let (tmp, site) = load_site(&[
        (
            "reuben.toml",
            "[collections.writing]\nfolders = [\"blog\"]\nlayout = \"x.html\"\n",
        ),
        ("content/blog/a.md", &md("A")),
    ]);
    let errors = load_messages(&tmp, &site);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].contains("collections.writing.layout"),
        "{errors:#?}"
    );
    // Beside a missing `folders` too.
    let (tmp, site) = load_site(&[
        ("reuben.toml", "[collections.u]\nlayout = \"x.html\"\n"),
        ("content/blog/a.md", &md("A")),
    ]);
    let errors = load_messages(&tmp, &site);
    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert!(
        errors.iter().any(|e| e.contains("collections.u.layout")),
        "{errors:#?}"
    );
}

#[test]
fn missing_folders_and_excludes_are_all_reported() {
    let (tmp, site) = load_site(&[
        (
            "reuben.toml",
            "[collections.w]\nfolders = [\"blog\", \"nope\"]\nexclude = [\"blog/gone\", \"docs/x\"]\n",
        ),
        ("content/blog/a.md", &md("A")),
        ("content/docs/x/b.md", &md("B")),
    ]);
    let errors = load_messages(&tmp, &site);
    assert_eq!(errors.len(), 3, "{errors:#?}");
    assert!(errors.iter().any(|e| e.contains("`nope`")), "{errors:#?}");
    assert!(
        errors.iter().any(|e| e.contains("`blog/gone`")),
        "{errors:#?}"
    );
    assert!(
        errors
            .iter()
            .any(|e| e.contains("`docs/x`") && e.contains("inside")),
        "{errors:#?}"
    );
}

#[test]
fn exclude_equal_to_a_folder_is_an_error() {
    let (tmp, site) = load_site(&[
        (
            "reuben.toml",
            "[collections.w]\nfolders = [\"blog\", \"docs\"]\nexclude = [\"docs\"]\n",
        ),
        ("content/blog/a.md", &md("A")),
        ("content/docs/b.md", &md("B")),
    ]);
    let errors = load_messages(&tmp, &site);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].contains("leaves out the whole folder"),
        "{errors:#?}"
    );
}

#[test]
fn nested_folders_in_one_list_are_an_error() {
    let (tmp, site) = load_site(&[
        (
            "reuben.toml",
            "[collections.w]\nfolders = [\"docs\", \"docs/guides\"]\n",
        ),
        ("content/docs/guides/a.md", &md("A")),
    ]);
    let errors = load_messages(&tmp, &site);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].contains("`docs/guides`") && errors[0].contains("inside `docs`"),
        "{errors:#?}"
    );
}

#[test]
fn an_ignored_folder_counts_as_missing() {
    let (tmp, site) = load_site(&[
        (
            "reuben.toml",
            "ignore = [\"content/blog/archived\"]\n[collections.blog]\nexclude = [\"blog/archived\"]\n",
        ),
        ("content/blog/a.md", &md("A")),
        ("content/blog/archived/b.md", &md("B")),
    ]);
    let errors = load_messages(&tmp, &site);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].contains("content/blog/archived") && errors[0].contains("`ignore`"),
        "{errors:#?}"
    );
}

#[test]
fn collection_errors_from_an_environment_blame_its_file() {
    let tmp = TempDir::new().unwrap();
    tmp.child("reuben.toml").write_str("").unwrap();
    tmp.child("reuben.prod.toml")
        .write_str("[collections.w]\nfolders = [\"nope\"]\n")
        .unwrap();
    tmp.child("content/blog/a.md").write_str(&md("A")).unwrap();
    let site = Site::load_with(
        tmp.path(),
        &reuben_core::site::LoadOptions {
            envs: vec!["prod".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let errors = load_messages(&tmp, &site);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(errors[0].starts_with("reuben.prod.toml: "), "{errors:#?}");
}

#[test]
fn a_top_folder_with_no_page_still_counts() {
    let tmp = TempDir::new().unwrap();
    tmp.child("content/blog/.gitkeep").write_str("").unwrap();
    tmp.child("content/notes").create_dir_all().unwrap();
    tmp.child("content/docs/a.md").write_str(&md("A")).unwrap();
    tmp.child("content/docs/prev/b.md")
        .write_str(&md("B"))
        .unwrap();
    tmp.child("reuben.toml").write_str("ignore = [\"content/docs/prev/*.md\", \"content/**/.*\"]\n[collections.blog]\nsort = \"title\"\n[collections.notes]\nsort = \"title\"\n[collections.w]\nfolders = [\"docs\"]\nexclude = [\"docs/prev\"]\n").unwrap();
    let site = Site::load(tmp.path()).unwrap();
    assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
    assert!(site.collections.get("blog").is_some() && site.collections.get("notes").is_some());
}

#[test]
fn a_missing_folder_hides_the_excludes_under_it() {
    let (tmp, site) = load_site(&[
        (
            "reuben.toml",
            "[collections.w]\nfolders = [\"nope\", \"blog\"]\nexclude = [\"nope/x\", \"blog/gone\"]\n",
        ),
        ("content/blog/a.md", &md("A")),
    ]);
    let errors = load_messages(&tmp, &site);
    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert!(errors.iter().any(|e| e.contains("`nope`")), "{errors:#?}");
    assert!(
        errors.iter().any(|e| e.contains("`blog/gone`")),
        "{errors:#?}"
    );
}

#[test]
fn an_entry_for_an_ignored_folder_names_the_glob() {
    let (tmp, site) = load_site(&[
        (
            "reuben.toml",
            "ignore = [\"content/blog\"]\n[collections.blog]\nsort = \"title\"\n",
        ),
        ("content/blog/a.md", &md("A")),
    ]);
    let errors = load_messages(&tmp, &site);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].contains("`content/blog`") && errors[0].contains("`ignore`"),
        "{errors:#?}"
    );
}

#[test]
fn an_included_entry_is_named_as_its_file_writes_it() {
    let (tmp, site) = load_site(&[
        (
            "reuben.toml",
            "[collections]\nmore = { include = \"m.toml\" }\n",
        ),
        ("m.toml", "sort = \"date\"\n"),
        ("content/blog/a.md", &md("A")),
    ]);
    let errors = load_messages(&tmp, &site);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(errors[0].starts_with("m.toml: "), "{errors:#?}");
    assert!(
        !errors[0].contains("[collections.more]") && errors[0].contains("`more`"),
        "{errors:#?}"
    );
}

#[test]
fn a_key_that_needs_quotes_is_shown_quoted() {
    let (tmp, site) = load_site(&[
        (
            "reuben.toml",
            "[collections.\"x y\"]\nfolders = [\"gone\"]\n",
        ),
        ("content/blog/a.md", &md("A")),
    ]);
    let errors = load_messages(&tmp, &site);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].contains("`collections.\"x y\".folders`"),
        "{errors:#?}"
    );
}

/// Builds `files` and returns `dist/index.html`.
fn home(files: &[(&str, &str)], body: &str) -> String {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp.child("content/index.md")
        .write_str(&format!("---\ntitle: Home\n---\n{body}\n"))
        .unwrap();
    let site = Site::load(tmp.path()).unwrap();
    assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
    site.build(&BuildOptions {
        drafts: false,
        out: tmp.path().join("dist"),
        jobs: None,
    })
    .unwrap();
    fs::read_to_string(tmp.path().join("dist/index.html")).unwrap()
}

fn weighted(title: &str, weight: i64) -> String {
    format!("---\ntitle: {title}\nweight: {weight}\n---\nx\n")
}

const WRITING: &str = "[collections.writing]\nfolders = [\"blog\", \"essays\"]\nexclude = [\"blog/archived\"]\nsort = \"-weight\"\n";

fn writing_site() -> Vec<(&'static str, String)> {
    vec![
        ("reuben.toml", WRITING.to_string()),
        ("content/blog/a.md", weighted("A", 1)),
        ("content/blog/b.md", weighted("B", 4)),
        ("content/blog/archived/c.md", weighted("C", 9)),
        ("content/essays/index.md", weighted("Essays", 2)),
        ("content/essays/d.md", weighted("D", 3)),
        ("content/docs/e.md", weighted("E", 5)),
    ]
}

fn writing_home(body: &str) -> String {
    let files = writing_site();
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    home(&refs, body)
}

#[test]
fn an_extra_collection_spans_folders() {
    let html = writing_home("[{{ collections.writing.map(|p| p.path + \",\") }}]");
    assert!(
        html.contains("[blog/b.md,essays/d.md,essays/index.md,blog/a.md,]"),
        "{html}"
    );
}

#[test]
fn automatic_collections_stay() {
    let html = writing_home(
        "[{{ collections.blog.map(|p| p.path + \",\") }}]{{ \"essays\" in collections }}{{ \"docs\" in collections }}",
    );
    assert!(
        html.contains("[blog/a.md,blog/archived/c.md,blog/b.md,]truetrue"),
        "{html}"
    );
}

#[test]
fn a_page_lists_every_collection_it_is_in() {
    let html = writing_home(
        "{{ let all = collections.blog.pages + collections.docs.pages; all.map(|p| p.path + \"=\" + p.collections.reduce(|s, c| s + c + \"+\", \"\") + \";\") }}|{{ page.collections.len() }}",
    );
    for want in [
        "blog/a.md=blog+writing+;",
        "blog/archived/c.md=blog+;",
        "docs/e.md=docs+;",
    ] {
        assert!(html.contains(want), "{want}: {html}");
    }
    assert!(html.contains("|0"), "{html}");
}

#[test]
fn an_exclude_leaves_the_folder_out_of_its_own_collection() {
    let html = home(
        &[
            (
                "reuben.toml",
                "[collections.blog]\nexclude = [\"blog/archived\"]\n",
            ),
            ("content/blog/a.md", &md("A")),
            ("content/blog/archived/c.md", &md("C")),
        ],
        "{{ collections.blog.map(|p| p.path) }}",
    );
    assert!(html.contains("blog/a.md"), "{html}");
    assert!(!html.contains("archived"), "{html}");
}

#[test]
fn an_excluded_page_still_names_its_collection() {
    let tmp = TempDir::new().unwrap();
    for (path, text) in [
        (
            "reuben.toml",
            "[collections.blog]\nexclude = [\"blog/archived\"]\n".to_string(),
        ),
        ("content/blog/a.md", md("A")),
        (
            "content/blog/archived/c.md",
            "---\ntitle: C\n---\n[{{ page.collection }}|{{ page.collections.len() }}]\n"
                .to_string(),
        ),
    ] {
        tmp.child(path).write_str(&text).unwrap();
    }
    let site = Site::load(tmp.path()).unwrap();
    site.build(&BuildOptions {
        drafts: false,
        out: tmp.path().join("dist"),
        jobs: None,
    })
    .unwrap();
    let html = fs::read_to_string(tmp.path().join("dist/blog/archived/c/index.html")).unwrap();
    assert!(html.contains("[blog|0]"), "{html}");
}

#[test]
fn a_tree_over_two_folders_has_a_child_each() {
    let html = writing_home(
        "{{ let t = collections.writing.tree; t.title + \"|\" + t.is_dir + \"|\" + t.path + \"|\" + t.children.reduce(|s, n| s + n.title + \",\", \"\") }}",
    );
    assert!(html.contains("writing|true||blog,Essays,"), "{html}");
}

#[test]
fn a_single_folder_extra_has_the_folders_tree() {
    let html = home(
        &[
            (
                "reuben.toml",
                "[collections.guides]\nfolders = [\"docs\"]\n",
            ),
            ("content/docs/index.md", &md("Docs")),
            ("content/docs/a.md", &md("A")),
        ],
        "[{{ collections.guides.tree.title }}|{{ collections.guides.tree.children.map(|n| n.title) }}]",
    );
    assert!(html.contains("[Docs|A]"), "{html}");
}

#[test]
fn nested_folder_collection() {
    let html = home(
        &[
            (
                "reuben.toml",
                "[collections.past]\nfolders = [\"blog/archived\"]\n",
            ),
            ("content/blog/a.md", &md("A")),
            ("content/blog/archived/c.md", &md("C")),
        ],
        "[{{ collections.past.map(|p| p.path) }}]",
    );
    assert!(html.contains("[blog/archived/c.md]"), "{html}");
}

#[test]
fn a_configured_collection_of_drafts_is_empty() {
    let html = home(
        &[
            ("reuben.toml", "[collections.notes]\nsort = \"date\"\n"),
            ("content/notes/a.md", "---\ntitle: A\ndraft: true\n---\nx\n"),
            ("content/tips/a.md", "---\ntitle: A\ndraft: true\n---\nx\n"),
        ],
        "[{{ collections.notes.len() }}|{{ \"tips\" in collections }}]",
    );
    assert!(html.contains("[0|false]"), "{html}");
}

#[test]
fn a_page_field_named_collections_is_replaced() {
    let html = home(
        &[(
            "content/blog/a.md",
            "---\ntitle: A\ncollections: [x, y]\n---\nx\n",
        )],
        "[{{ collections.blog.map(|p| p.collections.len()) }}]",
    );
    assert!(html.contains("[1]"), "{html}");
}

#[test]
fn layout_follows_the_top_folder() {
    let tmp = TempDir::new().unwrap();
    for (path, text) in [
        (
            "reuben.toml",
            "[collections.blog]\nfolders = [\"news\"]\nlayout = \"post\"\n".to_string(),
        ),
        ("content/blog/a.md", md("A")),
        ("content/news/b.md", md("B")),
        (
            "layouts/post.html",
            "<article>{{ content }}</article>".to_string(),
        ),
    ] {
        tmp.child(path).write_str(&text).unwrap();
    }
    let site = Site::load(tmp.path()).unwrap();
    assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
    site.build(&BuildOptions {
        drafts: false,
        out: tmp.path().join("dist"),
        jobs: None,
    })
    .unwrap();
    let html = fs::read_to_string(tmp.path().join("dist/blog/a/index.html")).unwrap();
    assert!(html.contains("<article>"), "{html}");
}

#[test]
fn two_extras_with_one_name_are_an_error_even_when_empty() {
    let tmp = TempDir::new().unwrap();
    tmp.child("reuben.toml")
        .write_str("[collections.a]\nfolders = [\"blog\"]\nname = \"x\"\n[collections.b]\nfolders = [\"blog\"]\nname = \"x\"\n")
        .unwrap();
    tmp.child("content/blog/a.md")
        .write_str("---\ntitle: A\ndraft: true\n---\nx\n")
        .unwrap();
    let site = Site::load(tmp.path()).unwrap();
    let err = site
        .build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("two collections are named \\\"x\\\""),
        "{err:?}"
    );
}

#[test]
fn a_clash_is_reported_beside_an_entry_that_fails() {
    let (tmp, site) = load_site(&[
        (
            "reuben.toml",
            "[collections.a]\nname = \"x\"\nfolders = [\"nope\"]\n[collections.b]\nname = \"x\"\nfolders = [\"blog\"]\n",
        ),
        ("content/blog/a.md", &md("A")),
    ]);
    let messages = load_messages(&tmp, &site);
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(
        messages.iter().any(|m| m.contains("`nope`")),
        "{messages:?}"
    );
    assert!(
        messages.iter().any(|m| m.contains(
            "two collections are named \"x\": `[collections.a]` and `[collections.b]`; give one another `name`"
        )),
        "{messages:?}"
    );
}

#[test]
fn a_clash_is_reported_beside_a_config_error() {
    let tmp = TempDir::new().unwrap();
    tmp.child("reuben.toml")
        .write_str("[collections.a]\nname = \"x\"\nsort = 3\nfolders = [\"blog\"]\n[collections.b]\nname = \"x\"\nfolders = [\"blog\"]\n")
        .unwrap();
    tmp.child("content/blog/a.md").write_str(&md("A")).unwrap();
    let root = format!("{}/", tmp.path().display());
    let messages: Vec<String> = Site::load(tmp.path())
        .unwrap_err()
        .iter()
        .map(|e| e.to_string().replace(&root, ""))
        .collect();
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(messages.iter().any(|m| m.contains("sort")), "{messages:?}");
    assert!(
        messages.iter().any(|m| m
            == "reuben.toml: config: two collections are named \"x\": \
            `[collections.a]` and `[collections.b]`; give one another `name`"),
        "{messages:?}"
    );
}

#[test]
fn a_clash_with_a_folder_is_named_by_the_build() {
    let tmp = TempDir::new().unwrap();
    tmp.child("reuben.toml")
        .write_str("[collections.writing]\nname = \"blog\"\nfolders = [\"essays\"]\n")
        .unwrap();
    tmp.child("content/blog/a.md").write_str(&md("A")).unwrap();
    tmp.child("content/essays/b.md")
        .write_str(&md("B"))
        .unwrap();
    let err = Site::load(tmp.path())
        .unwrap()
        .build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap_err();
    let text = format!("{err:?}");
    assert_eq!(
        text.matches("two collections are named").count(),
        1,
        "{text}"
    );
    assert!(
        text.contains("the folder `content/blog` and `[collections.writing]`"),
        "{text}"
    );
}

#[test]
fn a_clash_blames_the_file_that_sets_the_name() {
    let tmp = TempDir::new().unwrap();
    tmp.child("reuben.toml")
        .write_str("[collections.a]\nsort = \"title\"\n")
        .unwrap();
    tmp.child("reuben.prod.toml")
        .write_str("[collections.b]\nname = \"a\"\nfolders = [\"essays\"]\n")
        .unwrap();
    tmp.child("content/a/x.md").write_str(&md("X")).unwrap();
    tmp.child("content/essays/y.md")
        .write_str(&md("Y"))
        .unwrap();
    let site = Site::load_with(
        tmp.path(),
        &reuben_core::site::LoadOptions {
            envs: vec!["prod".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let errors = load_messages(&tmp, &site);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].starts_with("reuben.prod.toml: ")
            && errors[0].contains("`[collections.a]` and `[collections.b]`"),
        "{errors:#?}"
    );
}

fn featured(title: &str, featured: bool) -> String {
    format!("---\ntitle: {title}\nfeatured: {featured}\n---\n[{{{{ page.collections }}}}]\n")
}

/// The errors of building `files`, each without the site's root.
fn build_errors(files: &[(&str, &str)], drafts: bool) -> Vec<String> {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    let root = format!("{}/", tmp.path().display());
    let failure = Site::load(tmp.path())
        .unwrap()
        .build(&BuildOptions {
            drafts,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap_err();
    failure
        .errors
        .iter()
        .map(|e| format!("{e:?} {e}").replace(&root, ""))
        .collect()
}

#[test]
fn where_filters_a_collection() {
    let tmp = TempDir::new().unwrap();
    for (path, text) in [
        (
            "reuben.toml",
            "[collections.writing]\nfolders = [\"blog\"]\nwhere = \"page.featured == true\"\n"
                .to_string(),
        ),
        ("content/blog/a.md", featured("A", true)),
        ("content/blog/b.md", featured("B", false)),
        ("content/blog/c.md", md("C")),
        (
            "content/index.md",
            "---\ntitle: Home\n---\n[{{ collections.writing.map(|p| p.title) }}]\n".to_string(),
        ),
    ] {
        tmp.child(path).write_str(&text).unwrap();
    }
    let site = Site::load(tmp.path()).unwrap();
    assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
    site.build(&BuildOptions {
        drafts: false,
        out: tmp.path().join("dist"),
        jobs: None,
    })
    .unwrap();
    let read = |p: &str| fs::read_to_string(tmp.path().join("dist").join(p)).unwrap();
    let home = read("index.html");
    assert!(
        home.contains("A") && !home.contains("[A, B") && !home.contains("C]"),
        "{home}"
    );
    assert!(read("blog/a/index.html").contains("writing"));
    assert!(!read("blog/b/index.html").contains("writing"));
}

/// A `where` closure reading `page` runs inside a method called on part of `page`, which Rhai would otherwise hold
/// locked while the closure reads it.
#[test]
fn where_can_read_page_inside_a_method_called_on_page() {
    let tmp = TempDir::new().unwrap();
    let tagged =
        |title: &str, tags: &str| format!("---\ntitle: {title}\npick: a\ntags: [{tags}]\n---\nx\n");
    for (path, text) in [
        (
            "reuben.toml",
            "[collections.picked]\nfolders = [\"blog\"]\nwhere = \"page.tags.some(|t| t == page.pick)\"\n"
                .to_string(),
        ),
        ("content/blog/a.md", tagged("A", "a, b")),
        ("content/blog/b.md", tagged("B", "b")),
        (
            "content/index.md",
            "---\ntitle: Home\n---\n[{{ collections.picked.map(|p| p.title) }}]\n".to_string(),
        ),
    ] {
        tmp.child(path).write_str(&text).unwrap();
    }
    let site = Site::load(tmp.path()).unwrap();
    assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
    site.build(&BuildOptions {
        drafts: false,
        out: tmp.path().join("dist"),
        jobs: None,
    })
    .unwrap_or_else(|f| panic!("{:#?}", f.errors));
    let home = fs::read_to_string(tmp.path().join("dist/index.html")).unwrap();
    assert!(home.contains("[A]"), "{home}");
}

#[test]
fn where_and_exclude_combine() {
    let files = [
        (
            "reuben.toml",
            "[collections.writing]\nfolders = [\"blog\"]\nexclude = [\"blog/archived\"]\nwhere = \"page.featured == true\"\n".to_string(),
        ),
        ("content/blog/a.md", featured("A", true)),
        ("content/blog/b.md", featured("B", false)),
        ("content/blog/archived/c.md", featured("C", true)),
    ];
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    let html = home(&refs, "[{{ collections.writing.map(|p| p.path + \",\") }}]");
    assert!(html.contains("blog/a.md,"), "{html}");
    assert!(
        !html.contains("b.md") && !html.contains("archived"),
        "{html}"
    );
}

const WEIGHTS: &str =
    "title = \"T\"\n\n[collections.heavy]\nfolders = [\"blog\"]\nwhere = \"page.weight * 2 > 6\"\n";

#[test]
fn every_failing_page_is_reported_once() {
    let errors = build_errors(
        &[
            ("reuben.toml", WEIGHTS),
            ("content/bad.md", "---\ntitle: Bad\n---\n{{ nope( }}\n"),
            ("content/blog/a.md", &md("A")),
            ("content/blog/b.md", &md("B")),
            ("content/blog/c.md", &md("C")),
            ("content/blog/d.md", &weighted("D", 5)),
        ],
        false,
    );
    let wheres: Vec<&String> = errors.iter().filter(|e| e.contains("`where`")).collect();
    assert_eq!(wheres.len(), 1, "{errors:#?}");
    let w = wheres[0];
    for page in [
        "content/blog/a.md",
        "content/blog/b.md",
        "content/blog/c.md",
    ] {
        assert!(w.contains(page), "{page}: {w}");
    }
    assert!(!w.contains("d.md"), "{w}");
    assert!(w.contains("reuben.toml"), "{w}");
    assert!(w.contains("line: 5"), "{w}");
    assert!(errors.iter().any(|e| e.contains("bad.md")), "{errors:#?}");
}

#[test]
fn a_drafts_where_error_counts_only_with_drafts() {
    let draft = "---\ntitle: X\ndraft: true\n---\nx\n";
    let files = [
        ("reuben.toml", WEIGHTS),
        ("content/blog/x.md", draft),
        ("content/blog/d.md", "---\ntitle: D\nweight: 5\n---\nx\n"),
    ];
    let errors = build_errors(&files, true);
    assert!(
        errors
            .iter()
            .any(|e| e.contains("`where`") && e.contains("x.md")),
        "{errors:#?}"
    );
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    Site::load(tmp.path())
        .unwrap()
        .build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap();
}

#[test]
fn a_where_under_a_broken_dir_toml_is_not_reported() {
    let errors = build_errors(
        &[
            ("reuben.toml", WEIGHTS),
            ("content/blog/_dir.toml", "layout = [\n"),
            ("content/blog/a.md", &md("A")),
        ],
        false,
    );
    assert!(!errors.iter().any(|e| e.contains("`where`")), "{errors:#?}");
    assert!(
        errors.iter().any(|e| e.contains("_dir.toml")),
        "{errors:#?}"
    );
}

#[test]
fn where_runs_without_any_script_naming_collections() {
    let errors = build_errors(
        &[
            ("reuben.toml", WEIGHTS),
            ("content/blog/a.md", &md("A")),
            ("content/blog/b.md", &md("B")),
        ],
        false,
    );
    let wheres: Vec<&String> = errors.iter().filter(|e| e.contains("`where`")).collect();
    assert_eq!(wheres.len(), 1, "{errors:#?}");
    assert!(
        wheres[0].contains("a.md") && wheres[0].contains("b.md"),
        "{errors:#?}"
    );
}

#[test]
fn a_where_config_error_is_reported_at_load() {
    for (src, want) in [
        ("let x = 1; x", "collections.w.where"),
        ("data.x == 1", "data"),
        ("page.x ==", "collections.w.where"),
    ] {
        let (tmp, site) = load_site(&[
            (
                "reuben.toml",
                &format!("[collections.w]\nfolders = [\"blog\"]\nwhere = {src:?}\n"),
            ),
            ("content/blog/a.md", &md("A")),
        ]);
        let messages = load_messages(&tmp, &site);
        assert_eq!(messages.len(), 1, "{src}: {messages:#?}");
        assert!(
            messages[0].starts_with("reuben.toml: ") && messages[0].contains(want),
            "{src}: {messages:#?}"
        );
    }
}

#[test]
fn two_failing_wheres_on_one_page_are_two_errors() {
    let errors = build_errors(
        &[
            (
                "reuben.toml",
                "[collections.p]\nfolders = [\"blog\"]\nwhere = \"page.weight * 2 > 6\"\n[collections.q]\nfolders = [\"blog\"]\nwhere = \"page.title\"\n",
            ),
            ("content/blog/a.md", &md("A")),
        ],
        false,
    );
    let wheres: Vec<&String> = errors.iter().filter(|e| e.contains("`where`")).collect();
    assert_eq!(wheres.len(), 2, "{errors:#?}");
    assert!(
        wheres
            .iter()
            .any(|e| e.contains("collection `p`") && e.contains("line: 3")),
        "{errors:#?}"
    );
    assert!(
        wheres
            .iter()
            .any(|e| e.contains("collection `q`") && e.contains("line: 6")),
        "{errors:#?}"
    );
}

#[test]
fn pages_giving_different_types_are_one_error() {
    let errors = build_errors(
        &[
            (
                "reuben.toml",
                "[collections.p]\nfolders = [\"blog\"]\nwhere = \"page.weight\"\n",
            ),
            ("content/blog/a.md", &md("A")),
            ("content/blog/b.md", &weighted("B", 2)),
        ],
        false,
    );
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].contains("a.md") && errors[0].contains("b.md"),
        "{errors:#?}"
    );
}

#[test]
fn a_where_from_an_included_file_points_at_its_line() {
    let errors = build_errors(
        &[
            (
                "reuben.toml",
                "[collections]\nw = { include = \"w.toml\" }\n",
            ),
            (
                "w.toml",
                "folders = [\"blog\"]\n\nwhere = \"page.weight * 2 > 6\"\n",
            ),
            ("content/blog/a.md", &md("A")),
        ],
        false,
    );
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].contains("path: \"w.toml\"") && errors[0].contains("line: 3"),
        "{errors:#?}"
    );
}

#[test]
fn a_where_on_a_folders_own_entry_filters_it() {
    let html = home(
        &[
            (
                "reuben.toml",
                "[collections.blog]\nwhere = \"page.title == \\\"A\\\"\"\n",
            ),
            ("content/blog/a.md", &md("A")),
            ("content/blog/b.md", &md("B")),
        ],
        "[{{ collections.blog.map(|p| p.title + \",\") }}]",
    );
    assert!(html.contains("[A,]"), "{html}");
}
