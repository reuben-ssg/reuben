//! Edits that change what a session may take from its last rebuild instead of working out again: pages that come and
//! go, links whose targets appear and disappear, and the git history the sitemap dates come from. After each one, the
//! session's output and diagnostics must be those of a clean render of the same files.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use reuben_core::incremental::{Incremental, RebuildStats};
use reuben_core::site::{LoadOptions, Site};

#[path = "incremental/common.rs"]
mod common;

use common::{assert_same, comparable, options, write_file};

struct Harness {
    _dir: TempDir,
    root: PathBuf,
    session: Incremental,
    touched: BTreeSet<PathBuf>,
    /// Whether each successful report's findings go back to the session, as `serve` hands them back.
    recycle: bool,
}

impl Harness {
    fn new(files: &[(&str, &str)]) -> Self {
        Self::with_recycling(files, true)
    }

    fn with_recycling(files: &[(&str, &str)], recycle: bool) -> Self {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("site");
        for (path, text) in files {
            write_file(&root.join(path), text);
        }
        let session = Incremental::new(&root, LoadOptions::default(), options(false));
        let mut h = Self {
            _dir: dir,
            root,
            session,
            touched: BTreeSet::new(),
            recycle,
        };
        h.rebuild();
        h
    }

    fn write(&mut self, rel: &str, text: &str) {
        let path = self.root.join(rel);
        write_file(&path, text);
        self.touched.insert(path);
    }

    fn remove(&mut self, rel: &str) {
        let path = self.root.join(rel);
        fs::remove_file(&path).unwrap();
        self.touched.insert(path);
    }

    /// Rebuilds and checks the result against a clean render.
    #[track_caller]
    fn rebuild(&mut self) -> RebuildStats {
        let touched = std::mem::take(&mut self.touched);
        let rebuilt = self.session.rebuild(&touched);
        let clean = Site::load_and_render(&self.root, &LoadOptions::default(), &options(false))
            .map(|(_, r)| r)
            .expect("the site loads");
        assert_same(
            "the session's rebuild",
            &comparable(&rebuilt.result, &self.root),
            &comparable(&clean, &self.root),
        );
        let generation = rebuilt.generation();
        if let (true, Ok((_, report))) = (self.recycle, rebuilt.result) {
            self.session.recycle(generation, report.findings);
        }
        rebuilt.stats
    }

    /// The findings of a clean render, as text.
    fn findings(&self) -> String {
        let (_, result) =
            Site::load_and_render(&self.root, &LoadOptions::default(), &options(false)).unwrap();
        let findings = match &result {
            Ok((_, report)) => &report.findings,
            Err(failure) => &failure.findings,
        };
        findings
            .iter()
            .map(|f| format!("{}\n", f.message))
            .collect()
    }
}

fn page(title: &str, body: &str) -> String {
    format!("---\ntitle: {title}\n---\n{body}")
}

const LAYOUT: &str = "<!doctype html>\n<html lang=\"en\"><head><title>{{ page.title }}</title></head><body><main>{{ content }}</main></body></html>\n";

fn linked_site() -> Vec<(&'static str, String)> {
    vec![
        (
            "reuben.toml",
            "title = \"T\"\nbase_url = \"https://x.dev/\"\n".into(),
        ),
        ("layouts/default.html", LAYOUT.into()),
        (
            "content/index.md",
            page(
                "Home",
                "# Home\n\n[later](/later/) and [gone](/b/) and [img](/x.png)\n",
            ),
        ),
        ("content/a.md", page("A", "# A\n\n[later](/later/)\n")),
        ("content/b.md", page("B", "# B\n\nB.\n")),
    ]
}

fn harness(files: &[(&'static str, String)]) -> Harness {
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    Harness::new(&refs)
}

#[test]
fn a_link_target_that_appears_and_disappears() {
    let mut h = harness(&linked_site());
    assert!(h.findings().contains("`/later/`, which isn't built"));
    h.write(
        "content/later.md",
        &page("Later", "# Later\n\nNow built.\n"),
    );
    h.rebuild();
    assert!(!h.findings().contains("`/later/`"));
    h.write(
        "content/a.md",
        &page("A", "# A\n\n[later](/later/) edited\n"),
    );
    assert_eq!(h.rebuild().rendered, 1);
    h.remove("content/later.md");
    h.rebuild();
    assert!(h.findings().contains("`/later/`, which isn't built"));
}

#[test]
fn a_page_added_and_removed() {
    let mut h = harness(&linked_site());
    h.write(
        "content/c.md",
        &page("C", "# C\n\n[home](/) [nope](/nope/)\n"),
    );
    h.rebuild();
    h.write(
        "content/c.md",
        &page("C", "# C\n\n[home](/) [still](/nope/) more\n"),
    );
    assert_eq!(h.rebuild().rendered, 1);
    h.remove("content/b.md");
    h.rebuild();
    h.remove("content/c.md");
    h.rebuild();
    h.write("content/b.md", &page("B", "# B\n\nBack.\n"));
    h.rebuild();
}

#[test]
fn a_static_file_that_appears_and_disappears() {
    let mut h = harness(&linked_site());
    h.write("static/x.png", "png");
    h.rebuild();
    assert!(!h.findings().contains("`/x.png`"));
    h.remove("static/x.png");
    h.rebuild();
    assert!(h.findings().contains("`/x.png`"));
}

#[test]
fn a_failed_rebuild_between_two_good_ones() {
    let mut h = harness(&linked_site());
    h.write("content/a.md", &page("A", "# A\n\n{{ broken() }}\n"));
    h.rebuild();
    h.write("content/later.md", &page("Later", "# Later\n"));
    h.rebuild();
    h.write(
        "content/a.md",
        &page("A", "# A\n\n[later](/later/) fixed\n"),
    );
    h.rebuild();
}

/// Pages with findings of their own: an image with no text, a skipped heading level.
fn findings_site() -> Vec<(&'static str, String)> {
    vec![
        ("reuben.toml", "title = \"T\"\n".into()),
        ("layouts/default.html", LAYOUT.into()),
        ("content/index.md", page("Home", "# Home\n\n![](/x.png)\n")),
        ("content/a.md", page("A", "# A\n\n#### Deep\n")),
        (
            "content/b.md",
            page("B", "# B\n\n![](/y.png)\n\n[c](/c/)\n"),
        ),
        ("content/c.md", page("C", "# C\n\n![](/z.png)\n")),
        ("static/x.png", "png".into()),
        ("static/y.png", "png".into()),
        ("static/z.png", "png".into()),
    ]
}

#[test]
fn a_page_whose_findings_change_while_the_others_stay() {
    let mut h = harness(&findings_site());
    let before = h.findings();
    h.write(
        "content/a.md",
        &page("A", "# A\n\n## Fixed\n\n![](/x.png)\n"),
    );
    assert_eq!(h.rebuild().rendered, 1);
    assert_ne!(h.findings(), before);
    h.write("content/a.md", &page("A", "# A\n\n## Fixed\n"));
    assert_eq!(h.rebuild().rendered, 1);
    h.write("content/a.md", &page("A", "# A\n\n#### Deep\n"));
    assert_eq!(h.rebuild().rendered, 1);
    assert_eq!(h.findings(), before);
}

#[test]
fn a_session_that_never_recycles_is_still_correct() {
    let files = findings_site();
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    let mut h = Harness::with_recycling(&refs, false);
    let before = h.findings();
    h.write(
        "content/a.md",
        &page("A", "# A\n\n## Fixed\n\n![](/x.png)\n"),
    );
    assert_eq!(h.rebuild().rendered, 1);
    assert_ne!(h.findings(), before);
    h.write("content/b.md", &page("B", "# B\n\n[c](/c/)\n"));
    assert_eq!(h.rebuild().rendered, 1);
    h.write("content/a.md", &page("A", "# A\n\n#### Deep\n"));
    assert_eq!(h.rebuild().rendered, 1);
}

#[test]
fn an_anchor_whose_target_changes_under_a_reused_page() {
    let mut files = findings_site();
    files.push((
        "content/d.md",
        page("D", "# D\n\n[to a](/a/#deep) [to c](/c/#c)\n"),
    ));
    let mut h = harness(&files);
    assert!(!h.findings().contains("#deep"));
    h.write("content/a.md", &page("A", "# A\n\n#### Shallow\n"));
    assert_eq!(h.rebuild().rendered, 1);
    assert!(h.findings().contains("deep"));
    h.write("content/a.md", &page("A", "# A\n\n#### Deep\n"));
    assert_eq!(h.rebuild().rendered, 1);
    assert!(!h.findings().contains("deep"));
}

/// Every kind of output file that isn't a page's: hashed copies and stylesheets, a templated stylesheet, the sitemap
/// and `_headers`, which a rebuild works out afresh beside the pages' entries it keeps.
#[test]
fn files_that_are_not_pages_beside_kept_entries() {
    let mut h = harness(&[
        (
            "reuben.toml",
            "title = \"T\"\nbase_url = \"https://x.dev/\"\nsitemap = true\n[assets]\nhash = true\nheaders = true\n"
                .into(),
        ),
        (
            "layouts/default.html",
            "<!doctype html>\n<html lang=\"en\"><head><title>{{ page.title }}</title><link rel=\"stylesheet\" href=\"{{ asset(\"site.css\") }}\"></head><body><main>{{ content }}</main></body></html>\n".into(),
        ),
        ("static/site.css", "body { color: red }\n".into()),
        ("static/img/a.png", "png".into()),
        ("static/theme.css", "---\ntitle: t\n---\nmain { color: {{ \"blue\" }} }\n".into()),
        ("content/index.md", page("Home", "# Home\n\n![logo](/img/a.png)\n")),
        ("content/a.md", page("A", "# A\n")),
    ]);
    h.write("content/a.md", &page("A", "# A\n\nEdited.\n"));
    assert_eq!(h.rebuild().rendered, 1);
    h.write("static/site.css", "body { color: green }\n");
    h.rebuild();
    h.write("static/img/a.png", "png2");
    h.rebuild();
    h.write(
        "static/theme.css",
        "---\ntitle: t\n---\nmain { color: {{ \"red\" }} }\n",
    );
    h.rebuild();
    h.remove("static/img/a.png");
    h.rebuild();
    h.write("content/a.md", &page("A", "# A\n\nAgain.\n"));
    h.rebuild();
}

/// A page moved to a path with the same URL leaves the output keys as they were.
#[test]
fn a_page_moved_to_the_same_url() {
    let mut h = harness(&findings_site());
    h.remove("content/c.md");
    h.write(
        "content/c/index.md",
        &page("C", "# C\n\n![](/z.png) moved\n"),
    );
    h.rebuild();
    h.write(
        "content/b.md",
        &page("B", "# B\n\n![](/y.png)\n\n[c](/c/) edited\n"),
    );
    assert_eq!(h.rebuild().rendered, 1);
    h.remove("content/c/index.md");
    h.write("content/c.md", &page("C", "# C\n\n![](/z.png)\n"));
    h.rebuild();
}

// ----- sitemap dates from git -----

/// Runs git in `root` with no user or system config, dated `date` when one is given.
fn git(root: &Path, args: &[&str], date: Option<&str>) {
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C")
        .arg(root)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    if let Some(d) = date {
        cmd.env("GIT_COMMITTER_DATE", d).env("GIT_AUTHOR_DATE", d);
    }
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn git_available() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn sitemap_site() -> Vec<(&'static str, String)> {
    vec![
        (
            "reuben.toml",
            "title = \"T\"\nbase_url = \"https://x.dev/\"\nsitemap = true\n".into(),
        ),
        ("layouts/default.html", LAYOUT.into()),
        ("content/index.md", page("Home", "# Home\n")),
        ("content/a.md", page("A", "# A\n")),
        ("content/b.md", page("B", "# B\n")),
    ]
}

#[test]
fn commits_and_checkouts_between_rebuilds_update_lastmod() {
    if !git_available() {
        return;
    }
    let mut h = harness(&sitemap_site());
    let sitemap = |h: &Harness| -> String {
        let (_, result) =
            Site::load_and_render(&h.root, &LoadOptions::default(), &options(false)).unwrap();
        let (output, _) = result.unwrap();
        match &output.files[Path::new("sitemap.xml")] {
            reuben_core::output::OutputFile::Bytes(b) => String::from_utf8(b.to_vec()).unwrap(),
            other => panic!("{other:?}"),
        }
    };
    let root = h.root.clone();
    git(&root, &["init", "-q"], None);
    h.rebuild();
    git(&root, &["add", "content/index.md", "content/a.md"], None);
    h.rebuild();
    git(
        &root,
        &["commit", "-q", "-m", "one"],
        Some("2020-01-02T12:00:00Z"),
    );
    h.rebuild();
    assert!(sitemap(&h).contains("2020-01-02"));
    git(&root, &["add", "content/b.md"], None);
    git(
        &root,
        &["commit", "-q", "-m", "two"],
        Some("2021-03-04T12:00:00Z"),
    );
    h.rebuild();
    assert!(sitemap(&h).contains("2021-03-04"));
    git(&root, &["checkout", "-q", "-b", "side"], None);
    h.write("content/a.md", &page("A", "# A\n\nEdited.\n"));
    h.rebuild();
    git(&root, &["add", "content/a.md"], None);
    git(
        &root,
        &["commit", "-q", "-m", "three"],
        Some("2022-05-06T12:00:00Z"),
    );
    h.rebuild();
    assert!(sitemap(&h).contains("2022-05-06"));
    // Back on the first branch, `a.md` is its old text again and its last commit is the first one.
    git(&root, &["checkout", "-q", "-"], None);
    h.touched.insert(root.join("content/a.md"));
    h.rebuild();
    assert!(!sitemap(&h).contains("2022-05-06"));
    git(&root, &["rm", "-q", "--cached", "content/b.md"], None);
    h.rebuild();
    assert!(!sitemap(&h).contains("2021-03-04"));
}

/// A site whose pages load with more than their own file: a `_dir.toml` over a folder, a sidecar, a module bound by a
/// `_dir.toml` and one bound by a page's own front matter, and a collection that reads summaries.
fn loaded_site() -> Vec<(&'static str, String)> {
    vec![
        ("reuben.toml", "title = \"T\"\n".into()),
        (
            "layouts/default.html",
            "<!doctype html>\n<html lang=\"en\"><head><title>{{ page.title }}</title></head><body><main>{{ content }}</main><p>{{ page.tone ?? \"-\" }}</p></body></html>\n".into(),
        ),
        ("modules/m.rhai", "fn one() { 1 }\n".into()),
        ("modules/n.rhai", "fn two() { 2 }\n".into()),
        ("content/docs/_dir.toml", "tone = \"calm\"\nmodules = [\"m\"]\n".into()),
        ("content/docs/a.md", page("A", "# A\n\nA {{ m::one() }}\n")),
        ("content/docs/b.md", page("B", "# B\n\nB {{ shout(\"b\") }}\n")),
        ("content/docs/b.rhai", "fn shout(s) { s }\n".into()),
        (
            "content/own.md",
            "---\ntitle: Own\nmodules: [\"n\"]\n---\n# Own\n\n{{ n::two() }}\n".into(),
        ),
        (
            "content/index.md",
            page(
                "Home",
                "# Home\n\n{{ collections.docs.map(|p| p.summary).reduce(|s, x| s + \" \" + x, \"\") }}\n",
            ),
        ),
    ]
}

/// Each kind of file a page loads with, edited between rebuilds that take the other pages from the last load.
#[test]
fn edits_to_what_pages_load_with() {
    let mut h = harness(&loaded_site());
    h.write(
        "content/docs/a.md",
        &page("A", "# A\n\nA edited {{ m::one() }}\n"),
    );
    h.rebuild();
    h.write(
        "content/docs/_dir.toml",
        "tone = \"loud\"\nmodules = [\"m\"]\n",
    );
    h.rebuild();
    h.write(
        "content/docs/b.md",
        &page("B", "# B\n\nB again {{ shout(\"b\") }}\n"),
    );
    h.rebuild();
    h.write("modules/m.rhai", "fn one() { 11 }\n");
    h.rebuild();
    h.write("content/docs/b.rhai", "fn shout(s) { s + \"!\" }\n");
    h.rebuild();
    h.write(
        "layouts/default.html",
        "<!doctype html>\n<html lang=\"en\"><head><title>{{ page.title }}!</title></head><body><main>{{ content }}</main></body></html>\n",
    );
    h.rebuild();
    h.write("reuben.toml", "title = \"T2\"\n[markdown]\nmath = true\n");
    h.rebuild();
    h.write(
        "content/docs/a.md",
        &page("A", "# A\n\nA $x$ {{ m::one() }}\n"),
    );
    h.rebuild();
    h.write(
        "content/docs/b.md",
        &page("B", "# B\n\nB $y$ {{ shout(\"b\") }}\n"),
    );
    h.rebuild();
}

/// A module that comes or goes changes which modules a `_dir.toml` or a page binds, though no page file changes.
#[test]
fn a_bound_module_that_goes_and_comes_back() {
    let mut h = harness(&loaded_site());
    h.remove("modules/n.rhai");
    h.rebuild();
    h.write(
        "content/docs/a.md",
        &page("A", "# A\n\nA edited {{ m::one() }}\n"),
    );
    h.rebuild();
    h.write("modules/n.rhai", "fn two() { 2 }\n");
    h.rebuild();
    h.remove("modules/m.rhai");
    h.rebuild();
    h.write(
        "content/own.md",
        "---\ntitle: Own\nmodules: [\"n\"]\n---\n# Own\n\nOwn {{ n::two() }}\n",
    );
    h.rebuild();
    h.write("modules/m.rhai", "fn one() { 1 }\n");
    h.rebuild();
}

/// Pages that come and go, and a page that fails to load and is then fixed, beside pages taken from the last load.
#[test]
fn pages_that_come_go_or_fail_to_load() {
    let mut h = harness(&loaded_site());
    h.write("content/docs/c.md", &page("C", "# C\n\nNew.\n"));
    h.rebuild();
    h.write(
        "content/docs/a.md",
        &page("A", "# A\n\nA edited {{ m::one() }}\n"),
    );
    h.rebuild();
    h.remove("content/docs/c.md");
    h.rebuild();
    h.write("content/docs/b.md", "---\ntitle: [\n---\nbroken\n");
    let failed = h.session.rebuild(&std::mem::take(&mut h.touched));
    assert!(failed.result.is_err());
    h.write(
        "content/docs/a.md",
        &page("A", "# A\n\nA again {{ m::one() }}\n"),
    );
    let failed = h.session.rebuild(&std::mem::take(&mut h.touched));
    assert!(failed.result.is_err());
    h.write(
        "content/docs/b.md",
        &page("B", "# B\n\nB fixed {{ shout(\"b\") }}\n"),
    );
    h.rebuild();
    h.write(
        "content/own.md",
        "---\ntitle: Own\nmodules: [\"n\"]\n---\n# Own\n\nOwn edited {{ n::two() }}\n",
    );
    h.rebuild();
}

/// The `missing-field` rule switched on by the config reads every page's front matter, the ones taken from the last
/// load included.
#[test]
fn missing_field_across_a_reused_load() {
    let mut h = harness(&[
        ("reuben.toml", "title = \"T\"\n[a11y]\nenable = [\"missing-field\"]\n".into()),
        (
            "layouts/default.html",
            "<!doctype html>\n<html lang=\"en\"><head><title>{{ page.title }}</title></head><body><main>{{ content }}</main><p>{{ page.hero }}</p></body></html>\n".into(),
        ),
        ("content/a.md", page("A", "# A\n")),
        ("content/b.md", page("B", "# B\n")),
    ]);
    assert!(h.findings().contains("hero"), "{}", h.findings());
    h.write("content/a.md", "---\ntitle: A\nhero: big\n---\n# A\n");
    h.rebuild();
    assert!(!h.findings().contains("missing-field"), "{}", h.findings());
    h.write("content/b.md", &page("B", "# B\n\nEdited.\n"));
    h.rebuild();
    assert!(!h.findings().contains("missing-field"), "{}", h.findings());
    h.write("content/a.md", &page("A", "# A\n\nNo hero now.\n"));
    h.rebuild();
    assert!(h.findings().contains("hero"), "{}", h.findings());
}

/// Drafts, which a session without `--drafts` never builds, and `static/` templates, both of which a load takes from
/// the last one while their own files are unchanged, beside edits to other pages and to themselves.
#[test]
fn drafts_and_static_templates_across_reused_loads() {
    let mut h = harness(&[
        ("reuben.toml", "title = \"T\"\n".into()),
        ("layouts/default.html", LAYOUT.into()),
        ("content/index.md", page("Home", "# Home\n\n[x](/wip/x/)\n")),
        ("content/a.md", page("A", "# A\n")),
        (
            "content/wip/index.md",
            "---\ntitle: W\ndraft: true\n---\n# W\n".into(),
        ),
        ("content/wip/x.md", page("X", "# X\n")),
        (
            "content/solo.md",
            "---\ntitle: S\ndraft: true\n---\n# S\n".into(),
        ),
        (
            "static/feed.xml",
            "---\ntitle: Feed\n---\n<feed>{{ page.title }}</feed>\n".into(),
        ),
        (
            "static/old.xml",
            "---\ntitle: Old\ndraft: true\n---\n<old/>\n".into(),
        ),
    ]);
    h.write("content/a.md", &page("A", "# A\n\nEdited.\n"));
    h.rebuild();
    h.write("content/wip/x.md", &page("X", "# X\n\nEdited.\n"));
    h.rebuild();
    h.write(
        "static/feed.xml",
        "---\ntitle: Feed 2\n---\n<feed>{{ page.title }}</feed>\n",
    );
    h.rebuild();
    h.write("content/a.md", &page("A", "# A\n\nAgain.\n"));
    h.rebuild();
    // The folder's `index.md` stops being a draft, so its pages join the build and the link resolves, then leave.
    h.write("content/wip/index.md", &page("W", "# W\n"));
    h.rebuild();
    h.write("content/a.md", &page("A", "# A\n\nThird.\n"));
    h.rebuild();
    h.write(
        "content/wip/index.md",
        "---\ntitle: W\ndraft: true\n---\n# W\n",
    );
    h.rebuild();
    h.write("static/old.xml", "---\ntitle: Old\n---\n<old/>\n");
    h.rebuild();
    h.write("static/feed.rhai", "let x = 1;\n");
    h.rebuild();
    h.write("content/a.md", &page("A", "# A\n\nFourth.\n"));
    h.rebuild();
    h.remove("static/feed.rhai");
    h.rebuild();
    h.write("content/a.md", &page("A", "# A\n\nFifth.\n"));
    h.rebuild();
}

/// A page's module name resolves to the theme's module until the site gets one of that name, with no file of the
/// page's changing, and back again when it goes.
#[test]
fn a_bound_name_that_resolves_to_another_module() {
    let mut h = harness(&[
        ("reuben.toml", "title = \"T\"\ntheme = \"t\"\n".into()),
        ("layouts/default.html", LAYOUT.into()),
        ("t/modules/m.rhai", "fn who() { \"theme\" }\n".into()),
        (
            "content/own.md",
            "---\ntitle: Own\nmodules: [\"m\"]\n---\n# Own\n\n{{ m::who() }}\n".into(),
        ),
        ("content/a.md", page("A", "# A\n")),
    ]);
    h.write("content/a.md", &page("A", "# A\n\nEdited.\n"));
    h.rebuild();
    h.write("modules/m.rhai", "fn who() { \"site\" }\n");
    h.rebuild();
    h.write("content/a.md", &page("A", "# A\n\nAgain.\n"));
    h.rebuild();
    h.remove("modules/m.rhai");
    h.rebuild();
    h.write("content/a.md", &page("A", "# A\n\nThird.\n"));
    h.rebuild();
}

/// A link through a redirect gives a finding on the linking page, which a rebuild that reuses it must still get right
/// when only the redirect set changed: with the site's own `_redirects` and `pages = false`, the output keys don't.
#[test]
fn link_findings_follow_redirects() {
    let aliased =
        |slug: &str| format!("---\ntitle: Hello\n{slug}aliases: [\"/posts/hello/\"]\n---\nHi.\n");
    let mut h = Harness::new(&[
        ("reuben.toml", "title = \"S\"\n[redirects]\npages = false\n"),
        ("layouts/default.html", LAYOUT),
        ("static/_redirects", "/a /b 302\n"),
        (
            "content/index.md",
            &page("Home", "# Home\n\n[hello](/posts/hello/)\n"),
        ),
        ("content/blog/hello.md", &page("Hello", "# Hello\n\nHi.\n")),
    ]);
    assert!(!h.findings().contains("redirects to"));
    h.write("content/blog/hello.md", &aliased(""));
    h.rebuild();
    assert!(
        h.findings().contains("redirects to `/blog/hello/`"),
        "{}",
        h.findings()
    );
    h.write("content/blog/hello.md", &aliased("slug: hi\n"));
    h.rebuild();
    h.write("content/blog/hello.md", &page("Hello", "# Hello\n\nHi.\n"));
    h.rebuild();
    assert!(!h.findings().contains("redirects to"));
}
