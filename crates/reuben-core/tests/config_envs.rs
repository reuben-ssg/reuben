//! Several environments, and `include` globs in every config file.

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::config::{Config, load};
use reuben_core::error::Error;

fn site(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

fn envs(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

fn loaded(tmp: &TempDir, names: &[&str]) -> Config {
    load(tmp.path(), &envs(names)).unwrap_or_else(|e| panic!("{e:?}"))
}

fn errors(tmp: &TempDir, names: &[&str]) -> Vec<Error> {
    load(tmp.path(), &envs(names)).expect_err("the config should fail")
}

#[test]
fn environments_merge_in_command_line_order() {
    let tmp = site(&[
        (
            "reuben.toml",
            "title = \"Base\"\n[params]\na = 0\nb = 0\nc = 0\n",
        ),
        ("reuben.staging.toml", "[params]\na = 1\nb = 1\n"),
        ("reuben.eu.toml", "[params]\nb = 2\n"),
    ]);
    let c = loaded(&tmp, &["staging", "eu"]);
    assert_eq!(c.params["a"].as_integer(), Some(1));
    assert_eq!(c.params["b"].as_integer(), Some(2));
    assert_eq!(c.params["c"].as_integer(), Some(0));
    assert!(c.sources["params.b"].ends_with("reuben.eu.toml"));
    let c = loaded(&tmp, &["eu", "staging"]);
    assert_eq!(c.params["b"].as_integer(), Some(1));
}

#[test]
fn each_missing_environment_is_an_error() {
    let tmp = site(&[("reuben.toml", "title = \"A\"\n"), ("reuben.eu.toml", "")]);
    let errors = errors(&tmp, &["staging", "eu", "prod"]);
    let messages: Vec<String> = errors.iter().map(|e| e.to_string()).collect();
    assert_eq!(errors.len(), 2, "{messages:#?}");
    assert!(
        messages
            .iter()
            .any(|m| m.contains("reuben.staging.toml") && m.contains("--env staging")),
        "{messages:#?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("reuben.prod.toml")),
        "{messages:#?}"
    );
}

#[test]
fn a_missing_environment_is_reported_beside_an_unknown_key() {
    let tmp = site(&[("reuben.toml", "titel = \"A\"\n")]);
    let messages: Vec<String> = errors(&tmp, &["staging"])
        .iter()
        .map(|e| e.to_string())
        .collect();
    assert_eq!(messages.len(), 2, "{messages:#?}");
    assert!(
        messages.iter().any(|m| m.contains("titel")),
        "{messages:#?}"
    );
}

#[test]
fn bad_environment_names_are_errors() {
    let tmp = site(&[("reuben.toml", "")]);
    for name in ["", ".hidden", "a/b", "a\\b"] {
        let messages: Vec<String> = errors(&tmp, &[name])
            .iter()
            .map(|e| e.to_string())
            .collect();
        assert_eq!(messages.len(), 1, "{name}: {messages:#?}");
        assert!(messages[0].contains("environment name"), "{messages:#?}");
        assert!(messages[0].contains("--env"), "{messages:#?}");
    }
}

#[test]
fn a_bad_environment_name_is_blamed_on_the_site_not_reuben_toml() {
    let tmp = site(&[]);
    let errs = errors(&tmp, &["../x"]);
    assert_eq!(errs.len(), 1, "{errs:#?}");
    assert_eq!(errs[0].path, tmp.path(), "{errs:#?}");
}

#[test]
fn an_environment_named_twice_merges_twice() {
    let tmp = site(&[("reuben.toml", ""), ("reuben.eu.toml", "title = \"EU\"\n")]);
    assert_eq!(loaded(&tmp, &["eu", "eu"]).title, "EU");
}

#[test]
fn overlays_and_glob_included_files_can_hold_include_globs() {
    let tmp = site(&[
        ("reuben.toml", "include = [\"config/*.toml\"]\n"),
        (
            "config/1.toml",
            "include = [\"config/more/*.toml\"]\n[params]\na = 1\n",
        ),
        ("config/more/x.toml", "[params]\na = 2\nb = 1\n"),
        (
            "reuben.eu.toml",
            "include = [\"eu/*.toml\"]\n[params]\nc = 1\n",
        ),
        ("eu/x.toml", "[params]\nc = 2\n"),
    ]);
    let c = loaded(&tmp, &["eu"]);
    // A file's own globs merge right after it.
    assert_eq!(c.params["a"].as_integer(), Some(2));
    assert_eq!(c.params["b"].as_integer(), Some(1));
    assert_eq!(c.params["c"].as_integer(), Some(2));
    assert!(c.sources["params.c"].ends_with("eu/x.toml"));
    assert!(c.files.iter().any(|f| f.ends_with("config/more/x.toml")));
}

#[test]
fn a_glob_cycle_names_the_chain() {
    let tmp = site(&[
        ("reuben.toml", "include = [\"a.toml\"]\n"),
        ("a.toml", "include = [\"b.toml\"]\n"),
        ("b.toml", "include = [\"a.toml\"]\n"),
    ]);
    let messages: Vec<String> = errors(&tmp, &[]).iter().map(|e| e.to_string()).collect();
    assert_eq!(messages.len(), 1, "{messages:#?}");
    assert!(
        messages[0].contains("a.toml -> b.toml -> a.toml"),
        "{messages:#?}"
    );
}

#[test]
fn a_glob_that_leaves_the_site_is_an_error() {
    let tmp = site(&[(
        "reuben.toml",
        "include = [\"../x/*.toml\", \"config/../*.toml\"]\n",
    )]);
    let messages: Vec<String> = errors(&tmp, &[]).iter().map(|e| e.to_string()).collect();
    assert_eq!(messages.len(), 2, "{messages:#?}");
    assert!(messages.iter().all(|m| m.contains("..")), "{messages:#?}");
}

#[test]
fn the_root_config_isnt_included_by_its_own_glob() {
    let tmp = site(&[("reuben.toml", "include = [\"*.toml\"]\ntitle = \"A\"\n")]);
    let messages: Vec<String> = errors(&tmp, &[]).iter().map(|e| e.to_string()).collect();
    assert!(
        messages.iter().any(|m| m.contains("cycle")),
        "{messages:#?}"
    );
}

#[cfg(unix)]
#[test]
fn a_glob_match_through_a_link_out_of_the_site_is_an_error() {
    let outer = TempDir::new().unwrap();
    outer
        .child("away/x.toml")
        .write_str("title = \"Away\"\n")
        .unwrap();
    let root = outer.path().join("site");
    for (path, text) in [
        ("reuben.toml", "[params]\nm = { include = \"m.toml\" }\n"),
        ("m.toml", "include = [\"link/*.toml\"]\n"),
    ] {
        outer.child("site").child(path).write_str(text).unwrap();
    }
    std::os::unix::fs::symlink(outer.path().join("away"), root.join("link")).unwrap();
    let errors = load(&root, &[]).expect_err("the config should fail");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].to_string().contains("outside the site"),
        "{errors:?}"
    );
}

#[test]
fn a_bad_include_in_the_base_is_reported_beside_a_broken_environment() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[params]\nm = { include = \"missing.toml\" }\n",
        ),
        ("reuben.eu.toml", "title = \n"),
    ]);
    let errors = errors(&tmp, &["eu"]);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors.iter().any(|e| e.path.ends_with("reuben.eu.toml")),
        "{errors:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_glob_merges_its_matches_inside_the_site_beside_one_outside() {
    let outer = TempDir::new().unwrap();
    outer
        .child("away/x.toml")
        .write_str("sitemap = true\n")
        .unwrap();
    let root = outer.path().join("site");
    for (path, text) in [
        ("reuben.toml", "include = [\"c/*.toml\"]\n"),
        ("c/a.toml", "title = \"Inside\"\n"),
    ] {
        outer.child("site").child(path).write_str(text).unwrap();
    }
    std::os::unix::fs::symlink(outer.path().join("away/x.toml"), root.join("c/b.toml")).unwrap();
    let errors = load(&root, &[]).expect_err("the config should fail");
    assert_eq!(errors.len(), 1, "{errors:?}");
    // The match inside the site is still read.
    let (_, trace) = reuben_core::config::load_traced(&root, &[], false);
    assert!(
        trace.files.iter().any(|f| f.ends_with("c/a.toml")),
        "{trace:?}"
    );
}
