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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deps {
    /// Layouts, includes, modules and `load_data` files, as the paths Reuben read them from. A path that didn't
    /// exist when it was looked for is recorded too, so the file appearing counts as a change.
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
