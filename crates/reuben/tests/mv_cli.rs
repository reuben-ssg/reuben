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

fn fm(body: &str) -> String {
    format!("---\ntitle: T\n---\n{body}")
}

fn output(assert: &assert_cmd::assert::Assert) -> (String, String) {
    let out = assert.get_output();
    (
        String::from_utf8(out.stdout.clone()).unwrap(),
        String::from_utf8(out.stderr.clone()).unwrap(),
    )
}

fn two_pages() -> TempDir {
    site(&[
        ("content/index.md", &fm("\n[a](@/a.md)\n")),
        ("content/a.md", &fm("")),
        ("data/x.toml", "link = \"/a/\"\n"),
    ])
}

#[test]
fn a_dry_run_prints_the_plan_and_changes_nothing() {
    let tmp = two_pages();
    let assert = reuben()
        .args([
            "mv",
            "content/a.md",
            "content/blog/a.md",
            "--dry-run",
            "--root",
        ])
        .arg(tmp.path())
        .assert()
        .success();
    let (stdout, _) = output(&assert);
    assert_eq!(
        stdout,
        "moved content/a.md -> content/blog/a.md\n\
         content/index.md:5: @/a.md -> @/blog/a.md\n\
         alias /a/ added to content/blog/a.md\n\
         note: data/x.toml:1: mentions `/a/`, which moves to `/blog/a/`\n\
         dry run: nothing was changed\n"
    );
    assert!(tmp.path().join("content/a.md").exists());
    assert!(!tmp.path().join("content/blog").exists());
}

#[test]
fn a_move_is_made_and_move_is_its_other_name() {
    for command in ["mv", "move"] {
        let tmp = two_pages();
        let assert = reuben()
            .args([command, "content/a.md", "content/blog/a.md", "--root"])
            .arg(tmp.path())
            .assert()
            .success();
        let (stdout, _) = output(&assert);
        assert!(
            stdout.starts_with("moved content/a.md -> content/blog/a.md\n"),
            "{stdout}"
        );
        let read = |p: &str| std::fs::read_to_string(tmp.path().join(p)).unwrap();
        assert_eq!(read("content/index.md"), fm("\n[a](@/blog/a.md)\n"));
        assert!(read("content/blog/a.md").contains("aliases: [\"/a/\"]"));
        assert!(!tmp.path().join("content/a.md").exists());
    }
}

#[test]
fn paths_are_read_from_the_current_folder_when_it_is_in_the_site() {
    let tmp = two_pages();
    reuben()
        .current_dir(tmp.path().join("content"))
        .args(["mv", "a.md", "b.md", "--root"])
        .arg(tmp.path())
        .assert()
        .success();
    assert!(tmp.path().join("content/b.md").exists());
}

#[test]
fn problems_are_all_listed_and_nothing_changes() {
    let tmp = site(&[
        ("content/index.md", &fm("[a](@/a.md)\n")),
        ("content/a.md", &fm("")),
        ("content/wip/_dir.toml", "draft = true\n"),
        (
            "layouts/default.html",
            "{{ url_for(\"@/a.md\") }}{{ page.content }}",
        ),
    ]);
    let assert = reuben()
        .args(["mv", "content/a.md", "content/wip/a.md", "--root"])
        .arg(tmp.path())
        .assert()
        .failure()
        .code(1);
    let (stdout, stderr) = output(&assert);
    assert_eq!(stdout, "");
    let errors: Vec<&str> = stderr
        .lines()
        .filter(|l| l.starts_with("error: "))
        .collect();
    assert_eq!(errors.len(), 2, "{stderr}");
    assert!(
        stderr.ends_with("2 errors; nothing was moved\n"),
        "{stderr}"
    );
    assert!(tmp.path().join("content/a.md").exists());
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("content/index.md")).unwrap(),
        fm("[a](@/a.md)\n")
    );
}

#[test]
fn absolute_paths_in_the_site_work_and_errors_leave_off_the_root() {
    let tmp = site(&[
        ("content/index.md", &fm("")),
        ("content/a.md", &fm("")),
        ("content/c.md", "---\ntitle: C\naddress: /x/\n---\n"),
    ]);
    let root = tmp.path().canonicalize().unwrap();
    let assert = reuben()
        .arg("mv")
        .arg(root.join("content/a.md"))
        .arg(root.join("content/x.md"))
        .arg("--root")
        .arg(tmp.path())
        .assert()
        .failure();
    let (_, stderr) = output(&assert);
    let root_text = root.display().to_string();
    let given = tmp.path().display().to_string();
    assert!(stderr.starts_with("error: "), "{stderr}");
    assert!(
        !stderr.contains(&root_text) && !stderr.contains(&given),
        "{stderr}"
    );
    reuben()
        .arg("mv")
        .arg(root.join("content/a.md"))
        .arg(root.join("content/b.md"))
        .arg("--root")
        .arg(tmp.path())
        .assert()
        .success();
    assert!(tmp.path().join("content/b.md").exists());
}

#[test]
fn a_dry_run_prints_each_entry_it_removes() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[collections.writing]\nfolders = [\"blog\"]\nexclude = [\"blog/drafts\", \"blog/notes\"]\n",
        ),
        ("content/index.md", &fm("")),
        ("content/blog/a.md", &fm("")),
        ("content/blog/drafts/b.md", &fm("")),
        ("content/blog/notes/c.md", &fm("")),
    ]);
    let assert = reuben()
        .args([
            "mv",
            "content/blog/drafts",
            "content/drafts",
            "--dry-run",
            "--root",
        ])
        .arg(tmp.path())
        .assert()
        .success();
    let (stdout, _) = output(&assert);
    assert_eq!(
        stdout,
        "moved content/blog/drafts -> content/drafts\n\
         reuben.toml:3: \"blog/drafts\" removed\n\
         alias /blog/drafts/b/ added to content/drafts/b.md\n\
         note: reuben.toml:3: `blog/drafts` leaves `exclude` of `writing`, since `drafts` is outside every folder of \
         `writing`\n\
         dry run: nothing was changed\n"
    );
}

#[test]
fn a_dry_run_prints_each_config_edit() {
    let tmp = site(&[
        (
            "reuben.toml",
            "title = \"S\"\n\n[collections.writing]\nfolders = [\"blog\"]\n",
        ),
        ("content/index.md", &fm("")),
        ("content/blog/a.md", &fm("")),
        (
            "content/blog/_dir.toml",
            "scripts = [\"../shared/x.rhai\"]\n",
        ),
        ("content/shared/x.rhai", "fn x() { 1 }\n"),
        ("content/shared/s.md", &fm("")),
    ]);
    let assert = reuben()
        .args([
            "mv",
            "content/blog",
            "content/notes/blog",
            "--dry-run",
            "--root",
        ])
        .arg(tmp.path())
        .assert()
        .success();
    let (stdout, _) = output(&assert);
    assert_eq!(
        stdout,
        "moved content/blog -> content/notes/blog\n\
         content/blog/_dir.toml:1: \"../shared/x.rhai\" -> \"../../shared/x.rhai\"\n\
         reuben.toml:4: \"blog\" -> \"notes/blog\"\n\
         alias /blog/a/ added to content/notes/blog/a.md\n\
         dry run: nothing was changed\n"
    );
}

#[test]
fn only_the_path_outside_the_site_is_blamed() {
    let tmp = two_pages();
    let outside = TempDir::new().unwrap();
    let stray = outside.path().join("x.md");
    std::fs::write(&stray, "x").unwrap();
    let assert = reuben()
        .args(["mv", "--dry-run", "--root"])
        .arg(tmp.path())
        .arg(&stray)
        .arg(tmp.path().join("content/blog/a.md"))
        .assert()
        .failure();
    let (_, stderr) = output(&assert);
    assert!(stderr.contains("x.md"), "{stderr}");
    assert!(!stderr.contains("blog/a.md"), "{stderr}");
}

#[test]
fn a_dry_run_lists_each_previous_address_pattern_and_alias() {
    let tmp = site(&[
        ("content/index.md", &fm("")),
        ("content/team/about.md", &fm("")),
        (
            "content/team/member.md",
            "---\ntitle: T\ngenerate:\n  from: data.team\n  address: /:path/:slug/\n---\nmember\n",
        ),
        ("data/team.toml", "[alice]\nname = \"A\"\n"),
    ]);
    let assert = reuben()
        .args([
            "mv",
            "content/team",
            "content/people",
            "--dry-run",
            "--root",
        ])
        .arg(tmp.path())
        .assert()
        .success();
    let (stdout, _) = output(&assert);
    assert_eq!(
        stdout,
        "moved content/team -> content/people\n\
         alias /team/about/ added to content/people/about.md\n\
         previous address pattern /team/:slug/ added to content/people/member.md\n\
         dry run: nothing was changed\n"
    );
    assert!(
        !std::fs::read_to_string(tmp.path().join("content/team/member.md"))
            .unwrap()
            .contains("prev_address")
    );
}

#[test]
fn a_dry_run_lists_each_replaced_address_pattern() {
    let tmp = site(&[
        ("content/index.md", &fm("")),
        (
            "content/team/member.md",
            "---\ntitle: T\ngenerate:\n  from: data.team\n  address: /team/:slug/\n  prev_address:\n    - /:section/x/:slug/\n---\nmember\n",
        ),
        ("data/team.toml", "[alice]\nname = \"A\"\n"),
    ]);
    let assert = reuben()
        .args([
            "mv",
            "content/team",
            "content/people",
            "--dry-run",
            "--root",
        ])
        .arg(tmp.path())
        .assert()
        .success();
    let (stdout, _) = output(&assert);
    assert_eq!(
        stdout,
        "moved content/team -> content/people\n\
         content/team/member.md:7: /:section/x/:slug/ -> \"/team/x/:slug/\"\n\
         previous address pattern /:section/x/:slug/ replaced by /team/x/:slug/ in content/people/member.md\n\
         dry run: nothing was changed\n"
    );
}

#[test]
fn a_pattern_it_cant_replace_says_which_to_replace() {
    let tmp = site(&[
        ("content/index.md", &fm("")),
        (
            "content/team/member.md",
            "---\ntitle: T\ngenerate:\n  from: data.team\n  address: /team/:slug/\n  prev_address:\n    - >-\n      /:section/x/:slug/\n---\nmember\n",
        ),
        ("data/team.toml", "[alice]\nname = \"A\"\n"),
    ]);
    let assert = reuben()
        .args(["mv", "content/team", "content/people", "--root"])
        .arg(tmp.path())
        .assert()
        .failure()
        .code(1);
    let (_, stderr) = output(&assert);
    assert!(
        stderr.contains(
            "error: `content/team/member.md` can't take the previous address pattern `/team/x/:slug/`: \
             `generate.prev_address` has items written over several lines; in `generate.prev_address`, replace \
             `/:section/x/:slug/` with `/team/x/:slug/` by hand and run `mv` again\n"
        ),
        "{stderr}"
    );
}

#[test]
fn a_dry_run_notes_text_naming_a_generated_page_that_moves() {
    let tmp = site(&[
        ("content/index.md", &fm("See /team/alice/ now\n")),
        (
            "content/team/member.md",
            "---\ntitle: T\ngenerate:\n  from: data.team\n  address: \"/:path/:slug/\"\n---\nmember\n",
        ),
        ("data/team.toml", "[alice]\nname = \"A\"\n"),
    ]);
    let assert = reuben()
        .args([
            "mv",
            "content/team",
            "content/people",
            "--dry-run",
            "--root",
        ])
        .arg(tmp.path())
        .assert()
        .success();
    let (stdout, _) = output(&assert);
    assert!(
        stdout.contains(
            "note: content/index.md:4: mentions `/team/alice/`, which moves to `/people/alice/`\n"
        ),
        "{stdout}"
    );
}
