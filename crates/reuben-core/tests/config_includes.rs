//! Include tables in config files: `{ include = "file.toml" }` anywhere below a file's top level.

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

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}

fn loaded(tmp: &TempDir) -> Config {
    load(tmp.path(), None).unwrap_or_else(|e| panic!("{e:?}"))
}

fn errors(tmp: &TempDir) -> Vec<Error> {
    load(tmp.path(), None).expect_err("the config should fail")
}

fn one_error(tmp: &TempDir) -> (String, String) {
    let errors = errors(tmp);
    assert_eq!(errors.len(), 1, "{errors:?}");
    let e = &errors[0];
    (e.path.to_string_lossy().replace('\\', "/"), e.to_string())
}

#[test]
fn a_value_is_replaced_by_the_included_table() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[params]\nmenu = { include = \"config/menu.toml\" }\nother = 1\n",
        ),
        (
            "config/menu.toml",
            "home = \"/\"\n[docs]\nurl = \"/docs/\"\n",
        ),
    ]);
    let c = loaded(&tmp);
    assert_eq!(c.params["menu"]["home"].as_str(), Some("/"));
    assert_eq!(c.params["menu"]["docs"]["url"].as_str(), Some("/docs/"));
    assert_eq!(c.params["other"].as_integer(), Some(1));
    assert!(c.sources["params.menu.home"].ends_with("config/menu.toml"));
    assert!(c.sources["params.other"].ends_with("reuben.toml"));
    // A key's path inside its own file, for `explain`.
    assert_eq!(c.source_paths["params.menu.docs.url"], "docs.url");
    assert!(!c.source_paths.contains_key("params.other"));
    assert!(c.files.iter().any(|f| f.ends_with("config/menu.toml")));
}

#[test]
fn a_non_inline_table_with_only_include_is_an_include_table() {
    let tmp = site(&[
        ("reuben.toml", "[params.menu]\ninclude = \"menu.toml\"\n"),
        ("menu.toml", "home = \"/\"\n"),
    ]);
    assert_eq!(loaded(&tmp).params["menu"]["home"].as_str(), Some("/"));
}

#[test]
fn included_files_include_others_relative_to_themselves() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[params]\nnav = { include = \"config/nav.toml\" }\n",
        ),
        (
            "config/nav.toml",
            "main = { include = \"parts/main.toml\" }\n",
        ),
        ("config/parts/main.toml", "title = \"Main\"\n"),
    ]);
    let c = loaded(&tmp);
    assert_eq!(c.params["nav"]["main"]["title"].as_str(), Some("Main"));
    assert!(c.sources["params.nav.main.title"].ends_with("config/parts/main.toml"));
    assert_eq!(c.source_paths["params.nav.main.title"], "title");
}

#[test]
fn a_list_item_is_the_included_table_or_its_items() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[params]\nnav = [{ include = \"a.toml\" }, { title = \"About\" }, { include = \"many.toml\" }]\n",
        ),
        ("a.toml", "title = \"A\"\n"),
        (
            "many.toml",
            "items = [{ title = \"B\" }, { title = \"C\" }]\n",
        ),
    ]);
    let c = loaded(&tmp);
    let titles: Vec<&str> = c.params["nav"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["A", "About", "B", "C"]);
}

#[test]
fn items_beside_other_keys_is_an_error() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[params]\nnav = [{ include = \"many.toml\" }]\n",
        ),
        ("many.toml", "title = \"x\"\nitems = [{ title = \"B\" }]\n"),
    ]);
    let (path, message) = one_error(&tmp);
    assert!(path.ends_with("many.toml"), "{path}");
    assert!(message.contains("items"), "{message}");
}

#[test]
fn includes_work_in_collections() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[collections]\nblog = { include = \"config/blog.toml\" }\n",
        ),
        ("config/blog.toml", "sort = \"-date\"\n"),
    ]);
    assert_eq!(
        loaded(&tmp).collections["blog"].sort.as_deref(),
        Some("-date")
    );
}

#[test]
fn an_unknown_key_from_an_included_file_blames_that_file() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[collections]\nblog = { include = \"config/blog.toml\" }\n",
        ),
        ("config/blog.toml", "srot = \"-date\"\n"),
    ]);
    let (path, message) = one_error(&tmp);
    assert!(path.ends_with("config/blog.toml"), "{path}");
    assert!(message.contains("srot"), "{message}");
}

#[test]
fn bad_include_tables_are_all_reported_with_the_file_holding_each() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[params]\na = { include = 3 }\nb = { include = \"missing.toml\" }\nc = { include = \"bad.toml\" }\nd = { include = \"sub/x.toml\" }\n",
        ),
        ("bad.toml", "this is not toml\n"),
        ("sub/x.toml", "y = { include = \"../../outside.toml\" }\n"),
    ]);
    // The site is a folder inside the temporary one, so a file outside it exists.
    let outer = TempDir::new().unwrap();
    for entry in walk(tmp.path()) {
        let rel = entry.strip_prefix(tmp.path()).unwrap();
        outer
            .child("site")
            .child(rel)
            .write_binary(&std::fs::read(&entry).unwrap())
            .unwrap();
    }
    outer.child("outside.toml").write_str("v = 1\n").unwrap();
    let errors = load(&outer.path().join("site"), None).expect_err("the config should fail");
    let messages: Vec<String> = errors.iter().map(|e| e.to_string()).collect();
    assert_eq!(errors.len(), 4, "{messages:#?}");
    assert!(
        messages
            .iter()
            .any(|m| m.contains("params.a") && m.contains("file path")),
        "{messages:#?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("missing.toml")),
        "{messages:#?}"
    );
    // A parse error is the included file's own.
    assert!(
        errors.iter().any(|e| e.path.ends_with("bad.toml")),
        "{messages:#?}"
    );
    // A file outside the site is refused, on the file that names it.
    assert!(
        errors
            .iter()
            .any(|e| e.path.ends_with("sub/x.toml") && e.to_string().contains("outside the site")),
        "{messages:#?}"
    );
}

#[test]
fn a_cycle_names_the_chain() {
    for (files, chain) in [
        (
            vec![
                ("reuben.toml", "[params]\nx = { include = \"a.toml\" }\n"),
                ("a.toml", "y = { include = \"b.toml\" }\n"),
                ("b.toml", "z = { include = \"a.toml\" }\n"),
            ],
            "a.toml -> b.toml -> a.toml",
        ),
        (
            vec![
                ("reuben.toml", "[params]\nx = { include = \"a.toml\" }\n"),
                ("a.toml", "y = { include = \"a.toml\" }\n"),
            ],
            "a.toml -> a.toml",
        ),
    ] {
        let tmp = site(&files);
        let (_, message) = one_error(&tmp);
        assert!(message.contains(chain), "{message}");
    }
}

#[test]
fn the_same_file_twice_outside_a_chain_is_fine() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[params]\nx = { include = \"a.toml\" }\ny = { include = \"a.toml\" }\n",
        ),
        ("a.toml", "v = 1\n"),
    ]);
    let c = loaded(&tmp);
    assert_eq!(c.params["x"]["v"].as_integer(), Some(1));
    assert_eq!(c.params["y"]["v"].as_integer(), Some(1));
}

#[test]
fn a_table_with_include_and_other_keys_is_kept_as_written() {
    let tmp = site(&[(
        "reuben.toml",
        "[params]\nx = { include = \"a.toml\", label = \"A\" }\n",
    )]);
    let c = loaded(&tmp);
    assert_eq!(c.params["x"]["include"].as_str(), Some("a.toml"));
    assert_eq!(c.params["x"]["label"].as_str(), Some("A"));
}

#[test]
fn a_string_top_level_include_says_to_use_a_list_or_a_table() {
    let tmp = site(&[("reuben.toml", "include = \"a.toml\"\n"), ("a.toml", "")]);
    let (_, message) = one_error(&tmp);
    assert!(message.contains("list"), "{message}");
}

#[test]
fn an_overlays_include_deep_merges_with_the_base_table() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[params.menu]\nhome = \"/\"\ndocs = \"/docs/\"\n",
        ),
        (
            "reuben.eu.toml",
            "[params]\nmenu = { include = \"eu-menu.toml\" }\n",
        ),
        ("eu-menu.toml", "docs = \"/eu/docs/\"\n"),
    ]);
    let c = load(tmp.path(), Some("eu")).unwrap();
    assert_eq!(c.params["menu"]["home"].as_str(), Some("/"));
    assert_eq!(c.params["menu"]["docs"].as_str(), Some("/eu/docs/"));
    assert!(c.sources["params.menu.home"].ends_with("reuben.toml"));
    assert!(c.sources["params.menu.docs"].ends_with("eu-menu.toml"));
}

#[test]
fn an_included_file_merges_the_files_its_globs_match() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[params]\nnav = { include = \"nav.toml\" }\n",
        ),
        (
            "nav.toml",
            "include = [\"nav/*.toml\"]\nhome = \"/\"\ndocs = \"/d/\"\n",
        ),
        ("nav/1.toml", "docs = \"/docs/\"\n"),
        ("nav/2.toml", "blog = \"/blog/\"\n"),
    ]);
    let c = loaded(&tmp);
    assert_eq!(c.params["nav"]["home"].as_str(), Some("/"));
    assert_eq!(c.params["nav"]["docs"].as_str(), Some("/docs/"));
    assert_eq!(c.params["nav"]["blog"].as_str(), Some("/blog/"));
    assert!(c.sources["params.nav.home"].ends_with("nav.toml"));
    assert!(c.sources["params.nav.docs"].ends_with("nav/1.toml"));
    assert!(c.sources["params.nav.blog"].ends_with("nav/2.toml"));
}

#[test]
fn nested_includes_blame_the_innermost_file() {
    let tmp = site(&[
        ("reuben.toml", "collections = { include = \"a.toml\" }\n"),
        ("a.toml", "blog = { include = \"b.toml\" }\n"),
        ("b.toml", "srot = \"date\"\n"),
    ]);
    let errors = errors(&tmp);
    assert!(
        errors.iter().any(|e| e.path.ends_with("b.toml")),
        "{errors:?}"
    );
}

#[test]
fn the_trace_lists_files_read_and_targets_missing_even_on_failure() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[params]\na = { include = \"a.toml\" }\nb = { include = \"later.toml\" }\n",
        ),
        ("a.toml", "v = 1\n"),
    ]);
    let (loaded, trace) = reuben_core::config::load_traced(tmp.path(), None, false);
    assert!(loaded.is_err());
    assert!(trace.files.iter().any(|f| f.ends_with("reuben.toml")));
    assert!(trace.files.iter().any(|f| f.ends_with("a.toml")));
    assert!(
        trace.missing.iter().any(|f| f.ends_with("later.toml")),
        "{trace:?}"
    );
}

#[test]
fn every_config_error_is_reported_at_once() {
    let tmp = site(&[(
        "reuben.toml",
        "titel = \"x\"\n[params]\na = { include = \"missing.toml\" }\n[assets]\nkeep = [\"[\"]\n",
    )]);
    let errors = errors(&tmp);
    let messages: Vec<String> = errors.iter().map(|e| e.to_string()).collect();
    assert!(
        messages.iter().any(|m| m.contains("missing.toml")),
        "{messages:#?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("titel")),
        "{messages:#?}"
    );
}

#[test]
fn checks_after_deserializing_are_all_reported() {
    let tmp = site(&[(
        "reuben.toml",
        "theme = \"nope\"\n[assets]\nkeep = [\"[\"]\n[a11y]\ndisable = [\"no-such-rule\"]\n",
    )]);
    assert_eq!(errors(&tmp).len(), 3, "{:?}", errors(&tmp));
}

#[test]
fn a_failed_include_adds_no_type_error_of_its_own() {
    for (text, says) in [
        ("title = { include = \"missing.toml\" }\n", "missing.toml"),
        ("title = { include = 3 }\n", "file path"),
    ] {
        let tmp = site(&[("reuben.toml", text)]);
        let (_, message) = one_error(&tmp);
        assert!(message.contains(says), "{message}");
    }
}
