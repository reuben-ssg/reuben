//! What a render resolves while it runs: the files it reads through Reuben, the `asset()` names it looks up and the
//! source links it follows.
//!
//! A page render that wants its inputs runs under [`capture`]. The places where Reuben resolves an input note it into
//! the innermost running frame, and with no frame running (every clean build) a note costs one thread-local read.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::links::Target;

/// What a link to a page under `content/` saw when it was resolved: the page, if any, and the page a missing
/// target's error suggests instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkSeen {
    /// The target's URL and whether it was a draft left out of the build, or `None` when no page has that path.
    pub target: Option<(String, bool)>,
    pub suggestion: Option<PathBuf>,
}

impl LinkSeen {
    pub(crate) fn new(target: Option<&Target>, suggestion: Option<PathBuf>) -> Self {
        Self {
            target: target.map(|t| (t.url.clone(), t.excluded_draft)),
            suggestion,
        }
    }
}

/// The inputs one render resolved, beyond the page's own files.
///
/// What isn't here the incremental session compares itself: the page's source, sidecar and `_dir.toml` files, the
/// config, `data`, `site` and `collections`, which files exist in `layouts/`, `includes/` and `modules/` (so a site
/// file appearing over a theme one is seen), stylesheets and their imports, which every rebuild processes again, and
/// the targets of plain `#anchor` links, which are checked again from each page's stored requests.
/// A render that failed records what it got to, and the session renders a failed page again whatever changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deps {
    /// Layouts, includes, modules and `load_data` files, as the paths Reuben read them from. A `load_data` path
    /// that didn't exist is recorded too, so the file appearing counts as a change; a missing layout, include or
    /// module is a change to its folder's list of files.
    pub files: BTreeSet<PathBuf>,
    /// Each `asset()` spec looked up, with the URL it gave, or `None` for a miss.
    pub assets: BTreeMap<String, Option<String>>,
    /// Each page a source link was resolved to, by its path under `content/`, with what the link saw.
    pub links: BTreeMap<PathBuf, LinkSeen>,
    /// The render reached a failure that is reported elsewhere, once for the build: a failing include, or a module
    /// that failed to compile during the render. Such a page is rendered again next time, so the report names it.
    pub failed: bool,
}

impl Deps {
    pub fn merge(&mut self, other: &Deps) {
        self.files.extend(other.files.iter().cloned());
        for (spec, url) in &other.assets {
            self.assets.insert(spec.clone(), url.clone());
        }
        for (rel, seen) in &other.links {
            self.links.insert(rel.clone(), seen.clone());
        }
        self.failed |= other.failed;
    }
}

thread_local! {
    /// The frames running on this thread, innermost last.
    static FRAMES: RefCell<Vec<Deps>> = const { RefCell::new(Vec::new()) };
}

/// Pops the frame it pushed, even when the code it guards panics.
struct Frame;

impl Frame {
    fn push() -> Self {
        FRAMES.with(|f| f.borrow_mut().push(Deps::default()));
        Self
    }

    fn finish(self) -> Deps {
        std::mem::forget(self);
        FRAMES.with(|f| f.borrow_mut().pop()).unwrap_or_default()
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        FRAMES.with(|f| f.borrow_mut().pop());
    }
}

/// Runs `f` in a frame of its own and returns what it resolved.
pub(crate) fn capture<R>(f: impl FnOnce() -> R) -> (R, Deps) {
    let frame = Frame::push();
    let result = f();
    (result, frame.finish())
}

/// [`capture`], but only when a frame is already running on this thread: an include rendered for a page that is
/// recording keeps what it resolved, so every later use of it can add the same.
pub(crate) fn nested<R>(f: impl FnOnce() -> R) -> (R, Option<Deps>) {
    if recording() {
        let (result, deps) = capture(f);
        (result, Some(deps))
    } else {
        (f(), None)
    }
}

/// Whether a frame is running on this thread.
pub(crate) fn recording() -> bool {
    FRAMES.with(|f| !f.borrow().is_empty())
}

fn note(f: impl FnOnce(&mut Deps)) {
    FRAMES.with(|frames| {
        if let Some(top) = frames.borrow_mut().last_mut() {
            f(top);
        }
    });
}

/// Notes a file the render read, or looked for.
pub(crate) fn note_file(path: &Path) {
    note(|d| {
        if !d.files.contains(path) {
            d.files.insert(path.to_path_buf());
        }
    });
}

/// Notes an `asset()` lookup and the URL it gave.
pub(crate) fn note_asset(spec: &str, url: Option<&str>) {
    note(|d| {
        d.assets.insert(spec.to_string(), url.map(str::to_string));
    });
}

/// Notes a source link resolved to `rel`, a path under `content/`.
pub(crate) fn note_link(rel: &Path, seen: LinkSeen) {
    note(|d| {
        d.links.insert(rel.to_path_buf(), seen);
    });
}

/// Notes that the render reached a failure reported elsewhere.
pub(crate) fn note_failed() {
    note(|d| d.failed = true);
}

/// Adds `deps`, what an include or module resolved when it was rendered or compiled, to the running frame.
pub(crate) fn merge(deps: &Deps) {
    note(|d| d.merge(deps));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_outside_a_frame_go_nowhere() {
        note_file(Path::new("a"));
        note_failed();
        assert!(!recording());
        let ((), deps) = capture(|| {});
        assert_eq!(deps, Deps::default());
    }

    #[test]
    fn nested_frames_keep_their_own_notes() {
        let ((), outer) = capture(|| {
            note_file(Path::new("outer"));
            let ((), inner) = nested(|| note_file(Path::new("inner")));
            let inner = inner.expect("a frame is running");
            assert_eq!(inner.files, BTreeSet::from([PathBuf::from("inner")]));
            note_asset("x.css", Some("/x.css"));
        });
        assert_eq!(outer.files, BTreeSet::from([PathBuf::from("outer")]));
        assert_eq!(outer.assets["x.css"].as_deref(), Some("/x.css"));
        let ((), none) = nested(|| note_file(Path::new("lost")));
        assert!(none.is_none());
    }

    #[test]
    fn merge_adds_into_the_running_frame() {
        let mut kept = Deps::default();
        kept.files.insert("inc.md".into());
        kept.failed = true;
        kept.links.insert(
            "a.md".into(),
            LinkSeen {
                target: Some(("/a/".into(), false)),
                suggestion: None,
            },
        );
        let ((), deps) = capture(|| {
            note_file(Path::new("layout.html"));
            merge(&kept);
        });
        assert_eq!(
            deps.files,
            BTreeSet::from([PathBuf::from("inc.md"), PathBuf::from("layout.html")])
        );
        assert!(deps.failed);
        assert_eq!(deps.links.len(), 1);
    }

    #[test]
    fn a_panic_inside_capture_leaves_no_frame_behind() {
        let caught = std::panic::catch_unwind(|| capture(|| panic!("boom")));
        assert!(caught.is_err());
        assert!(!recording());
    }
}

/// What rendering a page records, on small sites.
#[cfg(test)]
mod render_tests {
    use std::path::{Path, PathBuf};

    use assert_fs::TempDir;
    use assert_fs::prelude::*;

    use super::Deps;
    use crate::site::Site;

    fn site(files: &[(&str, &str)]) -> TempDir {
        let tmp = TempDir::new().unwrap();
        for (path, text) in files {
            tmp.child(path).write_str(text).unwrap();
        }
        tmp
    }

    fn page(body: &str) -> String {
        format!("---\ntitle: T\n---\n{body}")
    }

    /// Each page's recording, by its path under the site, and whether it rendered.
    fn recorded(dir: &Path) -> Vec<(String, bool, Deps)> {
        let site = Site::load(dir).unwrap();
        assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
        let real = dir.canonicalize().unwrap();
        site.render_recorded()
            .into_iter()
            .map(|(source, ok, mut deps)| {
                let strip = |p: PathBuf| {
                    p.strip_prefix(&real)
                        .or_else(|_| p.strip_prefix(dir))
                        .map_or(p.clone(), Path::to_path_buf)
                };
                deps.files = deps.files.into_iter().map(strip).collect();
                let rel = source.strip_prefix(dir).unwrap().display().to_string();
                (rel, ok, deps)
            })
            .collect()
    }

    fn files(deps: &Deps) -> Vec<String> {
        deps.files.iter().map(|p| p.display().to_string()).collect()
    }

    #[test]
    fn a_render_records_its_layout() {
        let tmp = site(&[
            ("layouts/default.html", "<main>{{ content }}</main>"),
            ("content/a.md", &page("A\n")),
        ]);
        let pages = recorded(tmp.path());
        assert_eq!(pages.len(), 1);
        assert!(pages[0].1);
        assert_eq!(files(&pages[0].2), ["layouts/default.html"]);
    }

    #[test]
    fn an_include_used_twice_is_recorded_for_both_pages() {
        let tmp = site(&[
            ("includes/card.md", "Card {{ include(\"inner.md\") }}\n"),
            ("includes/inner.md", "Inner {{ asset(\"x.png\") }}\n"),
            ("static/x.png", "png"),
            ("content/a.md", &page("{{ include(\"card.md\") }}\n")),
            ("content/b.md", &page("{{ include(\"card.md\") }}\n")),
        ]);
        let pages = recorded(tmp.path());
        // The second page finds both includes rendered already, and still records them and what they used.
        for (rel, ok, deps) in &pages {
            assert!(ok, "{rel}");
            assert_eq!(
                files(deps),
                ["includes/card.md", "includes/inner.md"],
                "{rel}"
            );
            assert_eq!(deps.assets["x.png"].as_deref(), Some("/x.png"), "{rel}");
        }
    }

    #[test]
    fn a_module_import_records_the_module_and_its_imports_are_known() {
        let tmp = site(&[
            ("modules/a.rhai", "import \"b\" as b;\nfn f() { b::g() }\n"),
            ("modules/b.rhai", "fn g() { 1 }\n"),
            ("content/p.md", &page("{{ import \"a\" as a; a::f() }}\n")),
            ("content/q.md", &page("{{ import \"a\" as a; a::f() }}\n")),
        ]);
        let site = Site::load(tmp.path()).unwrap();
        let pages = site.render_recorded();
        let registry = site.engine.module_registry();
        for (source, ok, deps) in pages {
            assert!(ok, "{}", source.display());
            // What `a` imported while it compiled comes with it.
            assert_eq!(deps.files.len(), 2, "{deps:?}");
            let closure = registry.import_closure(deps.files.iter().cloned());
            let names: Vec<_> = closure
                .iter()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
                .collect();
            assert_eq!(names, ["a.rhai", "b.rhai"]);
        }
    }

    #[test]
    fn asset_lookups_record_their_url_or_miss() {
        let tmp = site(&[
            ("static/x.css", "a{}"),
            (
                "content/a.md",
                &page("{{ asset(\"x.css\") }} {{ try { asset(\"nope.png\") } catch { \"\" } }}\n"),
            ),
        ]);
        let pages = recorded(tmp.path());
        let deps = &pages[0].2;
        assert_eq!(deps.assets["x.css"].as_deref(), Some("/x.css"));
        assert_eq!(deps.assets["nope.png"], None);
    }

    #[test]
    fn a_source_link_records_its_target() {
        let tmp = site(&[
            ("content/a.md", &page("[B](@/b.md) and [C](@/c.md)\n")),
            ("content/b.md", &page("B\n")),
            ("content/d.md", &page("D\n")),
        ]);
        let pages = recorded(tmp.path());
        let (_, ok, deps) = &pages[0];
        assert!(!ok, "the link to c.md is broken");
        assert_eq!(
            deps.links[Path::new("b.md")].target,
            Some(("/b/".to_string(), false))
        );
        let c = &deps.links[Path::new("c.md")];
        assert_eq!(c.target, None);
        // The suggestion depends on the other pages in the folder, so it's kept too.
        assert_eq!(c.suggestion.as_deref(), Some(Path::new("a.md")));
    }

    #[test]
    fn load_data_records_its_file_even_when_missing() {
        let tmp = site(&[
            ("data/x.json", "{\"n\": 1}"),
            (
                "content/a.md",
                &page(
                    "{{ load_data(\"data/x.json\").n }} {{ try { load_data(\"data/y.json\") } catch { \"\" } }}\n",
                ),
            ),
        ]);
        let pages = recorded(tmp.path());
        let (_, ok, deps) = &pages[0];
        assert!(ok);
        assert_eq!(files(deps), ["data/x.json", "data/y.json"]);
    }

    #[test]
    fn a_caught_include_failure_marks_the_page_failed() {
        let tmp = site(&[
            ("includes/bad.md", "{{ nope() }}\n"),
            (
                "content/a.md",
                &page("{{ try { include(\"bad.md\") } catch { \"fallback\" } }}\n"),
            ),
            ("content/b.md", &page("B\n")),
        ]);
        let pages = recorded(tmp.path());
        let a = &pages[0];
        assert!(a.1, "the page caught the failure");
        assert!(a.2.failed);
        assert!(!pages[1].2.failed);
    }

    #[test]
    fn a_module_records_what_its_top_level_code_read_for_every_importer() {
        let tmp = site(&[
            ("data/x.json", "{\"n\": 1}"),
            (
                "modules/m.rhai",
                "export const N = load_data(\"data/x.json\").n;\nfn n() { 1 }\n",
            ),
            ("content/a.md", &page("{{ import \"m\" as m; m::N }}\n")),
            ("content/b.md", &page("{{ import \"m\" as m; m::N }}\n")),
        ]);
        // The module compiles while the site loads, before any page records.
        for (rel, ok, deps) in recorded(tmp.path()) {
            assert!(ok, "{rel}");
            assert!(
                files(&deps).contains(&"data/x.json".to_string()),
                "{rel}: {deps:?}"
            );
        }
    }

    #[test]
    fn an_include_first_rendered_without_recording_still_hands_on_what_it_read() {
        let tmp = site(&[
            ("includes/v.md", "{{ load_data(\"data/x.json\").n }}\n"),
            ("data/x.json", "{\"n\": 1}"),
            ("content/a.md", &page("{{ include(\"v.md\") }}\n")),
        ]);
        let site = Site::load(tmp.path()).unwrap();
        // Render once without recording, then again with: the include's cache is per build, so render twice in one.
        let first = site.render_recorded();
        assert!(first[0].1);
        let names: Vec<String> = first[0]
            .2
            .files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert!(names.contains(&"x.json".to_string()), "{names:?}");
    }

    #[test]
    fn a_second_page_catching_the_same_failed_include_is_marked_too() {
        let tmp = site(&[
            ("includes/bad.md", "{{ nope() }}\n"),
            (
                "content/a.md",
                &page("{{ try { include(\"bad.md\") } catch { \"x\" } }}\n"),
            ),
            (
                "content/b.md",
                &page("{{ try { include(\"bad.md\") } catch { \"y\" } }}\n"),
            ),
        ]);
        for (rel, ok, deps) in recorded(tmp.path()) {
            assert!(ok, "{rel}");
            assert!(deps.failed, "{rel}");
        }
    }
}
