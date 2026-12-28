use assert_cmd::Command;
use assert_fs::prelude::*;

fn reuben() -> Command {
    Command::cargo_bin("reuben").unwrap()
}

#[test]
fn prints_version() {
    reuben()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicates::str::starts_with("reuben "));
}

fn fixture(name: &str) -> assert_fs::TempDir {
    let tmp = assert_fs::TempDir::new().unwrap();
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../reuben-core/tests/fixtures/sites")
        .join(name);
    tmp.copy_from(src, &["**"]).unwrap();
    tmp
}

#[test]
fn build_succeeds_on_fixture() {
    let tmp = fixture("basic");
    reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .success()
        .stdout(predicates::str::contains(
            "Built 3 pages, copied 2 static files (1 draft skipped)",
        ));
    assert!(tmp.path().join("dist/about/index.html").is_file());
}

#[test]
fn build_failure_exits_1_and_names_file() {
    let tmp = fixture("bad");
    reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .code(1)
        .stderr(predicates::str::contains("error:"))
        .stderr(predicates::str::contains("no-title.md"))
        .stderr(predicates::str::contains("title"));
}

#[test]
fn script_error_shows_snippet() {
    let tmp = fixture("scripted");
    reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .code(1)
        .stderr(predicates::str::contains("broken.md:6:"))
        .stderr(predicates::str::contains("{{ nope( }}"))
        .stderr(predicates::str::contains("^"));
}

#[test]
fn build_accepts_env_flag() {
    let tmp = fixture("basic");
    tmp.child("reuben.production.toml")
        .write_str("title = \"Prod\"\n")
        .unwrap();
    reuben()
        .args(["build", "--env", "production", "--root"])
        .arg(tmp.path())
        .assert()
        .success();
}

#[test]
fn every_command_merges_repeated_envs_in_order() {
    let tmp = fixture("basic");
    tmp.child("reuben.a.toml")
        .write_str("title = \"From A\"\nbase_url = \"https://a.example/\"\nsitemap = true\n")
        .unwrap();
    tmp.child("reuben.b.toml")
        .write_str("title = \"From B\"\n[a11y]\ndisable = [\"no-such-rule\"]\n")
        .unwrap();
    // `b` merges last, so its bad rule fails `check`; without it, `check` passes.
    reuben()
        .args(["check", "--env", "a", "--env", "b", "--root"])
        .arg(tmp.path())
        .assert()
        .code(1)
        .stderr(predicates::str::contains("no-such-rule"));
    tmp.child("reuben.b.toml")
        .write_str("title = \"From B\"\n")
        .unwrap();
    for cmd in ["build", "check"] {
        reuben()
            .args([cmd, "--env", "a", "--env", "b", "--root"])
            .arg(tmp.path())
            .assert()
            .success();
    }
    // `a` set the sitemap and its base URL, and `b` didn't undo them.
    let sitemap = std::fs::read_to_string(tmp.path().join("dist/sitemap.xml")).unwrap();
    assert!(sitemap.contains("https://a.example/"), "{sitemap}");
    reuben()
        .args(["explain", "index.md", "--env", "a", "--env", "b", "--root"])
        .arg(tmp.path())
        .assert()
        .success()
        .stdout(predicates::str::is_match(r#"site\.title +"From B" +reuben\.b\.toml:1"#).unwrap())
        .stdout(
            predicates::str::is_match(
                r#"site\.base_url +"https://a\.example/" +reuben\.a\.toml:2"#,
            )
            .unwrap(),
        );
}

#[test]
fn every_missing_env_is_reported() {
    let tmp = fixture("basic");
    for cmd in [
        &["build"][..],
        &["check"],
        &["serve"],
        &["explain", "index.md"],
    ] {
        reuben()
            .args(cmd)
            .args(["--env", "nope", "--env", "gone", "--root"])
            .arg(tmp.path())
            .assert()
            .code(1)
            .stderr(predicates::str::contains("reuben.nope.toml"))
            .stderr(predicates::str::contains("reuben.gone.toml"));
    }
}

#[test]
fn warnings_print_to_stderr() {
    let tmp = fixture("basic");
    tmp.child("reuben.toml")
        .write_str("sitemap = true\n")
        .unwrap();
    reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .success()
        .stderr(predicates::str::contains("warning: sitemap.xml skipped"));
}

#[test]
fn build_summary_counts_plain_warnings_like_check() {
    let tmp = assert_fs::TempDir::new().unwrap();
    tmp.child("reuben.toml")
        .write_str("sitemap = true\n")
        .unwrap();
    tmp.child("content/a.md")
        .write_str("---\ntitle: A\n---\n# A\n")
        .unwrap();
    let out = reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .success()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(stderr.lines().last(), Some("1 warning"), "{stderr}");

    // A plain warning and a finding count together, and only the finding has a file.
    tmp.child("content/b.md")
        .write_str("---\ntitle: B\n---\n# B\n\n[click here](/b/)\n")
        .unwrap();
    let out = reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .success()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert_eq!(
        stderr.lines().last(),
        Some("2 warnings in 1 file"),
        "{stderr}"
    );
}

#[test]
fn css_highlight_prints_css() {
    reuben()
        .args(["css", "highlight"])
        .assert()
        .success()
        .stdout(predicates::str::contains(".hl-"));
}

#[test]
fn css_highlight_bad_theme_fails() {
    reuben()
        .args(["css", "highlight", "--theme", "nope"])
        .assert()
        .code(1)
        .stderr(predicates::str::contains("nope"));
}

#[test]
fn build_accepts_jobs_flag() {
    let tmp = fixture("basic");
    reuben()
        .args(["build", "--jobs", "2", "--root"])
        .arg(tmp.path())
        .assert()
        .success();
    assert!(tmp.path().join("dist/about/index.html").is_file());
}

fn broken_site(files: &[(&str, &str)]) -> assert_fs::TempDir {
    use assert_fs::prelude::*;
    let tmp = assert_fs::TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

#[test]
fn summary_line_counts_errors_and_files() {
    let tmp = broken_site(&[
        ("content/a.md", "---\n---\nx\n"),
        (
            "content/b.md",
            "---\ntitle: B\n---\n{{ nope( }}\n\n{{ nope2( }}\n",
        ),
    ]);
    reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .code(1)
        .stderr(predicates::str::ends_with("Found 3 errors in 2 files\n"));

    let tmp = broken_site(&[("content/a.md", "---\n---\nx\n")]);
    reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .code(1)
        .stderr(predicates::str::ends_with("Found 1 error in 1 file\n"));
}

#[test]
fn a_css_error_found_directly_and_through_an_import_is_one_error() {
    let tmp = broken_site(&[
        ("content/index.md", "---\ntitle: H\n---\nhi\n"),
        ("static/a.css", "a {\n}}} x {{\n"),
        ("static/b.css", "@import \"a.css\";\nb{color:red}\n"),
    ]);
    // The default root `.` is where a walked path and a resolved import could be spelled differently.
    reuben()
        .current_dir(tmp.path())
        .arg("build")
        .assert()
        .code(1)
        .stderr(predicates::str::contains("--> static/a.css:2:2"))
        .stderr(predicates::str::ends_with("Found 1 error in 1 file\n"));
}

#[test]
fn build_warns_but_succeeds() {
    use assert_fs::prelude::*;
    let tmp = assert_fs::TempDir::new().unwrap();
    tmp.child("content/a.md")
        .write_str("---\ntitle: A\n---\n# A\n\n[click here](/a/)\n")
        .unwrap();
    reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .success()
        .stderr(predicates::str::contains("warning[link-text]"))
        .stderr(predicates::str::contains("1 warning in 1 file"));
    assert!(tmp.path().join("dist/a/index.html").is_file());
}

#[test]
fn check_warns_on_a_missing_field_and_build_does_not() {
    let tmp = assert_fs::TempDir::new().unwrap();
    tmp.child("content/a.md")
        .write_str("---\ntitle: A\n---\n# A\n\n{{ page.titel }}\n")
        .unwrap();
    reuben()
        .args(["check", "--root"])
        .arg(tmp.path())
        .assert()
        .success()
        .stderr(predicates::str::contains("warning[missing-field]"))
        .stderr(predicates::str::contains("did you mean `title`?"));
    reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .success()
        .stderr(predicates::prelude::PredicateBooleanExt::not(
            predicates::str::contains("missing-field"),
        ));
}

#[test]
fn broken_source_link_shows_a_snippet() {
    let tmp = broken_site(&[
        ("content/index.md", "---\ntitle: Home\n---\nhi\n"),
        ("content/a.md", "---\ntitle: A\n---\n[x](@/_index.md)\n"),
    ]);
    reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .code(1)
        .stderr(predicates::str::contains(
            "error: no page `_index.md`; did you mean `index.md`?",
        ))
        .stderr(predicates::str::contains("--> content/a.md:4:"))
        .stderr(predicates::str::contains("[x](@/_index.md)"));
}

#[test]
fn failed_build_still_ends_with_error_summary() {
    use assert_fs::prelude::*;
    let tmp = assert_fs::TempDir::new().unwrap();
    tmp.child("content/a.md")
        .write_str("---\ntitle: A\n---\n# A\n\n[click here](/a/)\n")
        .unwrap();
    tmp.child("content/b.md")
        .write_str("---\ntitle: B\n---\n{{ nope( }}\n")
        .unwrap();
    let out = reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .code(1)
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(lines[lines.len() - 1], "Found 1 error in 1 file");
    assert_eq!(lines[lines.len() - 2], "1 warning in 1 file");
}

fn failing_build(files: &[(&str, &str)]) -> String {
    let tmp = assert_fs::TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    let out = reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .code(1)
        .get_output()
        .stderr
        .clone();
    String::from_utf8(out).unwrap()
}

#[test]
fn asset_miss_in_a_layout_prints_line_and_column() {
    let stderr = failing_build(&[
        ("content/index.md", "---\ntitle: H\n---\nhi"),
        (
            "layouts/default.html",
            "<html>\n<head>\n<link rel=\"stylesheet\" href=\"{{ asset(\"css/nope.css\") }}\">\n</head>\n<body>{{ content }}</body>\n</html>\n",
        ),
    ]);
    assert!(
        stderr.contains("asset `css/nope.css` isn't a static file"),
        "{stderr}"
    );
    assert!(stderr.contains("layouts/default.html:3:"), "{stderr}");
}

#[test]
fn asset_miss_in_a_module_prints_line_and_column() {
    let stderr = failing_build(&[
        ("content/_dir.toml", "modules = [\"logo\"]\n"),
        ("content/index.md", "---\ntitle: H\n---\n{{ logo::logo() }}"),
        (
            "modules/logo.rhai",
            "// logo\nfn logo() {\n    asset(\"img/nope.png\")\n}\n",
        ),
    ]);
    assert!(stderr.contains("modules/logo.rhai:3:"), "{stderr}");
}

fn tree(dir: &std::path::Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut files = std::collections::BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path
                    .strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                files.insert(rel, std::fs::read(&path).unwrap());
            }
        }
    }
    files
}

#[test]
fn build_writes_no_cache_by_default() {
    let tmp = fixture("basic");
    reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .success();
    assert!(!tmp.path().join(".reuben-cache").exists());
}

#[test]
fn build_has_no_no_cache_flag() {
    let tmp = fixture("basic");
    reuben()
        .args(["build", "--no-cache", "--root"])
        .arg(tmp.path())
        .assert()
        .code(2);
}

#[test]
fn build_cached_writes_the_cache_and_reuses_it() {
    let tmp = fixture("basic");
    reuben()
        .args(["build", "--cached", "--root"])
        .arg(tmp.path())
        .assert()
        .success();
    assert!(tmp.path().join(".reuben-cache/state").is_file());
    let page = tmp.path().join("content/about.md");
    let text = std::fs::read_to_string(&page).unwrap();
    std::fs::write(&page, format!("{text}\nAn added paragraph.\n")).unwrap();
    reuben()
        .args(["build", "--cached", "--root"])
        .arg(tmp.path())
        .assert()
        .success();
    let clean = tmp.path().join("clean");
    reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .arg("--out")
        .arg(&clean)
        .assert()
        .success();
    let cached = tree(&tmp.path().join("dist"));
    assert!(cached.contains_key("about/index.html"));
    assert_eq!(cached, tree(&clean));
}

#[test]
fn build_cached_after_a_plain_build_matches_a_clean_build() {
    let tmp = fixture("basic");
    let cached_build = || {
        reuben()
            .args(["build", "--cached", "--root"])
            .arg(tmp.path())
            .assert()
            .success();
    };
    cached_build();
    let page = tmp.path().join("content/about.md");
    let text = std::fs::read_to_string(&page).unwrap();
    std::fs::write(&page, format!("{text}\nAn added paragraph.\n")).unwrap();
    reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .success();
    std::fs::write(&page, &text).unwrap();
    cached_build();
    let clean = tmp.path().join("clean");
    reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .arg("--out")
        .arg(&clean)
        .assert()
        .success();
    assert_eq!(tree(&tmp.path().join("dist")), tree(&clean));
}

#[test]
fn build_clean_deletes_the_cache_and_output() {
    let tmp = fixture("basic");
    reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .success();
    tmp.child("dist/stale.html").write_str("old").unwrap();
    tmp.child(".reuben-cache/marker").write_str("old").unwrap();
    reuben()
        .args(["build", "--clean", "--root"])
        .arg(tmp.path())
        .assert()
        .success();
    assert!(!tmp.path().join("dist/stale.html").exists());
    assert!(!tmp.path().join(".reuben-cache/marker").exists());
    assert!(tmp.path().join("dist/about/index.html").is_file());
}

#[test]
fn build_clean_refuses_a_foreign_output_folder() {
    let tmp = fixture("basic");
    tmp.child("mine/keep.txt").write_str("mine").unwrap();
    reuben()
        .args(["build", "--clean", "--root"])
        .arg(tmp.path())
        .arg("--out")
        .arg(tmp.path().join("mine"))
        .assert()
        .code(1)
        .stderr(predicates::str::contains("error:"));
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("mine/keep.txt")).unwrap(),
        "mine"
    );
}

#[test]
fn build_cached_conflicts_with_clean() {
    let tmp = fixture("basic");
    reuben()
        .args(["build", "--cached", "--clean", "--root"])
        .arg(tmp.path())
        .assert()
        .code(2);
}

#[test]
fn build_succeeds_when_the_cache_cannot_be_written() {
    let tmp = fixture("basic");
    tmp.child(".reuben-cache")
        .write_str("not a folder")
        .unwrap();
    reuben()
        .args(["build", "--cached", "--root"])
        .arg(tmp.path())
        .assert()
        .success()
        .stderr(predicates::str::contains(
            "warning: can't write the cache in",
        ));
}

#[test]
fn failed_build_prints_and_counts_plain_warnings() {
    let tmp = assert_fs::TempDir::new().unwrap();
    tmp.child("reuben.toml")
        .write_str("sitemap = true\n")
        .unwrap();
    tmp.child("content/a.md")
        .write_str("---\ntitle: A\n---\n{{ nope( }}\n")
        .unwrap();
    let out = reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .code(1)
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(stderr.contains("warning: sitemap.xml skipped"), "{stderr}");
    let lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(lines[lines.len() - 1], "Found 1 error in 1 file");
    assert_eq!(lines[lines.len() - 2], "1 warning", "{stderr}");
}

#[test]
fn dated_page_warning_is_counted() {
    let tmp = assert_fs::TempDir::new().unwrap();
    tmp.child("content/blog/2024-05-01-hello.md")
        .write_str("---\ntitle: A\n---\n# A\n")
        .unwrap();
    let out = reuben()
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .success()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        stderr.contains(
            "warning: content/blog/2024-05-01-hello.md moved from `/blog/2024-05-01-hello/` to `/blog/hello/`"
        ),
        "{stderr}"
    );
    assert_eq!(stderr.lines().last(), Some("1 warning"), "{stderr}");
}

/// A page's `print` lines are written as it runs, in the order a single render writes them, an include's among
/// them, and once each when the page switches to copies partway, as a closure made in one block and passed to a
/// method in another makes it.
#[test]
fn print_lines_keep_their_order_when_a_page_switches_to_copies() {
    let tmp = assert_fs::TempDir::new().unwrap();
    for (path, text) in [
        ("reuben.toml", "title = \"T\"\n"),
        ("data/team.toml", "lead = \"G\"\ntags = [\"a\"]\n"),
        ("includes/x.md", "{% print(\"inc\"); %}\n\nX\n"),
        (
            "content/index.md",
            "---\ntitle: P\n---\n{% print(\"one\"); %}\n\n{{ include(\"x.md\") }}\n\n{% print(\"two\"); let f = |t| data.team.lead + t; %}\n\n{{ data.team.tags.map(f) }}\n",
        ),
    ] {
        tmp.child(path).write_str(text).unwrap();
    }
    let out = reuben()
        .args(["build", "--jobs", "1", "--root"])
        .arg(tmp.path())
        .assert()
        .success()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    let printed: Vec<&str> = stderr
        .lines()
        .filter_map(|line| line.rsplit_once(": ").map(|(_, text)| text))
        .filter(|text| ["one", "inc", "two"].contains(text))
        .collect();
    assert_eq!(printed, ["one", "inc", "two"], "{stderr}");
}

/// A page that runs into a data race and renders again writes its own `print` lines again, after those of the render
/// given up on, in which an include it rendered for the first time wrote its own once.
#[test]
fn print_lines_keep_their_order_when_a_page_renders_again() {
    let tmp = assert_fs::TempDir::new().unwrap();
    for (path, text) in [
        ("reuben.toml", "title = \"T\"\n"),
        ("includes/x.md", "{% print(\"inc\"); %}\n\nX\n"),
        (
            "content/index.md",
            "---\ntitle: P\n---\n{% print(\"one\"); %}\n\n{{ include(\"x.md\") }}\n\n{% print(\"two\"); race_once(); %}\n",
        ),
    ] {
        tmp.child(path).write_str(text).unwrap();
    }
    let out = reuben()
        .env("REUBEN_RACE_HOOK", "1")
        .args(["build", "--jobs", "1", "--root"])
        .arg(tmp.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("Function not found"),
        "the binary under test was built without reuben-core's `race-hook` feature, which the dev-dependency should turn on:\n{stderr}"
    );
    assert!(out.status.success(), "{stderr}");
    let printed: Vec<&str> = stderr
        .lines()
        .filter_map(|line| line.rsplit_once(": ").map(|(_, text)| text))
        .filter(|text| ["one", "inc", "two"].contains(text))
        .collect();
    assert_eq!(printed, ["one", "inc", "two", "one", "two"], "{stderr}");
}

/// The race hook is on only with `REUBEN_RACE_HOOK=1`, so with any other value a page calling `race_once()` fails as
/// it does in a release build, which has no hook.
#[test]
fn the_race_hook_needs_its_variable_set_to_1() {
    let tmp = assert_fs::TempDir::new().unwrap();
    tmp.child("reuben.toml")
        .write_str("title = \"T\"\n")
        .unwrap();
    tmp.child("content/index.md")
        .write_str("---\ntitle: P\n---\n{% race_once(); %}\n")
        .unwrap();
    reuben()
        .env("REUBEN_RACE_HOOK", "0")
        .args(["build", "--root"])
        .arg(tmp.path())
        .assert()
        .failure()
        .stderr(predicates::str::contains("Function not found: race_once"));
}
