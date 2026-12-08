//! Last-modified dates for sitemap entries: the last commit that touched a source, else its file time.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

/// The UTC date of each source's last commit when the index tracks it, otherwise of its modification time.
///
/// A tracked file edited since its last commit still gets the commit date, and one that was never committed gets its file time.
/// Reuben never reads working-tree content through git (no `status`, no diff) and never fetches, so filters, remotes and other repository config can't run commands.
/// A source with neither a commit nor a file time is absent. Git problems of any kind fall back to modification times.
pub fn source_dates(root: &Path, sources: &[&Path]) -> HashMap<PathBuf, Date> {
    dates_from(GitState::read(root).as_ref(), sources)
}

fn dates_from(git: Option<&GitState>, sources: &[&Path]) -> HashMap<PathBuf, Date> {
    let mut dates = HashMap::new();
    for &source in sources {
        let committed = git.and_then(|g| g.committed(source));
        if let Some(date) = committed.or_else(|| mtime_date(source)) {
            dates.insert(source.to_path_buf(), date);
        }
    }
    dates
}

/// The git state [`source_dates`] reads, kept between the rebuilds of a session while the repository's state stays
/// the same.
///
/// Commit times depend only on the commit `HEAD` names, and the tracked set only on the index, so the state is read
/// again only when one of those may have changed: the text of `HEAD` or of the ref it names (loose, in the worktree's
/// and the common git folder), the size or time of `packed-refs`, of the index or of a reftable repository's
/// `reftable/tables.list` (in either git folder), which every ref update rewrites, or which folders from the site up
/// hold a `.git`, which a `git init` or a new worktree changes. A file time too recent to vouch for its content, or a
/// change while the state was being read, reads it again next time. When `GIT_DIR` or a variable like it is set the
/// state is read every time, since it can point anywhere. Edits to the sources themselves need nothing: a tracked file
/// keeps its commit date, and an untracked one's file time is read on every call.
#[derive(Default)]
pub(crate) struct GitCache {
    kept: std::sync::Mutex<Option<Kept>>,
    /// How many times the state was read from git, for tests.
    #[cfg(test)]
    pub(crate) reads: std::sync::atomic::AtomicUsize,
    /// Makes the next read behave as if `git` failed, for tests.
    #[cfg(test)]
    pub(crate) fail_next: std::sync::atomic::AtomicBool,
}

struct Kept {
    key: Key,
    /// The repository's folders, when the site is in one.
    dirs: Option<GitDirs>,
    state: Option<GitState>,
    /// Read again next time, whatever the key says.
    stale: bool,
}

/// The worktree's git folder and the common one, which differ in a linked worktree.
#[derive(Clone, PartialEq, Eq)]
struct GitDirs {
    git_dir: PathBuf,
    common_dir: PathBuf,
}

/// What a commit, a checkout, `git add` or `git init` changes.
#[derive(PartialEq, Eq)]
struct Key {
    /// Whether each folder from the site's root up holds a `.git`.
    chain: Vec<bool>,
    head: Option<Vec<u8>>,
    /// The ref `HEAD` names, as a loose file in the worktree's and the common git folder.
    refs: Vec<Option<Vec<u8>>>,
    /// `packed-refs`, the index and the reftable list in each git folder: size and time.
    stats: Vec<Option<(u64, Option<SystemTime>)>>,
    /// The files in `refs/replace` of the common git folder, by name: size and time.
    replace: Vec<(std::ffi::OsString, (u64, Option<SystemTime>))>,
}

/// Variables that move the repository or its index somewhere a key can't follow.
const GIT_ENV: [&str; 5] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
];

impl GitCache {
    /// [`source_dates`], reading the git state only when it may have changed since the last call.
    pub(crate) fn source_dates(&self, root: &Path, sources: &[&Path]) -> HashMap<PathBuf, Date> {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let uncached = GIT_ENV.iter().any(|v| std::env::var_os(v).is_some());
        let dirs = kept.as_ref().and_then(|k| k.dirs.clone());
        let before = key(root, dirs.as_ref());
        let fresh = kept
            .as_ref()
            .is_some_and(|k| !uncached && !k.stale && k.key == before);
        if !fresh {
            #[cfg(test)]
            self.reads
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let started = SystemTime::now();
            let (state, dirs) = GitState::read_with_dirs(root);
            #[cfg(test)]
            let state = if self
                .fail_next
                .swap(false, std::sync::atomic::Ordering::Relaxed)
            {
                None
            } else {
                state
            };
            let after = key(root, dirs.as_ref());
            let now = SystemTime::now();
            let racy = after
                .stats
                .iter()
                .flatten()
                .chain(after.replace.iter().map(|(_, s)| s))
                .any(|(_, modified)| crate::incremental::changes::racy(*modified, started, now));
            *kept = Some(Kept {
                // A read that failed in a repository with commits is read again, since nothing in the key says why it
                // failed. One with no commit yet has nothing to read, and its first commit changes the key.
                // A repository whose `git log` keeps failing reads git on every rebuild; dates fall back to file times.
                stale: racy
                    || after != before
                    || (dirs.is_some() && state.is_none() && GitState::has_commit(root)),
                key: after,
                dirs,
                state,
            });
        }
        let state = kept.as_ref().and_then(|k| k.state.as_ref());
        dates_from(state, sources)
    }
}

/// The key of the repository at `dirs`, or of no repository, for the site at `root`.
fn key(root: &Path, dirs: Option<&GitDirs>) -> Key {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let chain = root
        .ancestors()
        .map(|dir| std::fs::symlink_metadata(dir.join(".git")).is_ok())
        .collect();
    let Some(dirs) = dirs else {
        return Key {
            chain,
            head: None,
            refs: Vec::new(),
            stats: Vec::new(),
            replace: Vec::new(),
        };
    };
    let head = std::fs::read(dirs.git_dir.join("HEAD")).ok();
    let named = head
        .as_deref()
        .and_then(|h| h.strip_prefix(b"ref: "))
        .and_then(|r| std::str::from_utf8(r).ok())
        .map(|r| r.trim_end().to_string());
    let refs = match &named {
        Some(name) => [&dirs.git_dir, &dirs.common_dir]
            .iter()
            .map(|dir| std::fs::read(dir.join(name)).ok())
            .collect(),
        None => Vec::new(),
    };
    let stat = |path: PathBuf| {
        std::fs::metadata(path)
            .ok()
            .map(|m| (m.len(), m.modified().ok()))
    };
    let replace_dir = dirs.common_dir.join("refs/replace");
    let mut replace: Vec<_> = std::fs::read_dir(&replace_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((e.file_name(), (m.len(), m.modified().ok())))
        })
        .collect();
    replace.sort();
    Key {
        chain,
        head,
        refs,
        replace,
        stats: vec![
            // Replacement objects, grafts and a shallow clone's cut-off all rewrite history as `git log` sees it.
            stat(dirs.common_dir.join("shallow")),
            stat(dirs.common_dir.join("info/grafts")),
            stat(replace_dir),
            stat(dirs.common_dir.join("packed-refs")),
            stat(dirs.git_dir.join("index")),
            // A reftable repository keeps every ref there, and `HEAD` never changes.
            stat(dirs.common_dir.join("reftable/tables.list")),
            stat(dirs.git_dir.join("reftable/tables.list")),
        ],
    }
}

struct GitState {
    top: PathBuf,
    commit_times: HashMap<String, i64>,
    tracked: HashSet<String>,
}

impl GitState {
    fn read(root: &Path) -> Option<GitState> {
        Self::read_with_dirs(root).0
    }

    /// The state, and the repository's git folders, which a repository with no commit yet has without a state.
    fn read_with_dirs(root: &Path) -> (Option<GitState>, Option<GitDirs>) {
        match Self::dirs(root) {
            Some((top, dirs)) => (Self::read_at(root, top), Some(dirs)),
            None => (None, None),
        }
    }

    /// Whether `HEAD` names a commit, which a repository just made doesn't have.
    fn has_commit(root: &Path) -> bool {
        git(root, &["rev-parse", "--verify", "-q", "HEAD"]).is_some()
    }

    fn read_at(root: &Path, top: PathBuf) -> Option<GitState> {
        let top = top.canonicalize().ok()?;
        let log = git(
            root,
            &[
                "log",
                "--format=%x01%ct",
                "--name-only",
                "--no-renames",
                "-z",
                "--",
                ".",
            ],
        )?;
        let tracked = git(root, &["ls-files", "-z", "--full-name"])?;
        Some(GitState {
            top,
            commit_times: parse_log(&log),
            tracked: parse_tracked(&tracked),
        })
    }

    /// The repository's top folder and git folders, when the site is in one.
    fn dirs(root: &Path) -> Option<(PathBuf, GitDirs)> {
        let out = git(
            root,
            &[
                "rev-parse",
                "--show-toplevel",
                "--absolute-git-dir",
                "--git-common-dir",
            ],
        )?;
        let out = String::from_utf8(out).ok()?;
        let mut lines = out.lines();
        let top = PathBuf::from(lines.next()?);
        let git_dir = PathBuf::from(lines.next()?);
        // Relative to the folder git ran in when it isn't absolute.
        let common_dir = root.join(lines.next()?);
        let dirs = GitDirs {
            git_dir,
            common_dir,
        };
        Some((top, dirs))
    }

    fn committed(&self, source: &Path) -> Option<Date> {
        let rel = source.canonicalize().ok()?;
        let rel = rel.strip_prefix(&self.top).ok()?;
        let key = rel
            .components()
            .map(|c| c.as_os_str().to_str())
            .collect::<Option<Vec<_>>>()?
            .join("/");
        if !self.tracked.contains(&key) {
            return None;
        }
        let time = *self.commit_times.get(&key)?;
        Timestamp::from_second(time)
            .ok()
            .map(|t| t.to_zoned(TimeZone::UTC).date())
    }
}

fn git(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "-c",
            "log.showSignature=false",
            "-c",
            "core.quotepath=false",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "diff.relative=false",
            // A shipped `.git/` can claim to be a partial clone, and fetching a missing object runs its `core.sshCommand`.
            "-c",
            "protocol.allow=never",
        ])
        .args(args)
        // Empty allows no transport and outranks every config layer, unlike `protocol.allow`.
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

/// Each commit is a `\x01<commit time>` header followed by its NUL-separated paths; commits are newest first, so the first time seen for a path wins.
fn parse_log(out: &[u8]) -> HashMap<String, i64> {
    let mut times = HashMap::new();
    let mut current = None;
    for token in out.split(|&b| b == 0) {
        if let Some(header) = token.strip_prefix(b"\x01") {
            let (time, rest) = match header.iter().position(|&b| b == b'\n') {
                Some(i) => (&header[..i], &header[i + 1..]),
                None => (header, &header[header.len()..]),
            };
            current = std::str::from_utf8(time)
                .ok()
                .and_then(|t| t.parse::<i64>().ok());
            if let Some(time) = current
                && let Ok(path) = std::str::from_utf8(rest)
                && !path.is_empty()
            {
                times.entry(path.to_string()).or_insert(time);
            }
            continue;
        }
        let path = token.strip_prefix(b"\n").unwrap_or(token);
        if let Some(time) = current
            && !path.is_empty()
            && let Ok(path) = std::str::from_utf8(path)
        {
            times.entry(path.to_string()).or_insert(time);
        }
    }
    times
}

fn parse_tracked(out: &[u8]) -> HashSet<String> {
    out.split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .filter_map(|p| std::str::from_utf8(p).ok())
        .map(str::to_string)
        .collect()
}

fn mtime_date(path: &Path) -> Option<Date> {
    let modified: SystemTime = std::fs::metadata(path).ok()?.modified().ok()?;
    let timestamp = Timestamp::try_from(modified).ok()?;
    Some(timestamp.to_zoned(TimeZone::UTC).date())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    use assert_fs::TempDir;
    use jiff::civil::date;

    use super::{mtime_date, parse_log, source_dates};

    fn git_available() -> bool {
        let ok = Command::new("git")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
        if !ok {
            eprintln!("skipping: git is not available");
        }
        ok
    }

    fn run_git(dir: &Path, args: &[&str], commit_date: Option<&str>) {
        let mut cmd = Command::new("git");
        cmd.arg("-C")
            .arg(dir)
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
        if let Some(d) = commit_date {
            cmd.env("GIT_COMMITTER_DATE", d).env("GIT_AUTHOR_DATE", d);
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    fn commit_all(dir: &Path, when: &str) {
        run_git(dir, &["add", "."], None);
        run_git(dir, &["commit", "-q", "-m", "c"], Some(when));
    }

    fn one(root: &Path, source: &Path) -> Option<jiff::civil::Date> {
        source_dates(root, &[source]).get(source).copied()
    }

    #[test]
    fn lastmod_from_commit() {
        if !git_available() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("content/a.md");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "x").unwrap();
        run_git(tmp.path(), &["init", "-q"], None);
        commit_all(tmp.path(), "2024-03-05T12:00:00Z");
        assert_eq!(one(tmp.path(), &file), Some(date(2024, 3, 5)));
    }

    #[test]
    fn lastmod_uses_newest_commit() {
        if !git_available() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("a.md");
        fs::write(&file, "x").unwrap();
        run_git(tmp.path(), &["init", "-q"], None);
        commit_all(tmp.path(), "2024-03-05T12:00:00Z");
        fs::write(&file, "y").unwrap();
        commit_all(tmp.path(), "2024-06-07T23:30:00Z");
        assert_eq!(one(tmp.path(), &file), Some(date(2024, 6, 7)));
    }

    #[test]
    fn lastmod_modified_keeps_commit_date() {
        if !git_available() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("a.md");
        fs::write(&file, "x").unwrap();
        run_git(tmp.path(), &["init", "-q"], None);
        commit_all(tmp.path(), "2024-03-05T12:00:00Z");
        fs::write(&file, "edited").unwrap();
        // `git status` would be needed to notice the edit, and it can run repository-configured filters.
        assert_eq!(one(tmp.path(), &file), Some(date(2024, 3, 5)));
    }

    #[test]
    fn lastmod_added_never_committed_uses_mtime() {
        if !git_available() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let first = tmp.path().join("first.md");
        fs::write(&first, "x").unwrap();
        run_git(tmp.path(), &["init", "-q"], None);
        commit_all(tmp.path(), "2024-03-05T12:00:00Z");
        let added = tmp.path().join("added.md");
        fs::write(&added, "y").unwrap();
        run_git(tmp.path(), &["add", "added.md"], None);
        assert_eq!(one(tmp.path(), &added), mtime_date(&added));
    }

    #[test]
    fn lastmod_untracked_uses_mtime() {
        if !git_available() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        run_git(tmp.path(), &["init", "-q"], None);
        let file = tmp.path().join("a.md");
        fs::write(&file, "x").unwrap();
        assert_eq!(one(tmp.path(), &file), mtime_date(&file));
        assert!(one(tmp.path(), &file).is_some());
    }

    #[test]
    fn lastmod_no_git_uses_mtime() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("a.md");
        fs::write(&file, "x").unwrap();
        assert_eq!(one(tmp.path(), &file), mtime_date(&file));
        assert!(one(tmp.path(), &file).is_some());
    }

    #[test]
    fn lastmod_missing_source_is_absent() {
        let tmp = TempDir::new().unwrap();
        assert_eq!(one(tmp.path(), &tmp.path().join("gone.md")), None);
    }

    #[test]
    fn lastmod_site_in_repo_subfolder() {
        if !git_available() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let site = tmp.path().join("docs/site");
        let file = site.join("content/a.md");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "x").unwrap();
        let other = tmp.path().join("other.md");
        fs::write(&other, "x").unwrap();
        run_git(tmp.path(), &["init", "-q"], None);
        commit_all(tmp.path(), "2023-01-02T12:00:00Z");
        assert_eq!(one(&site, &file), Some(date(2023, 1, 2)));
    }

    #[test]
    fn lastmod_site_in_repo_subfolder_ignores_diff_relative() {
        if !git_available() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let site = tmp.path().join("docs/site");
        let file = site.join("content/a.md");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "x").unwrap();
        run_git(tmp.path(), &["init", "-q"], None);
        commit_all(tmp.path(), "2023-01-02T12:00:00Z");
        run_git(tmp.path(), &["config", "diff.relative", "true"], None);
        assert_eq!(one(&site, &file), Some(date(2023, 1, 2)));
    }

    #[test]
    fn lastmod_handles_unusual_file_names() {
        if !git_available() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("caf\u{e9} \"q\".md");
        fs::write(&file, "x").unwrap();
        run_git(tmp.path(), &["init", "-q"], None);
        commit_all(tmp.path(), "2022-05-06T12:00:00Z");
        assert_eq!(one(tmp.path(), &file), Some(date(2022, 5, 6)));
    }

    #[test]
    fn parse_log_skips_commits_without_files() {
        let out = b"\x011700000000\0\x011600000000\0\nf.md\0d/g.md\0\x011500000000\0\ng.md\0";
        let map = parse_log(out);
        assert_eq!(map.len(), 3, "{map:?}");
        assert_eq!(map["f.md"], 1_600_000_000);
        assert_eq!(map["d/g.md"], 1_600_000_000);
        assert_eq!(map["g.md"], 1_500_000_000);
    }

    #[cfg(unix)]
    #[test]
    fn lastmod_ignores_repository_fsmonitor() {
        use std::os::unix::fs::PermissionsExt;

        if !git_available() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        let file = repo.join("a.md");
        fs::write(&file, "x").unwrap();
        run_git(&repo, &["init", "-q"], None);
        commit_all(&repo, "2024-03-05T12:00:00Z");
        let marker = tmp.path().join("ran");
        let script = tmp.path().join("hook.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        run_git(
            &repo,
            &["config", "core.fsmonitor", script.to_str().unwrap()],
            None,
        );
        assert_eq!(one(&repo, &file), Some(date(2024, 3, 5)));
        assert!(!marker.exists(), "repository config ran a command");
    }

    #[cfg(unix)]
    #[test]
    fn lastmod_never_lazy_fetches_missing_objects() {
        use std::os::unix::fs::PermissionsExt;

        if !git_available() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("repo");
        let file = repo.join("content/a.md");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "x").unwrap();
        run_git(&repo, &["init", "-q"], None);
        commit_all(&repo, "2024-03-05T12:00:00Z");
        let old_tree = git_output(&repo, &["rev-parse", "HEAD:content"]);
        fs::write(&file, "y").unwrap();
        commit_all(&repo, "2024-06-07T12:00:00Z");
        let (dir, name) = old_tree.split_at(2);
        fs::remove_file(repo.join(".git/objects").join(dir).join(name)).unwrap();

        let marker = tmp.path().join("ran");
        let script = tmp.path().join("ssh.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\ntouch '{}'\nexit 1\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        for (key, value) in [
            ("core.repositoryformatversion", "1"),
            ("extensions.partialClone", "origin"),
            ("remote.origin.url", "ssh://git@example.invalid/repo.git"),
            ("remote.origin.promisor", "true"),
            // A per-protocol key outranks `protocol.allow`.
            ("protocol.ssh.allow", "always"),
            ("core.sshCommand", script.to_str().unwrap()),
        ] {
            run_git(&repo, &["config", key, value], None);
        }
        let _ = source_dates(&repo, &[file.as_path()]);
        assert!(!marker.exists(), "a lazy fetch ran core.sshCommand");
    }

    fn git_output(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    #[test]
    fn lastmod_rename_committed_and_uncommitted() {
        if !git_available() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let old = tmp.path().join("old.md");
        fs::write(&old, "some longer content so the rename is detected\n").unwrap();
        run_git(tmp.path(), &["init", "-q"], None);
        commit_all(tmp.path(), "2024-03-05T12:00:00Z");
        run_git(tmp.path(), &["mv", "old.md", "new.md"], None);
        let new = tmp.path().join("new.md");
        assert_eq!(one(tmp.path(), &new), mtime_date(&new));
        run_git(
            tmp.path(),
            &["commit", "-q", "-m", "mv"],
            Some("2025-01-02T12:00:00Z"),
        );
        assert_eq!(one(tmp.path(), &new), Some(date(2025, 1, 2)));
    }

    #[test]
    fn lastmod_staged_edit_keeps_commit_date() {
        if !git_available() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("a.md");
        fs::write(&file, "x").unwrap();
        run_git(tmp.path(), &["init", "-q"], None);
        commit_all(tmp.path(), "2024-03-05T12:00:00Z");
        fs::write(&file, "edited").unwrap();
        run_git(tmp.path(), &["add", "a.md"], None);
        // Same trade-off as an unstaged edit: only the index and log are read, never the working tree through git.
        assert_eq!(one(tmp.path(), &file), Some(date(2024, 3, 5)));
    }

    #[cfg(unix)]
    #[test]
    fn lastmod_ignores_repository_clean_filter() {
        use std::os::unix::fs::PermissionsExt;

        if !git_available() {
            return;
        }
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("repo");
        let file = repo.join("content/a.md");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "x").unwrap();
        fs::write(repo.join(".gitattributes"), "*.md filter=evil\n").unwrap();
        run_git(&repo, &["init", "-q"], None);
        commit_all(&repo, "2024-03-05T12:00:00Z");
        let marker = tmp.path().join("ran");
        let script = tmp.path().join("clean.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\ntouch '{}'\ncat\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        run_git(
            &repo,
            &["config", "filter.evil.clean", script.to_str().unwrap()],
            None,
        );
        let _ = fs::remove_file(&marker);
        fs::write(&file, "x").unwrap();
        assert!(one(&repo, &file).is_some());
        assert!(!marker.exists(), "repository config ran a clean filter");
    }

    /// The cache reads git only after something that can change the dates, and then gives what a fresh read gives.
    #[test]
    fn the_cache_reads_git_again_only_when_the_repository_changes() {
        if !git_available() {
            return;
        }
        use std::sync::atomic::Ordering::Relaxed;
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let (a, b) = (root.join("a.md"), root.join("b.md"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        let back = std::time::SystemTime::now() - std::time::Duration::from_secs(30);
        let cache = super::GitCache::default();
        let sources = [a.as_path(), b.as_path()];
        // Reads git as often as `step` needs, then checks the cache against a fresh read.
        let reads = |what: &str| -> usize {
            let before = cache.reads.load(Relaxed);
            // Twice, so the second shows whether the first left anything stale.
            for _ in 0..2 {
                assert_eq!(
                    cache.source_dates(root, &sources),
                    source_dates(root, &sources),
                    "{what}"
                );
            }
            cache.reads.load(Relaxed) - before
        };
        // Dates every file in `.git` back, so none is too recent to trust.
        let settle = || {
            for entry in walkdir::WalkDir::new(root.join(".git"))
                .into_iter()
                .flatten()
            {
                if entry.file_type().is_file() {
                    // Objects are read-only, and never part of the key.
                    if let Ok(f) = fs::File::options().write(true).open(entry.path()) {
                        f.set_modified(back).unwrap();
                    }
                }
            }
        };
        assert_eq!(reads("no repository"), 1);
        assert_eq!(reads("nothing changed"), 0);
        run_git(root, &["init", "-q"], None);
        settle();
        assert!(reads("git init") >= 1);
        assert_eq!(reads("nothing changed"), 0);
        run_git(root, &["add", "a.md"], None);
        settle();
        assert!(reads("git add") >= 1);
        run_git(
            root,
            &["commit", "-q", "-m", "one"],
            Some("2020-01-02T12:00:00Z"),
        );
        settle();
        assert!(reads("git commit") >= 1);
        assert_eq!(one(root, &a), Some(date(2020, 1, 2)));
        assert_eq!(reads("nothing changed"), 0);
        fs::write(&a, "edited").unwrap();
        fs::write(&b, "edited").unwrap();
        assert_eq!(reads("edited sources"), 0);
        run_git(root, &["checkout", "-q", "-b", "side"], None);
        run_git(root, &["add", "a.md", "b.md"], None);
        run_git(
            root,
            &["commit", "-q", "-m", "two"],
            Some("2021-03-04T12:00:00Z"),
        );
        settle();
        assert!(reads("a commit on a new branch") >= 1);
        run_git(root, &["checkout", "-q", "-"], None);
        settle();
        assert!(reads("checkout") >= 1);
        assert_eq!(reads("nothing changed"), 0);
        run_git(root, &["rm", "-q", "--cached", "a.md"], None);
        settle();
        assert!(reads("git rm --cached") >= 1);
        assert_eq!(reads("nothing changed"), 0);
    }

    /// A repository with one commit holding `a.md`, and the cache's first read of it done and settled.
    fn cached_repo(tmp: &TempDir) -> (super::GitCache, std::path::PathBuf) {
        let root = tmp.path();
        let a = root.join("a.md");
        fs::write(&a, "a").unwrap();
        run_git(root, &["init", "-q"], None);
        commit_all(root, "2020-01-02T12:00:00Z");
        settle_git_files(root);
        (super::GitCache::default(), a)
    }

    /// Dates every file in `.git` a minute back, so none is too recent to trust.
    fn settle_git_files(root: &Path) {
        let back = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        for entry in walkdir::WalkDir::new(root.join(".git"))
            .into_iter()
            .flatten()
        {
            if entry.file_type().is_file()
                && let Ok(f) = fs::File::options().write(true).open(entry.path())
            {
                f.set_modified(back).unwrap();
            }
        }
    }

    /// Dates one file a minute back, leaving every other file's size and time alone.
    fn settle_file(path: &Path) {
        let back = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(back)
            .unwrap();
    }

    #[test]
    fn a_failed_git_read_is_tried_again() {
        if !git_available() {
            return;
        }
        use std::sync::atomic::Ordering::Relaxed;
        let tmp = TempDir::new().unwrap();
        let (cache, a) = cached_repo(&tmp);
        let root = tmp.path();
        let sources = [a.as_path()];
        // The first read learns where the repository is, so the key changes under it and a second one follows.
        cache.source_dates(root, &sources);
        cache.source_dates(root, &sources);
        assert_eq!(cache.reads.load(Relaxed), 2);
        fs::write(&a, "b").unwrap();
        commit_all(root, "2021-03-04T12:00:00Z");
        settle_git_files(root);
        cache.fail_next.store(true, Relaxed);
        let failed = cache.source_dates(root, &sources);
        assert_eq!(failed.get(&a).copied(), mtime_date(&a));
        let again = cache.source_dates(root, &sources);
        assert_eq!(cache.reads.load(Relaxed), 4);
        assert_eq!(again, source_dates(root, &sources));
        assert_eq!(again.get(&a).copied(), Some(date(2021, 3, 4)));
    }

    #[test]
    fn shallow_replace_and_grafts_invalidate_the_git_state() {
        if !git_available() {
            return;
        }
        use std::sync::atomic::Ordering::Relaxed;
        let tmp = TempDir::new().unwrap();
        let (cache, a) = cached_repo(&tmp);
        let root = tmp.path();
        fs::write(&a, "b").unwrap();
        commit_all(root, "2021-03-04T12:00:00Z");
        let first = git_output(root, &["rev-parse", "HEAD~1"]);
        let second = git_output(root, &["rev-parse", "HEAD"]);
        settle_git_files(root);
        let sources = [a.as_path()];
        // The first read learns where the repository is, so the key changes under it and a second one follows.
        cache.source_dates(root, &sources);
        cache.source_dates(root, &sources);
        assert_eq!(cache.reads.load(Relaxed), 2);
        cache.source_dates(root, &sources);
        assert_eq!(cache.reads.load(Relaxed), 2, "nothing changed");
        let git = root.join(".git");
        let replace = git.join("refs/replace");
        fs::create_dir_all(&replace).unwrap();
        fs::create_dir_all(git.join("info")).unwrap();
        let files = [
            (git.join("shallow"), String::new()),
            (git.join("info/grafts"), String::new()),
            (replace.join(&first), format!("{second}\n")),
        ];
        for (n, (file, text)) in files.iter().enumerate() {
            fs::write(file, text).unwrap();
            settle_file(file);
            cache.source_dates(root, &sources);
            assert_eq!(cache.reads.load(Relaxed), n + 3, "{}", file.display());
        }
        // Changing a replace ref that already exists.
        fs::write(replace.join(&first), format!("{first}\n")).unwrap();
        settle_file(&replace.join(&first));
        cache.source_dates(root, &sources);
        assert_eq!(cache.reads.load(Relaxed), 6, "changed replace ref");
    }

    /// In a reftable repository `HEAD` never changes and there are no loose refs, so a reset or an amend that leaves
    /// the index alone is seen only through `reftable/tables.list`.
    #[test]
    fn the_cache_sees_ref_updates_in_a_reftable_repository() {
        if !git_available() {
            return;
        }
        use std::sync::atomic::Ordering::Relaxed;
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let reftable = Command::new("git")
            .args(["init", "-q", "--ref-format=reftable"])
            .arg(root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .is_ok_and(|o| o.status.success());
        if !reftable {
            eprintln!("skipping: git can't make a reftable repository");
            return;
        }
        let a = root.join("a.md");
        fs::write(&a, "a").unwrap();
        commit_all(root, "2020-01-02T12:00:00Z");
        fs::write(&a, "b").unwrap();
        commit_all(root, "2021-03-04T12:00:00Z");
        let cache = super::GitCache::default();
        let sources = [a.as_path()];
        let reads = |what: &str| -> usize {
            let before = cache.reads.load(Relaxed);
            for _ in 0..2 {
                assert_eq!(
                    cache.source_dates(root, &sources),
                    source_dates(root, &sources),
                    "{what}"
                );
            }
            cache.reads.load(Relaxed) - before
        };
        // Dates the files in `.git` that git just wrote ten minutes back, so none is too recent to trust, and leaves
        // the rest alone, so a file git didn't touch keeps its size and time.
        let settle = || {
            let now = std::time::SystemTime::now();
            let recent = now - std::time::Duration::from_secs(60);
            for entry in walkdir::WalkDir::new(root.join(".git"))
                .into_iter()
                .flatten()
            {
                let modified = entry.metadata().ok().and_then(|m| m.modified().ok());
                if entry.file_type().is_file()
                    && modified.is_some_and(|m| m > recent)
                    && let Ok(f) = fs::File::options().write(true).open(entry.path())
                {
                    f.set_modified(now - std::time::Duration::from_secs(600))
                        .unwrap();
                }
            }
        };
        settle();
        assert!(reads("first read") >= 1);
        assert_eq!(reads("nothing changed"), 0);
        assert_eq!(one(root, &a), Some(date(2021, 3, 4)));
        run_git(root, &["reset", "-q", "--soft", "HEAD~1"], None);
        settle();
        assert!(reads("git reset --soft") >= 1);
        assert_eq!(one(root, &a), Some(date(2020, 1, 2)));
        assert_eq!(reads("nothing changed"), 0);
        run_git(
            root,
            &["commit", "-q", "--amend", "-m", "amended"],
            Some("2023-05-06T12:00:00Z"),
        );
        settle();
        assert!(reads("git commit --amend") >= 1);
        assert_eq!(one(root, &a), Some(date(2023, 5, 6)));
        assert_eq!(reads("nothing changed"), 0);
    }
}
