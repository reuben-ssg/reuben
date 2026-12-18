//! Folder scripts: `scripts` in a `_dir.toml` names `.rhai` files that run for every page beneath it.

use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::site::{BuildOptions, Site};

fn site(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

fn md(title: &str) -> String {
    format!("---\ntitle: {title}\n---\nx\n")
}

fn scripts_of(site: &Site, rel: &str) -> Vec<PathBuf> {
    let page = site
        .pages
        .iter()
        .find(|p| p.rel == Path::new(rel))
        .unwrap_or_else(|| panic!("no page {rel}"));
    page.scripts.to_vec()
}

/// `path` relative to the folder the tests run in, as a site root given as `--root .` or `--root site` is.
fn relative(path: &Path) -> PathBuf {
    let cwd = std::env::current_dir().unwrap();
    let up = "../".repeat(cwd.components().count() - 1);
    PathBuf::from(up).join(path.strip_prefix("/").unwrap())
}

/// The load errors, each with the site's root taken out.
fn load_messages(tmp: &TempDir, site: &Site) -> Vec<String> {
    let root = format!("{}/", tmp.path().display());
    site.load_errors
        .iter()
        .map(|e| e.to_string().replace(&root, ""))
        .collect()
}

#[test]
fn scripts_accumulate_down_the_tree() {
    let tmp = site(&[
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        ("content/site.rhai", "let a = 1;\n"),
        ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
        ("content/blog/blog.rhai", "let b = 2;\n"),
        ("content/blog/a.md", &md("A")),
        ("content/about.md", &md("About")),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
    let content = tmp.path().join("content");
    assert_eq!(
        scripts_of(&site, "blog/a.md"),
        [content.join("site.rhai"), content.join("blog/blog.rhai")]
    );
    assert_eq!(scripts_of(&site, "about.md"), [content.join("site.rhai")]);
}

#[test]
fn pages_in_one_folder_share_their_list() {
    let tmp = site(&[
        ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
        ("content/blog/blog.rhai", "let b = 2;\n"),
        ("content/blog/a.md", &md("A")),
        ("content/blog/b.md", &md("B")),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    let of = |rel: &str| site.pages.iter().find(|p| p.rel == Path::new(rel)).unwrap();
    assert!(std::sync::Arc::ptr_eq(
        &of("blog/a.md").scripts,
        &of("blog/b.md").scripts
    ));
}

#[test]
fn scripts_is_not_a_page_value() {
    let tmp = site(&[
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        ("content/site.rhai", "let a = 1;\n"),
        (
            "content/a.md",
            "---\ntitle: A\n---\n[{{ type_of(page.scripts) }}]\n",
        ),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
    let explained = site.explain("a.md").unwrap();
    assert!(
        !explained.entries.iter().any(|e| e.name == "page.scripts"),
        "{:?}",
        explained.entries
    );
    site.build(&BuildOptions {
        drafts: false,
        out: tmp.path().join("dist"),
        jobs: None,
    })
    .unwrap();
    let html = std::fs::read_to_string(tmp.path().join("dist/a/index.html")).unwrap();
    assert!(html.contains("[()]"), "{html}");
}

#[test]
fn a_path_relative_to_the_dir_toml() {
    let tmp = site(&[
        (
            "content/blog/2024/_dir.toml",
            "scripts = [\"../shared.rhai\"]\n",
        ),
        ("content/blog/shared.rhai", "let s = 1;\n"),
        ("content/blog/2024/a.md", &md("A")),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
    assert_eq!(
        scripts_of(&site, "blog/2024/a.md"),
        [tmp.path().join("content/blog/shared.rhai")]
    );
}

#[test]
fn every_bad_scripts_entry_is_reported_in_one_run() {
    let tmp = site(&[
        ("reuben.toml", "ignore = [\"content/hidden\"]\n"),
        ("content/missing/_dir.toml", "scripts = [\"nope.rhai\"]\n"),
        ("content/missing/a.md", &md("A")),
        ("content/string/_dir.toml", "scripts = \"x.rhai\"\n"),
        ("content/string/a.md", &md("A")),
        ("content/number/_dir.toml", "scripts = [1]\n"),
        ("content/number/a.md", &md("A")),
        ("content/markdown/_dir.toml", "scripts = [\"x.md\"]\n"),
        ("content/markdown/a.md", &md("A")),
        ("content/leaves/_dir.toml", "scripts = [\"../../x.rhai\"]\n"),
        ("content/leaves/a.md", &md("A")),
        ("x.rhai", "let x = 1;\n"),
        (
            "content/ignored/_dir.toml",
            "scripts = [\"../hidden/h.rhai\"]\n",
        ),
        ("content/ignored/a.md", &md("A")),
        ("content/hidden/h.rhai", "let h = 1;\n"),
        ("content/twice/_dir.toml", "scripts = [\"t.rhai\"]\n"),
        ("content/twice/t.rhai", "let t = 1;\n"),
        (
            "content/twice/inner/_dir.toml",
            "scripts = [\"../t.rhai\"]\n",
        ),
        ("content/twice/inner/a.md", &md("A")),
        ("content/sidecar/_dir.toml", "scripts = [\"index.rhai\"]\n"),
        ("content/sidecar/index.md", &md("Index")),
        ("content/sidecar/index.rhai", "let i = 1;\n"),
        (
            "content/own.md",
            "---\ntitle: Own\nscripts: [\"x.rhai\"]\n---\nx\n",
        ),
        ("content/broken/_dir.toml", "scripts = [\"broken.rhai\"]\n"),
        ("content/broken/broken.rhai", "let = ;\n"),
    ]);
    for i in 0..10 {
        tmp.child(format!("content/broken/p{i}.md"))
            .write_str(&md("P"))
            .unwrap();
    }
    let site = Site::load(tmp.path()).unwrap();
    let messages = load_messages(&tmp, &site);
    let has = |file: &str, words: &[&str]| {
        messages
            .iter()
            .filter(|m| m.starts_with(&format!("{file}: ")) && words.iter().all(|w| m.contains(w)))
            .count()
    };
    assert_eq!(
        has("content/missing/_dir.toml", &["nope.rhai"]),
        1,
        "{messages:#?}"
    );
    assert_eq!(
        has("content/string/_dir.toml", &["`scripts`", "list"]),
        1,
        "{messages:#?}"
    );
    assert_eq!(
        has("content/number/_dir.toml", &["`scripts`"]),
        1,
        "{messages:#?}"
    );
    assert_eq!(
        has("content/markdown/_dir.toml", &["x.md", ".rhai"]),
        1,
        "{messages:#?}"
    );
    assert_eq!(
        has(
            "content/leaves/_dir.toml",
            &["../../x.rhai", "leads outside content/"]
        ),
        1,
        "{messages:#?}"
    );
    assert_eq!(
        has("content/ignored/_dir.toml", &["content/hidden"]),
        1,
        "{messages:#?}"
    );
    assert_eq!(
        has(
            "content/twice/inner/_dir.toml",
            &["content/twice/_dir.toml", "twice"]
        ),
        1,
        "{messages:#?}"
    );
    assert_eq!(
        has("content/sidecar/_dir.toml", &["index.md", "sidecar"]),
        1,
        "{messages:#?}"
    );
    assert_eq!(
        has("content/own.md", &["`scripts`", "_dir.toml"]),
        1,
        "{messages:#?}"
    );
    assert_eq!(has("content/broken/broken.rhai", &[]), 1, "{messages:#?}");
    assert_eq!(messages.len(), 10, "{messages:#?}");
}

#[cfg(unix)]
#[test]
fn a_link_to_a_script_outside_content_is_an_error() {
    let tmp = site(&[
        ("content/blog/_dir.toml", "scripts = [\"linked.rhai\"]\n"),
        ("content/blog/a.md", &md("A")),
        ("outside.rhai", "let o = 1;\n"),
    ]);
    std::os::unix::fs::symlink(
        tmp.path().join("outside.rhai"),
        tmp.path().join("content/blog/linked.rhai"),
    )
    .unwrap();
    let site = Site::load(tmp.path()).unwrap();
    let messages = load_messages(&tmp, &site);
    assert_eq!(messages.len(), 1, "{messages:#?}");
    assert!(
        messages[0].starts_with("content/blog/_dir.toml: ")
            && messages[0].contains("linked.rhai")
            && messages[0].contains("outside content/"),
        "{messages:#?}"
    );
}

#[test]
fn the_same_script_twice_in_one_list_is_an_error() {
    let tmp = site(&[
        (
            "content/_dir.toml",
            "scripts = [\"s.rhai\", \"./s.rhai\"]\n",
        ),
        ("content/s.rhai", "let s = 1;\n"),
        ("content/a.md", &md("A")),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    let messages = load_messages(&tmp, &site);
    assert_eq!(messages.len(), 1, "{messages:#?}");
    assert!(
        messages[0].starts_with("content/_dir.toml: ") && messages[0].contains("twice"),
        "{messages:#?}"
    );
}

#[test]
fn pages_under_a_bad_scripts_list_report_only_it() {
    // Each page calls what the missing script would define, so it would fail on its own were it rendered.
    let calls = "---\ntitle: P\n---\n{{ from_script() }}\n";
    let tmp = site(&[
        ("content/blog/_dir.toml", "scripts = [\"nope.rhai\"]\n"),
        ("content/blog/a.md", calls),
        ("content/blog/b.md", calls),
    ]);
    let failure = Site::load(tmp.path())
        .unwrap()
        .build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap_err();
    assert_eq!(failure.errors.len(), 1, "{:#?}", failure.errors);
    assert!(failure.errors[0].to_string().contains("nope.rhai"));
}

#[test]
fn a_static_template_gets_no_folder_scripts() {
    let tmp = site(&[
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        ("content/site.rhai", "let a = 1;\n"),
        ("static/feed.xml", "---\ntitle: Feed\n---\n<feed/>\n"),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
    let feed = site.pages.iter().find(|p| p.from_static).unwrap();
    assert!(feed.scripts.is_empty());
}

#[test]
fn a_content_template_gets_folder_scripts() {
    let tmp = site(&[
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        ("content/site.rhai", "let a = 1;\n"),
        ("content/feed.xml", "---\ntitle: Feed\n---\n<feed/>\n"),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
    assert_eq!(
        scripts_of(&site, "feed.xml"),
        [tmp.path().join("content/site.rhai")]
    );
}

#[test]
fn a_relative_root_resolves_every_entry() {
    let tmp = site(&[
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        ("content/site.rhai", "let a = 1;\n"),
        ("content/blog/_dir.toml", "scripts = [\"../shared.rhai\"]\n"),
        ("content/shared.rhai", "let s = 1;\n"),
        ("content/blog/a.md", &md("A")),
    ]);
    // The root as `--root .` would give it, and as a path relative to the folder the tests run in.
    for root in [tmp.path().join("."), relative(tmp.path())] {
        let site = Site::load(&root).unwrap();
        assert!(
            site.load_errors.is_empty(),
            "{root:?}: {:#?}",
            site.load_errors
        );
        let page = site
            .pages
            .iter()
            .find(|p| p.rel == Path::new("blog/a.md"))
            .unwrap();
        assert_eq!(page.scripts.len(), 2, "{root:?}: {:?}", page.scripts);
    }
}

#[test]
fn a_bad_entry_hides_no_other_error() {
    let tmp = site(&[
        (
            "content/blog/_dir.toml",
            "scripts = [\"nope.rhai\", \"broken.rhai\", \"t.rhai\"]\n",
        ),
        ("content/blog/broken.rhai", "let = ;\n"),
        ("content/blog/t.rhai", "let t = 1;\n"),
        (
            "content/blog/inner/_dir.toml",
            "scripts = [\"../t.rhai\"]\n",
        ),
        ("content/blog/inner/a.md", &md("A")),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    let messages = load_messages(&tmp, &site);
    assert_eq!(messages.len(), 3, "{messages:#?}");
    let has = |prefix: &str, word: &str| {
        messages
            .iter()
            .any(|m| m.starts_with(prefix) && m.contains(word))
    };
    assert!(
        has("content/blog/_dir.toml: ", "nope.rhai"),
        "{messages:#?}"
    );
    assert!(has("content/blog/broken.rhai", ""), "{messages:#?}");
    assert!(
        has("content/blog/inner/_dir.toml: ", "already a folder script"),
        "{messages:#?}"
    );
}

#[test]
fn odd_entries_say_what_is_wrong() {
    for (entry, words) in [
        ("", "empty name"),
        (".rhai", "no name before `.rhai`"),
        ("sub\\\\s.rhai", "separate folders with `/`"),
        // Out of `content/` and out of the site, which a `..` taken back by the next `..` would turn into `s.rhai`.
        ("../../s.rhai", "leads outside content/"),
    ] {
        let tmp = site(&[
            ("content/_dir.toml", &format!("scripts = [\"{entry}\"]\n")),
            ("content/s.rhai", "let s = 1;\n"),
            ("content/a.md", &md("A")),
        ]);
        let site = Site::load(tmp.path()).unwrap();
        let messages = load_messages(&tmp, &site);
        assert_eq!(messages.len(), 1, "{entry}: {messages:#?}");
        assert!(messages[0].contains(words), "{entry}: {messages:#?}");
    }
}

#[test]
fn a_script_beside_an_asset_or_of_another_case_is_no_sidecar() {
    let tmp = site(&[
        (
            "content/_dir.toml",
            "scripts = [\"logo.rhai\", \"index.RHAI\"]\n",
        ),
        ("content/logo.rhai", "let l = 1;\n"),
        ("content/logo.png", "png"),
        ("content/index.RHAI", "let i = 1;\n"),
        ("content/index.md", &md("Index")),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    // A filesystem that ignores case makes `index.RHAI` the sidecar of `index.md`.
    if tmp.path().join("content/INDEX.md").exists() {
        return;
    }
    assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
}

#[test]
fn a_sidecar_named_as_a_folder_script_drops_its_folder() {
    let calls = "---\ntitle: P\n---\n{{ from_script() }}\n";
    let tmp = site(&[
        ("content/blog/_dir.toml", "scripts = [\"index.rhai\"]\n"),
        ("content/blog/index.md", &md("Index")),
        ("content/blog/index.rhai", "let i = 1;\n"),
        ("content/blog/a.md", calls),
        ("content/about.md", &md("About")),
    ]);
    let failure = Site::load(tmp.path())
        .unwrap()
        .build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap_err();
    assert_eq!(failure.errors.len(), 1, "{:#?}", failure.errors);
    let message = failure.errors[0].to_string();
    assert!(
        message.contains("content/blog/_dir.toml")
            && message.contains("sidecar of `content/blog/index.md`"),
        "{message}"
    );
}

#[cfg(unix)]
#[test]
fn links_are_compared_by_the_file_they_lead_to() {
    let tmp = site(&[
        ("reuben.toml", "ignore = [\"content/hidden\"]\n"),
        ("content/_dir.toml", "scripts = [\"s.rhai\"]\n"),
        ("content/s.rhai", "let s = 1;\n"),
        ("content/blog/_dir.toml", "scripts = [\"again.rhai\"]\n"),
        ("content/blog/a.md", &md("A")),
        ("content/ignored/_dir.toml", "scripts = [\"h.rhai\"]\n"),
        ("content/ignored/a.md", &md("A")),
        ("content/hidden/h.rhai", "let h = 1;\n"),
        ("content/side/_dir.toml", "scripts = [\"linked.rhai\"]\n"),
        ("content/side/index.md", &md("Index")),
        ("content/side/index.rhai", "let i = 1;\n"),
    ]);
    let link = |target: &str, at: &str| {
        std::os::unix::fs::symlink(tmp.path().join(target), tmp.path().join(at)).unwrap();
    };
    link("content/s.rhai", "content/blog/again.rhai");
    link("content/hidden/h.rhai", "content/ignored/h.rhai");
    link("content/side/index.rhai", "content/side/linked.rhai");
    // Under a relative root, only following the links shows two paths are one file.
    let root = relative(tmp.path());
    let site = Site::load(&root).unwrap();
    let prefix = format!("{}/", root.display());
    let messages: Vec<String> = site
        .load_errors
        .iter()
        .map(|e| e.to_string().replace(&prefix, ""))
        .collect();
    assert_eq!(messages.len(), 3, "{messages:#?}");
    let has = |prefix: &str, word: &str| {
        messages
            .iter()
            .any(|m| m.starts_with(prefix) && m.contains(word))
    };
    assert!(
        has("content/blog/_dir.toml: ", "already a folder script"),
        "{messages:#?}"
    );
    assert!(
        has("content/ignored/_dir.toml: ", "content/hidden/h.rhai"),
        "{messages:#?}"
    );
    assert!(has("content/side/_dir.toml: ", "sidecar"), "{messages:#?}");
}
