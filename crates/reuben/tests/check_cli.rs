use assert_cmd::Command;
use assert_fs::TempDir;
use assert_fs::prelude::*;

fn reuben() -> Command {
    Command::cargo_bin("reuben").unwrap()
}

fn site(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

fn check(tmp: &TempDir) -> assert_cmd::assert::Assert {
    reuben().args(["check", "--root"]).arg(tmp.path()).assert()
}

fn last_line(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .lines()
        .last()
        .unwrap_or("")
        .to_string()
}

#[test]
fn check_passes_a_clean_site() {
    let tmp = site(&[
        (
            "content/index.md",
            "---\ntitle: Home\n---\n# Home\n\nSee [the about page](/about/).\n",
        ),
        ("content/about.md", "---\ntitle: About\n---\nAbout.\n"),
    ]);
    let out = check(&tmp).success().get_output().clone();
    assert_eq!(last_line(&out.stderr), "No problems found in 2 pages");
    assert!(!tmp.path().join("dist").exists());
}

#[test]
fn check_passes_with_a_finding_by_default() {
    let tmp = site(&[(
        "content/a.md",
        "---\ntitle: A\n---\n# A\n\n[click here](/a/)\n",
    )]);
    let out = check(&tmp)
        .success()
        .stderr(predicates::str::contains("warning[link-text]"))
        .stderr(predicates::str::contains("--> "))
        .stderr(predicates::str::contains("content/a.md:6:"))
        .get_output()
        .clone();
    assert_eq!(last_line(&out.stderr), "Found 1 warning in 1 file");
    assert!(!tmp.path().join("dist").exists());
}

#[test]
fn check_fails_on_a_finding_with_fail_on_warning() {
    let tmp = site(&[(
        "content/a.md",
        "---\ntitle: A\n---\n# A\n\n[click here](/a/)\n",
    )]);
    let out = reuben()
        .args(["check", "--fail-on-warning", "--root"])
        .arg(tmp.path())
        .assert()
        .code(1)
        .get_output()
        .clone();
    assert_eq!(last_line(&out.stderr), "Found 1 warning in 1 file");
}

#[test]
fn check_fails_on_a_plain_warning_with_fail_on_warning() {
    let tmp = site(&[
        ("reuben.toml", "sitemap = true\n"),
        ("content/a.md", "---\ntitle: A\n---\n# A\n"),
    ]);
    let out = check(&tmp).success().get_output().clone();
    assert_eq!(last_line(&out.stderr), "Found 1 warning");
    let out = reuben()
        .args(["check", "--fail-on-warning", "--root"])
        .arg(tmp.path())
        .assert()
        .code(1)
        .get_output()
        .clone();
    assert_eq!(last_line(&out.stderr), "Found 1 warning");
}

#[test]
fn check_fails_on_an_error_without_the_flag() {
    let tmp = site(&[("content/a.md", "---\ntitle: A\n---\n{{ nope( }}\n")]);
    let out = check(&tmp).code(1).get_output().clone();
    assert_eq!(last_line(&out.stderr), "Found 1 error in 1 file");
}

#[test]
fn check_counts_errors_and_findings() {
    let tmp = site(&[
        (
            "content/a.md",
            "---\ntitle: A\n---\n{{ nope( }}\n\n{{ also( }}\n",
        ),
        (
            "content/b.md",
            "---\ntitle: B\n---\n# B\n\n[click here](/b/)\n",
        ),
    ]);
    let out = check(&tmp).code(1).get_output().clone();
    assert_eq!(
        last_line(&out.stderr),
        "Found 2 errors and 1 warning in 2 files"
    );
    assert!(!tmp.path().join("dist").exists());
}

#[test]
fn module_note_is_printed() {
    let tmp = site(&[
        (
            "modules/card.rhai",
            "// a card\nfn card() { raw(\"<a href='/a/'>read more</a>\") }\n",
        ),
        ("content/_dir.toml", "modules = [\"card\"]\n"),
        (
            "content/a.md",
            "---\ntitle: A\n---\n# A\n\n{{ card::card() }}\n",
        ),
    ]);
    check(&tmp).success().stderr(predicates::str::contains(
        "= note: from modules/card.rhai:2",
    ));
}

#[test]
fn diagnostics_name_files_relative_to_the_root() {
    let tmp = site(&[
        (
            "modules/card.rhai",
            "// a card\nfn card() { raw(\"<a href='/a/'>read more</a>\") }\n",
        ),
        ("modules/fail.rhai", "fn fail() {\n    throw \"boom\";\n}\n"),
        ("content/_dir.toml", "modules = [\"card\", \"fail\"]\n"),
        (
            "content/a.md",
            "---\ntitle: A\n---\n# A\n\n{{ card::card() }}\n",
        ),
        (
            "content/b.md",
            "---\ntitle: B\n---\n# One\n\n<h1>Two</h1>\n",
        ),
        (
            "content/c.md",
            "---\ntitle: C\n---\n# C\n\n{{ fail::fail() }}\n",
        ),
        ("content/d.md", "---\ndraft: false\n---\n# D\n"),
    ]);
    assert!(tmp.path().is_absolute());
    let out = check(&tmp).code(1).get_output().clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    for expected in [
        "--> content/a.md:6:1",
        "= note: from modules/card.rhai:2",
        "--> content/b.md (built as b/index.html, line ",
        "--> content/c.md:6:",
        "= in function `fail` (modules/fail.rhai:2:",
        "error: content/d.md: front matter: `title` is required",
    ] {
        assert!(stderr.contains(expected), "{expected:?} in:\n{stderr}");
    }
    let root = tmp.path().display().to_string();
    assert!(!stderr.contains(&root), "{root} in:\n{stderr}");
}

#[test]
fn built_location_for_html_findings() {
    let tmp = site(&[(
        "content/a.md",
        "---\ntitle: A\n---\n# One\n\n<h1>Two</h1>\n",
    )]);
    check(&tmp)
        .success()
        .stderr(predicates::str::contains("(built as a/index.html, line "));
}

#[test]
fn check_attributes_an_a11y_finding_in_include_output_to_the_include_line() {
    let tmp = site(&[
        (
            "includes/card.md",
            "Intro.\n\n[click here](/a/)\n\nThen\n[read more](/a/).\n",
        ),
        (
            "content/a.md",
            "---\ntitle: A\n---\n# A\n\n{{ include(\"card.md\") }}\n",
        ),
    ]);
    let out = check(&tmp).success().get_output().clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    for expected in [
        "warning[link-text]",
        "--> content/a.md:6:1",
        "= note: from includes/card.md:3\n",
        "= note: from includes/card.md:5\n",
    ] {
        assert!(stderr.contains(expected), "{expected:?} in:\n{stderr}");
    }
    assert_eq!(stderr.matches("= note: from").count(), 2, "{stderr}");
}

#[test]
fn cli_shows_in_function_frames() {
    let tmp = site(&[
        ("modules/fail.rhai", "fn fail() {\n    throw \"boom\";\n}\n"),
        ("content/_dir.toml", "modules = [\"fail\"]\n"),
        (
            "includes/risky.md",
            "Risky:\n\n{{ import \"fail\" as fail; fail::fail() }}\n",
        ),
        (
            "content/a.md",
            "---\ntitle: A\n---\n# A\n\n{{ fail::fail() }}\n",
        ),
        (
            "content/b.md",
            "---\ntitle: B\n---\n# B\n\n{{ include(\"risky.md\") }}\n",
        ),
    ]);
    let out = check(&tmp).code(1).get_output().clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    for expected in [
        "--> content/a.md:6:",
        "--> includes/risky.md:3:",
        "= in function `fail` (modules/fail.rhai:2:",
    ] {
        assert!(stderr.contains(expected), "{expected:?} in:\n{stderr}");
    }
    assert_eq!(
        stderr
            .matches("= in function `fail` (modules/fail.rhai:2:")
            .count(),
        2,
        "{stderr}"
    );
    assert!(!stderr.contains("in include"), "{stderr}");
}

#[test]
fn failed_check_counts_plain_warnings() {
    let tmp = site(&[
        ("reuben.toml", "sitemap = true\n"),
        ("content/a.md", "---\ntitle: A\n---\n{{ nope( }}\n"),
    ]);
    let out = check(&tmp).code(1).get_output().clone();
    assert_eq!(
        last_line(&out.stderr),
        "Found 1 error and 1 warning in 1 file"
    );
}

#[test]
fn prev_address_warning_is_listed() {
    let tmp = site(&[
        (
            "content/blog/_dir.toml",
            "prev_address = \"/:year/:slug/\"\n",
        ),
        ("content/blog/x.md", "---\ntitle: X\n---\nx\n"),
    ]);
    let out = check(&tmp).success().get_output().clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("warning: content/blog/x.md gets no redirect from `prev_address`"),
        "{stderr}"
    );
    assert_eq!(last_line(&out.stderr), "Found 1 warning");
}

/// Two posts tagged `Rust` and `Web` between them, with a page per tag and `extra` added to the config.
fn term_site(extra: &str) -> TempDir {
    site(&[
        (
            "reuben.toml",
            &format!("title = \"S\"\n[taxonomies.tags]\n{extra}"),
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\ntags: [Rust, Web]\n---\n# A\n",
        ),
        (
            "content/blog/b.md",
            "---\ntitle: B\ntags: [Rust]\n---\n# B\n",
        ),
        (
            "content/tags/term.md",
            "---\ntitle: Tag\ngenerate: {from: taxonomies.tags, address: /tags/:slug/, title: name}\n---\n# Tag\n",
        ),
    ])
}

#[test]
fn build_and_check_count_term_pages() {
    // Two posts and the term pages `rust` and `web`; the term file makes no page of its own.
    let tmp = term_site("");
    let out = check(&tmp).success().get_output().clone();
    assert_eq!(last_line(&out.stderr), "No problems found in 4 pages");
    reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .success()
        .stdout(predicates::str::contains("Built 4 pages"));
}

#[test]
fn check_shows_a_slugs_entry_no_page_uses() {
    let tmp = term_site("[taxonomies.tags.slugs]\nGolang = \"go\"\n");
    let out = check(&tmp).success().get_output().clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(
            "warning: reuben.toml: `taxonomies.tags.slugs.Golang` maps a term no page uses"
        ),
        "{stderr}"
    );
    assert_eq!(last_line(&out.stderr), "Found 1 warning");
}
