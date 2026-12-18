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
            "[collections.blog]\nname = \"posts\"\nsort = \"-date\"\nexclude = [\"blog/old-ones\"]\n",
        ),
        ("content/blog/a.md", &md("A")),
        ("content/blog/old-ones/b.md", &md("B")),
    ]);
    assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
    let blog = site.collections.get("blog").unwrap();
    assert!(blog.configured);
    assert_eq!((blog.name.as_str(), blog.sort.as_str()), ("posts", "-date"));
    assert_eq!(blog.folders, [Path::new("blog")]);
    assert_eq!(blog.exclude, [Path::new("blog/old-ones")]);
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
