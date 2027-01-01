//! Incremental rebuilds: after every edit, the session's output and diagnostics must be byte for byte those of a
//! clean render of the same files, and it must render only the pages the edit can affect.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use reuben_core::incremental::{Incremental, RebuildStats, Rebuilt, remove_cache};
use reuben_core::site::{BuildOptions, LoadOptions, Site};

#[path = "incremental/common.rs"]
mod common;
#[path = "incremental/sites.rs"]
mod sites;

use common::{
    assert_same, assert_same_files, build_text, comparable, dist_bytes, options, output_bytes,
    settle, write_file,
};

/// A site on disk with a session over it.
struct Harness {
    /// Removed when the harness is dropped.
    _dir: TempDir,
    root: PathBuf,
    session: Incremental,
    drafts: bool,
    /// Paths written since the last rebuild, as the watcher would report them.
    touched: BTreeSet<PathBuf>,
    /// A session warmed from a clean build's cache may render again: some page has an input that can't be
    /// compared, so it renders on every rebuild.
    restart_renders: bool,
}

impl Harness {
    fn new(files: &[(&str, &str)]) -> Self {
        Self::with(files, false)
    }

    fn with(files: &[(&str, &str)], drafts: bool) -> Self {
        Self::start(files, drafts, false)
    }

    /// A harness over `files`, whose first rebuild has run; `restart_renders` as [`Harness::restart_renders`].
    fn start(files: &[(&str, &str)], drafts: bool, restart_renders: bool) -> Self {
        let dir = TempDir::new().unwrap();
        // The output folders and caches sit beside the site, where no walk of it can find them.
        let root = dir.path().join("site");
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
            restart_renders,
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
        self.rebuild_checking(reported, true)
    }

    /// [`Harness::rebuild_reporting`] after an edit that only the watcher's report can reveal, since it kept the
    /// file's size and modification time. A cached build has no watcher and, as Git and Cargo do, trusts those, so
    /// it isn't checked.
    #[track_caller]
    fn rebuild_reporting_unseen(&mut self, reported: &BTreeSet<PathBuf>) -> RebuildStats {
        self.rebuild_checking(reported, false)
    }

    #[track_caller]
    fn rebuild_checking(&mut self, reported: &BTreeSet<PathBuf>, cached: bool) -> RebuildStats {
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
        self.check_builds(&rebuilt, &clean, cached);
        rebuilt.stats
    }

    /// Builds the site three more ways and checks each against `reuben build --clean` (a plain build after deleting the output and cache): from the cache the
    /// last step saved (`cached`), from nothing (`clean`), and the reference itself; then warms a session from the
    /// clean build's cache, which must render nothing. `rebuilt` is the in-memory session's rebuild of the same
    /// files, and `clean` a clean render of them in [`comparable`] form. Without `cached`, the cached build is left
    /// out.
    #[track_caller]
    fn check_builds(&self, rebuilt: &Rebuilt, clean: &str, cached: bool) {
        let load = LoadOptions::default();
        let base = self.root.parent().unwrap();
        let (out_cached, out_clean, out_ref) = (
            base.join("out-cached"),
            base.join("out-clean"),
            base.join("out-ref"),
        );
        let (cache_a, cache_b) = (base.join("cache-a"), base.join("cache-b"));

        let cached_result = cached.then(|| {
            let mut session =
                Incremental::warm(&self.root, load.clone(), options(self.drafts), &cache_a);
            let built = session.build(&out_cached);
            session.save(&cache_a).unwrap();
            built
        });

        // Emptied first, so a clean build that fails leaves no cache behind for the restart below.
        remove_cache(&cache_b).unwrap();
        let mut fresh = Incremental::new(&self.root, load.clone(), options(self.drafts));
        let fresh_result = fresh.build(&out_clean);
        let fresh_saved = fresh.save(&cache_b).unwrap();
        assert_eq!(
            fresh_saved,
            fresh_result.is_ok(),
            "only a clean build that succeeds saves"
        );

        let _ = fs::remove_dir_all(&out_ref);
        let reference = Site::load_and_build(
            &self.root,
            &load,
            &BuildOptions {
                drafts: self.drafts,
                out: out_ref.clone(),
                jobs: None,
            },
        );
        let want = build_text(&reference);
        if let Some(result) = &cached_result {
            assert_same("the cached build's report", &build_text(result), &want);
        }
        assert_same(
            "the clean build's report",
            &build_text(&fresh_result),
            &want,
        );
        if reference.is_ok() {
            let files = dist_bytes(&out_ref);
            if cached {
                assert_same_files("the cached build", &dist_bytes(&out_cached), &files);
            }
            assert_same_files("the clean build", &dist_bytes(&out_clean), &files);
            if let Ok((output, _)) = &rebuilt.result {
                assert_same_files("the in-memory session", &output_bytes(output), &files);
            }
        }

        let mut restart = Incremental::warm(&self.root, load, options(self.drafts), &cache_b);
        let restarted = restart.rebuild(&BTreeSet::new());
        let got = match (&restarted.config, &restarted.result) {
            (None, Err(failure)) => format!("load failed: {:?}", failure.errors),
            (_, result) => comparable(result, &self.root),
        };
        assert_same("a session warmed from the clean build's cache", &got, clean);
        if fresh_saved && !self.restart_renders {
            assert_eq!(
                restarted.stats.rendered, 0,
                "a session warmed from the clean build's cache renders again"
            );
        }
    }

    /// A file of the last reference build, which every rebuild is checked against, if it wrote one.
    fn built(&self, rel: &str) -> Option<String> {
        fs::read_to_string(self.root.parent().unwrap().join("out-ref").join(rel)).ok()
    }

    fn pages(&self) -> usize {
        let site = Site::load(&self.root).unwrap();
        site.pages
            .iter()
            .filter(|p| (self.drafts || !p.draft_excluded) && p.generator.is_none())
            .count()
    }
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
fn a_generate_file_edit_renders_only_its_pages() {
    let generator =
        "---\ntitle: Member\ngenerate:\n  from: data.team\n  address: /team/:slug/\n---\nMember.\n";
    let mut h = Harness::new(&[
        ("data/team.toml", "[alice]\nname = \"Alice\"\n"),
        ("content/index.md", &page("Home", "Home.")),
        ("content/team/member.md", generator),
    ]);
    // The home page and alice's; the file itself renders nothing.
    assert_eq!(h.pages(), 2);
    h.edit("content/team/member.md", "Member.", "A member.");
    assert_eq!(
        h.rebuild(),
        RebuildStats {
            rendered: 1,
            reused: 1
        }
    );
    h.edit("content/team/member.md", "generate:", "unused:");
    assert_eq!(
        h.rebuild(),
        RebuildStats {
            rendered: 1,
            reused: 1
        },
        "a page of its own again, and alice's is gone"
    );
    h.edit("content/team/member.md", "unused:", "generate:");
    assert_eq!(
        h.rebuild(),
        RebuildStats {
            rendered: 1,
            reused: 1
        }
    );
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
fn changing_ignore_matches_a_clean_build() {
    let mut h = Harness::new(&sites::blog());
    let all = h.pages();
    h.write("content/wip/x.md", &page("X", "x"));
    h.rebuild();
    assert!(h.built("wip/x/index.html").is_some());
    h.edit(
        "reuben.toml",
        "title = \"Blog\"",
        "title = \"Blog\"\nignore = [\"content/wip\"]",
    );
    assert_eq!(
        h.rebuild().rendered,
        all,
        "a config edit renders everything"
    );
    assert!(h.built("wip/x/index.html").is_none());
    // A page added under the ignored folder changes nothing.
    h.write("content/wip/y.md", &page("Y", "y"));
    assert_eq!(h.rebuild().rendered, 0);
    assert!(h.built("wip/y/index.html").is_none());
    // Dropping the glob brings both back.
    h.edit("reuben.toml", "\nignore = [\"content/wip\"]", "");
    h.rebuild();
    assert!(h.built("wip/y/index.html").is_some());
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

// ----- the docs site -----

impl Harness {
    /// A copy of the fixture site at `tests/fixtures/<name>`.
    fn fixture(name: &str) -> Self {
        let from = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        let mut files = Vec::new();
        for entry in walkdir::WalkDir::new(&from) {
            let entry = entry.unwrap();
            if entry.file_type().is_file() {
                let rel = entry.path().strip_prefix(&from).unwrap().to_path_buf();
                files.push((rel, fs::read(entry.path()).unwrap()));
            }
        }
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("site");
        for (rel, bytes) in &files {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, bytes).unwrap();
            settle(&path);
        }
        let session = Incremental::new(&root, LoadOptions::default(), options(false));
        let mut h = Self {
            _dir: dir,
            root,
            session,
            drafts: false,
            touched: BTreeSet::new(),
            restart_renders: false,
        };
        h.rebuild();
        h
    }

    fn append(&mut self, rel: &str, text: &str) {
        let old = fs::read_to_string(self.path(rel)).unwrap();
        self.write(rel, &format!("{old}{text}"));
    }
}

#[test]
fn docs_body_edit_renders_one_page() {
    let mut h = Harness::fixture("docs_like");
    assert_eq!(h.pages(), 18);
    h.append(
        "content/guide/collections.md",
        "\nOne more sentence at the end.\n",
    );
    let stats = h.rebuild();
    assert_eq!(stats.rendered, 1, "{stats:?}");
    h.append("content/quickstart.md", "\nAnd one here.\n");
    assert_eq!(h.rebuild().rendered, 1);
}

#[test]
fn docs_title_edit_renders_every_page() {
    let mut h = Harness::fixture("docs_like");
    h.edit(
        "content/guide/collections.md",
        "title: Collections",
        "title: Gathering",
    );
    let stats = h.rebuild();
    // Every page shows the guide's titles: the sidebar on most, the home page's own navigation on the other.
    assert_eq!(stats.rendered, 18, "{stats:?}");
}

#[test]
fn docs_description_edit_renders_only_its_page() {
    let mut h = Harness::fixture("docs_like");
    h.edit(
        "content/guide/collections.md",
        "description: Turn",
        "description: Make",
    );
    let stats = h.rebuild();
    assert_eq!(stats.rendered, 1, "{stats:?}");
}

#[test]
fn docs_module_edit_renders_its_users() {
    let mut h = Harness::fixture("docs_like");
    h.edit(
        "theme/modules/logo.rhai",
        "role=\"img\"",
        "role=\"img\" data-x=\"1\"",
    );
    let stats = h.rebuild();
    assert!(stats.rendered > 0, "{stats:?}");
    h.edit(
        "theme/modules/page_chrome.rhai",
        "Edit this page on GitHub",
        "Edit this page",
    );
    h.rebuild();
}

// ----- randomized edit sequences -----

/// A small deterministic generator, so a failing sequence can be replayed from its seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

impl Harness {
    fn owned(files: &[(&'static str, String)]) -> Self {
        Self::with_owned(files, false)
    }

    /// [`Harness::owned`] for a site where some page renders on every rebuild, even right after a restart.
    fn unhashable(files: &[(&'static str, String)]) -> Self {
        let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        Self::start(&refs, false, true)
    }

    fn with_owned(files: &[(&'static str, String)], drafts: bool) -> Self {
        let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        Self::with(&refs, drafts)
    }

    /// The Markdown pages under `content/`, relative to the site.
    fn markdown(&self) -> Vec<String> {
        let mut pages = Vec::new();
        for entry in walkdir::WalkDir::new(self.path("content")) {
            let entry = entry.unwrap();
            if entry.path().extension().is_some_and(|e| e == "md") {
                let rel = entry.path().strip_prefix(&self.root).unwrap();
                pages.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
        pages.sort();
        pages
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.path(rel)).unwrap_or_default()
    }

    /// One random edit, described for the failure message.
    fn random_edit(&mut self, rng: &mut Rng, n: usize) -> String {
        let pages = self.markdown();
        let page = rng.pick(&pages).clone();
        let text = self.read(&page);
        match rng.below(20) {
            0 => {
                self.write(&page, &format!("{text}\nMore text {n}.\n"));
                format!("append to {page}")
            }
            1 => {
                let title = format!("Title {n}");
                let new = replace_line(&text, "title:", &format!("title: {title}"));
                self.write(&page, &new);
                format!("retitle {page}")
            }
            2 => {
                let new = if text.contains("description:") {
                    replace_line(&text, "description:", &format!("description: Desc {n}"))
                } else {
                    text.replacen("---\n", &format!("---\ndescription: Desc {n}\n"), 1)
                };
                self.write(&page, &new);
                format!("describe {page}")
            }
            3 => {
                let new = if text.contains("draft: true") {
                    text.replace("draft: true\n", "")
                } else {
                    text.replacen("---\n", "---\ndraft: true\n", 1)
                };
                self.write(&page, &new);
                format!("toggle draft of {page}")
            }
            4 => {
                self.write(
                    "includes/note.md",
                    &format!("Note {n}: {{{{ include.text }}}}\n"),
                );
                "edit include".into()
            }
            5 => {
                self.write(
                    "data/menu.toml",
                    &format!("[[items]]\nlabel = \"Home {n}\"\nurl = \"/\"\n"),
                );
                "edit data".into()
            }
            6 => {
                let rel = format!("content/blog/new-{n}.md");
                self.write(
                    &rel,
                    &format!(
                        "---\ntitle: New {n}\ndate: 2026-0{}-15\n---\n# New\n\nNew page.\n",
                        1 + n % 9
                    ),
                );
                format!("add {rel}")
            }
            7 => {
                if page.ends_with("index.md") {
                    return "skip remove".into();
                }
                self.remove(&page);
                format!("remove {page}")
            }
            8 => {
                let layout = self.read("layouts/default.html");
                self.write(
                    "layouts/default.html",
                    &layout.replacen("<main>", &format!("<main data-n=\"{n}\">"), 1),
                );
                "edit layout".into()
            }
            9 => {
                self.write(
                    "content/blog/three.rhai",
                    &format!("let greeting = \"hi {n}\";\n"),
                );
                "edit sidecar".into()
            }
            10 => {
                let dir = self.read("content/blog/_dir.toml");
                let new = if dir.contains("news") {
                    "tags = [\"old\", \"new\"]\n".to_string()
                } else {
                    "tags = [\"news\"]\n".to_string()
                };
                self.write("content/blog/_dir.toml", &new);
                "edit _dir.toml".into()
            }
            11 => {
                self.write("static/img/a.png", &format!("png-{n}"));
                "edit image".into()
            }
            12 => {
                self.write(
                    "static/css/_parts.css",
                    &format!("p {{ margin: {}px }}\n", n % 7),
                );
                "edit css partial".into()
            }
            13 => {
                self.write(
                    "modules/fmt.rhai",
                    &format!("fn up(s) {{ s.to_upper() + \"{n}\" }}\n"),
                );
                "edit module".into()
            }
            14 => {
                let new = if text.contains("{{ broken() }}") {
                    text.replace("{{ broken() }}", "")
                } else {
                    format!("{text}\n{{{{ broken() }}}}\n")
                };
                self.write(&page, &new);
                format!("break or fix {page}")
            }
            15 => {
                self.write("data/count.rhai", &format!("40 + {n}\n"));
                "edit data script".into()
            }
            16 => {
                self.write(&page, &format!("{text}\n## Heading {n}\n\nText.\n"));
                format!("add a heading to {page}")
            }
            17 => {
                let new = if text.contains("slug:") {
                    text.replace(&format!("slug: s{}\n", (n + 2) % 3), "")
                        .replace(&format!("slug: s{}\n", n % 3), "")
                        .replace(&format!("slug: s{}\n", (n + 1) % 3), "")
                } else {
                    text.replacen("---\n", &format!("---\nslug: s{}\n", n % 3), 1)
                };
                self.write(&page, &new);
                format!("set or clear the slug of {page}")
            }
            18 => {
                // A few addresses shared across pages, so aliases sometimes clash with each other or with a page.
                let new = if text.contains("aliases:") {
                    text.lines()
                        .filter(|l| !l.starts_with("aliases:"))
                        .map(|l| format!("{l}\n"))
                        .collect()
                } else {
                    let to = ["/a0/", "/a1/", "/blog/one/"][n % 3];
                    text.replacen("---\n", &format!("---\naliases: [\"{to}\"]\n"), 1)
                };
                self.write(&page, &new);
                format!("set or clear the aliases of {page}")
            }
            _ => {
                if page.ends_with("index.md") {
                    return "skip rename".into();
                }
                let to = page.replace(".md", &format!("-{n}.md"));
                self.rename(&page, &to);
                format!("rename {page}")
            }
        }
    }
}

/// `text` with the first line starting with `prefix` replaced by `line`.
fn replace_line(text: &str, prefix: &str, line: &str) -> String {
    let mut done = false;
    text.lines()
        .map(|l| {
            if !done && l.starts_with(prefix) {
                done = true;
                line.to_string()
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

fn random_sequences(hash: bool) {
    // Six sequences, not eight: each step now builds three more ways, and the four ways together cost about four
    // times what the in-memory check alone did.
    for seed in 1..=6u64 {
        let mut h = Harness::owned(&sites::rich(hash));
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut log = Vec::new();
        for n in 0..30 {
            let edits = 1 + rng.below(2);
            for _ in 0..edits {
                log.push(h.random_edit(&mut rng, n));
            }
            let missed = rng.below(6) == 0;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if missed { h.rescan() } else { h.rebuild() }
            }));
            if let Err(e) = result {
                let message = e.downcast_ref::<String>().cloned().unwrap_or_default();
                panic!("seed {seed}, hash {hash}, after {log:#?}\n{message}");
            }
        }
    }
}

#[test]
fn randomized_edit_sequences() {
    random_sequences(false);
}

#[test]
fn randomized_edit_sequences_with_hashing() {
    random_sequences(true);
}

#[test]
fn the_rich_fixture_builds_cleanly_and_reuses_pages() {
    for hash in [false, true] {
        let tmp = Harness::owned(&sites::rich(hash));
        let rendered = Site::load_and_render(&tmp.root, &LoadOptions::default(), &options(false))
            .unwrap()
            .1;
        if let Err(failure) = &rendered {
            panic!("hash = {hash}: {failure:#?}");
        }
        let mut h = tmp;
        h.append("content/blog/two.md", "\nMore.\n");
        let stats = h.rebuild();
        assert_eq!(stats.rendered, 1, "hash = {hash}: {stats:?}");
        assert!(stats.reused >= 7, "{stats:?}");
    }
}

#[test]
fn a_panicking_rebuild_resets_the_session() {
    let mut h = Harness::new(&sites::blog());
    let all = h.pages();
    h.edit("content/blog/one.md", "Later text.", "Edited.");
    h.session.panic_next_rebuild();
    let touched = h.touched.clone();
    let panicked =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h.session.rebuild(&touched)));
    assert!(panicked.is_err());
    // The edit's event was consumed by the rebuild that panicked; the next renders everything regardless.
    assert_eq!(h.rescan().rendered, all);
}

#[test]
fn reported_canonical_paths_are_matched_under_the_root_as_given() {
    let mut h = Harness::new(&sites::blog());
    let path = h.path("content/blog/one.md");
    let text = fs::read_to_string(&path).unwrap();
    let meta = fs::metadata(&path).unwrap();
    // Same length and modification time: only a content comparison can see the edit.
    let edited = text.replacen("Later text.", "Later TEXT.", 1);
    fs::write(&path, &edited).unwrap();
    let file = fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(meta.modified().unwrap()).unwrap();
    drop(file);
    let reported = BTreeSet::from([path.canonicalize().unwrap()]);
    assert_eq!(h.rebuild_reporting_unseen(&reported).rendered, 1);
}

// ----- reverting one of several edits, and settings a parse depends on -----

#[test]
fn revert_two_deps_edited_then_second_reverted() {
    let mut h = Harness::new(&[
        ("data/x.json", "{\"n\": 1}"),
        ("includes/x.md", "X one\n"),
        (
            "content/a.md",
            &page(
                "A",
                "{{ load_data(\"data/x.json\").n }}\n\n{{ include(\"x.md\") }}\n",
            ),
        ),
    ]);
    h.write("data/x.json", "{\"n\": 2}");
    h.write("includes/x.md", "X two\n");
    h.rebuild();
    h.write("includes/x.md", "X one\n");
    h.rebuild();
}

#[test]
fn revert_include_and_page_edited_together_then_include_reverted() {
    let mut h = Harness::new(&[
        ("includes/x.md", "X one\n"),
        ("content/a.md", &page("A", "{{ include(\"x.md\") }}\n")),
        ("content/b.md", &page("B", "B\n")),
    ]);
    h.edit("content/a.md", "title: A", "title: A2");
    h.write("includes/x.md", "X two\n");
    h.rebuild();
    h.write("includes/x.md", "X one\n");
    h.rebuild();
}

#[test]
fn revert_sidecar_and_page_edited_together_then_sidecar_reverted() {
    let mut h = Harness::new(&[
        ("content/a.rhai", "let g = \"one\";\n"),
        ("content/a.md", &page("A", "{{ g }}\n")),
    ]);
    h.edit("content/a.md", "title: A", "title: A2");
    h.write("content/a.rhai", "let g = \"two\";\n");
    h.rebuild();
    h.write("content/a.rhai", "let g = \"one\";\n");
    h.rebuild();
}

#[test]
fn revert_config_edit_with_include_edit_then_revert() {
    let mut h = Harness::new(&[
        ("reuben.toml", "title = \"T\"\n"),
        ("includes/x.md", "X one\n"),
        ("content/a.md", &page("A", "{{ include(\"x.md\") }}\n")),
    ]);
    h.edit("reuben.toml", "title = \"T\"", "title = \"T2\"");
    h.write("includes/x.md", "X two\n");
    h.rebuild();
    h.write("includes/x.md", "X one\n");
    h.rebuild();
}

#[test]
fn revert_new_layout_file_with_data_file_edit_then_revert() {
    let mut h = Harness::new(&[
        ("data/x.json", "{\"n\": 1}"),
        (
            "content/a.md",
            &page("A", "{{ load_data(\"data/x.json\").n }}\n"),
        ),
    ]);
    h.write("layouts/unused.html", "<p>{{ content }}</p>");
    h.write("data/x.json", "{\"n\": 2}");
    h.rebuild();
    h.write("data/x.json", "{\"n\": 1}");
    h.rebuild();
}

#[test]
fn toggling_math_parses_includes_again() {
    let mut h = Harness::new(&[
        ("reuben.toml", "title = \"T\"\n[markdown]\nmath = true\n"),
        ("includes/x.md", "$$\n{{ include.c[0].title }}\n$$\n"),
        ("content/blog/a.md", &page("A", "A\n")),
        (
            "content/index.md",
            &page(
                "I",
                "{{ include(\"x.md\", #{ c: collections.blog.pages }) }}\n",
            ),
        ),
    ]);
    h.edit("reuben.toml", "math = true", "math = false");
    h.rebuild();
    h.edit("content/blog/a.md", "title: A", "title: A2");
    h.rebuild();
}

// ----- inputs found in the final review -----

#[test]
fn a_bound_module_that_breaks_skips_the_page() {
    let mut h = Harness::new(&[
        ("modules/m.rhai", "fn f() { 1 }\n"),
        (
            "content/a.md",
            "---\ntitle: A\nmodules: [m]\n---\n# A\n\nText [x](@/b.md#nope)\n",
        ),
        ("content/b.md", &page("B", "# B\n\nB text\n")),
    ]);
    h.write("modules/m.rhai", "fn f( { 1 }\n");
    h.rebuild();
}

#[test]
fn a_caught_relative_include_that_appears() {
    let mut h = Harness::new(&[(
        "content/a.md",
        &page(
            "A",
            "{{ try { include(\"./_note.md\") } catch { \"none\" } }}\n",
        ),
    )]);
    h.write("content/_note.md", "Hello note\n");
    h.rebuild();
}

#[test]
fn a_caught_relative_import_that_appears() {
    let mut h = Harness::new(&[(
        "content/a.md",
        &page(
            "A",
            "{{ try { import \"./m\" as m; m::f() } catch { \"none\" } }}\n",
        ),
    )]);
    h.write("content/m.rhai", "fn f() { \"from m\" }\n");
    h.rebuild();
}

#[test]
fn a_caught_relative_import_that_appears_with_an_upper_case_extension() {
    let mut h = Harness::new(&[(
        "content/a.md",
        &page(
            "A",
            "{{ try { import \"./m\" as m; m::f() } catch { \"none\" } }}\n",
        ),
    )]);
    h.write("content/m.RHAI", "fn f() { \"from upper\" }\n");
    h.rebuild();
    // The lowercase file, once it's there too, is the one a name without the extension means.
    h.write("content/m.rhai", "fn f() { \"from lower\" }\n");
    h.rebuild();
    h.remove("content/m.rhai");
    h.rebuild();
}

#[test]
fn a_relative_import_of_a_lowercase_module_skips_a_data_edit_it_does_not_read() {
    let mut h = Harness::new(&[
        ("data/menu.toml", "other = 1\n"),
        ("content/m.rhai", "fn f() { \"m\" }\n"),
        (
            "content/a.md",
            &page("A", "{{ import \"./m\" as m; m::f() }}\n"),
        ),
    ]);
    h.edit("data/menu.toml", "other = 1", "other = 2");
    assert_eq!(h.rebuild().rendered, 0, "nothing reads `data.menu`");
}

#[test]
fn a_caught_bare_import_that_appears_with_an_upper_case_extension() {
    let mut h = Harness::new(&[(
        "content/a.md",
        &page(
            "A",
            "{{ try { import \"m\" as m; m::f() } catch { \"none\" } }}\n",
        ),
    )]);
    h.write("modules/m.RHAI", "fn f() { \"from upper\" }\n");
    h.rebuild();
    h.write("modules/m.rhai", "fn f() { \"from lower\" }\n");
    h.rebuild();
}

#[test]
fn an_upper_case_include_renders_again_when_the_data_it_reads_changes() {
    let mut h = Harness::new(&[
        ("data/menu.toml", "home = \"Home\"\n"),
        ("includes/menu.MD", "{{ data.menu.home }}\n"),
        ("content/a.md", &page("A", "{{ include(\"menu.MD\") }}\n")),
    ]);
    h.edit("data/menu.toml", "Home", "Start");
    h.rebuild();
}

#[test]
fn an_upper_case_module_renders_again_when_the_data_it_reads_changes() {
    let mut h = Harness::new(&[
        ("data/menu.toml", "home = \"Home\"\n"),
        ("modules/menu.RHAI", "fn home() { data.menu.home }\n"),
        (
            "content/a.md",
            &page("A", "{{ import \"menu\" as m; m::home() }}\n"),
        ),
    ]);
    h.edit("data/menu.toml", "Home", "Start");
    h.rebuild();
}

#[test]
fn a_layout_that_appears_with_an_upper_case_extension() {
    let mut h = Harness::new(&[
        ("layouts/default.html", "<main>{{ content }}</main>\n"),
        ("content/a.md", "---\ntitle: A\nlayout: post\n---\nA\n"),
    ]);
    h.write("layouts/post.HTML", "<article>{{ content }}</article>\n");
    h.rebuild();
    h.edit("layouts/post.HTML", "article", "section");
    h.rebuild();
    h.write("layouts/post.html", "<aside>{{ content }}</aside>\n");
    h.rebuild();
}

#[test]
fn a_data_file_that_appears_with_an_upper_case_extension() {
    let mut h = Harness::new(&[(
        "content/a.md",
        &page("A", "{{ try { data.menu.home } catch { \"none\" } }}\n"),
    )]);
    h.write("data/menu.TOML", "home = \"Home\"\n");
    h.rebuild();
    h.edit("data/menu.TOML", "Home", "Start");
    h.rebuild();
}

#[test]
fn a_module_function_does_not_hide_a_native_one() {
    let mut h = Harness::new(&[
        ("modules/util.rhai", "fn get(k) { k }\n"),
        ("content/blog/one.md", &page("One", "One\n")),
        (
            "content/index.md",
            &page(
                "Home",
                "{{ import \"util\" as u; u::get(1); let x = collections.blog.pages[0].get(\"title\"); x }}\n",
            ),
        ),
    ]);
    h.edit("content/blog/one.md", "title: One", "title: Uno");
    h.rebuild();
}

#[test]
fn a_pointer_to_a_native_function_reads_its_arguments() {
    let mut h = Harness::new(&[
        ("content/blog/one.md", &page("One", "One\n")),
        (
            "content/index.md",
            &page(
                "Home",
                "{{ let f = Fn(\"to_string\"); let s = f.call(collections.blog.pages[0]); s.len() }}\n",
            ),
        ),
    ]);
    h.edit("content/blog/one.md", "title: One", "title: Uno longer");
    h.rebuild();
}

// ----- review findings on #119 -----

#[test]
fn a_css_partial_template_is_not_counted_as_a_page() {
    let mut h = Harness::new(&[
        ("content/index.md", &page("Home", "Hello.\n")),
        ("content/other.md", &page("Other", "Text.\n")),
        (
            "static/site.css",
            "@import \"_vars.css\";\nbody { width: var(--w) }\n",
        ),
        (
            "static/_vars.css",
            "---\n---\n:root { --w: {{ 1 + 1 }}px }\n",
        ),
    ]);
    h.edit("content/other.md", "Text.", "Edited.");
    let stats = h.rebuild();
    assert_eq!(
        (stats.rendered, stats.rendered + stats.reused),
        (1, 2),
        "counts as `build` does, without the partial: {stats:?}"
    );
}

/// `load_data` on a path outside the site fails at once in a clean build; the session must not read it either. A
/// FIFO with no writer blocks any read of it forever.
#[cfg(unix)]
#[test]
fn load_data_outside_the_site_never_blocks_a_rebuild() {
    let outside = TempDir::new().unwrap();
    let fifo = outside.path().join("pipe");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    let body = format!("{{{{ load_data(\"{}\") }}}}\n", fifo.display());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut h = Harness::new(&[("content/index.md", &page("Home", &body))]);
        h.edit("content/index.md", "title: Home", "title: Home again");
        h.rebuild();
        tx.send(()).unwrap();
    });
    rx.recv_timeout(std::time::Duration::from_secs(20))
        .expect("a rebuild blocked reading a load_data path outside the site");
}

// ----- rebuilds that move pages -----

/// The blog with a page that links to `blog/one.md` by source path, so a move shows in its href.
fn linking_blog() -> Vec<(&'static str, &'static str)> {
    let mut files = sites::blog();
    files.push((
        "content/links.md",
        "---\ntitle: Links\n---\nSee [one](@/blog/one.md).\n",
    ));
    files
}

impl Harness {
    /// The output paths of a clean render, `/`-separated.
    fn outputs(&self) -> Vec<String> {
        let (_, result) =
            Site::load_and_render(&self.root, &LoadOptions::default(), &options(self.drafts))
                .unwrap();
        let (output, _) = result.unwrap();
        output
            .files
            .keys()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect()
    }

    fn has_output(&self, path: &str) -> bool {
        self.outputs().iter().any(|p| p == path)
    }

    fn output_text(&self, path: &str) -> String {
        let (_, result) =
            Site::load_and_render(&self.root, &LoadOptions::default(), &options(self.drafts))
                .unwrap();
        let (output, _) = result.unwrap();
        let file = output
            .files
            .iter()
            .find(|(p, _)| p.to_string_lossy().replace('\\', "/") == path)
            .unwrap_or_else(|| panic!("no output {path}"))
            .1;
        match file {
            reuben_core::output::OutputFile::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
            other => panic!("{path} is not text: {other:?}"),
        }
    }
}

#[test]
fn editing_a_folder_address_moves_its_pages() {
    let mut h = Harness::new(&linking_blog());
    assert!(h.has_output("blog/one/index.html"));
    assert!(
        h.output_text("links/index.html")
            .contains("href=\"/blog/one/\"")
    );

    h.write("content/blog/_dir.toml", "address = \"/posts/:slug/\"\n");
    h.rebuild();
    assert!(h.has_output("posts/one/index.html"));
    assert!(
        !h.has_output("blog/one/index.html"),
        "the previous file stays"
    );
    assert!(
        h.output_text("links/index.html")
            .contains("href=\"/posts/one/\"")
    );

    h.write("content/blog/_dir.toml", "address = \"/notes/:slug/\"\n");
    h.rebuild();
    assert!(h.has_output("notes/two/index.html"));
    assert!(!h.has_output("posts/one/index.html"));
    assert!(
        h.output_text("links/index.html")
            .contains("href=\"/notes/one/\"")
    );

    h.remove("content/blog/_dir.toml");
    h.rebuild();
    assert!(h.has_output("blog/one/index.html"));
    assert!(!h.has_output("notes/one/index.html"));
    assert!(
        h.output_text("links/index.html")
            .contains("href=\"/blog/one/\"")
    );
}

#[test]
fn renaming_a_file_to_a_dated_name_moves_it() {
    let mut h = Harness::new(&linking_blog());
    h.rename("content/blog/one.md", "content/blog/2024-05-01-one.md");
    h.edit(
        "content/links.md",
        "@/blog/one.md",
        "@/blog/2024-05-01-one.md",
    );
    // `rebuild` compares the warnings the dated name raises with the clean build's.
    h.rebuild();
    assert!(h.has_output("blog/one/index.html"));
    assert!(!h.has_output("blog/2024-05-01-one/index.html"));
    assert!(
        h.output_text("links/index.html")
            .contains("href=\"/blog/one/\"")
    );

    h.rename("content/blog/2024-05-01-one.md", "content/blog/one.md");
    h.edit(
        "content/links.md",
        "@/blog/2024-05-01-one.md",
        "@/blog/one.md",
    );
    h.rebuild();
    assert!(h.has_output("blog/one/index.html"));
}

#[test]
fn a_dated_name_warns_the_same_way_in_both_builds() {
    let mut h = Harness::new(&linking_blog());
    h.rename("content/blog/one.md", "content/blog/2024-05-01-one.md");
    h.edit(
        "content/links.md",
        "@/blog/one.md",
        "@/blog/2024-05-01-one.md",
    );
    h.rebuild();
    let (_, result) =
        Site::load_and_render(&h.root, &LoadOptions::default(), &options(false)).unwrap();
    let (_, report) = result.unwrap();
    assert!(
        !report.warnings.is_empty(),
        "the dated name should warn: {:?}",
        report.warnings
    );
}

#[test]
fn editing_a_pages_title_moves_it_under_a_title_pattern() {
    let mut files = linking_blog();
    files.push(("content/blog/_dir.toml", "address = \"/blog/:title/\"\n"));
    let mut h = Harness::new(&files);
    assert!(h.has_output("blog/one/index.html"));

    h.edit("content/blog/one.md", "title: One", "title: First Post");
    h.rebuild();
    assert!(h.has_output("blog/first-post/index.html"));
    assert!(!h.has_output("blog/one/index.html"));
    assert!(
        h.output_text("links/index.html")
            .contains("href=\"/blog/first-post/\"")
    );

    h.edit("content/blog/one.md", "title: First Post", "title: One");
    h.rebuild();
    assert!(h.has_output("blog/one/index.html"));
    assert!(!h.has_output("blog/first-post/index.html"));
}

#[test]
fn toggling_trailing_slash_rebuilds_every_page() {
    let mut h = Harness::new(&linking_blog());
    let all = h.pages();
    h.edit(
        "reuben.toml",
        "title = \"Blog\"",
        "title = \"Blog\"\ntrailing_slash = false",
    );
    let stats = h.rebuild();
    assert_eq!(stats.rendered, all, "{stats:?}");
    assert!(h.has_output("about.html"));
    assert!(!h.has_output("about/index.html"));
    assert!(h.output_text("links.html").contains("href=\"/blog/one\""));

    h.edit(
        "reuben.toml",
        "trailing_slash = false",
        "trailing_slash = true",
    );
    h.rebuild();
    assert!(h.has_output("about/index.html"));
    assert!(!h.has_output("about.html"));
}

// ----- redirects -----

const REDIRECTS_TOML: &str = "title = \"S\"\n";

fn aliased(aliases: &str) -> String {
    format!("---\ntitle: Hello\naliases: [{aliases}]\n---\nHi.\n")
}

#[test]
fn adding_and_removing_an_alias_updates_rules_and_pages() {
    let mut h = Harness::new(&[
        ("reuben.toml", REDIRECTS_TOML),
        ("static/_redirects", "/a /b 302"),
        ("content/index.md", &page("Home", "Home.\n")),
        ("content/blog/hello.md", &page("Hello", "Hi.\n")),
    ]);
    assert_eq!(h.built("_redirects").as_deref(), Some("/a /b 302"));
    h.write("content/blog/hello.md", &aliased("\"/2019/hello.html\""));
    h.rebuild();
    assert!(h.built("2019/hello.html").is_some());
    assert_eq!(
        h.built("_redirects").as_deref(),
        Some("/a /b 302\n/2019/hello.html /blog/hello/ 301\n")
    );
    h.write("content/blog/hello.md", &page("Hello", "Hi.\n"));
    h.rebuild();
    assert!(h.built("2019/hello.html").is_none());
    assert_eq!(h.built("_redirects").as_deref(), Some("/a /b 302"));
}

#[test]
fn editing_prev_address_redirects_every_page_beneath() {
    let mut h = Harness::new(&[
        ("content/index.md", &page("Home", "Home.\n")),
        ("content/blog/one.md", &page("One", "One.\n")),
        ("content/blog/two.md", &page("Two", "Two.\n")),
    ]);
    h.write(
        "content/blog/_dir.toml",
        "prev_address = \"/posts/:slug/\"\n",
    );
    h.rebuild();
    assert!(h.built("posts/one/index.html").is_some());
    assert!(h.built("posts/two/index.html").is_some());
    h.write(
        "content/blog/_dir.toml",
        "prev_address = \"/p/:slug.html\"\n",
    );
    h.rebuild();
    assert!(h.built("posts/one/index.html").is_none());
    assert!(h.built("p/two.html").is_some());
    h.remove("content/blog/_dir.toml");
    h.rebuild();
    assert!(h.built("p/two.html").is_none());
    assert!(h.built("_redirects").is_none());
}

#[test]
fn a_generated_pages_redirects_follow_its_items_and_prev_address() {
    let generator = "---\ntitle: Member\ngenerate:\n  from: data.team\n  address: /team/:slug/\n  \
                     prev_address: /crew/:slug/\n---\nMember.\n";
    let mut h = Harness::new(&[
        ("data/team.toml", "[alice]\n"),
        ("content/index.md", &page("Home", "Home.")),
        ("content/team/member.md", generator),
    ]);
    assert_eq!(
        h.built("_redirects").as_deref(),
        Some("/crew/alice/ /team/alice/ 301\n")
    );
    h.write("data/team.toml", "[alice]\n\n[bob]\n");
    h.rebuild();
    assert_eq!(
        h.built("_redirects").as_deref(),
        Some("/crew/alice/ /team/alice/ 301\n/crew/bob/ /team/bob/ 301\n")
    );
    assert!(h.built("crew/bob/index.html").is_some());
    h.write("data/team.toml", "[bob]\n");
    h.rebuild();
    assert_eq!(
        h.built("_redirects").as_deref(),
        Some("/crew/bob/ /team/bob/ 301\n")
    );
    assert!(h.built("crew/alice/index.html").is_none());
    h.edit(
        "content/team/member.md",
        "prev_address: /crew/:slug/",
        "prev_address: [/crew/:slug/, /staff/:slug.html]",
    );
    h.rebuild();
    assert_eq!(
        h.built("_redirects").as_deref(),
        Some("/crew/bob/ /team/bob/ 301\n/staff/bob.html /team/bob/ 301\n")
    );
    h.edit(
        "content/team/member.md",
        "prev_address: [/crew/:slug/, /staff/:slug.html]",
        "prev_address: /people/:slug/",
    );
    h.rebuild();
    assert_eq!(
        h.built("_redirects").as_deref(),
        Some("/people/bob/ /team/bob/ 301\n")
    );
    assert!(h.built("crew/bob/index.html").is_none());
    assert!(h.built("staff/bob.html").is_none());
}

#[test]
fn moving_a_redirect_target_updates_its_page() {
    let mut h = Harness::new(&[
        ("content/index.md", &page("Home", "Home.\n")),
        ("content/blog/hello.md", &aliased("\"/2019/hello.html\"")),
    ]);
    h.edit(
        "content/blog/hello.md",
        "title: Hello\n",
        "title: Hello\nslug: hi\n",
    );
    h.rebuild();
    let moved = h.built("2019/hello.html").unwrap();
    assert!(moved.contains("url=/blog/hi/"), "{moved}");
    assert_eq!(
        h.built("_redirects").as_deref(),
        Some("/2019/hello.html /blog/hi/ 301\n")
    );
}

#[test]
fn a_clash_comes_and_goes() {
    let mut h = Harness::new(&[
        ("content/a.md", &page("A", "A.\n")),
        ("content/b.md", &page("B", "B.\n")),
    ]);
    h.write("content/a.md", &aliased("\"/b/\""));
    h.rebuild();
    assert!(
        h.built("a/index.html").is_none(),
        "the clash fails the build"
    );
    h.rename("content/b.md", "content/c.md");
    h.rebuild();
    assert!(h.built("b/index.html").unwrap().contains("url=/a/"));
}

#[test]
fn dating_a_page_clears_its_prev_address_warning() {
    let mut h = Harness::new(&[
        (
            "content/blog/_dir.toml",
            "prev_address = \"/:year/:slug/\"\n",
        ),
        ("content/blog/x.md", &page("X", "X.\n")),
    ]);
    h.edit(
        "content/blog/x.md",
        "title: X\n",
        "title: X\ndate: 2024-05-01\n",
    );
    h.rebuild();
    assert!(h.built("2024/x/index.html").is_some());
    h.edit("content/blog/x.md", "date: 2024-05-01\n", "");
    h.rebuild();
    assert!(h.built("2024/x/index.html").is_none());
}

#[test]
fn an_alias_resolves_the_dated_warning() {
    let mut h = Harness::new(&[("content/blog/2024-05-01-hello.md", &page("Hello", "Hi.\n"))]);
    h.write(
        "content/blog/2024-05-01-hello.md",
        &aliased("\"/blog/2024-05-01-hello/\""),
    );
    h.rebuild();
    h.write(
        "content/blog/2024-05-01-hello.md",
        &aliased("\"/somewhere/\""),
    );
    h.rebuild();
}

#[test]
fn toggling_redirect_outputs() {
    let mut h = Harness::new(&[
        ("reuben.toml", REDIRECTS_TOML),
        ("content/blog/hello.md", &aliased("\"/2019/hello.html\"")),
    ]);
    h.write("reuben.toml", "title = \"S\"\n[redirects]\nrules = false\n");
    h.rebuild();
    assert!(h.built("_redirects").is_none());
    assert!(h.built("2019/hello.html").is_some());
    h.write("reuben.toml", "title = \"S\"\n[redirects]\npages = false\n");
    h.rebuild();
    assert!(h.built("_redirects").is_some());
    assert!(h.built("2019/hello.html").is_none());
    h.write("reuben.toml", REDIRECTS_TOML);
    h.rebuild();
    assert!(h.built("2019/hello.html").is_some());
}

#[test]
fn a_template_pages_heading_ids_follow_an_include_edit() {
    let mut h = Harness::new(&[
        ("includes/card.md", "## Card\n"),
        (
            "content/t.html",
            "---\ntitle: T\nlayout: wrap.html\n---\n<h2 id=\"card\">Mine</h2>{{ include(\"card.md\") }}\n",
        ),
        (
            "layouts/wrap.html",
            "{{ content }}{{ include(\"card.md\") }}",
        ),
    ]);
    h.rebuild();
    // Every rebuild is compared with a clean build and a warm start.
    h.write("includes/card.md", "## Mine\n\n## Card\n");
    h.rebuild();
    h.write("content/t.html", "---\ntitle: T\nlayout: wrap.html\n---\n<h2 id=\"mine\">Mine</h2>{{ include(\"card.md\") }}\n");
    h.rebuild();
}

/// Pages in `blog` and `essays`, a `writing` collection over both with `blog/archived` left out, and a home page
/// that lists it.
fn writing() -> Vec<(&'static str, String)> {
    let weighted =
        |title: &str, weight: i32| format!("---\ntitle: {title}\nweight: {weight}\n---\n{title}\n");
    vec![
        (
            "reuben.toml",
            "title = \"W\"\nbase_url = \"https://x.dev/\"\n\n[collections.writing]\nfolders = [\"blog\", \"essays\"]\n\
             exclude = [\"blog/archived\"]\nsort = \"-weight\"\n"
                .to_string(),
        ),
        (
            "content/index.md",
            page(
                "Home",
                "[{{ collections.writing.map(|p| p.path + \",\") }}]{{ page.collections.len() }}\n",
            ),
        ),
        ("content/blog/a.md", weighted("A", 1)),
        ("content/blog/b.md", weighted("B", 4)),
        ("content/blog/archived/c.md", weighted("C", 9)),
        ("content/essays/index.md", weighted("Essays", 2)),
        ("content/essays/d.md", weighted("D", 3)),
        ("content/about.md", page("About", "About.\n")),
    ]
}

fn writing_harness() -> Harness {
    let files = writing();
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    Harness::new(&refs)
}

#[test]
fn adding_a_page_under_an_excluded_folder_matches_a_clean_build() {
    let mut h = writing_harness();
    h.write("content/blog/archived/z.md", &page("Z", "Z\n"));
    h.rebuild();
    let home = h.built("index.html").unwrap();
    assert!(home.contains("blog/a.md"), "{home}");
    assert!(!home.contains("archived"), "{home}");
    h.write("content/blog/y.md", &page("Y", "Y\n"));
    h.rebuild();
    assert!(h.built("index.html").unwrap().contains("blog/y.md"));
}

#[test]
fn moving_an_exclude_by_config_edit_matches_a_clean_build() {
    let mut h = writing_harness();
    h.write("content/essays/notes/f.md", &page("F", "F\n"));
    h.rebuild();
    assert!(h.built("index.html").unwrap().contains("essays/notes/f.md"));
    h.edit(
        "reuben.toml",
        "exclude = [\"blog/archived\"]",
        "exclude = [\"essays/notes\"]",
    );
    h.rebuild();
    let home = h.built("index.html").unwrap();
    assert!(home.contains("blog/archived/c.md"), "{home}");
    assert!(!home.contains("essays/notes"), "{home}");
}

#[test]
fn a_sort_field_of_an_extra_collection_rerenders_its_readers() {
    let mut h = writing_harness();
    assert!(
        h.built("index.html")
            .unwrap()
            .contains("[blog/b.md,essays/d.md,essays/index.md,blog/a.md,]")
    );
    h.edit("content/blog/a.md", "weight: 1", "weight: 7");
    let stats = h.rebuild();
    assert!(stats.rendered >= 2, "the page and the home page: {stats:?}");
    assert!(
        h.built("index.html")
            .unwrap()
            .contains("[blog/a.md,blog/b.md,essays/d.md,essays/index.md,]")
    );
}

#[test]
fn drafting_a_folder_index_drops_its_pages_from_an_extra_collection() {
    let mut h = writing_harness();
    h.edit(
        "content/essays/index.md",
        "title: Essays",
        "title: Essays\ndraft: true",
    );
    h.rebuild();
    let home = h.built("index.html").unwrap();
    assert!(!home.contains("essays"), "{home}");
    h.edit(
        "content/essays/index.md",
        "title: Essays\ndraft: true",
        "title: Essays",
    );
    h.rebuild();
    assert!(h.built("index.html").unwrap().contains("essays/d.md"));
}

#[test]
fn creating_a_missing_folder_of_a_collection_matches_a_clean_build() {
    let mut h = writing_harness();
    h.edit(
        "reuben.toml",
        "folders = [\"blog\", \"essays\"]",
        "folders = [\"blog\", \"essays\", \"notes\"]",
    );
    h.rebuild();
    assert!(
        h.built("index.html").is_none(),
        "a missing folder fails the build"
    );
    h.write("content/notes/n.md", &page("N", "N\n"));
    h.rebuild();
    assert!(h.built("index.html").unwrap().contains("notes/n.md"));
    h.edit("content/about.md", "About.", "About us.");
    h.rebuild();
}

#[test]
fn clearing_a_missing_folder_without_a_member_matches_a_clean_build() {
    let mut h = writing_harness();
    h.edit(
        "content/blog/a.md",
        "---\nA\n",
        "---\n[{{ page.collections }}]\n",
    );
    h.rebuild();
    h.edit(
        "reuben.toml",
        "folders = [\"blog\", \"essays\"]",
        "folders = [\"blog\", \"essays\", \"notes\"]",
    );
    h.rebuild();
    // A folder holding only a file the build copies, then only a draft: neither joins `writing`.
    h.write("content/notes/pic.txt", "pic");
    h.rebuild();
    h.remove("content/notes/pic.txt");
    h.rebuild();
    h.write("content/notes/n.md", "---\ntitle: N\ndraft: true\n---\nN\n");
    h.rebuild();
}

#[test]
fn removing_a_folder_of_a_collection_matches_a_clean_build() {
    let mut h = writing_harness();
    h.write("content/notes/pic.txt", "pic");
    h.rebuild();
    h.edit(
        "reuben.toml",
        "folders = [\"blog\", \"essays\"]",
        "folders = [\"blog\", \"essays\", \"notes\"]",
    );
    h.rebuild();
    h.remove("content/notes/pic.txt");
    fs::remove_dir(h.path("content/notes")).unwrap();
    h.rebuild();
}

/// A `featured` collection over `blog` with a `where`, a home page that lists it, and a page that reads nothing.
fn featured_harness(filter: &str) -> Harness {
    let toml = format!(
        "title = \"F\"\nbase_url = \"https://x.dev/\"\n\n[collections.featured]\nfolders = [\"blog\"]\nwhere = {filter:?}\n"
    );
    let home = page(
        "Home",
        "[{{ collections.featured.map(|p| p.title + \",\") }}]\n",
    );
    Harness::new(&[
        ("reuben.toml", toml.as_str()),
        ("content/index.md", home.as_str()),
        (
            "content/blog/a.md",
            "---\ntitle: A\nfeatured: true\nweight: 4\n---\nA\n",
        ),
        (
            "content/blog/b.md",
            "---\ntitle: B\nfeatured: false\nweight: 5\n---\nB\n",
        ),
        (
            "content/blog/index.md",
            "---\ntitle: Blog\nweight: 1\n---\nBlog\n",
        ),
        ("content/about.md", "---\ntitle: About\n---\nAbout.\n"),
    ])
}

#[test]
fn a_front_matter_edit_that_flips_where_matches_a_clean_build() {
    let mut h = featured_harness("page.featured == true");
    assert!(h.built("index.html").unwrap().contains("[A,]"));
    h.edit("content/blog/b.md", "featured: false", "featured: true");
    let stats = h.rebuild();
    assert!(h.built("index.html").unwrap().contains("[A,B,]"));
    assert!(
        stats.rendered < h.pages(),
        "the about page is reused: {stats:?}"
    );
    h.edit("content/blog/a.md", "featured: true", "featured: false");
    h.rebuild();
    assert!(h.built("index.html").unwrap().contains("[B,]"));
}

#[test]
fn editing_where_in_config_matches_a_clean_build() {
    let mut h = featured_harness("page.featured == true");
    h.edit(
        "reuben.toml",
        "page.featured == true",
        "page.featured == false",
    );
    h.rebuild();
    assert!(h.built("index.html").unwrap().contains("[B,]"));
}

#[test]
fn a_page_that_starts_failing_where_matches_a_clean_build() {
    let mut h = featured_harness("page.weight * 2 > 6");
    assert!(h.built("index.html").unwrap().contains("[A,B,]"));
    h.edit("content/blog/b.md", "weight: 5\n", "");
    h.rebuild();
    assert!(
        h.built("index.html").is_none(),
        "the failing `where` fails the build"
    );
    h.edit(
        "content/blog/b.md",
        "featured: false",
        "featured: false\nweight: 5",
    );
    h.rebuild();
    assert!(h.built("index.html").unwrap().contains("[A,B,]"));
}

#[test]
fn a_draft_change_reevaluates_where() {
    for drafts in [true, false] {
        draft_change_reevaluates_where(drafts);
    }
}

fn draft_change_reevaluates_where(drafts: bool) {
    let mut h = Harness::with(
        &[
            (
                "reuben.toml",
                "title = \"F\"\nbase_url = \"https://x.dev/\"\n\n[collections.live]\nfolders = [\"blog\"]\nwhere = \"page.draft == false\"\n",
            ),
            (
                "content/index.md",
                &page(
                    "Home",
                    "[{{ collections.live.map(|p| p.title + \",\") }}]\n",
                ),
            ),
            ("content/blog/index.md", "---\ntitle: Blog\n---\nBlog\n"),
            ("content/blog/a.md", "---\ntitle: A\n---\nA\n"),
        ],
        drafts,
    );
    assert!(h.built("index.html").unwrap().contains("[A,Blog,]"));
    h.edit(
        "content/blog/index.md",
        "title: Blog",
        "title: Blog\ndraft: true",
    );
    h.rebuild();
    assert!(h.built("index.html").unwrap().contains("[]"));
    h.edit(
        "content/blog/index.md",
        "title: Blog\ndraft: true",
        "title: Blog",
    );
    h.rebuild();
    assert!(h.built("index.html").unwrap().contains("[A,Blog,]"));
}

#[test]
fn a_page_that_joins_a_second_collection_rerenders_its_readers() {
    let mut h = writing_harness();
    h.write("content/notes/n.md", &page("N", "N\n"));
    h.rebuild();
    assert!(!h.built("index.html").unwrap().contains("notes/n.md"));
    h.edit(
        "reuben.toml",
        "folders = [\"blog\", \"essays\"]",
        "folders = [\"blog\", \"essays\", \"notes\"]",
    );
    h.rebuild();
    assert!(h.built("index.html").unwrap().contains("notes/n.md"));
}

// ----- folder scripts -----

fn folder_script_site() -> Vec<(&'static str, String)> {
    vec![
        ("content/blog/_dir.toml", "scripts = [\"s.rhai\"]\n".into()),
        ("content/blog/s.rhai", "let s = 1;\n".into()),
        ("content/blog/a.md", page("A", "a {{ s }}\n")),
        ("content/blog/b.md", page("B", "b {{ s }}\n")),
        ("content/c.md", page("C", "c\n")),
    ]
}

fn harness_of(files: &[(&'static str, String)]) -> Harness {
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    Harness::new(&files)
}

#[test]
fn editing_a_folder_script_rerenders_its_pages() {
    let mut h = harness_of(&folder_script_site());
    h.edit("content/blog/s.rhai", "1", "2");
    let stats = h.rebuild();
    assert_eq!(stats.rendered, 2, "{stats:?}");
    h.write("content/blog/s.rhai", "let = ;\n");
    h.rebuild();
    h.write("content/blog/s.rhai", "let s = 3;\n");
    let stats = h.rebuild();
    assert_eq!(stats.rendered, 2, "{stats:?}");
}

#[test]
fn adding_a_scripts_entry_matches_a_clean_build() {
    let mut files = folder_script_site();
    files.push(("content/t.rhai", "let t = \"top\";\n".into()));
    files.push(("content/d.md", page("D", "d\n")));
    let mut h = harness_of(&files);
    h.write("content/_dir.toml", "scripts = [\"t.rhai\"]\n");
    h.edit("content/blog/a.md", "a {{ s }}", "a {{ s }} {{ t }}");
    h.rebuild();
    h.edit(
        "content/blog/_dir.toml",
        "[\"s.rhai\"]",
        "[\"s.rhai\", \"../t.rhai\"]",
    );
    // Named twice on one chain: the build fails, then recovers once the entry goes.
    h.rebuild();
    h.edit("content/blog/_dir.toml", ", \"../t.rhai\"", "");
    h.rebuild();
}

#[test]
fn creating_a_missing_folder_script_recovers() {
    let mut files = folder_script_site();
    files.retain(|(p, _)| *p != "content/blog/s.rhai");
    let mut h = harness_of(&files);
    h.write("content/blog/s.rhai", "let s = 5;\n");
    let stats = h.rebuild();
    assert!(stats.rendered >= 2, "{stats:?}");
    h.remove("content/blog/s.rhai");
    h.rebuild();
}

#[test]
fn a_folder_script_that_names_collections_turns_items_on() {
    let mut files = folder_script_site();
    files.push((
        "content/blog/c.md",
        page("C", "First paragraph.\n\n## Part\n\nMore.\n"),
    ));
    let mut h = harness_of(&files);
    h.write(
        "content/blog/s.rhai",
        "let s = collections.blog.map(|p| p.title + \":\" + p.summary + \":\" + p.toc.len() + \",\");\n",
    );
    h.rebuild();
    h.write("content/blog/s.rhai", "let s = 1;\n");
    h.rebuild();
}

#[test]
fn a_folder_script_edit_renders_only_the_pages_that_run_it() {
    let mut h = Harness::new(&[
        ("content/blog/_dir.toml", "scripts = [\"s.rhai\"]\n"),
        ("content/blog/s.rhai", "let s = 1;\n"),
        ("content/blog/a.md", &page("A", "a\n")),
        ("content/blog/b.md", &page("B", "b\n")),
        ("content/c.md", &page("C", "c\n")),
    ]);
    h.edit("content/blog/s.rhai", "1", "2");
    let stats = h.rebuild();
    assert_eq!(stats.rendered, 2, "{stats:?}");
    h.write("content/blog/s.rhai", "let = ;\n");
    h.rebuild();
    h.write("content/blog/s.rhai", "let s = 3;\n");
    let stats = h.rebuild();
    assert_eq!(stats.rendered, 2, "{stats:?}");
}

// ----- generated pages -----

/// A team page generated per item of `data.team.people`, with a key beside the list, a data file under another key,
/// and a home page.
fn team() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "reuben.toml",
            "title = \"Team\"\nbase_url = \"https://x.dev/\"\n",
        ),
        ("layouts/default.html", "<body>{{ content }}</body>\n"),
        (
            "layouts/member.html",
            "<main>{{ page.title }}: {{ content }}</main>\n",
        ),
        (
            "data/team.toml",
            "lead = \"Alice\"\n\n[[people]]\nid = \"alice\"\nname = \"Alice\"\nrole = \"Lead\"\n\n\
             [[people]]\nid = \"bob\"\nname = \"Bob\"\nrole = \"Dev\"\n",
        ),
        ("data/other.toml", "n = 1\n"),
        ("content/index.md", "---\ntitle: Home\n---\nHome.\n"),
        (
            "content/team/member.md",
            "---\ntitle: Member\nlayout: member.html\ngenerate:\n  from: data.team.people\n  address: /team/:slug/\n  \
             slug: id\n  title: name\n---\n{{ item.role }}\n",
        ),
    ]
}

/// `team` with its files replaced or added.
fn team_with(changes: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
    let mut files = team();
    for change in changes {
        files.retain(|(path, _)| *path != change.0);
        files.push(*change);
    }
    files
}

const PEOPLE_SWAPPED: &str = "lead = \"Alice\"\n\n[[people]]\nid = \"bob\"\nname = \"Bob\"\nrole = \"Dev\"\n\n\
     [[people]]\nid = \"alice\"\nname = \"Alice\"\nrole = \"Lead\"\n";

impl Harness {
    /// A clean render of the site in [`comparable`] form, for what its diagnostics say.
    fn clean_text(&self) -> String {
        match Site::load_and_render(&self.root, &LoadOptions::default(), &options(self.drafts)) {
            Ok((_, result)) => comparable(&result, &self.root),
            Err(errors) => format!("load failed: {errors:?}"),
        }
    }
}

#[test]
fn an_item_edit_renders_only_its_page() {
    let mut h = Harness::new(&team());
    assert_eq!(h.pages(), 3);
    h.edit("data/team.toml", "role = \"Dev\"", "role = \"Developer\"");
    assert_eq!(
        h.rebuild(),
        RebuildStats {
            rendered: 1,
            reused: 2
        }
    );
    assert!(
        h.built("team/bob/index.html")
            .unwrap()
            .contains("Developer")
    );
}

#[test]
fn an_item_added_at_the_front_of_an_array_renders_only_its_page() {
    let mut h = Harness::new(&team());
    h.edit(
        "data/team.toml",
        "[[people]]",
        "[[people]]\nid = \"carol\"\nname = \"Carol\"\nrole = \"Ops\"\n\n[[people]]",
    );
    assert_eq!(
        h.rebuild(),
        RebuildStats {
            rendered: 1,
            reused: 3
        },
        "every index shifts, but no page reads `item_key`"
    );
    assert!(h.built("team/carol/index.html").is_some());
}

#[test]
fn a_removed_item_takes_its_page_away() {
    let mut h = Harness::new(&team());
    h.edit(
        "data/team.toml",
        "\n\n[[people]]\nid = \"bob\"\nname = \"Bob\"\nrole = \"Dev\"",
        "",
    );
    assert_eq!(h.rebuild().rendered, 0);
    assert!(h.built("team/bob/index.html").is_none());
    assert!(h.built("team/alice/index.html").is_some());
}

#[test]
fn reordering_items_renders_only_the_readers_of_item_key() {
    let mut h = Harness::new(&team());
    h.write("data/team.toml", PEOPLE_SWAPPED);
    assert_eq!(h.rebuild().rendered, 0, "nothing reads `item_key`");
    h.write(
        "layouts/member.html",
        "<main>{{ item_key }} {{ page.title }}: {{ content }}</main>\n",
    );
    assert_eq!(h.rebuild().rendered, 2);
    h.write("data/team.toml", team()[3].1);
    assert_eq!(h.rebuild().rendered, 2, "both indexes shift back");
    h.edit("data/team.toml", "role = \"Dev\"", "role = \"Developer\"");
    assert_eq!(h.rebuild().rendered, 1);
}

#[test]
fn a_data_edit_beside_the_items_renders_only_the_item_that_changed() {
    let mut h = Harness::new(&team());
    h.edit("data/team.toml", "lead = \"Alice\"", "lead = \"Bob\"");
    assert_eq!(h.rebuild().rendered, 0, "no page reads `data.team.lead`");
    h.edit("data/team.toml", "lead = \"Bob\"", "lead = \"Alice\"");
    h.edit("data/team.toml", "role = \"Dev\"", "role = \"Developer\"");
    assert_eq!(h.rebuild().rendered, 1);
}

#[test]
fn a_data_edit_under_another_key_renders_no_generated_page() {
    let mut h = Harness::new(&team());
    h.edit("data/other.toml", "1", "2");
    assert_eq!(h.rebuild().rendered, 0);
}

#[test]
fn a_generator_body_or_layout_edit_renders_all_its_pages() {
    let mut h = Harness::new(&team());
    h.edit(
        "content/team/member.md",
        "{{ item.role }}",
        "Role: {{ item.role }}",
    );
    assert_eq!(h.rebuild().rendered, 2);
    h.edit("layouts/member.html", "<main>", "<main class=\"m\">");
    assert_eq!(h.rebuild().rendered, 2, "the home page has another layout");
}

#[test]
fn a_page_becomes_a_generator_and_back() {
    let mut h = Harness::new(&team());
    h.edit("content/team/member.md", "generate:", "unused:");
    assert_eq!(h.rebuild().rendered, 1, "a page of its own again");
    assert!(h.built("team/alice/index.html").is_none());
    h.edit("content/team/member.md", "unused:", "generate:");
    assert_eq!(h.rebuild().rendered, 2);
    assert!(h.built("team/member/index.html").is_none());
}

#[test]
fn an_item_title_edit_moves_its_page_by_title() {
    let mut h = Harness::new(&team_with(&[(
        "content/team/member.md",
        "---\ntitle: Member\nlayout: member.html\ngenerate:\n  from: data.team.people\n  address: /team/:title/\n  \
         slug: id\n  title: name\n---\n{{ item.role }}\n",
    )]));
    assert!(h.built("team/bob/index.html").is_some());
    h.edit("data/team.toml", "name = \"Bob\"", "name = \"Robert\"");
    assert_eq!(h.rebuild().rendered, 1);
    assert!(h.built("team/bob/index.html").is_none());
    assert!(h.built("team/robert/index.html").is_some());
}

#[test]
fn generated_pages_see_their_folder_collection_come_and_go() {
    let mut h = Harness::new(&team_with(&[(
        "layouts/member.html",
        "<main>[{{ page.collection }}] {{ content }}</main>\n",
    )]));
    assert!(h.built("team/bob/index.html").unwrap().contains("[]"));
    h.write("content/team/carol.md", "---\ntitle: Carol\n---\nCarol.\n");
    assert_eq!(
        h.rebuild().rendered,
        3,
        "carol's page and both generated pages"
    );
    assert!(h.built("team/bob/index.html").unwrap().contains("[team]"));
    h.edit(
        "content/team/carol.md",
        "title: Carol",
        "title: Carol\ndraft: true",
    );
    assert_eq!(h.rebuild().rendered, 2);
    assert!(h.built("team/bob/index.html").unwrap().contains("[]"));
    h.edit(
        "content/team/carol.md",
        "title: Carol\ndraft: true",
        "title: Carol",
    );
    h.rebuild();
    h.remove("content/team/carol.md");
    assert_eq!(h.rebuild().rendered, 2);
}

const BROKEN_CAROL: &str = "links to `/team/carol/`, which isn't built";

#[test]
fn a_link_by_url_to_a_generated_page_breaks_and_heals_with_its_item() {
    let mut h = Harness::new(&team_with(&[(
        "content/links.md",
        "---\ntitle: Links\n---\nSee [Carol](/team/carol/).\n",
    )]));
    assert!(h.clean_text().contains(BROKEN_CAROL), "the link is broken");
    h.edit(
        "data/team.toml",
        "[[people]]",
        "[[people]]\nid = \"carol\"\nname = \"Carol\"\nrole = \"Ops\"\n\n[[people]]",
    );
    h.rebuild();
    assert!(!h.clean_text().contains(BROKEN_CAROL));
    h.edit(
        "data/team.toml",
        "[[people]]\nid = \"carol\"\nname = \"Carol\"\nrole = \"Ops\"\n\n",
        "",
    );
    h.rebuild();
    assert!(h.clean_text().contains(BROKEN_CAROL));
}

#[test]
fn a_source_link_to_a_generator_follows_its_example_address() {
    let mut h = Harness::new(&team_with(&[(
        "content/links.md",
        "---\ntitle: Links\n---\nSee [the team](@/team/member.md).\n",
    )]));
    assert!(h.clean_text().contains("/team/alice/"));
    h.edit("data/team.toml", "id = \"alice\"", "id = \"ann\"");
    assert_eq!(
        h.rebuild().rendered,
        2,
        "ann's page and the page with the error"
    );
    assert!(h.clean_text().contains("/team/ann/"));
}

/// A card generated per member of the blog collection, which no script names.
fn cards() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "reuben.toml",
            "title = \"Cards\"\nbase_url = \"https://x.dev/\"\n",
        ),
        ("layouts/default.html", "<body>{{ content }}</body>\n"),
        (
            "content/blog/a.md",
            "---\ntitle: A\ndescription: First\n---\nA.\n",
        ),
        ("content/blog/b.md", "---\ntitle: B\n---\nB.\n"),
        (
            "content/cards/card.md",
            "---\ntitle: Card\ngenerate:\n  from: collections.blog\n  address: /cards/:slug/\n  title: title\n---\n\
             {{ item.title }}: {{ item.description }}\n",
        ),
    ]
}

#[test]
fn a_member_front_matter_edit_renders_its_generated_page() {
    let mut h = Harness::new(&cards());
    h.edit(
        "content/blog/a.md",
        "description: First",
        "description: The first",
    );
    assert_eq!(h.rebuild().rendered, 2, "the member and its card");
    assert!(h.built("cards/a/index.html").unwrap().contains("The first"));
    h.edit("content/blog/b.md", "B.", "B, edited.");
    assert_eq!(
        h.rebuild().rendered,
        2,
        "with no description, the first paragraph is the item's summary"
    );
    h.write("content/blog/c.md", "---\ntitle: C\n---\nC.\n");
    assert_eq!(h.rebuild().rendered, 2);
    h.remove("content/blog/c.md");
    assert_eq!(h.rebuild().rendered, 0);
    assert!(h.built("cards/c/index.html").is_none());
}

/// Only the blog's items are read, by the cards, so a page of another collection renders alone, and a script that
/// starts naming `collections` makes every item readable.
#[test]
fn a_page_of_a_collection_no_card_reads_renders_alone() {
    let mut files = cards();
    files.push(("content/docs/d.md", "---\ntitle: D\n---\nD.\n"));
    let mut h = Harness::new(&files);
    h.edit("content/docs/d.md", "D.", "D, edited.");
    assert_eq!(h.rebuild().rendered, 1, "the docs page alone");
    h.write(
        "content/index.md",
        "---\ntitle: Home\n---\n{{ collections.docs.map(|p| p.summary) }}\n",
    );
    h.rebuild();
    assert!(h.built("index.html").unwrap().contains("D, edited."));
    h.edit("content/docs/d.md", "D, edited.", "D, again.");
    assert_eq!(h.rebuild().rendered, 2, "the docs page and the home page");
    assert!(h.built("index.html").unwrap().contains("D, again."));
    h.remove("content/index.md");
    h.rebuild();
    h.edit("content/blog/b.md", "B.", "B, edited.");
    assert_eq!(h.rebuild().rendered, 2, "the member and its card");
}

// ----- paginated pages -----

#[test]
fn a_paginated_files_pages_come_and_go_with_its_list() {
    let mut h = Harness::new(&[
        ("reuben.toml", "title = \"Blog\"\n"),
        (
            "content/blog/index.md",
            "---\ntitle: Blog\npaginate:\n  from: collections.blog\n  size: 2\n---\nList.\n",
        ),
        ("content/blog/a.md", "---\ntitle: A\n---\nA.\n"),
        ("content/blog/b.md", "---\ntitle: B\n---\nB.\n"),
        ("content/blog/c.md", "---\ntitle: C\n---\nC.\n"),
    ]);
    assert_eq!(h.pages(), 5);
    assert!(h.built("blog/page/2/index.html").is_some());
    // The edit changes the post's summary, so its item, which only page 1 holds.
    h.edit("content/blog/a.md", "A.", "A, edited.");
    assert_eq!(h.rebuild().rendered, 2, "the post and page 1");
    h.write("content/blog/d.md", "---\ntitle: D\n---\nD.\n");
    h.write("content/blog/e.md", "---\ntitle: E\n---\nE.\n");
    h.rebuild();
    assert!(h.built("blog/page/3/index.html").is_some());
    h.remove("content/blog/e.md");
    h.rebuild();
    assert!(h.built("blog/page/3/index.html").is_none());
    assert!(h.built("blog/page/2/index.html").is_some());
}

#[test]
fn a_member_title_edit_shows_on_the_paginated_page_that_lists_it() {
    let mut h = Harness::new(&[
        ("reuben.toml", "title = \"Blog\"\n"),
        (
            "content/blog/index.md",
            "---\ntitle: Blog\npaginate:\n  from: collections.blog\n  size: 2\n---\n\
             [{{ pager.number }}/{{ pager.count }}: {{ pager.items.reduce(|s, p| s + p.title + \",\", \"\") }}]\n",
        ),
        ("content/blog/a.md", "---\ntitle: A\n---\nA.\n"),
        ("content/blog/b.md", "---\ntitle: B\n---\nB.\n"),
        ("content/blog/c.md", "---\ntitle: C\n---\nC.\n"),
    ]);
    let page2 = h.built("blog/page/2/index.html").unwrap();
    assert!(page2.contains("[2/2: C,]"), "{page2}");
    h.edit("content/blog/c.md", "title: C", "title: See");
    h.rebuild();
    let page2 = h.built("blog/page/2/index.html").unwrap();
    assert!(page2.contains("[2/2: See,]"), "{page2}");
    h.edit("content/blog/a.md", "title: A", "title: Ay");
    h.rebuild();
    let page1 = h.built("blog/index.html").unwrap();
    assert!(page1.contains("[1/2: Ay,B,]"), "{page1}");
}

/// A blog whose list shows its pager and its items' titles, two a page, over posts `a` to `e`.
fn paged_blog() -> Vec<(&'static str, &'static str)> {
    vec![
        ("reuben.toml", "title = \"Blog\"\n"),
        (
            "content/blog/index.md",
            "---\ntitle: Blog\npaginate:\n  from: collections.blog\n  size: 2\n---\n\
             [{{ pager.number }}/{{ pager.count }}/{{ pager.total }}/{{ pager.last }}: \
             {{ pager.items.reduce(|s, p| s + p.title + p.draft + \",\", \"\") }}]\n",
        ),
        ("content/blog/a.md", "---\ntitle: A\n---\nA.\n"),
        ("content/blog/b.md", "---\ntitle: B\n---\nB.\n"),
        ("content/blog/c.md", "---\ntitle: C\n---\nC.\n"),
        ("content/blog/d.md", "---\ntitle: D\n---\nD.\n"),
        ("content/blog/e.md", "---\ntitle: E\n---\nE.\n"),
    ]
}

#[test]
fn toggling_a_members_draft_moves_the_paginated_pages_items() {
    for drafts in [false, true] {
        let mut h = Harness::with(&paged_blog(), drafts);
        let page2 = h.built("blog/page/2/index.html").unwrap();
        assert!(
            page2.contains("[2/3/5//blog/page/3/: Cfalse,Dfalse,]"),
            "{page2}"
        );
        h.edit("content/blog/b.md", "title: B", "title: B\ndraft: true");
        h.rebuild();
        let page1 = h.built("blog/index.html").unwrap();
        let page2 = h.built("blog/page/2/index.html").unwrap();
        let page3 = h.built("blog/page/3/index.html");
        if drafts {
            // B stays listed, now as a draft, so only a page 1 rendered again shows it.
            assert!(
                page1.contains("[1/3/5//blog/page/3/: Afalse,Btrue,]"),
                "{page1}"
            );
            assert!(
                page2.contains("[2/3/5//blog/page/3/: Cfalse,Dfalse,]"),
                "{page2}"
            );
            assert!(page3.is_some());
        } else {
            assert!(
                page1.contains("[1/2/4//blog/page/2/: Afalse,Cfalse,]"),
                "{page1}"
            );
            assert!(
                page2.contains("[2/2/4//blog/page/2/: Dfalse,Efalse,]"),
                "{page2}"
            );
            assert!(page3.is_none());
        }
        h.edit("content/blog/b.md", "\ndraft: true", "");
        h.rebuild();
        let page1 = h.built("blog/index.html").unwrap();
        assert!(
            page1.contains("[1/3/5//blog/page/3/: Afalse,Bfalse,]"),
            "{page1}"
        );
        let page2 = h.built("blog/page/2/index.html").unwrap();
        assert!(
            page2.contains("[2/3/5//blog/page/3/: Cfalse,Dfalse,]"),
            "{page2}"
        );
        assert!(h.built("blog/page/3/index.html").is_some());
    }
}

#[test]
fn a_data_item_edit_shows_on_the_paginated_page_that_lists_it() {
    let mut h = Harness::new(&[
        ("reuben.toml", "title = \"Team\"\n"),
        (
            "data/team.toml",
            "[[people]]\nname = \"Alice\"\n\n[[people]]\nname = \"Bob\"\n\n[[people]]\nname = \"Carol\"\n",
        ),
        (
            "content/team.md",
            "---\ntitle: Team\npaginate:\n  from: data.team.people\n  size: 2\n---\n\
             [{{ pager.number }}: {{ pager.items.reduce(|s, p| s + p.name + \",\", \"\") }}]\n",
        ),
    ]);
    let page2 = h.built("team/page/2/index.html").unwrap();
    assert!(page2.contains("[2: Carol,]"), "{page2}");
    h.edit("data/team.toml", "Carol", "Caroline");
    h.rebuild();
    let page2 = h.built("team/page/2/index.html").unwrap();
    assert!(page2.contains("[2: Caroline,]"), "{page2}");
    h.edit("data/team.toml", "Alice", "Alicia");
    h.rebuild();
    assert!(
        h.built("team/index.html")
            .unwrap()
            .contains("[1: Alicia,Bob,]")
    );
}

// ----- which numbered pages render -----

/// The pager and the names of its items, as a list's pages show them: `[number/count/last: names]`. A loop, as
/// the analysis can't follow `reduce`'s accumulator and would have the page read everything.
const PAGER_LINE: &str = "[{{ pager.number }}/{{ pager.count }}/{{ pager.last }}: \
     {{ let s = \"\"; for p in pager.items { s += p.name + \",\"; } s }}]";

/// `data/team.toml` with one person per name, in order.
fn people(names: &[&str]) -> String {
    let rows: Vec<String> = names
        .iter()
        .map(|n| format!("{{ name = \"{n}\" }}"))
        .collect();
    format!("people = [{}]\n", rows.join(", "))
}

/// A team list two people a page over `data.team.people`, which shows `PAGER_LINE` and then `extra`.
fn roster(names: &[&str], extra: &str) -> Vec<(&'static str, String)> {
    vec![
        ("reuben.toml", "title = \"Team\"\n".to_string()),
        ("data/team.toml", people(names)),
        ("data/other.toml", "n = 1\n".to_string()),
        (
            "content/team.md",
            format!(
                "---\ntitle: Team\npaginate:\n  from: data.team.people\n  size: 2\n---\n{PAGER_LINE}{extra}\n"
            ),
        ),
    ]
}

const FIVE: [&str; 5] = ["Ann", "Ben", "Cat", "Dan", "Eve"];

#[test]
fn a_data_item_edit_renders_only_the_page_holding_it() {
    let mut h = Harness::owned(&roster(&FIVE, ""));
    assert_eq!(h.pages(), 3);
    h.write(
        "data/team.toml",
        &people(&["Ann", "Ben", "Cy", "Dan", "Eve"]),
    );
    assert_eq!(h.rebuild().rendered, 1);
    let page2 = h.built("team/page/2/index.html").unwrap();
    assert!(page2.contains("[2/3//team/page/3/: Cy,Dan,]"), "{page2}");
    h.edit("data/other.toml", "1", "2");
    assert_eq!(h.rebuild().rendered, 0, "no page reads `data.other`");
}

#[test]
fn an_item_appended_to_the_last_page_renders_only_that_page() {
    let mut h = Harness::owned(&roster(&FIVE, ""));
    h.write(
        "data/team.toml",
        &people(&["Ann", "Ben", "Cat", "Dan", "Eve", "Fay"]),
    );
    assert_eq!(h.rebuild().rendered, 1);
    let page3 = h.built("team/page/3/index.html").unwrap();
    assert!(page3.contains("[3/3//team/page/3/: Eve,Fay,]"), "{page3}");

    // Every page shows the total, which the new item changes.
    let mut h = Harness::owned(&roster(&FIVE, " {{ pager.total }}"));
    h.write(
        "data/team.toml",
        &people(&["Ann", "Ben", "Cat", "Dan", "Eve", "Fay"]),
    );
    assert_eq!(h.rebuild().rendered, 3);
    assert!(h.built("team/index.html").unwrap().contains("] 6"));
}

#[test]
fn an_item_that_makes_a_new_page_renders_it_and_every_page_whose_urls_changed() {
    let six = ["Ann", "Ben", "Cat", "Dan", "Eve", "Fay"];
    let mut h = Harness::owned(&roster(&six, ""));
    assert_eq!(h.pages(), 3);
    let mut seven = six.to_vec();
    seven.push("Gus");
    h.write("data/team.toml", &people(&seven));
    assert_eq!(
        h.rebuild().rendered,
        4,
        "page 4, and pages 1 to 3 for the count"
    );
    let page4 = h.built("team/page/4/index.html").unwrap();
    assert!(page4.contains("[4/4//team/page/4/: Gus,]"), "{page4}");
    assert!(
        h.built("team/index.html")
            .unwrap()
            .contains("[1/4//team/page/4/: Ann,Ben,]")
    );
}

#[test]
fn a_removed_item_shifts_later_pages_and_an_emptied_last_page_goes() {
    let mut h = Harness::owned(&roster(&FIVE, ""));
    h.write("data/team.toml", &people(&["Ben", "Cat", "Dan", "Eve"]));
    assert_eq!(h.rebuild().rendered, 2, "pages 1 and 2 shift; page 3 goes");
    assert!(h.built("team/page/3/index.html").is_none());
    let page2 = h.built("team/page/2/index.html").unwrap();
    assert!(page2.contains("[2/2//team/page/2/: Dan,Eve,]"), "{page2}");
    h.write("data/team.toml", &people(&["Ben", "Cat", "Dan"]));
    assert_eq!(h.rebuild().rendered, 1, "only page 2 holds a changed item");
    assert!(
        h.built("team/page/2/index.html")
            .unwrap()
            .contains(": Dan,]")
    );
}

#[test]
fn reordering_a_data_array_renders_the_pages_whose_items_changed() {
    let mut h = Harness::owned(&roster(&FIVE, ""));
    h.write(
        "data/team.toml",
        &people(&["Ben", "Ann", "Cat", "Dan", "Eve"]),
    );
    assert_eq!(h.rebuild().rendered, 1, "both stay on page 1");
    h.write(
        "data/team.toml",
        &people(&["Ben", "Cat", "Ann", "Dan", "Eve"]),
    );
    assert_eq!(h.rebuild().rendered, 2);
    assert!(
        h.built("team/page/2/index.html")
            .unwrap()
            .contains(": Ann,Dan,]")
    );
}

#[test]
fn an_unhashable_item_renders_its_page_on_every_rebuild() {
    let mut files = roster(&FIVE, "");
    files.retain(|(path, _)| *path != "data/team.toml");
    // A function pointer has no hash, so the page holding it can't be compared and renders every time.
    files.push((
        "data/team.rhai",
        "#{ people: [#{ name: \"Ann\" }, #{ name: \"Ben\" }, #{ name: \"Cat\", f: Fn(\"x\") }, \
         #{ name: \"Dan\" }, #{ name: \"Eve\" }] }"
            .to_string(),
    ));
    files.push(("content/other.md", page("Other", "Other.")));
    let mut h = Harness::unhashable(&files);
    h.edit("content/other.md", "Other.", "Other, edited.");
    assert_eq!(h.rebuild().rendered, 2, "the edited page and page 2");
    h.edit("content/other.md", "Other, edited.", "Other.");
    assert_eq!(h.rebuild().rendered, 2);
}

/// A blog listed two posts a page in its posts' order, with posts `a` to `e` titled `A` to `E`, each with a
/// description, so a body edit leaves its item as it was; `config` ends `reuben.toml`.
fn listed_blog(config: &str, extra: &str) -> Vec<(&'static str, String)> {
    let post = |t: &str| format!("---\ntitle: {t}\ndescription: About {t}\n---\n{t}.\n");
    vec![
        ("reuben.toml", format!("title = \"Blog\"\n{config}")),
        (
            "content/blog/index.md",
            format!(
                "---\ntitle: Blog\npaginate:\n  from: collections.blog\n  size: 2\n---\n{}{extra}\n",
                PAGER_LINE.replace("p.name", "p.title")
            ),
        ),
        ("content/blog/a.md", post("A")),
        ("content/blog/b.md", post("B")),
        ("content/blog/c.md", post("C")),
        ("content/blog/d.md", post("D")),
        ("content/blog/e.md", post("E")),
    ]
}

#[test]
fn a_post_body_edit_that_keeps_its_item_renders_no_list_page() {
    let mut h = Harness::owned(&listed_blog("", ""));
    assert_eq!(h.pages(), 8);
    h.edit("content/blog/c.md", "C.", "C, edited.");
    assert_eq!(h.rebuild().rendered, 1, "only the post");
}

#[test]
fn a_post_title_edit_renders_the_page_listing_it_and_a_move_the_pages_it_shifts() {
    let mut h = Harness::owned(&listed_blog(
        "[collections.blog]\nfolders = [\"blog\"]\nsort = \"title\"\n",
        "",
    ));
    h.edit("content/blog/c.md", "title: C", "title: Cy");
    assert_eq!(h.rebuild().rendered, 2, "the post and page 2");
    assert!(
        h.built("blog/page/2/index.html")
            .unwrap()
            .contains(": Cy,D,]")
    );
    // From page 3 to the front of page 1, which shifts every item after it.
    h.edit("content/blog/e.md", "title: E", "title: \"0\"");
    assert_eq!(h.rebuild().rendered, 4, "the post and every page");
    assert!(h.built("blog/index.html").unwrap().contains(": 0,A,]"));
    // Within page 1, only page 1 changes.
    h.edit("content/blog/a.md", "title: A", "title: \"00\"");
    assert_eq!(h.rebuild().rendered, 2, "the post and page 1");
    assert!(h.built("blog/index.html").unwrap().contains(": 0,00,]"));
}

#[test]
fn an_item_appended_to_a_collection_renders_only_the_last_page() {
    let mut h = Harness::owned(&listed_blog("", ""));
    h.write("content/blog/f.md", "---\ntitle: F\n---\nF.\n");
    assert_eq!(h.rebuild().rendered, 2, "the post and page 3");
    let page3 = h.built("blog/page/3/index.html").unwrap();
    assert!(page3.contains("[3/3//blog/page/3/: E,F,]"), "{page3}");
    h.write("content/blog/g.md", "---\ntitle: G\n---\nG.\n");
    assert_eq!(
        h.rebuild().rendered,
        5,
        "the post, page 4, and pages 1 to 3 for the count"
    );
    h.remove("content/blog/a.md");
    assert_eq!(h.rebuild().rendered, 3, "pages 1 to 3 shift; page 4 goes");
    assert!(h.built("blog/page/4/index.html").is_none());
}

#[test]
fn a_draft_post_shifts_the_pages_only_of_a_build_with_drafts() {
    let draft = "---\ntitle: Z\ndraft: true\ndescription: About Z\n---\nZ.\n";
    let mut h = Harness::owned(&listed_blog("", ""));
    h.write("content/blog/z.md", draft);
    assert_eq!(h.rebuild().rendered, 0);
    h.write("content/blog/f.md", "---\ntitle: F\n---\nF.\n");
    h.rebuild();
    // A seventh item with drafts makes a page 4 that a build without them leaves out.
    h.write("content/blog/y.md", draft.replace("Z", "Y").as_str());
    assert_eq!(h.rebuild().rendered, 0);
    assert!(h.built("blog/page/4/index.html").is_none());

    let mut h = Harness::with_owned(&listed_blog("", ""), true);
    h.write("content/blog/z.md", draft);
    assert_eq!(h.rebuild().rendered, 2, "the draft and page 3");
    assert!(
        h.built("blog/page/3/index.html")
            .unwrap()
            .contains(": E,Z,]")
    );
}

#[test]
fn a_list_becomes_paginated_and_back() {
    let mut files = roster(&FIVE, "");
    for (path, text) in &mut files {
        if *path == "content/team.md" {
            *text = text.replace(PAGER_LINE, "Team.");
        }
    }
    let mut h = Harness::owned(&files);
    h.edit("content/team.md", "paginate:", "unused:");
    assert_eq!(
        h.rebuild().rendered,
        1,
        "page 1 alone, as a page of its own"
    );
    assert!(h.built("team/index.html").is_some());
    assert!(h.built("team/page/2/index.html").is_none());
    h.edit("content/team.md", "unused:", "paginate:");
    assert_eq!(h.rebuild().rendered, 3);
    assert!(h.built("team/page/3/index.html").is_some());

    // A list of a collection is what has scripts read the collections, and that changing renders every page.
    let mut files = listed_blog("", "");
    for (path, text) in &mut files {
        if *path == "content/blog/index.md" {
            *text =
                "---\ntitle: Blog\npaginate:\n  from: collections.blog\n  size: 2\n---\nBlog.\n"
                    .to_string();
        }
    }
    let mut h = Harness::owned(&files);
    h.edit("content/blog/index.md", "paginate:", "unused:");
    assert_eq!(h.rebuild().rendered, 6);
    assert!(h.built("blog/index.html").is_some());
    assert!(h.built("blog/page/2/index.html").is_none());
    h.edit("content/blog/index.md", "unused:", "paginate:");
    assert_eq!(h.rebuild().rendered, 8);
    assert!(h.built("blog/page/3/index.html").is_some());
}

#[test]
fn a_list_body_edit_renders_every_page() {
    let mut h = Harness::owned(&listed_blog("", ""));
    h.edit(
        "content/blog/index.md",
        "size: 2\n---\n",
        "size: 2\n---\nPosts: ",
    );
    assert_eq!(h.rebuild().rendered, 3);
    assert!(
        h.built("blog/page/3/index.html")
            .unwrap()
            .contains("Posts: ")
    );
}

const BROKEN_PAGE_3: &str = "links to `/blog/page/3/`, which isn't built";

#[test]
fn a_link_by_url_to_a_numbered_page_breaks_and_heals_with_the_list() {
    let mut files = listed_blog("", "");
    files.retain(|(path, _)| *path != "content/blog/e.md");
    files.push((
        "content/links.md",
        page("Links", "See [page 3](/blog/page/3/)."),
    ));
    let mut h = Harness::owned(&files);
    assert!(h.clean_text().contains(BROKEN_PAGE_3), "the link is broken");
    h.write("content/blog/e.md", "---\ntitle: E\n---\nE.\n");
    h.rebuild();
    assert!(!h.clean_text().contains(BROKEN_PAGE_3));
    h.remove("content/blog/e.md");
    h.rebuild();
    assert!(h.clean_text().contains(BROKEN_PAGE_3));
}

#[test]
fn a_member_that_starts_failing_leaves_the_list_and_comes_back() {
    let mut h = Harness::owned(&listed_blog(
        "[collections.blog]\nfolders = [\"blog\"]\nwhere = \"page.n == () || page.n * 2 > 0\"\n",
        "",
    ));
    // A `where` that fails on a post leaves it out of the collection, and so out of the list.
    h.edit("content/blog/a.md", "title: A", "title: A\nn: x");
    h.rebuild();
    assert!(h.clean_text().contains("`where`"));
    h.edit("content/blog/a.md", "title: A\nn: x", "title: A");
    h.rebuild();
    assert!(h.built("blog/index.html").unwrap().contains(": A,B,]"));
}

#[test]
fn an_aliased_list_redirects_each_page_it_gains_and_drops_each_it_loses() {
    let mut files = listed_blog("", "");
    files.retain(|(path, _)| *path != "content/blog/e.md");
    for (path, text) in &mut files {
        if *path == "content/blog/index.md" {
            *text = text.replace("title: Blog\n", "title: Blog\naliases: [\"/posts/\"]\n");
        }
    }
    let mut h = Harness::owned(&files);
    let two = "/posts/ /blog/ 301\n/posts/page/2/ /blog/page/2/ 301\n";
    assert_eq!(h.built("_redirects").unwrap(), two);
    h.write("content/blog/e.md", "---\ntitle: E\n---\nE.\n");
    h.rebuild();
    assert_eq!(
        h.built("_redirects").unwrap(),
        format!("{two}/posts/page/3/ /blog/page/3/ 301\n")
    );
    assert!(h.built("posts/page/3/index.html").is_some());
    h.remove("content/blog/e.md");
    h.rebuild();
    assert_eq!(h.built("_redirects").unwrap(), two);
    assert!(h.built("posts/page/3/index.html").is_none());
}

#[test]
fn a_collection_list_that_shows_its_total_renders_every_page_for_an_appended_item() {
    let mut h = Harness::owned(&listed_blog("", " {{ pager.total }}"));
    h.write("content/blog/f.md", "---\ntitle: F\n---\nF.\n");
    assert_eq!(h.rebuild().rendered, 4, "the post and every page");
    assert!(h.built("blog/index.html").unwrap().contains("] 6"));
}

#[test]
fn a_total_read_through_another_name_or_file_renders_every_page() {
    // In the layout, through a variable of its own.
    let mut files = roster(&FIVE, "");
    files.push((
        "layouts/default.html",
        "<body>{{ content }} {{ let p = pager; p.total }}</body>\n".to_string(),
    ));
    let mut h = Harness::owned(&files);
    h.write(
        "data/team.toml",
        &people(&["Ann", "Ben", "Cat", "Dan", "Eve", "Fay"]),
    );
    assert_eq!(h.rebuild().rendered, 3);
    assert!(h.built("team/index.html").unwrap().contains(" 6</body>"));

    // In a sidecar function the body calls.
    let mut files = roster(&FIVE, " {{ shown(pager) }}");
    files.push(("content/team.rhai", "fn shown(p) { p.total }\n".to_string()));
    let mut h = Harness::owned(&files);
    h.write(
        "data/team.toml",
        &people(&["Ann", "Ben", "Cat", "Dan", "Eve", "Fay"]),
    );
    assert_eq!(h.rebuild().rendered, 3);
    assert!(h.built("team/page/2/index.html").unwrap().contains("] 6"));
}

/// A page, layout or include that reads `data` again inside a method called on it renders a second time with its own
/// copy, and a rebuild after an edit to the data, the include or the page gives what a clean build does.
#[test]
fn a_render_again_after_a_data_race_rebuilds_as_a_clean_build_does() {
    let race = "{{ data.team.tags.map(|t| data.team.lead + t) }}";
    let mut h = Harness::new(&[
        ("reuben.toml", "title = \"Race\"\n"),
        (
            "data/team.toml",
            "lead = \"Grace\"\ntags = [\"a\", \"b\"]\n",
        ),
        (
            "layouts/default.html",
            &format!("<html><body><p>{race}</p>{{{{ content }}}}</body></html>"),
        ),
        ("includes/race.md", &format!("{race}\n")),
        ("content/a.md", &page("A", &format!("{race}\n"))),
        ("content/b.md", &page("B", "{{ include(\"race.md\") }}\n")),
        ("content/c.md", &page("C", "Plain.\n")),
    ]);
    h.edit("data/team.toml", "Grace", "Lin");
    h.rebuild();
    h.edit(
        "includes/race.md",
        "data.team.lead + t",
        "t + data.team.lead",
    );
    h.rebuild();
    h.edit(
        "content/a.md",
        "data.team.lead + t",
        "data.team.lead + t + t",
    );
    h.rebuild();
    h.edit("data/team.toml", "\"b\"", "\"b\", \"c\"");
    h.rebuild();
}

// ----- taxonomies -----

/// Posts tagged in their front matter, one a draft, a page per tag at `/tags/:slug/` titled by its term's name, and
/// an index of tags split two to a page.
fn tagged_site() -> Vec<(&'static str, &'static str)> {
    vec![
        ("reuben.toml", "title = \"T\"\n[taxonomies.tags]\n"),
        (
            "content/blog/a.md",
            "---\ntitle: A\ntags: [Rust, Web]\n---\nA.\n",
        ),
        (
            "content/blog/b.md",
            "---\ntitle: B\ntags: [rust, C]\n---\nB.\n",
        ),
        (
            "content/blog/c.md",
            "---\ntitle: C\ndraft: true\ntags: [Rust, Go]\n---\nC.\n",
        ),
        ("content/blog/d.md", "---\ntitle: D\n---\nD.\n"),
        (
            "content/tags/term.md",
            "---\ntitle: Tag\nlayout: tag\ngenerate: {from: taxonomies.tags, address: /tags/:slug/, title: name}\n---\nTerm.\n",
        ),
        (
            "content/tags/index.md",
            "---\ntitle: Tags\npaginate: {from: taxonomies.tags, size: 2}\n---\n{{ pager.total }} tags on {{ pager.count }} pages\n",
        ),
        (
            "layouts/tag.html",
            "<h1>{{ page.title }}</h1>{{ item_key }}",
        ),
    ]
}

#[test]
fn editing_a_pages_tags_rebuilds_as_a_clean_build_does() {
    for drafts in [false, true] {
        let mut h = Harness::with(&tagged_site(), drafts);
        // A term no page carried before gets a page, and the index a page more.
        h.edit("content/blog/b.md", "tags: [rust", "tags: [zig, rust");
        h.rebuild();
        assert!(h.built("tags/zig/index.html").is_some());
        // `b.md` was the last page to carry `C`, whose page goes.
        h.edit("content/blog/b.md", ", C]", "]");
        h.rebuild();
        assert!(h.built("tags/c/index.html").is_none());
        // A published page joins the draft in carrying `go`, which is then built either way.
        h.edit("content/blog/d.md", "title: D", "title: D\ntags: [go]");
        h.rebuild();
        assert!(h.built("tags/go/index.html").is_some());
        // The name follows the spelling most pages write: `RUST`, `rust` and the draft's `Rust` tie, and `RUST` is
        // first in code point order.
        h.edit("content/blog/a.md", "[Rust", "[RUST");
        h.rebuild();
        let rust = h.built("tags/rust/index.html").unwrap();
        assert!(rust.contains("<h1>RUST</h1>"), "{rust}");
        // A page with no tags left, and an edit that leaves the terms as they were.
        h.edit("content/blog/d.md", "tags: [go]", "tags: []");
        h.rebuild();
        h.edit("content/blog/a.md", "A.", "A, edited.");
        h.rebuild();
    }
}

#[test]
fn a_draft_carrier_published_or_the_term_file_edited_rebuilds_as_a_clean_build_does() {
    for drafts in [false, true] {
        let mut h = Harness::with(&tagged_site(), drafts);
        // `c.md` alone carries `go`, whose page joins a build without drafts.
        h.edit("content/blog/c.md", "draft: true", "draft: false");
        h.rebuild();
        assert!(h.built("tags/go/index.html").is_some());
        h.edit("content/blog/c.md", "draft: false", "draft: true");
        h.rebuild();
        assert_eq!(h.built("tags/go/index.html").is_some(), drafts);
        h.edit("content/tags/term.md", "Term.", "A term.");
        h.rebuild();
        h.edit("content/tags/term.md", "/tags/:slug/", "/topics/:slug/");
        h.rebuild();
        assert!(h.built("topics/rust/index.html").is_some());
        assert!(h.built("tags/rust/index.html").is_none());
        // A `slugs` entry that merges two terms.
        h.edit(
            "reuben.toml",
            "[taxonomies.tags]\n",
            "[taxonomies.tags]\n[taxonomies.tags.slugs]\nWeb = \"c\"\n",
        );
        h.rebuild();
        assert!(h.built("topics/web/index.html").is_none());
    }
}

#[test]
fn a_term_pages_date_follows_its_terms_name() {
    // Both spellings share a slug, the page's title is its file's, and its date is its term's name.
    let mut h = Harness::new(&[
        (
            "reuben.toml",
            "[taxonomies.tags.slugs]\n\"2026-01-01\" = \"day\"\n\"2026-02-01\" = \"day\"\n",
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\ntags: [\"2026-01-01\"]\n---\nA.\n",
        ),
        (
            "content/blog/b.md",
            "---\ntitle: B\ntags: [\"2026-02-01\"]\n---\nB.\n",
        ),
        (
            "content/blog/c.md",
            "---\ntitle: C\ntags: [\"2026-02-01\"]\n---\nC.\n",
        ),
        (
            "content/tags/term.md",
            "---\ntitle: Day\nlayout: day\ngenerate: {from: taxonomies.tags, address: /tags/:slug/, date: name}\n---\nDay.\n",
        ),
        ("layouts/day.html", "{{ page.title }} {{ page.date }}"),
    ]);
    h.edit("content/blog/c.md", "2026-02-01", "2026-01-01");
    h.rebuild();
    let day = h.built("tags/day/index.html").unwrap();
    assert!(day.contains("Day 2026-01-01"), "{day}");
}

#[test]
fn a_term_page_that_goes_leaves_the_sitemap() {
    let mut files = tagged_site();
    files[0] = (
        "reuben.toml",
        "title = \"T\"\nsitemap = true\nbase_url = \"https://x.dev/\"\n[taxonomies.tags]\n",
    );
    let mut h = Harness::new(&files);
    assert!(h.built("sitemap.xml").unwrap().contains("/tags/c/"));
    h.edit("content/blog/b.md", ", C]", "]");
    h.rebuild();
    let sitemap = h.built("sitemap.xml").unwrap();
    assert!(!sitemap.contains("/tags/c/"), "{sitemap}");
    assert!(sitemap.contains("/tags/rust/"), "{sitemap}");
}

/// [`tagged_site`] with every page showing its terms' names and URLs, and a blog index listing each post's.
fn terms_shown_site() -> Vec<(&'static str, &'static str)> {
    let mut files = tagged_site();
    files.extend([
        (
            "layouts/default.html",
            "terms={{ page.terms.tags.map(|t| t.name + \"=\" + t.url + \",\") }}\n{{ content }}",
        ),
        (
            "content/blog/index.md",
            "---\ntitle: Blog\n---\n{{ collections.blog.pages.map(|p| p.title + \":\" + p.terms.tags.map(|t| t.url + \",\").reduce(|s, x| s + x, \"\") + \";\") }}\n",
        ),
    ]);
    files
}

#[test]
fn a_pages_terms_follow_the_term_file_as_a_clean_build_does() {
    for drafts in [false, true] {
        let mut h = Harness::with(&terms_shown_site(), drafts);
        assert!(
            h.built("blog/a/index.html")
                .unwrap()
                .contains("terms=Rust=/tags/rust/,Web=/tags/web/,")
        );
        // Every URL moves with the term file's address; the posts and the index list the new ones.
        h.edit("content/tags/term.md", "/tags/:slug/", "/topics/:slug/");
        h.rebuild();
        assert!(
            h.built("blog/a/index.html")
                .unwrap()
                .contains("terms=Rust=/topics/rust/,Web=/topics/web/,")
        );
        // A draft term file has its pages, and so its URLs, only with drafts.
        h.edit(
            "content/tags/term.md",
            "title: Tag",
            "title: Tag\ndraft: true",
        );
        h.rebuild();
        let a = h.built("blog/a/index.html").unwrap();
        assert_eq!(a.contains("Rust=/topics/rust/"), drafts, "{a}");
        h.edit(
            "content/tags/term.md",
            "title: Tag\ndraft: true",
            "title: Tag",
        );
        h.rebuild();
        // Without the term file there are no term pages, and every URL is empty.
        let term = std::fs::read_to_string(h.path("content/tags/term.md")).unwrap();
        h.remove("content/tags/term.md");
        h.rebuild();
        assert!(
            h.built("blog/a/index.html")
                .unwrap()
                .contains("terms=Rust=,Web=,")
        );
        h.write("content/topics/term.md", &term);
        h.rebuild();
        assert!(
            h.built("blog/b/index.html")
                .unwrap()
                .contains("terms=Rust=/topics/rust/,C=/topics/c/,")
        );
    }
}

#[test]
fn a_pages_term_names_follow_the_other_pages_as_a_clean_build_does() {
    for drafts in [false, true] {
        let mut h = Harness::with(&terms_shown_site(), drafts);
        // `Rust` on `a.md` and the draft `c.md` outnumbers `rust` on `b.md`; then `rust` outnumbers it, drafts
        // counted in either build, and `a.md` shows the new name without being edited.
        h.edit("content/blog/c.md", "tags: [Rust", "tags: [rust");
        h.rebuild();
        assert!(
            h.built("blog/a/index.html")
                .unwrap()
                .contains("terms=rust=/tags/rust/,")
        );
        h.edit("content/blog/c.md", "tags: [rust", "tags: [Rust");
        h.rebuild();
        // A post gaining a term's only page gives the term a page, and its URL on every page that carries it.
        h.edit("content/blog/d.md", "title: D", "title: D\ntags: [Go]");
        h.rebuild();
        assert!(
            h.built("blog/d/index.html")
                .unwrap()
                .contains("terms=Go=/tags/go/,")
        );
        h.edit("content/blog/d.md", "title: D\ntags: [Go]", "title: D");
        h.rebuild();
    }
}

/// [`tagged_site`] with an index of every term that reads `taxonomies`, each term page listing its pages' titles, and
/// the paginated index showing its terms' counts.
fn term_lists_site() -> Vec<(&'static str, &'static str)> {
    let mut files = tagged_site();
    files.retain(|(path, _)| !matches!(*path, "content/tags/index.md" | "layouts/tag.html"));
    files.extend([
        (
            "content/tags/index.md",
            "---\ntitle: Tags\n---\n{{ taxonomies.tags.map(|t| `${t.name}:${t.count}:${t.url}:${t.pages.map(|p| p.title)}`) }}\n",
        ),
        (
            "content/tags/all.md",
            "---\ntitle: All\npaginate: {from: taxonomies.tags, size: 2}\n---\n{{ pager.items.map(|t| `${t.slug}:${t.count}:${t.pages.map(|p| p.title)}`) }}\n",
        ),
        (
            "layouts/tag.html",
            "<h1>{{ page.title }}</h1>{{ item.pages.map(|p| p.title) }} {{ item.count }}",
        ),
    ]);
    files
}

#[test]
fn a_carriers_title_shows_on_its_term_pages_and_the_lists_as_a_clean_build_does() {
    for drafts in [false, true] {
        let mut h = Harness::with(&term_lists_site(), drafts);
        h.edit("content/blog/a.md", "title: A", "title: Alpha");
        h.rebuild();
        let rust = h.built("tags/rust/index.html").unwrap();
        assert!(rust.contains("Alpha"), "{rust}");
        assert!(h.built("tags/web/index.html").unwrap().contains("Alpha"));
        assert!(h.built("tags/index.html").unwrap().contains("Alpha"));
        // `rust` is on the first page of terms without drafts, and on the second with them.
        let all = h.built(if drafts {
            "tags/all/page/2/index.html"
        } else {
            "tags/all/index.html"
        });
        assert!(all.unwrap().contains("Alpha"));
        // A page that carries no terms, and an edit to a carrier's body alone.
        h.edit("content/blog/d.md", "D.", "D, edited.");
        h.rebuild();
        h.edit("content/blog/b.md", "B.", "B, edited.");
        h.rebuild();
        // The draft's title shows only with drafts.
        h.edit("content/blog/c.md", "title: C", "title: Gamma");
        h.rebuild();
        assert_eq!(
            h.built("tags/index.html").unwrap().contains("Gamma"),
            drafts
        );
    }
}

#[test]
fn a_carrier_turning_draft_or_back_rebuilds_the_lists_as_a_clean_build_does() {
    for drafts in [false, true] {
        let mut h = Harness::with(&term_lists_site(), drafts);
        h.edit("content/blog/b.md", "title: B", "title: B\ndraft: true");
        h.rebuild();
        // Without drafts `b.md` was `C`'s only page, and leaves `rust` to `a.md`.
        assert_eq!(h.built("tags/c/index.html").is_some(), drafts);
        let index = h.built("tags/index.html").unwrap();
        assert_eq!(index.contains("Rust:1:"), !drafts, "{index}");
        h.edit("content/blog/b.md", "title: B\ndraft: true", "title: B");
        h.rebuild();
        h.edit("content/blog/c.md", "draft: true", "draft: false");
        h.rebuild();
        assert!(
            h.built("tags/index.html")
                .unwrap()
                .contains("Go:1:/tags/go/")
        );
        h.edit("content/blog/c.md", "draft: false", "draft: true");
        h.rebuild();
    }
}

#[test]
fn a_carrier_added_and_removed_rebuilds_the_lists_as_a_clean_build_does() {
    for drafts in [false, true] {
        let mut h = Harness::with(&term_lists_site(), drafts);
        h.write(
            "content/blog/e.md",
            "---\ntitle: E\ntags: [Web, Zig]\n---\nE.\n",
        );
        h.rebuild();
        assert!(h.built("tags/zig/index.html").unwrap().contains("E 1"));
        assert!(h.built("tags/web/index.html").unwrap().contains("AE 2"));
        h.remove("content/blog/e.md");
        h.rebuild();
        assert!(h.built("tags/zig/index.html").is_none());
        let index = h.built("tags/index.html").unwrap();
        assert!(
            index.contains("Web:1:/tags/web/:[&quot;A&quot;]"),
            "{index}"
        );
        // A carrier outside every collection, and one that leaves it.
        h.edit(
            "reuben.toml",
            "[taxonomies.tags]\n",
            "[taxonomies.tags]\n[collections.blog]\nexclude = [\"blog/archived\"]\n",
        );
        h.rebuild();
        h.write(
            "content/blog/archived/f.md",
            "---\ntitle: F\ntags: [Web]\n---\nF.\n",
        );
        h.rebuild();
        assert!(h.built("tags/web/index.html").unwrap().contains("AF 2"));
        h.edit("content/blog/archived/f.md", "title: F", "title: Foxtrot");
        h.rebuild();
        assert!(h.built("tags/web/index.html").unwrap().contains("Foxtrot"));
        h.remove("content/blog/archived/f.md");
        h.rebuild();
    }
}

#[test]
fn only_pages_that_read_the_terms_render_for_a_carrier_and_none_for_a_page_without_terms() {
    for drafts in [false, true] {
        let mut files = term_lists_site();
        files[0] = (
            "reuben.toml",
            "title = \"T\"\n[taxonomies.tags]\n[collections.blog]\nexclude = [\"blog/archived\"]\n",
        );
        files.extend([
            (
                "content/blog/archived/f.md",
                "---\ntitle: F\ntags: [Web]\n---\nF.\n",
            ),
            (
                "content/blog/index.md",
                "---\ntitle: Blog\n---\n{{ collections.blog.pages.map(|p| p.title) }}\n",
            ),
        ]);
        let mut h = Harness::with(&files, drafts);
        // `d.md` carries no terms, so no term changes and nothing that reads them renders.
        h.edit("content/blog/d.md", "D.", "D, edited.");
        assert_eq!(h.rebuild().rendered, 1, "drafts {drafts}");
        // `f.md` is in no collection, so the blog index, which reads `collections`, doesn't render; the tags index,
        // which reads `taxonomies`, the page for `web`, which lists `f.md`, and the page of terms showing `web` do,
        // and no other term page.
        h.edit("content/blog/archived/f.md", "title: F", "title: Foxtrot");
        assert_eq!(h.rebuild().rendered, 4, "drafts {drafts}");
        assert!(h.built("tags/web/index.html").unwrap().contains("Foxtrot"));
        // A member's title is read by the blog index as well, and `a.md` carries `rust` and `web`, which are on both
        // pages of terms without drafts and on the second alone with them.
        h.edit("content/blog/a.md", "title: A", "title: Alpha");
        assert_eq!(
            h.rebuild().rendered,
            1 + 1 + 1 + 2 + if drafts { 1 } else { 2 },
            "drafts {drafts}"
        );
    }
}

#[test]
fn a_term_passed_to_an_include_shows_a_carriers_new_title_as_a_clean_build_does() {
    for drafts in [false, true] {
        let mut files = term_lists_site();
        files.retain(|(path, _)| !matches!(*path, "content/tags/index.md" | "layouts/tag.html"));
        files.extend([
            (
                "includes/titles.rhai",
                "let titles = \"\";\nfor p in include.pages { titles += p.title; }\ntitles\n",
            ),
            (
                "includes/all.rhai",
                "include.t.tags.map(|t| t.pages.map(|p| p.title))\n",
            ),
            (
                "content/tags/index.md",
                "---\ntitle: Tags\n---\n{{ include(\"all.rhai\", #{ t: taxonomies }) }}\n",
            ),
            (
                "layouts/tag.html",
                "<h1>{{ page.title }}</h1>{{ include(\"titles.rhai\", item) }}",
            ),
        ]);
        let mut h = Harness::with(&files, drafts);
        h.edit("content/blog/a.md", "title: A", "title: Alpha");
        h.rebuild();
        assert!(h.built("tags/rust/index.html").unwrap().contains("Alpha"));
        assert!(h.built("tags/index.html").unwrap().contains("Alpha"));
        h.edit("content/blog/d.md", "D.", "D, edited.");
        assert_eq!(h.rebuild().rendered, 1, "drafts {drafts}");
    }
}

/// Posts and a note tagged in their front matter, one post a draft and one with no tags, a folder that tags its page
/// through its `_dir.toml`, a page per tag listing its pages newest first, an index of every tag that reads
/// `taxonomies`, the tags split two to a page, a blog index listing each post's term URLs, and every other page
/// showing its own terms. No page at the root carries terms, as no root page can.
///
/// Without drafts the terms are `cpp`, `guide`, `rust` and `web`, and 13 pages are built; with them, the draft `c.md`
/// adds `go` and a third page of terms, 16 pages.
fn term_site() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "reuben.toml",
            "title = \"T\"\n[taxonomies.tags]\nsort = \"-date\"\n[taxonomies.tags.slugs]\n\"C++\" = \"cpp\"\n",
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\ndate: 2026-01-01\ntags: [Rust, Web, rust]\n---\nA.\n",
        ),
        (
            "content/blog/b.md",
            "---\ntitle: B\ndate: 2026-02-01\ntags: [rust, \"C++\"]\n---\nB.\n",
        ),
        (
            "content/blog/c.md",
            "---\ntitle: C\ndate: 2026-03-01\ndraft: true\ntags: [Rust, \" Go \"]\n---\nC.\n",
        ),
        (
            "content/blog/d.md",
            "---\ntitle: D\ndate: 2026-04-01\n---\nD.\n",
        ),
        (
            "content/blog/index.md",
            "---\ntitle: Blog\n---\n{{ collections.blog.pages.map(|p| `${p.title}:${p.terms.tags.map(|t| t.url)}`) }}\n",
        ),
        (
            "content/notes/about.md",
            "---\ntitle: About\ntags: [Web]\n---\nAbout.\n",
        ),
        ("content/guide/_dir.toml", "tags = [\"guide\"]\n"),
        ("content/guide/one.md", "---\ntitle: One\n---\nOne.\n"),
        (
            "content/tags/term.md",
            "---\ntitle: Tag\nlayout: tag\ngenerate: {from: taxonomies.tags, address: /tags/:slug/, title: name}\n---\nTerm.\n",
        ),
        (
            "content/tags/index.md",
            "---\ntitle: Tags\n---\n{{ taxonomies.tags.map(|t| `${t.name}:${t.count}:${t.url}`) }}\n",
        ),
        (
            "content/tags/all.md",
            "---\ntitle: All\npaginate: {from: taxonomies.tags, size: 2}\n---\n{{ pager.items.map(|t| t.slug) }}\n",
        ),
        (
            "layouts/tag.html",
            "<h1>{{ page.title }}</h1>{{ item.pages.map(|p| p.title) }} {{ item.count }}",
        ),
        (
            "layouts/default.html",
            "{{ page.terms.tags.map(|t| t.name + \"=\" + t.url) }}\n{{ content }}",
        ),
    ]
}

/// Rebuilds, checking against a clean build and a warm start, and asserts how many pages rendered: `plain` in a
/// build without drafts, `with_drafts` in one with them.
#[track_caller]
fn renders(h: &mut Harness, plain: usize, with_drafts: usize) {
    let want = if h.drafts { with_drafts } else { plain };
    assert_eq!(h.rebuild().rendered, want, "drafts {}", h.drafts);
}

#[test]
fn a_term_added_to_a_post_renders_the_post_its_term_pages_and_the_readers_alone() {
    for drafts in [false, true] {
        let mut h = Harness::with(&term_site(), drafts);
        assert_eq!(h.pages(), if drafts { 16 } else { 13 });
        // `b.md`, the page for `go`, the term pages listing `b.md`, whose item now lists `go`, the index of tags, the
        // blog index and every page of terms, as `go` shifts them; without drafts `go` and the third page of terms are
        // new, and with them they leave the drafts, as a published page now carries `go`.
        h.edit(
            "content/blog/b.md",
            "tags: [rust, \"C++\"]",
            "tags: [rust, \"C++\", go]",
        );
        renders(&mut h, 9, 9);
        let go = h.built("tags/go/index.html").unwrap();
        assert!(go.contains("<h1>Go</h1>"), "{go}");
        assert_eq!(
            go.contains(&format!("{} 2", list(&["C", "B"]))),
            drafts,
            "{go}"
        );
        // A post without terms renders alone.
        h.edit("content/blog/d.md", "D.", "D, edited.");
        renders(&mut h, 1, 1);
    }
}

/// A list of titles as a layout shows it: one after another.
fn list(titles: &[&str]) -> String {
    titles.concat()
}

#[test]
fn a_term_removed_from_a_note_renders_the_note_its_term_page_and_the_readers_alone() {
    for drafts in [false, true] {
        let mut h = Harness::with(&term_site(), drafts);
        // `about.md`, the page for `web`, the index of tags, the page of terms that shows `web`, and the blog index,
        // which reads the `terms` of a collection's items, as `about.md`'s item does.
        h.edit("content/notes/about.md", "\ntags: [Web]", "");
        renders(&mut h, 5, 5);
        let web = h.built("tags/web/index.html").unwrap();
        assert!(web.contains(&format!("{} 1", list(&["A"]))), "{web}");
        h.edit(
            "content/notes/about.md",
            "title: About",
            "title: About\ntags: [Web]",
        );
        renders(&mut h, 5, 5);
    }
}

#[test]
fn a_terms_last_page_going_breaks_links_to_its_page_and_coming_back_heals_them() {
    const BROKEN_CPP: &str = "links to `/tags/cpp/`, which isn't built";
    for drafts in [false, true] {
        let mut files = term_site();
        files.push((
            "content/notes/links.md",
            "---\ntitle: Links\n---\nSee [C++](/tags/cpp/).\n",
        ));
        let mut h = Harness::with(&files, drafts);
        assert!(!h.clean_text().contains(BROKEN_CPP));
        // `b.md`, the page for `rust`, which lists it, the index of tags, the blog index and the pages of terms that
        // shift; the page linking to `/tags/cpp/` is checked again without rendering.
        h.edit("content/blog/b.md", ", \"C++\"]", "]");
        renders(&mut h, 6, 6);
        assert!(h.built("tags/cpp/index.html").is_none());
        assert!(h.clean_text().contains(BROKEN_CPP));
        // Back, with its page and the pages of terms that shift back.
        h.edit("content/blog/b.md", "tags: [rust]", "tags: [rust, \"C++\"]");
        renders(&mut h, 7, 8);
        assert!(h.built("tags/cpp/index.html").is_some());
        assert!(!h.clean_text().contains(BROKEN_CPP));
    }
}

#[test]
fn two_spellings_meeting_and_parting_warn_and_rename_the_term_as_a_clean_build_does() {
    const MERGED: &str = "tags term \"web\" is written 2 ways";
    for drafts in [false, true] {
        let mut h = Harness::with(&term_site(), drafts);
        assert!(!h.clean_text().contains(MERGED));
        // `Web` on `a.md` and `web` on `about.md` tie, and `Web` is first in code point order: the name stays, so
        // only `about.md`, whose item changed, and what lists it render.
        h.edit("content/notes/about.md", "[Web]", "[web]");
        renders(&mut h, 4, 4);
        assert!(h.clean_text().contains(MERGED));
        assert!(
            h.built("tags/web/index.html")
                .unwrap()
                .contains("<h1>Web</h1>")
        );
        // `web` now has the most pages, and names the term on every page that carries it, edited or not.
        h.edit(
            "content/blog/d.md",
            "date: 2026-04-01",
            "date: 2026-04-01\ntags: [web]",
        );
        renders(&mut h, 8, 9);
        assert!(
            h.built("tags/web/index.html")
                .unwrap()
                .contains("<h1>web</h1>")
        );
        let a = h.built("blog/a/index.html").unwrap();
        assert!(a.contains("web=/tags/web/"), "{a}");
        // Parted again: the warning goes and the name comes back.
        h.edit("content/notes/about.md", "[web]", "[Web]");
        h.edit("content/blog/d.md", "\ntags: [web]", "");
        renders(&mut h, 8, 9);
        assert!(!h.clean_text().contains(MERGED));
        assert!(
            h.built("tags/web/index.html")
                .unwrap()
                .contains("<h1>Web</h1>")
        );
    }
}

#[test]
fn a_slugs_entry_added_renders_everything_as_a_clean_build_does() {
    for drafts in [false, true] {
        let mut h = Harness::with(&term_site(), drafts);
        h.edit(
            "reuben.toml",
            "\"C++\" = \"cpp\"\n",
            "\"C++\" = \"cpp\"\nGo = \"golang\"\n",
        );
        let pages = h.pages();
        renders(&mut h, pages, pages);
        assert_eq!(h.built("tags/golang/index.html").is_some(), drafts);
    }
}

#[test]
fn a_draft_carrying_a_term_renders_only_what_a_build_of_it_shows() {
    for drafts in [false, true] {
        let mut h = Harness::with(&term_site(), drafts);
        // A term only the draft carries is in a build with drafts alone, so without them nothing renders; with
        // them, `c.md`, the new page for `zig`, the term pages listing `c.md`, the index of tags, the blog index and
        // every page of terms, as `zig` is the last.
        h.edit("content/blog/c.md", "\" Go \"]", "\" Go \", Zig]");
        renders(&mut h, 0, 9);
        assert_eq!(h.built("tags/zig/index.html").is_some(), drafts);
        h.edit("content/blog/c.md", "\" Go \", Zig]", "\" Go \"]");
        renders(&mut h, 0, 8);
        // A draft's spelling counts toward a term's name in either build: `rust` on `b.md` and `c.md` now outnumbers
        // `Rust` on `a.md`, so the page for `rust`, every page that carries the term, the term pages and pages of
        // terms that list those pages, the index of tags and the blog index render, `c.md` and `go` only with drafts.
        h.edit("content/blog/c.md", "[Rust,", "[rust,");
        renders(&mut h, 9, 12);
        assert!(
            h.built("tags/rust/index.html")
                .unwrap()
                .contains("<h1>rust</h1>")
        );
        assert!(
            h.built("blog/a/index.html")
                .unwrap()
                .contains("rust=/tags/rust/")
        );
        h.edit("content/blog/c.md", "[rust,", "[Rust,");
        renders(&mut h, 9, 12);
        assert!(
            h.built("tags/rust/index.html")
                .unwrap()
                .contains("<h1>Rust</h1>")
        );
    }
}

#[test]
fn a_date_that_reorders_a_term_renders_its_page_and_not_the_other_terms() {
    for drafts in [false, true] {
        let mut h = Harness::with(&term_site(), drafts);
        let before = if drafts {
            ["C", "B", "A"].as_slice()
        } else {
            &["B", "A"]
        };
        assert!(
            h.built("tags/rust/index.html")
                .unwrap()
                .contains(&list(before))
        );
        // `b.md`, the pages for `rust` (its order) and `cpp` (its one page's item), the index of tags and the two pages
        // of terms that list them; `guide` and `web` don't, nor does the blog index, which reads no `date`.
        h.edit("content/blog/b.md", "date: 2026-02-01", "date: 2025-12-01");
        renders(&mut h, 6, 6);
        let after = if drafts {
            ["C", "A", "B"].as_slice()
        } else {
            &["A", "B"]
        };
        assert!(
            h.built("tags/rust/index.html")
                .unwrap()
                .contains(&list(after))
        );
    }
}

#[test]
fn a_carriers_body_edit_renders_the_term_pages_that_list_it_as_a_clean_build_does() {
    for drafts in [false, true] {
        let mut h = Harness::with(&term_site(), drafts);
        // A term page's `item.pages` hold each page's summary, so `a.md`'s term pages, the index of tags and the
        // pages of terms that show `rust` or `web` render, though none of them reads it, and the blog index doesn't.
        h.edit("content/blog/a.md", "A.", "A, edited.");
        renders(&mut h, 5, 6);
    }
}

#[test]
fn the_term_file_moving_or_going_renders_every_page_showing_a_terms_url() {
    for drafts in [false, true] {
        let mut h = Harness::with(&term_site(), drafts);
        // Every page but `d.md`, which carries no terms and lists none.
        h.edit("content/tags/term.md", "/tags/:slug/", "/topics/:slug/");
        let pages = h.pages();
        renders(&mut h, pages - 1, pages - 1);
        assert!(h.built("topics/rust/index.html").is_some());
        assert!(
            h.built("blog/b/index.html")
                .unwrap()
                .contains("Rust=/topics/rust/C++=/topics/cpp/")
        );
        // Without the term file there are no term pages, and every URL is empty.
        h.remove("content/tags/term.md");
        let pages = h.pages();
        assert_eq!(pages, if drafts { 11 } else { 9 });
        renders(&mut h, pages - 1, pages - 1);
        assert!(h.built("topics/rust/index.html").is_none());
        assert!(
            h.built("blog/b/index.html")
                .unwrap()
                .contains("Rust=C++=\n")
        );
    }
}

/// Posts in two taxonomies whose term pages show each carrier's summary, the first paragraph of its body, in the
/// order of `sort`; only `tags` is read until a file lists `cats`.
fn summaries_site() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "reuben.toml",
            "title = \"T\"\n[taxonomies.tags]\nsort = \"title\"\n[taxonomies.cats]\n",
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\ntags: [x, y]\ncats: [p]\n---\nFirst of A.\n\nRest of A.\n",
        ),
        (
            "content/blog/b.md",
            "---\ntitle: B\ntags: [y]\n---\nFirst of B.\n\nRest of B.\n",
        ),
        (
            "content/blog/c.md",
            "---\ntitle: C\ndraft: true\ntags: [y]\n---\nFirst of C.\n\nRest of C.\n",
        ),
        (
            "content/tags/term.md",
            "---\ntitle: Tag\nlayout: tag\ngenerate: {from: taxonomies.tags, address: /tags/:slug/, title: name}\n---\nTerm.\n",
        ),
        (
            "layouts/tag.html",
            "<h1>{{ page.title }}</h1>{{ item.pages.map(|p| p.title + \"=\" + p.summary) }}",
        ),
    ]
}

#[test]
fn a_carriers_summary_edit_after_edits_that_leave_its_item_renders_its_term_pages_as_a_clean_build_does()
 {
    for drafts in [false, true] {
        let mut h = Harness::with(&summaries_site(), drafts);
        // Past the first paragraph, the item, and so every term, stays as it was: `a.md` renders alone.
        h.edit("content/blog/a.md", "Rest of A.", "Rest of A, edited.");
        renders(&mut h, 1, 1);
        // Its summary shows on the pages for `x` and `y`.
        h.edit("content/blog/a.md", "First of A.", "First of A, edited.");
        renders(&mut h, 3, 3);
        let y = h.built("tags/y/index.html").unwrap();
        assert!(y.contains("A=First of A, edited."), "{y}");
        // Back as it was two rebuilds ago, and then left as it is.
        h.edit("content/blog/a.md", "First of A, edited.", "First of A.");
        renders(&mut h, 3, 3);
        h.edit("content/blog/a.md", "Rest of A, edited.", "Rest of A.");
        renders(&mut h, 1, 1);
        // The draft's summary shows only with drafts.
        h.edit("content/blog/c.md", "First of C.", "First of C, edited.");
        renders(&mut h, 0, 2);
        assert_eq!(
            h.built("tags/y/index.html")
                .unwrap()
                .contains("C=First of C, edited."),
            drafts
        );
    }
}

#[test]
fn a_new_sort_for_a_taxonomy_reorders_its_term_pages_as_a_clean_build_does() {
    for drafts in [false, true] {
        let mut h = Harness::with(&summaries_site(), drafts);
        let y = h.built("tags/y/index.html").unwrap();
        assert!(y.find("A=").unwrap() < y.find("B=").unwrap(), "{y}");
        h.edit("reuben.toml", "sort = \"title\"", "sort = \"-title\"");
        let pages = h.pages();
        renders(&mut h, pages, pages);
        let y = h.built("tags/y/index.html").unwrap();
        assert!(y.find("B=").unwrap() < y.find("A=").unwrap(), "{y}");
    }
}

#[test]
fn a_file_that_starts_listing_a_second_taxonomy_lists_its_terms_as_a_clean_build_does() {
    for drafts in [false, true] {
        let mut h = Harness::with(&summaries_site(), drafts);
        // Every page that carries `cats` carries `tags` too, so its item was built already.
        h.write(
            "content/cats/all.md",
            "---\ntitle: Cats\npaginate: {from: taxonomies.cats, size: 5}\n---\n{{ pager.items.map(|t| t.slug + \":\" + t.pages.map(|p| p.title)) }}\n",
        );
        let pages = h.pages();
        renders(&mut h, pages, pages);
        let cats = h.built("cats/all/index.html").unwrap();
        assert!(cats.contains("p:[&quot;A&quot;]"), "{cats}");
    }
}

#[test]
fn a_dir_toml_edit_that_changes_its_carriers_items_renders_their_term_pages_as_a_clean_build_does()
{
    for drafts in [false, true] {
        let mut files = summaries_site();
        files.retain(|(path, _)| *path != "layouts/tag.html");
        files.extend([
            ("content/blog/_dir.toml", "[params]\nby = \"Ann\"\n"),
            (
                "layouts/tag.html",
                "<h1>{{ page.title }}</h1>{{ item.pages.map(|p| p.title + \"=\" + p.params.by) }}",
            ),
        ]);
        let mut h = Harness::with(&files, drafts);
        // Every post's item changes, but no post shows `params`: the posts, and the pages for `x` and `y`. The term
        // file isn't under `content/blog/`.
        h.edit("content/blog/_dir.toml", "Ann", "Bea");
        renders(&mut h, 4, 5);
        let y = h.built("tags/y/index.html").unwrap();
        assert!(y.contains("A=Bea") && y.contains("B=Bea"), "{y}");
        assert!(!y.contains("Ann"), "{y}");
    }
}

#[test]
fn carriers_edited_in_turn_show_on_their_term_pages_as_a_clean_build_does() {
    for drafts in [false, true] {
        let mut files = summaries_site();
        files.retain(|(path, _)| *path != "layouts/tag.html");
        files.push((
            "layouts/tag.html",
            "<h1>{{ page.title }}</h1>{{ item.pages.map(|p| p.title + \"=\" + p.summary) }}",
        ));
        let mut h = Harness::with(&files, drafts);
        // Each title edit changes the terms, which keep the items of the posts left as they were: `b.md` and the page
        // for `y`, then `a.md` and the pages for `x` and `y`, after an edit that leaves every term as it was.
        h.edit("content/blog/b.md", "title: B", "title: Bee");
        renders(&mut h, 2, 2);
        h.edit("content/blog/b.md", "Rest of B.", "Rest of B, edited.");
        renders(&mut h, 1, 1);
        h.edit("content/blog/a.md", "title: A", "title: Ay");
        renders(&mut h, 3, 3);
        let y = h.built("tags/y/index.html").unwrap();
        assert!(
            y.contains("Ay=First of A.") && y.contains("Bee=First of B."),
            "{y}"
        );
        h.edit("content/blog/c.md", "title: C", "title: Sea");
        renders(&mut h, 0, 2);
        h.edit("content/blog/b.md", "title: Bee", "title: B");
        renders(&mut h, 2, 2);
    }
}

#[test]
fn drafting_the_folder_index_over_carriers_shows_on_their_term_pages_as_a_clean_build_does() {
    for drafts in [false, true] {
        let mut files = summaries_site();
        files.retain(|(path, _)| *path != "layouts/tag.html");
        files.extend([
            ("content/blog/index.md", "---\ntitle: Blog\n---\nBlog.\n"),
            (
                "layouts/tag.html",
                "<h1>{{ page.title }}</h1>{{ item.pages.map(|p| p.title + \"=\" + p.draft) }}",
            ),
        ]);
        let mut h = Harness::with(&files, drafts);
        // The posts' own files are as they were, but each is now a draft: without drafts the index, the posts and the
        // pages for `x` and `y` go; with them the index, `a.md`, `b.md` and the pages for `x` and `y` render, each post
        // a draft, and `c.md` was one already.
        h.edit(
            "content/blog/index.md",
            "title: Blog",
            "title: Blog\ndraft: true",
        );
        renders(&mut h, 0, 5);
        assert_eq!(h.built("tags/y/index.html").is_some(), drafts);
        if drafts {
            let y = h.built("tags/y/index.html").unwrap();
            assert!(y.contains("A=true") && y.contains("B=true"), "{y}");
        }
        h.edit(
            "content/blog/index.md",
            "title: Blog\ndraft: true",
            "title: Blog",
        );
        renders(&mut h, 5, 5);
        let y = h.built("tags/y/index.html").unwrap();
        assert!(y.contains("A=false") && y.contains("B=false"), "{y}");
    }
}

#[test]
fn a_page_added_ahead_of_the_carriers_renders_alone() {
    for drafts in [false, true] {
        let mut h = Harness::with(&summaries_site(), drafts);
        // Every carrier's place among the pages moves, but no term changes.
        h.write("content/blog/0.md", "---\ntitle: Zero\n---\nZero.\n");
        renders(&mut h, 1, 1);
        h.edit("content/blog/b.md", "Rest of B.", "Rest of B, edited.");
        h.remove("content/blog/0.md");
        renders(&mut h, 1, 1);
    }
}

// ----- a `generate` file paired with `paginate` over each data item's list -----

const AUTHOR_FILE: &str = "---\ntitle: Author\nlayout: author\ngenerate:\n  from: data.authors\n  address: /authors/:slug/\n  title: name\npaginate:\n  from: item.books\n  size: 2\n---\nBody.\n";

fn authors_site() -> Vec<(&'static str, &'static str)> {
    vec![
        ("reuben.toml", "title = \"T\"\n"),
        (
            "data/authors.toml",
            "[ann]\nname = \"Ann\"\nbooks = [\"A1\", \"A2\", \"A3\", \"A4\", \"A5\"]\n[bob]\nname = \"Bob\"\nbooks = [\"B1\"]\n[cy]\nname = \"Cy\"\nbooks = { x = \"X\", y = \"Y\" }\n[dee]\nname = \"Dee\"\nbooks = []\n",
        ),
        ("content/authors/author.md", AUTHOR_FILE),
        (
            "layouts/author.html",
            "<h1>{{ page.title }}</h1>{{ pager.items }} {{ pager.number }}/{{ pager.count }} {{ pager.next }}\n{{ content }}",
        ),
        ("content/index.md", "---\ntitle: Home\n---\nHome.\n"),
    ]
}

#[test]
fn an_items_list_edited_renders_that_items_pages_as_a_clean_build_does() {
    for drafts in [true, false] {
        items_list_edited(drafts);
    }
}

fn items_list_edited(drafts: bool) {
    let mut h = Harness::with(&authors_site(), drafts);
    // Home, Ann's three pages, Bob's, Cy's and Dee's.
    assert_eq!(h.pages(), 7);
    h.edit(
        "data/authors.toml",
        "books = [\"B1\"]",
        "books = [\"B1\", \"B2\", \"B3\"]",
    );
    assert_eq!(h.rebuild().rendered, 2, "Bob's page and his new page 2");
    let bob = h.built("authors/bob/page/2/index.html").unwrap();
    assert!(
        bob.starts_with("<h1>Bob</h1>") && bob.contains("B3") && bob.contains(" 2/2 \n"),
        "{bob}"
    );
    // A book on Ann's page 2: every page of hers renders, as each takes her whole item.
    h.edit("data/authors.toml", "\"A3\"", "\"A3x\"");
    assert_eq!(h.rebuild().rendered, 3);
    assert!(
        h.built("authors/ann/page/2/index.html")
            .unwrap()
            .contains("A3x")
    );
    h.edit(
        "data/authors.toml",
        "books = [\"A1\", \"A2\", \"A3x\", \"A4\", \"A5\"]",
        "books = [\"A1\", \"A2\"]",
    );
    assert_eq!(h.rebuild().rendered, 1, "Ann's page alone, her others gone");
    assert!(h.built("authors/ann/page/2/index.html").is_none());
    h.edit("data/authors.toml", "name = \"Cy\"", "name = \"Cyd\"");
    assert_eq!(h.rebuild().rendered, 1);
    // A list that is no list any more: the item builds no page, and the build fails as a clean one does.
    h.edit("data/authors.toml", "books = []", "books = 3");
    h.rebuild();
    h.edit(
        "data/authors.toml",
        "books = 3",
        "books = [\"D1\", \"D2\", \"D3\"]",
    );
    h.rebuild();
    assert!(h.built("authors/dee/page/2/index.html").is_some());
}

#[test]
fn a_paired_files_own_edits_render_its_pages_as_a_clean_build_does() {
    for drafts in [true, false] {
        paired_files_own_edits(drafts);
    }
}

fn paired_files_own_edits(drafts: bool) {
    let mut h = Harness::with(&authors_site(), drafts);
    h.edit("content/authors/author.md", "size: 2", "size: 1");
    // Ann's five pages, Bob's one, Cy's two and Dee's one.
    assert_eq!(h.rebuild().rendered, 9);
    h.edit(
        "content/authors/author.md",
        "size: 1",
        "size: 1\n  address: /authors/:slug/p/:number/",
    );
    h.rebuild();
    assert!(h.built("authors/ann/p/5/index.html").is_some());
    h.edit(
        "content/authors/author.md",
        "  title: name",
        "  title: name\n  prev_address: /people/:slug/",
    );
    h.rebuild();
    h.edit(
        "content/authors/author.md",
        "\n  address: /authors/:slug/p/:number/",
        "",
    );
    h.rebuild();
    assert!(
        h.built("_redirects")
            .unwrap()
            .contains("/people/ann/page/5/ /authors/ann/page/5/ 301\n")
    );
    h.edit(
        "content/authors/author.md",
        "layout: author",
        "layout: author\ndraft: true",
    );
    h.rebuild();
    h.edit("content/authors/author.md", "\ndraft: true", "");
    h.rebuild();
    // A file that pairs no more makes one page per item.
    h.edit(
        "content/authors/author.md",
        "paginate:\n  from: item.books\n  size: 1\n",
        "",
    );
    h.rebuild();
    assert!(h.built("authors/ann/page/2/index.html").is_none());
    h.edit(
        "content/authors/author.md",
        "---\nBody.",
        "paginate:\n  from: item.books\n  size: 2\n---\nBody.",
    );
    h.rebuild();
    assert!(h.built("authors/ann/page/3/index.html").is_some());
}
