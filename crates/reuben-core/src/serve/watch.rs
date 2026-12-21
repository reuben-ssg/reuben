//! File watching for `reuben serve`: which paths to watch, event filtering, and debouncing bursts of events.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use notify::event::ModifyKind;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};

use crate::config::Config;
use crate::ignore::Ignore;

/// Site folders whose whole tree is watched.
const WATCHED_DIRS: [&str; 6] = [
    "content", "includes", "modules", "layouts", "data", "static",
];

/// Existing paths a change to which should rebuild the site: the site folders, the theme folder,
/// `reuben.toml`, `reuben.<env>.toml` and every config file the load read.
pub fn watch_paths(root: &Path, config: &Config) -> Vec<PathBuf> {
    let mut paths = BTreeSet::new();
    for dir in WATCHED_DIRS {
        paths.insert(root.join(dir));
    }
    paths.extend(config.theme.clone());
    paths.insert(root.join("reuben.toml"));
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            if is_env_config(&entry.file_name().to_string_lossy()) {
                paths.insert(entry.path());
            }
        }
    }
    paths.extend(config.sources.values().cloned());
    paths.extend(config.files.iter().cloned());
    paths.into_iter().filter(|p| p.exists()).collect()
}

/// Whether `path` is one of the `WATCHED_DIRS` directly under `root`.
pub(crate) fn is_new_watched_dir(root: &Path, path: &Path) -> bool {
    path.parent() == Some(root)
        && path
            .file_name()
            .is_some_and(|n| WATCHED_DIRS.iter().any(|d| n == *d))
}

fn is_env_config(name: &str) -> bool {
    name.strip_prefix("reuben.")
        .is_some_and(|rest| rest.len() > ".toml".len() && rest.ends_with(".toml"))
}

/// The top-level `include` globs of every config file in `files`, read as plain TOML so they are found even when
/// the full config does not load. Globs are relative to the site root, whichever file holds them.
fn include_patterns(files: &[PathBuf]) -> Vec<String> {
    let mut patterns = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        let Ok(table) = toml::from_str::<toml::Table>(&text) else {
            continue;
        };
        if let Some(toml::Value::Array(list)) = table.get("include") {
            patterns.extend(list.iter().filter_map(|v| v.as_str().map(String::from)));
        }
    }
    patterns
}

/// The folder an include glob lives in, relative to the root, and whether it reaches into subfolders.
fn include_base(pattern: &str) -> (PathBuf, bool) {
    let is_glob = |s: &str| s.contains(['*', '?', '[']);
    let parts: Vec<&str> = pattern.split('/').filter(|p| !p.is_empty()).collect();
    let literal = parts.iter().take_while(|p| !is_glob(p)).count();
    // A pattern with no wildcard names a file, so its folder is the parent.
    let keep = if literal == parts.len() {
        literal.saturating_sub(1)
    } else {
        literal
    };
    let base = parts[..keep].iter().collect();
    (base, pattern.contains("**"))
}

/// How to watch an include glob's base folder. The root and its ancestors are never watched recursively,
/// since that would take in `dist/`, `.git/` and everything else beside the site.
fn include_mode(root: &Path, dir: &Path, exists: bool, deep: bool) -> RecursiveMode {
    if exists && deep && !root.starts_with(dir) {
        RecursiveMode::Recursive
    } else {
        RecursiveMode::NonRecursive
    }
}

/// What a burst of watcher events touched.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Batch {
    /// Every path of every event in the burst.
    pub paths: BTreeSet<PathBuf>,
    /// Some event was an error, asked for a rescan or named no path, so any file may have changed.
    pub rescan: bool,
}

impl Batch {
    fn add(&mut self, event: notify::Result<Event>) {
        match event {
            Ok(event) => {
                if event.need_rescan() || event.paths.is_empty() {
                    self.rescan = true;
                }
                self.paths.extend(event.paths);
            }
            Err(_) => self.rescan = true,
        }
    }
}

/// What [`debounce`] yields.
#[derive(Debug, PartialEq, Eq)]
pub enum Wake {
    /// A burst of changes, collapsed by the quiet period.
    Batch(Batch),
    /// `idle` passed after the last batch with no event. Sent at most once between two batches.
    Idle,
}

/// Collapses a burst of events into one [`Wake::Batch`] once no event has arrived for `quiet`, or once `max_wait`
/// has passed since the burst's first event, so a steady stream of changes still rebuilds. With an `idle`, a
/// [`Wake::Idle`] follows a batch when no event arrives for that long after it.
/// Ends when the sender is gone and nothing is pending.
pub fn debounce(
    rx: Receiver<notify::Result<Event>>,
    quiet: Duration,
    max_wait: Duration,
    idle: Option<Duration>,
) -> impl Iterator<Item = Wake> {
    let mut since_batch = false;
    std::iter::from_fn(move || {
        let first = match idle.filter(|_| since_batch) {
            Some(idle) => match rx.recv_timeout(idle) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => {
                    since_batch = false;
                    return Some(Wake::Idle);
                }
                Err(RecvTimeoutError::Disconnected) => return None,
            },
            None => rx.recv().ok()?,
        };
        let mut batch = Batch::default();
        batch.add(first);
        let deadline = Instant::now() + max_wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match rx.recv_timeout(quiet.min(left)) {
                Ok(event) => batch.add(event),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
            }
        }
        since_batch = true;
        Some(Wake::Batch(batch))
    })
}

/// Editor temp files and system droppings, which builds skip too, so dropping their events never leaves `serve`
/// behind a clean build.
fn is_noise(path: &Path) -> bool {
    crate::site::is_junk(path)
}

/// What the event handler needs to know, shared with the watcher that updates it.
#[derive(Default)]
struct State {
    root: PathBuf,
    /// Direct children of the root that matter: site folders, the theme's top folder, config files.
    names: HashSet<PathBuf>,
    /// Include globs, matched against root-level paths (the root is watched non-recursively).
    globs: Vec<glob::Pattern>,
    /// Files watched by name, which are never treated as editor noise.
    files: HashSet<PathBuf>,
    /// Mirror of the watcher's paths, so the handler can spot one being deleted or replaced.
    watched: HashSet<PathBuf>,
    /// Watched paths that were deleted or replaced; the OS may have dropped their watch.
    dirty: HashSet<PathBuf>,
    /// A site folder was created since the last sync.
    new_dir: bool,
    /// The last good config's `ignore`, else the default: an ignored path never wakes `serve`.
    ignore: Ignore,
}

impl State {
    fn accepts(&self, path: &Path) -> bool {
        // A config file watched by name always counts, whatever its name or `ignore` says.
        if self.files.contains(path) {
            return true;
        }
        // So does a file an include glob matches, which a clean build reads wherever `ignore` points.
        if path
            .strip_prefix(&self.root)
            .is_ok_and(|rel| self.globs.iter().any(|g| g.matches_path(rel)))
        {
            return true;
        }
        if is_noise(path) || self.ignore.ignores_at(&self.root, path).is_some() {
            return false;
        }
        // `serve` writes the cache itself, and its files must never start another rebuild.
        if path.starts_with(self.root.join(".reuben-cache")) {
            return false;
        }
        if path.parent() != Some(self.root.as_path()) {
            return true;
        }
        if self.names.contains(path)
            || path
                .file_name()
                .is_some_and(|n| is_env_config(&n.to_string_lossy()))
        {
            return true;
        }
        path.strip_prefix(&self.root)
            .is_ok_and(|rel| self.globs.iter().any(|g| g.matches_path(rel)))
    }

    fn handle(&mut self, event: &Event) -> bool {
        let replaced = matches!(
            event.kind,
            EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
        );
        if matches!(event.kind, EventKind::Create(_))
            && event
                .paths
                .iter()
                .any(|p| is_new_watched_dir(&self.root, p))
        {
            self.new_dir = true;
        }
        if replaced {
            for p in &event.paths {
                if self.watched.contains(p) {
                    self.dirty.insert(p.clone());
                }
            }
        }
        // Dropped events arrive as a path-less notice, and may have hidden any change.
        if event.need_rescan() || event.paths.is_empty() {
            return true;
        }
        !matches!(event.kind, EventKind::Access(_)) && event.paths.iter().any(|p| self.accepts(p))
    }
}

/// Watches the paths `watch_paths` names and keeps the set current as the config changes.
pub struct Watcher {
    inner: RecommendedWatcher,
    root: PathBuf,
    watched: HashMap<PathBuf, RecursiveMode>,
    /// `watch_paths` of the last config that loaded, kept while the config is broken.
    config_paths: Vec<PathBuf>,
    state: Arc<Mutex<State>>,
}

impl Watcher {
    /// `root` should be canonical so it matches the paths the OS reports.
    pub fn new(root: &Path) -> notify::Result<(Watcher, Receiver<notify::Result<Event>>)> {
        let (tx, rx) = mpsc::channel();
        let state = Arc::new(Mutex::new(State {
            root: root.to_path_buf(),
            ..State::default()
        }));
        let handler_state = Arc::clone(&state);
        let inner = notify::recommended_watcher(move |event: notify::Result<Event>| match event {
            Ok(e) => {
                let keep = handler_state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .handle(&e);
                if keep {
                    let _ = tx.send(Ok(e));
                }
            }
            // Something may have been missed, so the error also asks for a rebuild.
            Err(e) => {
                eprintln!("warning: {e}");
                let _ = tx.send(Err(e));
            }
        })?;
        let watcher = Watcher {
            inner,
            root: root.to_path_buf(),
            watched: HashMap::new(),
            config_paths: Vec::new(),
            state,
        };
        Ok((watcher, rx))
    }

    /// Brings the OS watches in line with the site. `config` is `None` when the config failed to load, in
    /// which case the previous set stays. Either way the config files are traced afresh, so every file the
    /// config reads, every include target it looked for and missed, and every `include` glob is watched.
    pub fn sync(&mut self, config: Option<&Config>, envs: &[String]) -> Synced {
        let (dirty, new_dir) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (mem::take(&mut state.dirty), mem::take(&mut state.new_dir))
        };
        if let Some(config) = config {
            self.config_paths = watch_paths(&self.root, config);
            self.state.lock().unwrap_or_else(|e| e.into_inner()).ignore = config.ignore.clone();
        } else if new_dir {
            // A broken config keeps the previous paths, but a site folder created meanwhile still needs watching.
            for dir in WATCHED_DIRS {
                let path = self.root.join(dir);
                if path.exists() && !self.config_paths.contains(&path) {
                    self.config_paths.push(path);
                }
            }
        }
        let mut changed = false;
        for path in dirty {
            if self.watched.remove(&path).is_some() {
                let _ = self.inner.unwatch(&path);
                changed = true;
            }
        }

        let mut wanted: HashMap<PathBuf, RecursiveMode> = HashMap::new();
        let mut add = |path: PathBuf, mode: RecursiveMode| {
            let slot = wanted.entry(path).or_insert(mode);
            if mode == RecursiveMode::Recursive {
                *slot = mode;
            }
        };
        let mut names = HashSet::new();
        let mut files = HashSet::new();
        // Folders that do not exist yet are noticed through the root, and picked up on the next sync.
        add(self.root.clone(), RecursiveMode::NonRecursive);
        for dir in WATCHED_DIRS {
            names.insert(self.root.join(dir));
        }
        names.insert(self.root.join("reuben.toml"));
        files.insert(self.root.join("reuben.toml"));

        for path in &self.config_paths {
            let Ok(path) = path.canonicalize() else {
                continue;
            };
            if let Ok(rel) = path.strip_prefix(&self.root)
                && let Some(first) = rel.components().next()
            {
                names.insert(self.root.join(first));
            }
            if path.is_dir() {
                add(path, RecursiveMode::Recursive);
            } else if let Some(parent) = path.parent() {
                // A file is watched through its folder, since an atomic save replaces the file itself.
                add(parent.to_path_buf(), RecursiveMode::NonRecursive);
                files.insert(path);
            }
        }

        // Reading the config files again costs little, and holds even when the load failed.
        let (_, trace) = crate::config::load_traced(&self.root, envs, false);
        for path in trace.files.iter().chain(&trace.missing) {
            let path = path.canonicalize().unwrap_or_else(|_| path.clone());
            let Ok(rel) = path.strip_prefix(&self.root) else {
                continue;
            };
            if let Some(first) = rel.components().next() {
                names.insert(self.root.join(first));
            }
            // A file is watched through its folder, or the nearest folder that exists, so it is seen appearing.
            let mut dir = path.clone();
            while dir.pop() && !dir.is_dir() && dir != self.root {}
            if let Ok(dir) = dir.canonicalize() {
                add(dir, RecursiveMode::NonRecursive);
            }
            files.insert(path);
        }

        let mut globs = Vec::new();
        for pattern in include_patterns(&trace.files) {
            if let Ok(glob) = glob::Pattern::new(&pattern) {
                globs.push(glob);
            }
            let (base, deep) = include_base(&pattern);
            if let Some(first) = base.components().next() {
                names.insert(self.root.join(first));
            }
            // A folder that is not there yet is watched through its nearest existing ancestor.
            let mut dir = self.root.join(&base);
            let exists = dir.is_dir();
            while !dir.is_dir() && dir != self.root && dir.pop() {}
            let Ok(dir) = dir.canonicalize() else {
                continue;
            };
            add(dir.clone(), include_mode(&self.root, &dir, exists, deep));
        }

        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.names = names;
            state.globs = globs;
            state.files = files;
        }

        let mut problems = Vec::new();
        let stale: Vec<PathBuf> = self
            .watched
            .keys()
            .filter(|p| !wanted.contains_key(*p))
            .cloned()
            .collect();
        for path in stale {
            let _ = self.inner.unwatch(&path);
            self.watched.remove(&path);
            changed = true;
        }
        for (path, mode) in wanted {
            if self.watched.get(&path) == Some(&mode) {
                continue;
            }
            changed = true;
            match self.inner.watch(&path, mode) {
                Ok(()) => {
                    self.watched.insert(path, mode);
                }
                Err(e) => problems.push(format!("cannot watch {}: {e}", path.display())),
            }
        }
        self.state.lock().unwrap_or_else(|e| e.into_inner()).watched =
            self.watched.keys().cloned().collect();
        Synced { problems, changed }
    }
}

/// What [`Watcher::sync`] did.
pub struct Synced {
    /// A message for each path that could not be watched.
    pub problems: Vec<String>,
    /// A watch was added or removed. Adding one can briefly drop events on some platforms (macOS restarts its
    /// event stream), so a change made meanwhile may have gone unseen.
    pub changed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use std::fs;
    use std::thread;

    #[test]
    fn debounce_collapses_bursts() {
        let (tx, rx) = mpsc::channel();
        let mut signals = debounce(rx, Duration::from_millis(150), Duration::from_secs(1), None);
        // Each burst is queued at once, so no scheduling delay can split it, and the gap between bursts is
        // far longer than the quiet period, so none can merge them.
        let sender = thread::spawn(move || {
            for _ in 0..5 {
                tx.send(Ok(Event::default())).unwrap();
            }
            thread::sleep(Duration::from_millis(1200));
            tx.send(Ok(Event::default())).unwrap();
            // Dropping `tx` ends the iterator after the final burst.
        });
        assert!(signals.next().is_some(), "first burst");
        assert!(signals.next().is_some(), "second burst");
        assert_eq!(signals.next(), None, "channel closed");
        sender.join().unwrap();
    }

    fn event_for(path: &str) -> notify::Result<Event> {
        Ok(Event::new(EventKind::Modify(ModifyKind::Any)).add_path(PathBuf::from(path)))
    }

    #[test]
    fn debounce_collects_paths() {
        let (tx, rx) = mpsc::channel();
        for p in ["/s/a", "/s/b", "/s/a"] {
            tx.send(event_for(p)).unwrap();
        }
        drop(tx);
        let mut batches = debounce(rx, Duration::from_millis(50), Duration::from_secs(1), None);
        let batch = batch_of(batches.next());
        assert_eq!(
            batch.paths,
            BTreeSet::from([PathBuf::from("/s/a"), PathBuf::from("/s/b")])
        );
        assert!(!batch.rescan);
        assert_eq!(batches.next(), None);
    }

    #[test]
    fn debounce_flags_a_rescan() {
        let (tx, rx) = mpsc::channel();
        tx.send(Err(notify::Error::generic("x"))).unwrap();
        tx.send(event_for("/s/a")).unwrap();
        drop(tx);
        let mut batches = debounce(rx, Duration::from_millis(50), Duration::from_secs(1), None);
        let batch = batch_of(batches.next());
        assert!(batch.rescan);
        assert_eq!(batch.paths, BTreeSet::from([PathBuf::from("/s/a")]));

        let (tx, rx) = mpsc::channel();
        tx.send(Ok(Event::new(EventKind::Other))).unwrap();
        drop(tx);
        let batch =
            batch_of(debounce(rx, Duration::from_millis(50), Duration::from_secs(1), None).next());
        assert!(batch.rescan);
        assert!(batch.paths.is_empty());
    }

    fn batch_of(wake: Option<Wake>) -> Batch {
        match wake {
            Some(Wake::Batch(batch)) => batch,
            other => panic!("expected a batch, got {other:?}"),
        }
    }

    #[test]
    fn debounce_reports_idle_once_after_a_batch() {
        let idle = Duration::from_millis(200);
        let (tx, rx) = mpsc::channel();
        let mut wakes = debounce(
            rx,
            Duration::from_millis(50),
            Duration::from_secs(1),
            Some(idle),
        );
        tx.send(event_for("/s/a")).unwrap();
        batch_of(wakes.next());
        let batched = Instant::now();
        assert_eq!(wakes.next(), Some(Wake::Idle));
        assert!(
            batched.elapsed() >= idle,
            "idle after {:?}",
            batched.elapsed()
        );
        // After an `Idle` the wait blocks, so the next item is the next batch however long it takes.
        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(500));
            tx.send(event_for("/s/b")).unwrap();
            tx
        });
        let batch = batch_of(wakes.next());
        assert_eq!(batch.paths, BTreeSet::from([PathBuf::from("/s/b")]));
        drop(sender.join().unwrap());
        assert_eq!(wakes.next(), None, "channel closed");
    }

    #[test]
    fn debounce_never_reports_idle_during_a_steady_stream() {
        let (tx, rx) = mpsc::channel();
        let mut wakes = debounce(
            rx,
            Duration::from_millis(50),
            Duration::from_secs(1),
            Some(Duration::from_millis(400)),
        );
        // The sender keeps `tx` alive after its last event, so the stream's end is a quiet channel, not a closed one.
        let sender = thread::spawn(move || {
            let started = Instant::now();
            while started.elapsed() < Duration::from_millis(1500) {
                tx.send(Ok(Event::default())).unwrap();
                thread::sleep(Duration::from_millis(100));
            }
            (tx, Instant::now())
        });
        let mut batches = 0;
        let idle_at = loop {
            match wakes.next() {
                Some(Wake::Batch(_)) => batches += 1,
                Some(Wake::Idle) => break Instant::now(),
                None => panic!("channel closed"),
            }
        };
        let (tx, ended) = sender.join().unwrap();
        assert!(idle_at >= ended, "idle before the stream ended");
        assert!(batches >= 2, "{batches} batches");
        drop(tx);
        assert_eq!(wakes.next(), None, "channel closed");
    }

    #[test]
    fn debounce_without_idle_never_reports_idle() {
        let (tx, rx) = mpsc::channel();
        let mut wakes = debounce(rx, Duration::from_millis(50), Duration::from_secs(1), None);
        tx.send(event_for("/s/a")).unwrap();
        batch_of(wakes.next());
        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(400));
            tx.send(event_for("/s/b")).unwrap();
        });
        let batch = batch_of(wakes.next());
        assert_eq!(batch.paths, BTreeSet::from([PathBuf::from("/s/b")]));
        sender.join().unwrap();
        assert_eq!(wakes.next(), None, "channel closed");
    }

    #[test]
    fn debounce_signals_during_a_steady_stream() {
        let (tx, rx) = mpsc::channel();
        let mut signals = debounce(
            rx,
            Duration::from_millis(150),
            Duration::from_millis(500),
            None,
        );
        let started = Instant::now();
        let sender = thread::spawn(move || {
            while started.elapsed() < Duration::from_secs(4)
                && tx.send(Ok(Event::default())).is_ok()
            {
                thread::sleep(Duration::from_millis(20));
            }
        });
        assert!(signals.next().is_some());
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "no signal until the stream stopped: {:?}",
            started.elapsed()
        );
        drop(signals);
        sender.join().unwrap();
    }

    #[test]
    fn new_watched_dir_is_recognised() {
        let root = Path::new("/site");
        assert!(is_new_watched_dir(root, &root.join("modules")));
        assert!(is_new_watched_dir(root, &root.join("includes")));
        assert!(!is_new_watched_dir(root, &root.join("other")));
        assert!(!is_new_watched_dir(root, &root.join("content/x")));
        assert!(!is_new_watched_dir(root, &root.join("content/modules")));
    }

    #[test]
    fn sync_with_a_broken_config_watches_a_site_folder_created_since() {
        let tmp = TempDir::new().unwrap();
        tmp.child("content").create_dir_all().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let cfg = config::load(&root, &[]).unwrap();
        let (mut watcher, _events) = Watcher::new(&root).unwrap();
        watcher.sync(Some(&cfg), &[]);
        tmp.child("modules").create_dir_all().unwrap();
        // The create event arrives on the watcher's own thread whenever it comes, so wait for it and take it back,
        // rather than race it: without the signal, a sync with a broken config keeps the previous watches.
        let started = std::time::Instant::now();
        while !mem::take(&mut watcher.state.lock().unwrap().new_dir)
            && started.elapsed() < Duration::from_secs(5)
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!watcher.sync(None, &[]).changed, "no new folder signalled");
        watcher.state.lock().unwrap().new_dir = true;
        let synced = watcher.sync(None, &[]);
        assert!(synced.changed, "new modules folder");
        assert!(watcher.watched.contains_key(&root.join("modules")));
    }

    #[test]
    fn sync_reports_whether_the_watches_changed() {
        let tmp = TempDir::new().unwrap();
        tmp.child("content").create_dir_all().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let cfg = config::load(&root, &[]).unwrap();
        let (mut watcher, _events) = Watcher::new(&root).unwrap();
        assert!(watcher.sync(Some(&cfg), &[]).changed, "first sync");
        assert!(!watcher.sync(Some(&cfg), &[]).changed, "nothing new");
        tmp.child("data").create_dir_all().unwrap();
        let synced = watcher.sync(Some(&cfg), &[]);
        assert!(synced.changed, "new data folder");
        assert!(synced.problems.is_empty(), "{:?}", synced.problems);
    }

    #[test]
    fn watch_paths_include_theme_and_config() {
        let tmp = TempDir::new().unwrap();
        tmp.child("reuben.toml")
            .write_str("theme = \"themes/x\"\ninclude = [\"conf/*.toml\"]\n")
            .unwrap();
        tmp.child("reuben.prod.toml").write_str("").unwrap();
        tmp.child("conf/extra.toml")
            .write_str("title = \"t\"\n")
            .unwrap();
        tmp.child("themes/x/layouts").create_dir_all().unwrap();
        tmp.child("content").create_dir_all().unwrap();
        tmp.child("includes").create_dir_all().unwrap();
        tmp.child("modules").create_dir_all().unwrap();
        tmp.child("layouts").create_dir_all().unwrap();
        let cfg = config::load(tmp.path(), &[]).unwrap();
        let paths = watch_paths(tmp.path(), &cfg);
        for want in [
            "content",
            "includes",
            "modules",
            "layouts",
            "themes/x",
            "reuben.toml",
            "reuben.prod.toml",
            "conf/extra.toml",
        ] {
            assert!(paths.contains(&tmp.path().join(want)), "missing {want}");
        }
        assert!(!paths.contains(&tmp.path().join("data")));
        assert!(!paths.contains(&tmp.path().join("static")));
    }

    #[test]
    fn every_file_the_config_reads_is_watched_through_its_folder() {
        let tmp = TempDir::new().unwrap();
        tmp.child("reuben.toml")
            .write_str("[params]\nm = { include = \"menus/m.toml\" }\n")
            .unwrap();
        // An empty file sets no key, so only the trace names it.
        tmp.child("menus/m.toml").write_str("").unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let cfg = config::load(&root, &[]).unwrap();
        assert!(watch_paths(&root, &cfg).contains(&root.join("menus/m.toml")));
        let (mut watcher, _events) = Watcher::new(&root).unwrap();
        watcher.sync(Some(&cfg), &[]);
        assert!(watcher.watched.contains_key(&root.join("menus")));
        let state = watcher.state.lock().unwrap();
        assert!(state.accepts(&root.join("menus/m.toml")));
        assert!(state.accepts(&root.join("menus")));
    }

    #[test]
    fn a_broken_config_watches_what_it_watched_and_the_targets_it_missed() {
        let tmp = TempDir::new().unwrap();
        tmp.child("content").create_dir_all().unwrap();
        tmp.child("reuben.toml").write_str("").unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let cfg = config::load(&root, &[]).unwrap();
        let (mut watcher, _events) = Watcher::new(&root).unwrap();
        watcher.sync(Some(&cfg), &[]);
        tmp.child("reuben.toml")
            .write_str("[params]\nm = { include = \"later/deep/m.toml\" }\n")
            .unwrap();
        assert!(config::load(&root, &[]).is_err());
        watcher.sync(None, &[]);
        assert!(watcher.watched.contains_key(&root.join("content")));
        let state = watcher.state.lock().unwrap();
        // The missing folder is seen appearing at the root, and its file once the folder is watched.
        assert!(state.accepts(&root.join("later")));
        assert!(state.files.contains(&root.join("later/deep/m.toml")));
    }

    #[test]
    fn the_globs_of_glob_included_files_and_every_environment_are_watched() {
        let tmp = TempDir::new().unwrap();
        tmp.child("reuben.toml")
            .write_str("include = [\"conf/*.toml\"]\n[params]\nm = { include = \"m.toml\" }\n")
            .unwrap();
        tmp.child("conf/1.toml")
            .write_str("include = [\"deeper/*.toml\"]\n")
            .unwrap();
        tmp.child("m.toml")
            .write_str("include = [\"menus/*.toml\"]\n")
            .unwrap();
        tmp.child("reuben.a.toml").write_str("").unwrap();
        tmp.child("reuben.b.toml")
            .write_str("include = [\"bee/*.toml\"]\n")
            .unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let envs = ["a".to_string(), "b".to_string()];
        let cfg = config::load(&root, &envs).unwrap();
        let (mut watcher, _events) = Watcher::new(&root).unwrap();
        watcher.sync(Some(&cfg), &envs);
        let state = watcher.state.lock().unwrap();
        for new in [
            "deeper/x.toml",
            "bee/x.toml",
            "menus/x.toml",
            "deeper",
            "bee",
            "menus",
        ] {
            assert!(state.accepts(&root.join(new)), "{new}");
        }
    }

    #[test]
    fn include_base_is_the_literal_folder() {
        assert_eq!(include_base("conf/*.toml"), (PathBuf::from("conf"), false));
        assert_eq!(include_base("*.toml"), (PathBuf::new(), false));
        assert_eq!(include_base("a/b/**/x.toml"), (PathBuf::from("a/b"), true));
        assert_eq!(include_base("a/b.toml"), (PathBuf::from("a"), false));
    }

    #[test]
    fn include_patterns_survive_a_broken_config() {
        let tmp = TempDir::new().unwrap();
        tmp.child("reuben.toml")
            .write_str("bogus_key = 1\ninclude = [\"a/*.toml\"]\n")
            .unwrap();
        tmp.child("reuben.prod.toml")
            .write_str("include = [\"b/*.toml\"]\n")
            .unwrap();
        let (_, prod) = config::load_traced(tmp.path(), &["prod".into()], false);
        assert_eq!(include_patterns(&prod.files), ["a/*.toml", "b/*.toml"]);
        let (_, base) = config::load_traced(tmp.path(), &[], false);
        assert!(include_patterns(&base.files).len() == 1);
    }

    #[test]
    fn the_cache_folder_never_triggers_a_rebuild() {
        let mut state = State {
            root: PathBuf::from("/site"),
            ..State::default()
        };
        for p in [
            "/site/.reuben-cache/state",
            "/site/.reuben-cache/state.tmp-1-2",
        ] {
            let e = Event::new(EventKind::Modify(ModifyKind::Any)).add_path(PathBuf::from(p));
            assert!(!state.handle(&e), "{p}");
        }
    }

    #[test]
    fn rescan_and_pathless_events_rebuild() {
        let mut state = State {
            root: PathBuf::from("/site"),
            ..State::default()
        };
        let rescan = Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan);
        assert!(state.handle(&rescan));
        assert!(state.handle(&Event::new(EventKind::Other)));
        let access = Event::new(EventKind::Access(notify::event::AccessKind::Any))
            .add_path(PathBuf::from("/site/content/a.md"));
        assert!(!state.handle(&access));
    }

    #[test]
    fn root_and_ancestors_are_never_watched_recursively() {
        let root = Path::new("/a/b/site");
        let deep = |dir: &str| include_mode(root, Path::new(dir), true, true);
        assert_eq!(deep("/a/b/site"), RecursiveMode::NonRecursive);
        assert_eq!(deep("/a/b"), RecursiveMode::NonRecursive);
        assert_eq!(deep("/"), RecursiveMode::NonRecursive);
        assert_eq!(deep("/a/b/site/conf"), RecursiveMode::Recursive);
        assert_eq!(deep("/a/b/other"), RecursiveMode::Recursive);
        assert_eq!(
            include_mode(root, Path::new("/a/b/site/conf"), false, true),
            RecursiveMode::NonRecursive
        );
    }

    #[test]
    fn editor_temp_files_and_ignored_paths_never_wake_serve() {
        let root = PathBuf::from("/site");
        let mut state = State {
            root: root.clone(),
            ..State::default()
        };
        for noise in [
            "static/report.tmp",
            "static/.#a.css",
            "static/.goutputstream-X1",
            "static/a.css.kate-swp",
            "static/a.tmp",
            "static/.a.css.swx",
        ] {
            assert!(!state.accepts(&root.join(noise)), "{noise}");
        }
        // A dot file outside content/ is a site file now, so its edit rebuilds.
        assert!(state.accepts(&root.join("static/.htaccess")));
        state.ignore = Ignore::new(&["static/private".to_string()]).unwrap();
        assert!(!state.accepts(&root.join("static/private/x.txt")));
        assert!(
            state.accepts(&root.join("content/.x.md")),
            "the default no longer applies"
        );
        // A file an include glob matches counts too, since a clean build reads it.
        state.globs = vec![glob::Pattern::new("static/private/*.toml").unwrap()];
        assert!(state.accepts(&root.join("static/private/new.toml")));
        // A config file watched by name counts even when `ignore` matches it.
        state.files.insert(root.join("static/private/conf.toml"));
        assert!(state.accepts(&root.join("static/private/conf.toml")));
    }

    #[test]
    fn a_synced_config_sets_the_ignore_the_watcher_uses() {
        let tmp = TempDir::new().unwrap();
        tmp.child("reuben.toml")
            .write_str("ignore = [\"content/wip\"]\n")
            .unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let cfg = config::load(&root, &[]).unwrap();
        let (mut watcher, _events) = Watcher::new(&root).unwrap();
        watcher.sync(Some(&cfg), &[]);
        // A broken config keeps the last good one.
        watcher.sync(None, &[]);
        let state = watcher.state.lock().unwrap();
        assert!(!state.accepts(&root.join("content/wip/a.md")));
        assert!(state.accepts(&root.join("content/.a.md")));
    }

    #[test]
    fn state_ignores_editor_noise() {
        let root = PathBuf::from("/site");
        let state = State {
            root: root.clone(),
            ..State::default()
        };
        assert!(!state.accepts(&root.join("content/.index.md.swp")));
        assert!(!state.accepts(&root.join("content/index.md~")));
        assert!(!state.accepts(&root.join("content/.hidden")));
        assert!(state.accepts(&root.join("content/index.md")));
    }

    /// Prints the gaps between the events of one editor save, for choosing the quiet period.
    /// Run it on an otherwise idle machine: `cargo test -p reuben-core --lib measure_save_event_gaps -- --ignored --nocapture`.
    #[test]
    #[ignore = "a timing measurement, run by hand"]
    fn measure_save_event_gaps() {
        const SAVES: usize = 30;
        let tmp = TempDir::new().unwrap();
        tmp.child("content/a.md").write_str("# A\n").unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let cfg = config::load(&root, &[]).unwrap();
        let (mut watcher, events) = Watcher::new(&root).unwrap();
        watcher.sync(Some(&cfg), &[]);
        let page = root.join("content/a.md");

        type Save = fn(&Path);
        let styles: [(&str, Save); 4] = [
            ("write in place", |page| {
                fs::write(page, "# A\nedit\n").unwrap();
            }),
            ("temp file then rename", |page| {
                let temp = page.with_file_name(".a.md.tmp");
                fs::write(&temp, "# A\nedit\n").unwrap();
                fs::File::open(&temp).unwrap().sync_all().unwrap();
                fs::rename(&temp, page).unwrap();
            }),
            ("remove then create", |page| {
                fs::remove_file(page).unwrap();
                fs::write(page, "# A\nedit\n").unwrap();
            }),
            ("backup then write in place", |page| {
                let backup = page.with_file_name("a.md~");
                fs::write(&backup, "# A\n").unwrap();
                fs::File::open(&backup).unwrap().sync_all().unwrap();
                fs::write(page, "# A\nedit\n").unwrap();
            }),
        ];

        let mut longest = Duration::ZERO;
        for (name, save) in styles {
            let mut gaps_ms: Vec<f64> = Vec::new();
            let mut late = 0usize;
            for _ in 0..SAVES {
                // Events still arriving from the previous save.
                while events.try_recv().is_ok() {
                    late += 1;
                }
                save(&page);
                let window_end = Instant::now() + Duration::from_millis(250);
                let mut arrivals = Vec::new();
                while let Some(left) = window_end.checked_duration_since(Instant::now()) {
                    match events.recv_timeout(left) {
                        Ok(_) => arrivals.push(Instant::now()),
                        Err(_) => break,
                    }
                }
                assert!(!arrivals.is_empty(), "{name}: a save produced no event");
                for pair in arrivals.windows(2) {
                    let gap = pair[1] - pair[0];
                    longest = longest.max(gap);
                    gaps_ms.push(gap.as_secs_f64() * 1000.0);
                }
                thread::sleep(Duration::from_millis(50));
            }
            gaps_ms.sort_by(f64::total_cmp);
            let (median, p99, max) = match gaps_ms.len() {
                0 => (0.0, 0.0, 0.0),
                n => (
                    gaps_ms[n / 2],
                    gaps_ms[((n * 99).div_ceil(100)).saturating_sub(1).min(n - 1)],
                    gaps_ms[n - 1],
                ),
            };
            println!(
                "{name}: {} gaps, median {median:.3} ms, p99 {p99:.3} ms, max {max:.3} ms, {late} late events",
                gaps_ms.len()
            );
            if late > 0 {
                println!(
                    "{name}: events arrived after the 250 ms window, so its gaps may exceed the window and the cap applies"
                );
            }
        }

        println!(
            "longest gap {:.3} ms, so the quiet period is {} ms",
            longest.as_secs_f64() * 1000.0,
            quiet_for(longest).as_millis()
        );
    }

    /// The quiet period is twice the longest gap, at least 40 ms (the incremental change detection
    /// distrusts files modified within 20 ms of a rebuild), rounded up to 10 ms and capped at 150 ms.
    fn quiet_for(longest: Duration) -> Duration {
        let doubled_ms = (longest.as_nanos() * 2).div_ceil(1_000_000);
        let quiet_ms = doubled_ms.max(40).div_ceil(10) * 10;
        Duration::from_millis(quiet_ms.min(150) as u64)
    }

    #[test]
    fn quiet_period_rule() {
        let ms = Duration::from_millis;
        assert_eq!(quiet_for(Duration::ZERO), ms(40));
        assert_eq!(quiet_for(ms(20)), ms(40));
        assert_eq!(quiet_for(ms(21)), ms(50));
        assert_eq!(quiet_for(ms(74)), ms(150));
        assert_eq!(quiet_for(Duration::from_secs(1)), ms(150));
    }
}
