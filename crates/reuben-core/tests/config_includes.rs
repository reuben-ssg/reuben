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
    load(tmp.path(), &[]).unwrap_or_else(|e| panic!("{e:?}"))
}

fn errors(tmp: &TempDir) -> Vec<Error> {
    load(tmp.path(), &[]).expect_err("the config should fail")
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
    let errors = load(&outer.path().join("site"), &[]).expect_err("the config should fail");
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
    let c = load(tmp.path(), &["eu".into()]).unwrap();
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
    let (loaded, trace) = reuben_core::config::load_traced(tmp.path(), &[], false);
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
    assert!(
        messages.iter().any(|m| m.contains("assets.keep")),
        "{messages:#?}"
    );
    assert_eq!(errors.len(), 3, "{messages:#?}");
}

#[test]
fn every_unknown_key_and_bad_section_is_reported() {
    let tmp = site(&[(
        "reuben.toml",
        "titel = 1
sitmap = true
trailing_slash = \"yes\"
[css]
minfy = true
",
    )]);
    let messages: Vec<String> = errors(&tmp).iter().map(|e| e.to_string()).collect();
    for key in ["titel", "sitmap", "trailing_slash", "minfy"] {
        assert!(
            messages.iter().any(|m| m.contains(key)),
            "{key}: {messages:#?}"
        );
    }
    assert_eq!(messages.len(), 4, "{messages:#?}");
}

#[test]
fn a_type_error_from_an_included_file_blames_that_file() {
    for (text, file, included) in [
        (
            "[collections]\nblog = { include = \"b.toml\" }\n",
            "b.toml",
            "sort = 3\n",
        ),
        (
            "css = { include = \"c.toml\" }\n",
            "c.toml",
            "minify = \"yes\"\n",
        ),
    ] {
        let tmp = site(&[("reuben.toml", text), (file, included)]);
        let (path, message) = one_error(&tmp);
        assert!(path.ends_with(file), "{path}: {message}");
    }
}

#[test]
fn a_type_error_blames_the_file_that_set_the_key_among_several() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[collections.a]\nsort = \"date\"\n[collections.b]\ninclude = \"b.toml\"\n",
        ),
        ("b.toml", "sort = 3\n"),
    ]);
    let (path, message) = one_error(&tmp);
    assert!(path.ends_with("b.toml"), "{path}: {message}");
}

#[test]
fn a_cycle_of_three_is_reported_on_its_first_file() {
    let tmp = site(&[
        ("reuben.toml", "[params]\nx = { include = \"a.toml\" }\n"),
        ("a.toml", "y = { include = \"b.toml\" }\n"),
        ("b.toml", "z = { include = \"c.toml\" }\n"),
        ("c.toml", "w = { include = \"a.toml\" }\n"),
    ]);
    let (path, message) = one_error(&tmp);
    assert!(path.ends_with("/a.toml"), "{path}: {message}");
    assert!(
        message.contains("a.toml -> b.toml -> c.toml -> a.toml"),
        "{message}"
    );
    assert!(!message.contains("params."), "{message}");
}

#[test]
fn an_error_inside_an_included_file_names_its_own_key_once() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[params]\nx = { include = \"a.toml\" }\ny = { include = \"a.toml\" }\n",
        ),
        ("a.toml", "[deep]\nk = { include = \"nope.toml\" }\n"),
    ]);
    let (path, message) = one_error(&tmp);
    assert!(path.ends_with("a.toml"), "{path}");
    assert!(message.contains("`deep.k`"), "{message}");
    assert!(!message.contains("params"), "{message}");
}

#[test]
fn a_parse_error_in_an_included_file_says_where_it_was_included() {
    for (target, file) in [("bad.toml", "bad.toml"), ("", "")] {
        let tmp = site(&[
            (
                "reuben.toml",
                &format!("[params]\nm = {{ include = \"{target}\" }}\n"),
            ),
            ("bad.toml", "x = \n"),
        ]);
        let (path, message) = one_error(&tmp);
        assert!(path.ends_with(file), "{path}");
        assert!(message.contains("`params.m` in `reuben.toml`"), "{message}");
    }
}

#[test]
fn the_trace_keeps_files_that_fail_to_parse() {
    for (files, want) in [
        (
            vec![
                ("reuben.toml", "[params]\nm = { include = \"bad.toml\" }\n"),
                ("bad.toml", "x = \n"),
            ],
            vec!["reuben.toml", "bad.toml"],
        ),
        (vec![("reuben.toml", "x = \n")], vec!["reuben.toml"]),
    ] {
        let tmp = site(&files);
        let (loaded, trace) = reuben_core::config::load_traced(tmp.path(), &[], false);
        assert!(loaded.is_err());
        for f in want {
            assert!(trace.files.iter().any(|p| p.ends_with(f)), "{f}: {trace:?}");
        }
    }
}

#[test]
fn the_trace_lists_files_in_merge_order_on_success() {
    let tmp = site(&[
        (
            "reuben.toml",
            "include = [\"conf/*.toml\"]\n[params]\nm = { include = \"m.toml\" }\n",
        ),
        ("m.toml", "v = 1\n"),
        ("conf/1.toml", "title = \"T\"\n"),
    ]);
    let (loaded, trace) = reuben_core::config::load_traced(tmp.path(), &[], false);
    let config = loaded.unwrap_or_else(|e| panic!("{e:?}"));
    let names: Vec<String> = trace
        .files
        .iter()
        .map(|f| {
            f.strip_prefix(tmp.path())
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    assert_eq!(names, ["reuben.toml", "m.toml", "conf/1.toml"]);
    assert_eq!(config.files, trace.files);
    assert!(trace.missing.is_empty());
}

#[test]
fn an_included_path_is_stored_without_dot_parts() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[params]\na = { include = \"config/../shared/m.toml\" }\nb = { include = \"./shared/m.toml\" }\n",
        ),
        ("config/keep", ""),
        ("shared/m.toml", "v = 1\n"),
    ]);
    let config = loaded(&tmp);
    let shared = tmp.path().join("shared/m.toml");
    assert_eq!(config.sources["params.a.v"], shared);
    assert_eq!(
        config.files.iter().filter(|f| **f == shared).count(),
        1,
        "{:?}",
        config.files
    );
}

#[test]
fn a_string_top_level_include_in_an_included_file_points_to_include_tables() {
    let tmp = site(&[
        ("reuben.toml", "[params]\nm = { include = \"m.toml\" }\n"),
        ("m.toml", "include = \"x.toml\"\n"),
    ]);
    let (path, message) = one_error(&tmp);
    assert!(path.ends_with("m.toml"), "{path}");
    assert!(message.contains("{ include = \"menu.toml\" }"), "{message}");
}

#[test]
fn an_empty_included_file_is_an_empty_table() {
    let tmp = site(&[
        ("reuben.toml", "[params]\nm = { include = \"m.toml\" }\n"),
        ("m.toml", ""),
    ]);
    let config = loaded(&tmp);
    assert_eq!(config.params["m"], toml::Value::Table(Default::default()));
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

#[test]
fn every_bad_key_in_a_section_is_reported_on_the_file_that_set_it() {
    let tmp = site(&[
        (
            "reuben.toml",
            "include = [\"c/*.toml\"]\n[css]\nfoo = 1\nbar = 2\n[collections.a]\nsort = 1\n[collections.b]\nlayot = \"x\"\n",
        ),
        ("c/a.toml", "[css]\nminify = \"yes\"\n"),
    ]);
    let errors = errors(&tmp);
    let found: Vec<(String, String)> = errors
        .iter()
        .map(|e| (e.path.to_string_lossy().replace('\\', "/"), e.to_string()))
        .collect();
    assert_eq!(found.len(), 5, "{found:#?}");
    for (key, file) in [
        ("css.foo", "reuben.toml"),
        ("css.bar", "reuben.toml"),
        ("collections.a.sort", "reuben.toml"),
        ("collections.b.layot", "reuben.toml"),
        ("css.minify", "c/a.toml"),
    ] {
        assert!(
            found
                .iter()
                .any(|(p, m)| p.ends_with(file) && m.contains(&format!("`{key}`"))),
            "{key} on {file}: {found:#?}"
        );
    }
}

#[test]
fn a_type_error_in_an_included_file_names_the_key_as_that_file_writes_it() {
    let tmp = site(&[
        ("reuben.toml", "css = { include = \"c.toml\" }\n"),
        ("c.toml", "bundle = \"no\"\n"),
    ]);
    let (path, message) = one_error(&tmp);
    assert!(path.ends_with("c.toml"), "{path}");
    assert!(message.contains("`bundle`"), "{message}");
}

#[test]
fn a_broken_file_included_at_two_keys_is_reported_once() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[params]\nx = { include = \"a.toml\" }\ny = { include = \"a.toml\" }\n",
        ),
        ("a.toml", "v = \n"),
    ]);
    let (path, _) = one_error(&tmp);
    assert!(path.ends_with("a.toml"), "{path}");
}

#[test]
fn a_cycle_through_a_value_include_starts_at_the_first_layer() {
    let tmp = site(&[
        ("reuben.toml", "include = [\"a.toml\"]\n"),
        ("a.toml", "[params]\nx = { include = \"reuben.toml\" }\n"),
    ]);
    let (path, message) = one_error(&tmp);
    assert!(path.ends_with("reuben.toml"), "{path}: {message}");
    assert!(
        message.contains("reuben.toml -> a.toml -> reuben.toml"),
        "{message}"
    );
}

#[test]
fn a_file_reached_twice_is_traced_once() {
    let tmp = site(&[
        ("reuben.toml", "include = [\"a.toml\", \"b.toml\"]\n"),
        ("a.toml", "include = [\"c.toml\"]\n"),
        ("b.toml", "include = [\"c.toml\"]\n"),
        ("c.toml", "title = \"C\"\n"),
    ]);
    let config = loaded(&tmp);
    let c = tmp.path().join("c.toml");
    assert_eq!(
        config.files.iter().filter(|f| **f == c).count(),
        1,
        "{:?}",
        config.files
    );
}
