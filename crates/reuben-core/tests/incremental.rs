//! Incremental rebuilds: after every edit, the session's output and diagnostics must be byte for byte those of a
//! clean render of the same files, and it must render only the pages the edit can affect.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use reuben_core::incremental::{Incremental, RebuildStats};
use reuben_core::output::OutputFile;
use reuben_core::site::{LoadOptions, RenderOptions, RenderResult, Site};

#[path = "incremental/sites.rs"]
mod sites;

/// A site on disk with a session over it.
struct Harness {
    /// Removed when the harness is dropped.
    _dir: TempDir,
    root: PathBuf,
    session: Incremental,
    drafts: bool,
    /// Paths written since the last rebuild, as the watcher would report them.
    touched: BTreeSet<PathBuf>,
}

impl Harness {
    fn new(files: &[(&str, &str)]) -> Self {
        Self::with(files, false)
    }

    fn with(files: &[(&str, &str)], drafts: bool) -> Self {
        let dir = TempDir::new().unwrap();
        let root = dir.path().to_path_buf();
        for (path, text) in files {
            write_file(&root.join(path), text);
        }
        let session = Incremental::new(&root, LoadOptions::default(), options(drafts));
        let mut h = Self {
            _dir: dir,
            root,
            session,
            drafts,
            touched: BTreeSet::new(),
        };
        h.rebuild();
        h
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    fn write(&mut self, rel: &str, text: &str) {
        let path = self.path(rel);
        write_file(&path, text);
        self.touched.insert(path);
    }

    /// Edits a file in place: replaces the first `from` with `to`.
    fn edit(&mut self, rel: &str, from: &str, to: &str) {
        let text = fs::read_to_string(self.path(rel)).unwrap();
        assert!(text.contains(from), "{rel} has no `{from}`");
        self.write(rel, &text.replacen(from, to, 1));
    }

    fn remove(&mut self, rel: &str) {
        let path = self.path(rel);
        fs::remove_file(&path).unwrap();
        self.touched.insert(path);
    }

    fn rename(&mut self, from: &str, to: &str) {
        let (a, b) = (self.path(from), self.path(to));
        if let Some(parent) = b.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::rename(&a, &b).unwrap();
        self.touched.insert(a);
        self.touched.insert(b);
    }

    /// Rebuilds, checks the result against a clean render, and says what rendered.
    #[track_caller]
    fn rebuild(&mut self) -> RebuildStats {
        let touched = std::mem::take(&mut self.touched);
        self.rebuild_reporting(&touched)
    }

    /// [`Harness::rebuild`] as after missed events: no path is reported.
    #[track_caller]
    fn rescan(&mut self) -> RebuildStats {
        self.touched.clear();
        self.rebuild_reporting(&BTreeSet::new())
    }

    #[track_caller]
    fn rebuild_reporting(&mut self, reported: &BTreeSet<PathBuf>) -> RebuildStats {
        let rebuilt = self.session.rebuild(reported);
        let clean =
            Site::load_and_render(&self.root, &LoadOptions::default(), &options(self.drafts))
                .map(|(_, r)| r);
        let clean = match clean {
            Ok(r) => comparable(&r, &self.root),
            Err(errors) => format!("load failed: {errors:?}"),
        };
        let incremental = match (&rebuilt.config, &rebuilt.result) {
            (None, Err(failure)) => format!("load failed: {:?}", failure.errors),
            (_, result) => comparable(result, &self.root),
        };
        if incremental != clean {
            let (a, b) = (incremental.lines(), clean.lines());
            let diff: Vec<String> = a
                .zip(b)
                .filter(|(x, y)| x != y)
                .take(4)
                .map(|(x, y)| format!("incremental: {x}\nclean:       {y}"))
                .collect();
            panic!(
                "incremental rebuild differs from a clean render ({:?}):\n{}",
                rebuilt.stats,
                diff.join("\n")
            );
        }
        rebuilt.stats
    }

    fn pages(&self) -> usize {
        let site = Site::load(&self.root).unwrap();
        site.pages
            .iter()
            .filter(|p| self.drafts || !p.draft_excluded)
            .count()
    }
}

fn options(drafts: bool) -> RenderOptions {
    RenderOptions { drafts, jobs: None }
}

fn write_file(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
}

/// A render's result as text two renders can be compared by, line by line: each output file and its bytes (a copied
/// file by its source and content), then every error, finding and warning in order, then the counts.
fn comparable(result: &RenderResult, root: &Path) -> String {
    let mut out = String::new();
    match result {
        Ok((output, report)) => {
            for (path, file) in &output.files {
                let bytes = match file {
                    OutputFile::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
                    OutputFile::Copy(src) => format!(
                        "copy of {} = {}",
                        src.strip_prefix(root).unwrap_or(src).display(),
                        String::from_utf8_lossy(&fs::read(src).unwrap_or_default())
                    ),
                    OutputFile::Staged => "staged".into(),
                };
                out.push_str(&format!("file {}: {:?}\n", path.display(), bytes));
            }
            for f in &report.findings {
                out.push_str(&format!("finding {f:?}\n"));
            }
            for w in &report.warnings {
                out.push_str(&format!("warning {w}\n"));
            }
            out.push_str(&format!(
                "pages {} static {} drafts {}\n",
                report.pages_written, report.static_copied, report.drafts_skipped
            ));
        }
        Err(failure) => {
            for e in &failure.errors {
                out.push_str(&format!("error {e:?}\n"));
            }
            for f in &failure.findings {
                out.push_str(&format!("finding {f:?}\n"));
            }
        }
    }
    out
}

fn page(title: &str, body: &str) -> String {
    format!("---\ntitle: {title}\n---\n{body}")
}

// ----- the session -----

#[test]
fn first_rebuild_renders_everything() {
    let mut h = Harness::new(&sites::blog());
    let all = h.pages();
    // Nothing changed since the harness's first rebuild.
    let stats = h.rebuild();
    assert_eq!(stats.rendered, 0, "{stats:?}");
    assert_eq!(stats.reused, all);
    h.session.reset();
    assert_eq!(
        h.rebuild().rendered,
        all,
        "after a reset every page renders"
    );
}

#[test]
fn a_body_edit_renders_one_page() {
    let mut h = Harness::new(&sites::blog());
    h.edit("content/blog/one.md", "Later text.", "Edited later text.");
    let stats = h.rebuild();
    assert_eq!(stats.rendered, 1, "{stats:?}");
}

#[test]
fn an_include_edit_renders_the_pages_that_use_it() {
    let mut h = Harness::new(&sites::blog());
    h.edit("includes/note.md", "Note:", "Notice:");
    // `about.md` and `blog/two.md` use the include.
    assert_eq!(h.rebuild().rendered, 2);
}

#[test]
fn a_title_edit_renders_the_readers_of_title() {
    let mut h = Harness::new(&sites::blog());
    h.edit("content/blog/two.md", "title: Two", "title: Second");
    // The page itself, the blog index and the feed list titles; `about.md` reads none.
    let stats = h.rebuild();
    assert_eq!(stats.rendered, 3, "{stats:?}");
}

#[test]
fn a_description_edit_skips_pages_that_never_read_it() {
    let mut h = Harness::new(&sites::blog());
    h.edit(
        "content/blog/one.md",
        "description: First",
        "description: The first",
    );
    // The index lists summaries, which come from the description; the feed reads only titles and dates.
    let stats = h.rebuild();
    assert_eq!(stats.rendered, 2, "{stats:?}");
}

#[test]
fn a_data_edit_renders_the_pages_that_read_that_key() {
    let mut h = Harness::new(&sites::blog());
    h.edit("data/menu.toml", "Home", "Start");
    // Only the layout's menu reads `data.menu`, and every page with that layout renders.
    let with_layout = h.pages() - 1;
    assert_eq!(h.rebuild().rendered, with_layout);
    h.edit("data/other.toml", "1", "2");
    assert_eq!(h.rebuild().rendered, 0, "nothing reads `data.other`");
}

#[test]
fn a_config_edit_renders_everything() {
    let mut h = Harness::new(&sites::blog());
    let all = h.pages();
    h.edit("reuben.toml", "title = \"Blog\"", "title = \"The blog\"");
    assert_eq!(h.rebuild().rendered, all);
}

#[test]
fn a_failed_page_renders_again_until_it_succeeds() {
    let mut h = Harness::new(&sites::blog());
    h.edit("content/about.md", "About us.", "About {{ nope() }}.");
    assert_eq!(h.rebuild().rendered, 1);
    assert_eq!(h.rebuild().rendered, 1, "a failed page renders again");
    h.edit("content/about.md", "About {{ nope() }}.", "About us.");
    assert_eq!(h.rebuild().rendered, 1);
    assert_eq!(h.rebuild().rendered, 0);
}

#[test]
fn a_new_site_layout_over_the_theme_renders_its_users() {
    let mut h = Harness::new(&sites::themed());
    h.write(
        "layouts/default.html",
        "<main class=\"site\">{{ content }}</main>",
    );
    h.rebuild();
    h.remove("layouts/default.html");
    h.rebuild();
    h.write("includes/badge.md", "Site badge\n");
    h.rebuild();
    h.write(
        "modules/fmt.rhai",
        "fn shout(s) { s.to_upper() + \"!!\" }\n",
    );
    h.rebuild();
}

#[test]
fn a_caught_include_failure_keeps_every_caller() {
    let mut h = Harness::new(&[
        ("includes/bad.md", "{{ nope() }}\n"),
        (
            "content/a.md",
            &page("A", "{{ try { include(\"bad.md\") } catch { \"a\" } }}\n"),
        ),
        (
            "content/b.md",
            &page("B", "{{ try { include(\"bad.md\") } catch { \"b\" } }}\n"),
        ),
        ("content/c.md", &page("C", "C\n")),
    ]);
    // An edit to an unrelated page: the include's error must still name both callers.
    h.edit("content/c.md", "C\n", "C, edited\n");
    let stats = h.rebuild();
    assert_eq!(stats.rendered, 3, "both callers render again: {stats:?}");
}

#[test]
fn drafting_a_folder_index_hides_its_pages() {
    let mut h = Harness::new(&sites::blog());
    h.edit(
        "content/blog/index.md",
        "title: Blog",
        "title: Blog\ndraft: true",
    );
    h.rebuild();
    h.edit(
        "content/blog/index.md",
        "title: Blog\ndraft: true",
        "title: Blog",
    );
    h.rebuild();
}

#[test]
fn a_rescan_finds_what_events_missed() {
    let mut h = Harness::new(&sites::blog());
    h.edit("content/blog/one.md", "Later text.", "Missed edit.");
    assert_eq!(h.rescan().rendered, 1);
}

#[test]
fn renaming_a_linked_page_renders_the_pages_that_link_to_it() {
    let mut h = Harness::new(&sites::blog());
    h.rename("content/about.md", "content/team.md");
    // The home page's link to it breaks; the blog's pages don't read the root-level page.
    h.rebuild();
    h.rename("content/team.md", "content/about.md");
    h.rebuild();
}
