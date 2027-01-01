use assert_cmd::Command;
use assert_fs::TempDir;
use assert_fs::prelude::*;
use predicates::Predicate;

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

fn stdout_of(assert: assert_cmd::assert::Assert) -> String {
    String::from_utf8(assert.get_output().stdout.clone()).unwrap()
}

#[test]
fn explain_prints_aligned_rows() {
    let tmp = site(&[
        ("reuben.toml", "title = \"T\"\n"),
        ("content/blog/_dir.toml", "# folder\n\nsection = \"blog\"\n"),
        ("content/blog/post.md", "---\ntitle: Hello\n---\nBody.\n"),
    ]);
    let out = stdout_of(
        reuben()
            .args(["explain", "blog/post.md", "--root"])
            .arg(tmp.path())
            .assert()
            .success(),
    );
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "content/blog/post.md (/blog/post/)");
    assert_eq!(lines[1], "");
    let title =
        predicates::str::is_match(r#"^page\.title\s+"Hello"\s+content/blog/post\.md:2$"#).unwrap();
    assert!(lines.iter().any(|l| title.eval(l)), "{out}");
    let section =
        predicates::str::is_match(r#"^page\.section\s+"blog"\s+content/blog/_dir\.toml:3$"#)
            .unwrap();
    assert!(lines.iter().any(|l| section.eval(l)), "{out}");
    assert!(lines.iter().any(|l| l.ends_with("  computed")), "{out}");
    assert!(
        lines.iter().any(|l| l.ends_with("  collection blog")),
        "{out}"
    );
    assert!(lines.iter().any(|l| l.ends_with("  built-in")), "{out}");
    // Rows line up: the value column starts two spaces after the longest name in every row.
    let rows = &lines[2..];
    let width = rows
        .iter()
        .map(|r| r.split_whitespace().next().unwrap().chars().count())
        .max()
        .unwrap();
    for row in rows {
        let chars: Vec<char> = row.chars().collect();
        assert!(
            chars[width] == ' ' && chars[width + 1] == ' ' && chars[width + 2] != ' ',
            "{row:?}"
        );
    }
}

#[test]
fn explain_prints_a_module_function_row() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(c, unit) {\n    c\n}\n"),
        (
            "content/_dir.toml",
            "modules = [{ path = \"price\", as = \"p\" }]\n",
        ),
        ("content/a.md", "---\ntitle: A\n---\nA\n"),
    ]);
    let out = stdout_of(
        reuben()
            .args(["explain", "a.md", "--root"])
            .arg(tmp.path())
            .assert()
            .success(),
    );
    let row =
        predicates::str::is_match(r"^p::format/2\s+\(c, unit\)\s+modules/price\.rhai:1$").unwrap();
    assert!(out.lines().any(|l| row.eval(l)), "{out}");
}

#[test]
fn explain_reports_errors_and_exits_1() {
    let tmp = site(&[
        ("content/a.md", "---\ntitle: A\n---\nA\n"),
        ("content/a.rhai", "throw \"boom\";\n"),
    ]);
    reuben()
        .args(["explain", "a.md", "--root"])
        .arg(tmp.path())
        .assert()
        .code(1)
        .stdout(predicates::str::contains("page.title"))
        .stderr(predicates::str::contains("boom"));
}

#[test]
fn explain_unknown_page_fails() {
    let tmp = site(&[("content/a.md", "---\ntitle: A\n---\nA\n")]);
    reuben()
        .args(["explain", "/nope/", "--root"])
        .arg(tmp.path())
        .assert()
        .code(1)
        .stderr(predicates::str::contains("/nope/"));
}

#[test]
fn an_error_about_the_root_names_it_as_dot() {
    let tmp = site(&[("content/a.md", "---\ntitle: A\n---\nA\n")]);
    assert!(tmp.path().is_absolute());
    let out = reuben()
        .args(["explain", "nope", "--root"])
        .arg(tmp.path())
        .assert()
        .code(1)
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("error: :"), "{stderr}");
    assert!(
        stderr.starts_with("error: .: no page matches `nope`"),
        "{stderr}"
    );
}

#[test]
fn explain_prints_a_folder_script_row() {
    let tmp = site(&[
        ("content/blog/_dir.toml", "scripts = [\"blog.rhai\"]\n"),
        (
            "content/blog/blog.rhai",
            "// helpers\n\nlet who = \"blog\";\n",
        ),
        ("content/blog/post.md", "---\ntitle: Hello\n---\nBody.\n"),
    ]);
    let out = stdout_of(
        reuben()
            .args(["explain", "blog/post.md", "--root"])
            .arg(tmp.path())
            .assert()
            .success(),
    );
    let who = predicates::str::is_match(
        r#"^who\s+"blog"\s+folder script content/blog/blog\.rhai:3 \(content/blog/_dir\.toml\)$"#,
    )
    .unwrap();
    assert!(out.lines().any(|l| who.eval(l)), "{out}");
    let run = predicates::str::is_match(
        r#"^scripts\s+1 of 1\s+folder script content/blog/blog\.rhai \(content/blog/_dir\.toml\)$"#,
    )
    .unwrap();
    assert!(out.lines().any(|l| run.eval(l)), "{out}");
}

const MEMBER: &str = "---\ntitle: T\ngenerate:\n  from: data.team\n  address: /team/:slug/\n  title: name\n---\nmember\n";

#[test]
fn explain_lists_the_pages_a_generate_file_makes_before_the_names() {
    let tmp = site(&[
        (
            "data/team.toml",
            "[alice]\nname = \"Alice\"\n\n[bob]\nname = \"Bob\"\n",
        ),
        ("content/team/member.md", MEMBER),
    ]);
    let out = stdout_of(
        reuben()
            .args(["explain", "team/member.md", "--root"])
            .arg(tmp.path())
            .assert()
            .success(),
    );
    assert!(
        out.starts_with(
            "content/team/member.md makes 2 pages from data.team:\n\
             \x20 alice  /team/alice/\n\
             \x20 bob    /team/bob/\n\
             \n\
             content/team/member.md (/team/alice/)\n\
             \n"
        ),
        "{out}"
    );
    let title = predicates::str::is_match(r#"^page\.title\s+"Alice"\s+"#).unwrap();
    assert!(out.lines().any(|l| title.eval(l)), "{out}");
}

#[test]
fn explain_says_a_generate_file_with_no_items_makes_no_pages() {
    let tmp = site(&[
        ("data/team.toml", "# nobody yet\n"),
        ("content/team/member.md", MEMBER),
    ]);
    let out = stdout_of(
        reuben()
            .args(["explain", "team/member.md", "--root"])
            .arg(tmp.path())
            .assert()
            .success(),
    );
    assert!(
        out.starts_with(
            "content/team/member.md makes no pages from data.team\n\
             \n\
             content/team/member.md\n\
             \n"
        ),
        "{out}"
    );
}

#[test]
fn explain_lists_the_numbered_pages_of_a_paginated_file() {
    let tmp = site(&[
        (
            "content/blog/index.md",
            "---\ntitle: Blog\npaginate:\n  from: collections.blog\n  size: 1\n---\nlist\n",
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\ndate: 2026-01-01\n---\nA\n",
        ),
        (
            "content/blog/b.md",
            "---\ntitle: B\ndate: 2026-01-02\n---\nB\n",
        ),
        (
            "content/blog/c.md",
            "---\ntitle: C\ndate: 2026-01-03\n---\nC\n",
        ),
    ]);
    let out = stdout_of(
        reuben()
            .args(["explain", "content/blog/index.md", "--root"])
            .arg(tmp.path())
            .assert()
            .success(),
    );
    assert!(
        out.starts_with(
            "content/blog/index.md makes 3 pages from collections.blog:\n\
             \x20 page 1  /blog/\n\
             \x20 page 2  /blog/page/2/\n\
             \x20 page 3  /blog/page/3/\n\
             \n\
             content/blog/index.md (/blog/)\n\
             \n"
        ),
        "{out}"
    );

    let out = stdout_of(
        reuben()
            .args(["explain", "/blog/page/2/", "--root"])
            .arg(tmp.path())
            .assert()
            .success(),
    );
    assert!(
        out.starts_with("content/blog/index.md (/blog/page/2/)\n\n"),
        "{out}"
    );
}

#[test]
fn explain_lists_every_page_of_a_file_pairing_generate_with_paginate() {
    let tmp = site(&[
        (
            "data/authors.toml",
            "[ann]\nbooks = [\"A1\", \"A2\", \"A3\"]\n\n[bob]\nbooks = []\n",
        ),
        (
            "content/authors/author.md",
            "---\ntitle: T\ngenerate:\n  from: data.authors\n  address: /authors/:slug/\npaginate:\n  from: item.books\n  size: 2\n---\nauthor\n",
        ),
    ]);
    let out = stdout_of(
        reuben()
            .args(["explain", "authors/author.md", "--root"])
            .arg(tmp.path())
            .assert()
            .success(),
    );
    for url in ["/authors/ann/", "/authors/ann/page/2/", "/authors/bob/"] {
        assert!(
            out.lines().any(|l| l.ends_with(&format!("  {url}"))),
            "{url}: {out}"
        );
    }
    let out = stdout_of(
        reuben()
            .args(["explain", "/authors/ann/page/2/", "--root"])
            .arg(tmp.path())
            .assert()
            .success(),
    );
    assert!(
        out.starts_with("content/authors/author.md (/authors/ann/page/2/)\n"),
        "{out}"
    );
    for name in ["item", "item_key", "pager"] {
        assert!(
            out.lines()
                .any(|l| l.split_whitespace().next() == Some(name)),
            "{name}: {out}"
        );
    }
}
