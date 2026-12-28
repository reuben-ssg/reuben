//! Folder scripts: `scripts` in a `_dir.toml` names `.rhai` files that run for every page beneath it.

use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::site::{BuildOptions, PageKey, Site};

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
        has(
            "content/blog/inner/_dir.toml: ",
            "`../t.rhai` is already a folder script of `content/blog/_dir.toml`,"
        ),
        "{messages:#?}"
    );
    // The outer file is named from the root, as every other path in a message.
    assert!(
        site.load_errors
            .iter()
            .any(|e| e.to_string().contains("of `content/blog/_dir.toml`,")),
        "{:?}",
        site.load_errors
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

// ----- running folder scripts -----

fn build(tmp: &TempDir) -> Result<(), reuben_core::site::Failure> {
    let site = Site::load(tmp.path())?;
    site.build(&BuildOptions {
        drafts: false,
        out: tmp.path().join("dist"),
        jobs: None,
    })
    .map(|_| ())
}

/// The built page at `url`, a path under the site such as `blog/a`.
fn built(tmp: &TempDir, url: &str) -> String {
    build(tmp).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    std::fs::read_to_string(tmp.path().join("dist").join(url).join("index.html")).unwrap()
}

#[test]
fn folder_functions_reach_blocks_and_layouts() {
    let tmp = site(&[
        ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
        (
            "content/blog/blog.rhai",
            "fn badge(x) { \"[\" + x + \"]\" }\n",
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\n---\n{{ badge(\"page\") }}\n",
        ),
        (
            "layouts/default.html",
            "{{ content }}<i>{{ badge(\"layout\") }}</i>",
        ),
    ]);
    let html = built(&tmp, "blog/a");
    assert!(
        html.contains("[page]") && html.contains("<i>[layout]</i>"),
        "{html}"
    );
}

#[test]
fn outer_scripts_run_first() {
    let tmp = site(&[
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        ("content/site.rhai", "let who = \"site\";\n"),
        ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
        ("content/blog/blog.rhai", "who += \"/blog\";\n"),
        ("content/blog/a.rhai", "who += \"/page\";\n"),
        ("content/blog/a.md", "---\ntitle: A\n---\n<{{ who }}>\n"),
    ]);
    let html = built(&tmp, "blog/a");
    assert!(html.contains("site/blog/page"), "{html}");
}

#[test]
fn a_later_function_overrides() {
    let files = [
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        ("content/site.rhai", "fn label() { \"site\" }\n"),
        ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
        ("content/blog/blog.rhai", "fn label() { \"blog\" }\n"),
        ("content/blog/a.md", "---\ntitle: A\n---\n<{{ label() }}>\n"),
        ("content/b.md", "---\ntitle: B\n---\n<{{ label() }}>\n"),
    ];
    let tmp = site(&files);
    assert!(built(&tmp, "blog/a").contains("&lt;blog&gt;"));
    assert!(built(&tmp, "b").contains("&lt;site&gt;"));
    tmp.child("content/blog/a.rhai")
        .write_str("fn label() { \"page\" }\n")
        .unwrap();
    assert!(built(&tmp, "blog/a").contains("&lt;page&gt;"));
}

#[test]
fn same_name_other_arity_both_stay() {
    let tmp = site(&[
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        ("content/site.rhai", "fn f(a) { \"one\" }\n"),
        ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
        ("content/blog/blog.rhai", "fn f(a, b) { \"two\" }\n"),
        (
            "content/blog/a.md",
            "---\ntitle: A\n---\n{{ f(1) }} {{ f(1, 2) }}\n",
        ),
    ]);
    let html = built(&tmp, "blog/a");
    assert!(html.contains("one two"), "{html}");
}

#[test]
fn a_later_script_calls_an_earlier_function() {
    let tmp = site(&[
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        (
            "content/site.rhai",
            "const MARK = \"*\";\nfn mark(x) { global::MARK + x }\n",
        ),
        ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
        (
            "content/blog/blog.rhai",
            "const END = \"!\";\nconst MARK = \"#\";\nfn loud(x) { mark(x) + global::END }\nlet at_load = loud(\"a\");\n",
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\n---\n{{ at_load }} {{ loud(\"b\") }}\n",
        ),
    ]);
    let html = built(&tmp, "blog/a");
    // Each function keeps the constants of the script that defined it, though a later script shadows one.
    assert!(html.contains("*a! *b!"), "{html}");
}

#[test]
fn a_function_calls_the_versions_defined_before_it() {
    let tmp = site(&[
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        (
            "content/site.rhai",
            "fn label() { \"site\" }\nfn show_site() { label() }\n",
        ),
        ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
        ("content/blog/blog.rhai", "fn show_blog() { label() }\n"),
        ("content/blog/a.rhai", "fn label() { \"page\" }\n"),
        (
            "content/blog/a.md",
            "---\ntitle: A\n---\n{{ show_site() }} {{ show_blog() }} {{ label() }}\n",
        ),
    ]);
    // The sidecar's `label` replaces the site's for the page's blocks, but not inside functions defined before it.
    let html = built(&tmp, "blog/a");
    assert!(html.contains("site site page"), "{html}");
}

#[test]
fn a_folder_function_named_after_a_helper_is_hidden() {
    let tmp = site(&[
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        ("content/site.rhai", "fn escape(s) { \"MINE\" }\n"),
        ("content/a.md", "---\ntitle: A\n---\n{{ escape(\"<\") }}\n"),
    ]);
    let html = built(&tmp, "a");
    assert!(
        !html.contains("MINE") && html.contains("&amp;lt;"),
        "{html}"
    );
}

#[test]
fn imports_carry_from_a_folder_script() {
    let tmp = site(&[
        ("modules/m.rhai", "fn f() { \"from m\" }\n"),
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        ("content/site.rhai", "import \"m\" as m;\n"),
        ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
        ("content/blog/blog.rhai", "let early = m::f();\n"),
        (
            "content/blog/a.md",
            "---\ntitle: A\n---\n{{ early }}, {{ m::f() }}\n",
        ),
        ("layouts/default.html", "{{ content }}<i>{{ m::f() }}</i>"),
    ]);
    let html = built(&tmp, "blog/a");
    assert!(
        html.contains("from m, from m") && html.contains("<i>from m</i>"),
        "{html}"
    );
}

#[test]
fn a_runtime_error_names_each_page() {
    let tmp = site(&[
        ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
        (
            "content/blog/blog.rhai",
            "let year = page.date.sub_string(0, 4);\n",
        ),
        ("content/blog/a.md", &md("A")),
        ("content/blog/b.md", &md("B")),
        ("content/c.md", &md("C")),
    ]);
    let failure = build(&tmp).unwrap_err();
    assert_eq!(failure.errors.len(), 1, "{:#?}", failure.errors);
    let error = &failure.errors[0];
    assert!(error.path.ends_with("content/blog/blog.rhai"), "{error:?}");
    let reuben_core::ErrorKind::Script(script) = &error.kind else {
        panic!("{error:?}");
    };
    assert_eq!(
        script.pages,
        [
            PageKey::new(tmp.path().join("content/blog/a.md")),
            PageKey::new(tmp.path().join("content/blog/b.md"))
        ]
    );
}

#[test]
fn a_page_beneath_a_failed_script_is_skipped() {
    let calls = "---\ntitle: P\n---\n{{ from_script() }}\n";
    let tmp = site(&[
        ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
        (
            "content/blog/blog.rhai",
            "fn from_script() { 1 }\nlet = ;\n",
        ),
        ("content/blog/a.md", calls),
        ("content/blog/b.md", calls),
        ("content/c.md", &md("C")),
    ]);
    let failure = build(&tmp).unwrap_err();
    assert_eq!(failure.errors.len(), 1, "{:#?}", failure.errors);
    assert!(failure.errors[0].path.ends_with("content/blog/blog.rhai"));
}

#[test]
fn a_folder_script_reads_summaries_and_tocs_of_a_collection() {
    let tmp = site(&[
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        (
            "content/site.rhai",
            "let listed = collections.blog.map(|p| p.summary + \"/\" + p.toc.len() + \",\");\n",
        ),
        (
            "content/blog/b.md",
            "---\ntitle: B\n---\nOpening words.\n\n## Part\n\nMore.\n",
        ),
        ("content/a.md", "---\ntitle: A\n---\n[{{ listed }}]\n"),
    ]);
    let html = built(&tmp, "a");
    assert!(html.contains("Opening words./1,"), "{html}");
}

#[test]
fn a_missing_module_in_a_folder_script_is_one_error() {
    let tmp = site(&[
        ("modules/m.rhai", "fn f() { 1 }\n"),
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        ("content/site.rhai", "let x = m::f();\n"),
        ("content/blog/p1.md", &md("P1")),
        ("content/blog/p2.md", &md("P2")),
        ("content/p3.md", &md("P3")),
    ]);
    let failure = build(&tmp).unwrap_err();
    assert_eq!(failure.errors.len(), 1, "{:#?}", failure.errors);
    let reuben_core::ErrorKind::Script(script) = &failure.errors[0].kind else {
        panic!("{:#?}", failure.errors);
    };
    assert_eq!(script.pages.len(), 3, "{script:?}");
    assert!(
        script
            .message
            .contains("the pages that run this folder script")
            && script.message.contains("modules/m.rhai"),
        "{}",
        script.message
    );
}

#[test]
fn a_frame_in_a_folder_script_is_placed_past_its_imports() {
    // The function is on the first line, where the imports the script is compiled with go.
    let line = "fn boom(x) { m::f(); x.nope() }";
    let tmp = site(&[
        ("modules/m.rhai", "fn f() { 1 }\n"),
        (
            "content/_dir.toml",
            "modules = [\"m\"]\nscripts = [\"site.rhai\"]\n",
        ),
        ("content/site.rhai", &format!("{line}\n")),
        ("content/a.md", "---\ntitle: A\n---\n{{ boom(2) }}\n"),
        // Called as a later folder script runs, rather than from a block.
        ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
        ("content/blog/blog.rhai", "let r = boom(3);\n"),
        ("content/blog/b.md", &md("B")),
    ]);
    let failure = build(&tmp).unwrap_err();
    assert_eq!(failure.errors.len(), 2, "{:#?}", failure.errors);
    let nope = line.find("nope").unwrap() + 1;
    for error in &failure.errors {
        let reuben_core::ErrorKind::Script(script) = &error.kind else {
            panic!("{:#?}", failure.errors);
        };
        let frame = &script.stack[0];
        assert!(frame.file.ends_with("content/site.rhai"), "{script:?}");
        assert_eq!(frame.line, 1, "{script:?}");
        assert!(
            (nope - 2..=nope).contains(&frame.column),
            "column {} for `nope` at {nope}: {script:?}",
            frame.column
        );
    }
}

#[test]
fn a_private_function_stays_in_its_script() {
    let tmp = site(&[
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        (
            "content/site.rhai",
            "private fn secret() { 1 }\nfn open() { secret() + 1 }\n",
        ),
        ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
        (
            "content/blog/blog.rhai",
            "let via = open();\nlet direct = if is_def_fn(\"secret\", 0) { \"seen\" } else { \"hidden\" };\n",
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\n---\n{{ via }} {{ direct }} {{ if is_def_fn(\"secret\", 0) { \"seen\" } else { \"hidden\" } }}\n",
        ),
    ]);
    let html = built(&tmp, "blog/a");
    assert!(html.contains("2 hidden hidden"), "{html}");
}

/// Rhai 1.27 shared the lookups a function made with its caller, so a second call of `open` left `secret` in reach of
/// `blog.rhai`, and a single call left it there whenever two lookups shared a slot of that memory.
#[test]
fn a_private_function_stays_in_its_script_however_often_it_runs() {
    let tmp = site(&[
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        (
            "content/site.rhai",
            "private fn secret() { 1 }\nfn open() { secret() + 1 }\n",
        ),
        ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
        (
            "content/blog/blog.rhai",
            "let via = open() + open();\nlet direct = if is_def_fn(\"secret\", 0) { \"seen\" } else { \"hidden\" };\n",
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\n---\n{{ via }} {{ direct }} {{ let x = open() + open(); if is_def_fn(\"secret\", 0) { \"seen\" } else { \"hidden\" } }}\n",
        ),
    ]);
    let html = built(&tmp, "blog/a");
    assert!(html.contains("4 hidden hidden"), "{html}");
}

#[test]
fn a_private_function_stays_uncallable_however_often_its_caller_runs() {
    let tmp = site(&[
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        (
            "content/site.rhai",
            "private fn secret() { 1 }\nfn open() { secret() + 1 }\n",
        ),
        ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
        (
            "content/blog/blog.rhai",
            "let via = open() + open();\nlet direct = secret();\n",
        ),
        ("content/blog/a.md", &md("A")),
    ]);
    let failure = build(&tmp).unwrap_err();
    assert_eq!(failure.errors.len(), 1, "{:#?}", failure.errors);
    let text = failure.errors[0].kind.to_string();
    assert!(text.contains("secret"), "{text}");
}

#[test]
fn a_folder_function_calls_its_own_script_after_a_later_one_shadows_a_name() {
    let tmp = site(&[
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        (
            "content/site.rhai",
            "fn name() { \"site\" }\nfn open() { name() }\n",
        ),
        ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
        (
            "content/blog/blog.rhai",
            "fn name() { \"blog\" }\nlet own = name() + name();\nlet via = open();\n",
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\n---\n{{ own }} {{ via }}\n",
        ),
    ]);
    let html = built(&tmp, "blog/a");
    assert!(html.contains("blogblog site"), "{html}");
}

#[test]
fn a_closure_a_folder_function_returns_runs_in_a_block() {
    let tmp = site(&[
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        (
            "content/site.rhai",
            "private fn secret() { 1 }\nfn adder(n) { |x| x + n + secret() }\n",
        ),
        (
            "content/a.md",
            "---\ntitle: A\n---\n{{ let f = adder(2); f.call(3) }} {{ is_def_fn(\"secret\", 0) }}\n",
        ),
    ]);
    let html = built(&tmp, "a");
    assert!(html.contains("6 false"), "{html}");
}

#[test]
fn explain_reports_a_folder_script_that_does_not_parse() {
    let tmp = site(&[
        ("content/_dir.toml", "scripts = [\"site.rhai\"]\n"),
        ("content/site.rhai", "let = ;\n"),
        ("content/a.md", &md("A")),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    let explained = site.explain("a.md").unwrap();
    assert!(
        explained
            .errors
            .iter()
            .any(|e| e.path.ends_with("content/site.rhai")),
        "{:?}",
        explained.errors
    );
}

#[test]
fn a_sidecar_in_a_list_with_a_bad_entry_is_reported_too() {
    let tmp = site(&[
        (
            "content/blog/_dir.toml",
            "scripts = [\"missing.rhai\", \"a.rhai\"]\n",
        ),
        ("content/blog/a.md", &md("A")),
        ("content/blog/a.rhai", "let a = 1;\n"),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    let messages = load_messages(&tmp, &site);
    assert_eq!(messages.len(), 2, "{messages:#?}");
    assert!(
        messages.iter().any(|m| m.contains("missing.rhai")),
        "{messages:#?}"
    );
    assert!(
        messages
            .iter()
            .any(|m| m.contains("is the sidecar of `content/blog/a.md`")),
        "{messages:#?}"
    );
}

#[cfg(unix)]
#[test]
fn a_sidecar_script_is_named_from_the_root_through_a_link() {
    let tmp = site(&[
        ("content/blog/_dir.toml", "scripts = [\"a.rhai\"]\n"),
        ("content/blog/a.md", &md("A")),
        ("content/blog/a.rhai", "let a = 1;\n"),
    ]);
    let outer = TempDir::new().unwrap();
    let link = outer.path().join("site");
    std::os::unix::fs::symlink(tmp.path(), &link).unwrap();
    let site = Site::load(&link).unwrap();
    let shown: Vec<String> = site.load_errors.iter().map(|e| e.to_string()).collect();
    assert!(
        shown
            .iter()
            .any(|m| m.contains("`content/blog/a.rhai` is the sidecar of `content/blog/a.md`")),
        "{shown:#?}"
    );
}
