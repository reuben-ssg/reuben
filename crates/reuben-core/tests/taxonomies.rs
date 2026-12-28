//! Taxonomies: `[taxonomies.<name>]` in `reuben.toml` and the `terms` field Reuben keeps for a page's terms.

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::error::{Error, Item};
use reuben_core::site::{BuildOptions, BuildReport, Failure, Site};

fn site_of(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

fn build(tmp: &TempDir) -> Result<BuildReport, Failure> {
    Site::load(tmp.path())?.build(&BuildOptions {
        drafts: false,
        out: tmp.path().join("dist"),
        jobs: None,
    })
}

/// Every error of a build that fails, each as `<path under the site>[ (item "<slug>")]: <message>`, sorted.
fn errors(tmp: &TempDir) -> Vec<String> {
    let failure = build(tmp).expect_err("the build should fail");
    let mut out: Vec<String> = failure.errors.iter().map(|e| shown(tmp, e)).collect();
    out.sort();
    out
}

fn shown(tmp: &TempDir, e: &Error) -> String {
    let path = e.path.strip_prefix(tmp.path()).unwrap_or(&e.path);
    let path = path.to_string_lossy().replace('\\', "/");
    format!("{path}{}: {}", Item::from(&e.instance), e.kind)
}

#[test]
fn a_page_of_its_own_terms_is_an_error_beside_its_other_front_matter_errors() {
    let tmp = site_of(&[
        ("content/a.md", "---\nterms: [a]\n---\nbody\n"),
        ("content/b.md", "---\ntitle: B\n---\nbody\n"),
    ]);
    let errors = errors(&tmp);
    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert!(
        errors
            .iter()
            .any(|e| e.starts_with("content/a.md: ") && e.contains("`terms`")),
        "{errors:#?}"
    );
    assert!(
        errors
            .iter()
            .any(|e| e.starts_with("content/a.md: ") && e.contains("`title` is required")),
        "{errors:#?}"
    );
}

#[test]
fn a_dir_toml_cannot_set_terms() {
    let tmp = site_of(&[
        ("content/guide/_dir.toml", "terms = 1\n"),
        ("content/guide/a.md", "---\ntitle: A\n---\nbody\n"),
        ("content/guide/b.md", "---\ntitle: B\n---\nbody\n"),
    ]);
    let errors = errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].starts_with("content/guide/_dir.toml: ") && errors[0].contains("`terms`"),
        "{errors:#?}"
    );
}

#[test]
fn a_declared_taxonomy_leaves_its_field_as_written() {
    let tmp = site_of(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        (
            "content/a.md",
            "---\ntitle: A\ntags: [a]\n---\nfirst={{ page.tags[0] }} len={{ page.tags.len() }} type={{ type_of(page.tags) }}\n",
        ),
    ]);
    let site = Site::load(tmp.path()).unwrap_or_else(|e| panic!("{e:#?}"));
    assert!(site.config.taxonomies.contains_key("tags"));
    let page = site.find_page("a.md").unwrap();
    assert_eq!(
        page.front_matter.extra.get("tags"),
        Some(&serde_json::json!(["a"]))
    );
    build(&tmp).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    let out = std::fs::read_to_string(tmp.path().join("dist/a/index.html")).unwrap();
    assert!(out.contains("first=a len=1 type=array"), "{out}");
}

/// The errors on `path`, each as its message after the path.
fn on(errors: &[String], path: &str) -> Vec<String> {
    let prefix = format!("{path}: ");
    errors
        .iter()
        .filter_map(|e| e.strip_prefix(&prefix).map(str::to_string))
        .collect()
}

#[test]
fn a_pages_terms_is_reported_beside_a_bad_a11y_table() {
    let tmp = site_of(&[(
        "content/a.md",
        "---\ntitle: A\nterms: [a]\na11y: {disable: 3}\n---\nbody\n",
    )]);
    let errors = errors(&tmp);
    let errors = on(&errors, "content/a.md");
    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert!(errors.iter().any(|e| e.contains("`terms`")), "{errors:#?}");
    assert!(errors.iter().any(|e| e.contains("a11y")), "{errors:#?}");
}

#[test]
fn a_pages_terms_is_reported_beside_a_bad_module() {
    let tmp = site_of(&[(
        "content/a.md",
        "---\ntitle: A\nterms: [a]\nmodules: [nope]\n---\nbody\n",
    )]);
    let errors = errors(&tmp);
    let errors = on(&errors, "content/a.md");
    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert!(errors.iter().any(|e| e.contains("`terms`")), "{errors:#?}");
    assert!(errors.iter().any(|e| e.contains("nope")), "{errors:#?}");
}

#[test]
fn a_pages_scripts_is_reported_beside_its_terms_and_missing_title() {
    let tmp = site_of(&[(
        "content/a.md",
        "---\nterms: [a]\nscripts: [x.rhai]\n---\nbody\n",
    )]);
    let errors = errors(&tmp);
    let errors = on(&errors, "content/a.md");
    assert_eq!(errors.len(), 3, "{errors:#?}");
    for words in ["`terms`", "`scripts`", "`title` is required"] {
        assert!(
            errors.iter().any(|e| e.contains(words)),
            "{words}: {errors:#?}"
        );
    }
}

#[test]
fn a_dir_tomls_terms_is_reported_beside_a_bad_address() {
    let tmp = site_of(&[
        ("content/guide/_dir.toml", "terms = 1\naddress = 3\n"),
        ("content/guide/a.md", "---\ntitle: A\n---\nbody\n"),
    ]);
    let errors = errors(&tmp);
    assert_eq!(errors.len(), 2, "{errors:#?}");
    let errors = on(&errors, "content/guide/_dir.toml");
    assert!(errors.iter().any(|e| e.contains("`terms`")), "{errors:#?}");
    assert!(
        errors
            .iter()
            .any(|e| e.contains("`address` must be a string")),
        "{errors:#?}"
    );
}

#[test]
fn every_bad_key_in_a_dir_toml_is_reported_in_one_run() {
    let tmp = site_of(&[
        (
            "content/guide/_dir.toml",
            "draft = 3\nslug = \"x\"\naliases = [\"/a/\"]\nterms = 1\naddress = 3\nprev_address = 3\nscripts = 1\n[generate]\nfrom = \"data.x\"\n[paginate]\nfrom = \"data.x\"\n",
        ),
        ("content/guide/a.md", "---\ntitle: A\n---\nbody\n"),
    ]);
    let all = errors(&tmp);
    assert_eq!(all.len(), 9, "{all:#?}");
    let errors = on(&all, "content/guide/_dir.toml");
    assert_eq!(errors.len(), 9, "{errors:#?}");
    for words in [
        "`draft`",
        "`slug`",
        "`aliases`",
        "`generate`",
        "`paginate`",
        "`terms`",
        "`address` must be a string",
        "`prev_address` must be a string",
        "`scripts`",
    ] {
        assert!(
            errors.iter().any(|e| e.contains(words)),
            "{words}: {errors:#?}"
        );
    }
}

#[test]
fn a_dir_tomls_bad_address_and_prev_address_each_name_their_key() {
    let tmp = site_of(&[
        (
            "content/guide/_dir.toml",
            "address = \"nope/\"\nprev_address = \"nope/\"\n",
        ),
        ("content/guide/a.md", "---\ntitle: A\n---\nbody\n"),
    ]);
    let errors = errors(&tmp);
    assert_eq!(errors.len(), 2, "{errors:#?}");
    let errors = on(&errors, "content/guide/_dir.toml");
    assert!(
        errors.iter().any(|e| e.starts_with("address `nope/`")),
        "{errors:#?}"
    );
    assert!(
        errors
            .iter()
            .any(|e| e.starts_with("`prev_address`: address `nope/`")),
        "{errors:#?}"
    );
}
