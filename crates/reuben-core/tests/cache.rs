//! The on-disk cache: a session saved to `.reuben-cache/` and warmed from it renders only what changed since, and
//! anything wrong with the cache means a render from scratch, never an error.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use reuben_core::incremental::{Incremental, RebuildStats, cache_dir, remove_cache};
use reuben_core::site::{LoadOptions, Site};

#[path = "incremental/common.rs"]
mod common;
#[allow(dead_code)]
#[path = "incremental/sites.rs"]
mod sites;

use common::{comparable, options, write_file};

/// The blog with a page that reads one `data` key and a theme layout one page uses.
fn site() -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    let root = dir.path().to_path_buf();
    write_files(&root);
    (dir, root)
}

fn write_files(root: &Path) {
    for (path, text) in sites::blog() {
        write_file(&root.join(path), text);
    }
    write_file(
        &root.join("reuben.toml"),
        "title = \"Blog\"\nbase_url = \"https://x.dev/\"\ntheme = \"theme\"\n\n[collections.blog]\nsort = \"-date\"\n",
    );
    write_file(
        &root.join("content/count.md"),
        "---\ntitle: Count\n---\n# Count\n\n{{ data.other.n }}\n",
    );
    write_file(
        &root.join("content/featured.md"),
        "---\ntitle: Featured\nlayout: feature\n---\n# Featured\n\nText.\n",
    );
    write_file(
        &root.join("theme/layouts/feature.html"),
        "<!doctype html>\n<html lang=\"en\"><head><title>{{ page.title }}</title></head><body><main class=\"feature\">{{ content }}</main></body></html>\n",
    );
}

/// A session over `root` that has rebuilt once and saved to the root's cache.
fn saved(root: &Path) -> Incremental {
    let mut session = Incremental::new(root, LoadOptions::default(), options(false));
    session.rebuild(&BTreeSet::new());
    assert!(session.save(&cache_dir(root)).unwrap());
    session
}

/// Rebuilds `session` with no reported paths, and checks the result against a clean render.
#[track_caller]
fn rebuild_checked(
    session: &mut Incremental,
    root: &Path,
    load: &LoadOptions,
    drafts: bool,
) -> RebuildStats {
    let rebuilt = session.rebuild(&BTreeSet::new());
    let (_, clean) = Site::load_and_render(root, load, &options(drafts)).expect("the site loads");
    assert_eq!(
        comparable(&rebuilt.result, root),
        comparable(&clean, root),
        "a warm rebuild differs from a clean render ({:?})",
        rebuilt.stats
    );
    rebuilt.stats
}

/// A session warmed from `cache`, rebuilt once and checked against a clean render.
#[track_caller]
fn warm_rebuild(root: &Path, load: LoadOptions, drafts: bool, cache: &Path) -> RebuildStats {
    let mut session = Incremental::warm(root, load.clone(), options(drafts), cache);
    rebuild_checked(&mut session, root, &load, drafts)
}

#[track_caller]
fn assert_cold(stats: RebuildStats, case: &str) {
    assert!(
        stats.reused == 0 && stats.rendered > 0,
        "{case}: expected every page to render, got {stats:?}"
    );
}

/// The file with the JSON header passed through `edit`, its length and checksum written to match.
fn rewrite_header(file: &[u8], edit: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
    let trailer = file.len() - 16;
    let len = u64::from_le_bytes(file[trailer..trailer + 8].try_into().unwrap()) as usize;
    let start = trailer - len;
    let mut header: serde_json::Value = serde_json::from_slice(&file[start..trailer]).unwrap();
    edit(&mut header);
    let json = serde_json::to_vec(&header).unwrap();
    let mut out = file[..start].to_vec();
    out.extend_from_slice(&json);
    out.extend_from_slice(&(json.len() as u64).to_le_bytes());
    let sum = xxhash_rust::xxh3::xxh3_64(&out);
    out.extend_from_slice(&sum.to_le_bytes());
    out
}

#[test]
fn a_warm_start_with_nothing_changed_renders_nothing() {
    let (_dir, root) = site();
    saved(&root);
    let stats = warm_rebuild(&root, LoadOptions::default(), false, &cache_dir(&root));
    assert_eq!(stats.rendered, 0, "{stats:?}");
    assert!(stats.reused > 0, "{stats:?}");
}

#[test]
fn edits_made_while_stopped_render_only_what_they_affect() {
    let (_dir, root) = site();
    // The session that saved goes on in memory, as `serve` would have, to say what the edits should render.
    let mut memory = saved(&root);
    let edit = |rel: &str, from: &str, to: &str| {
        let path = root.join(rel);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(from), "{rel} has no `{from}`");
        write_file(&path, &text.replacen(from, to, 1));
    };
    edit(
        "content/blog/two.md",
        "Second paragraph.",
        "Second, edited.",
    );
    edit("includes/note.md", "Note:", "Notice:");
    fs::remove_file(root.join("content/blog/one.md")).unwrap();
    write_file(
        &root.join("content/blog/three.md"),
        "---\ntitle: Three\ndate: 2026-03-01\n---\n# Three\n\nThird.\n",
    );
    edit("data/other.toml", "n = 1", "n = 2");
    edit(
        "theme/layouts/feature.html",
        "class=\"feature\"",
        "class=\"featured\"",
    );

    let warm = warm_rebuild(&root, LoadOptions::default(), false, &cache_dir(&root));
    let expected = rebuild_checked(&mut memory, &root, &LoadOptions::default(), false);
    assert_eq!(warm, expected);
    assert!(warm.reused > 0, "{warm:?}");
}

#[test]
fn a_cache_from_another_run_starts_cold() {
    let (_dir, root) = site();
    saved(&root);
    let cache = cache_dir(&root);
    let default = LoadOptions::default();

    assert_cold(warm_rebuild(&root, default.clone(), true, &cache), "drafts");

    let env = LoadOptions {
        env: Some("x".into()),
    };
    assert_cold(warm_rebuild(&root, env, false, &cache), "env");

    let other = TempDir::new().unwrap();
    write_files(other.path());
    assert_cold(
        warm_rebuild(other.path(), default.clone(), false, &cache),
        "another root",
    );

    let state = cache.join("state");
    let good = fs::read(&state).unwrap();
    let rewritten = rewrite_header(&good, |h| h["header"]["version"] = "0.0.0-old".into());
    fs::write(&state, rewritten).unwrap();
    assert_cold(warm_rebuild(&root, default, false, &cache), "version");
}

#[test]
fn a_config_change_while_stopped_renders_everything() {
    let (_dir, root) = site();
    saved(&root);
    let path = root.join("reuben.toml");
    let text = fs::read_to_string(&path).unwrap();
    write_file(
        &path,
        &text.replace("title = \"Blog\"", "title = \"Blog!\""),
    );
    let stats = warm_rebuild(&root, LoadOptions::default(), false, &cache_dir(&root));
    assert_cold(stats, "config");
}

#[test]
fn a_broken_cache_starts_cold_without_an_error() {
    let (_dir, root) = site();
    saved(&root);
    let cache = cache_dir(&root);
    let state = cache.join("state");
    let good = fs::read(&state).unwrap();
    let restore = || {
        if cache.is_file() {
            fs::remove_file(&cache).unwrap();
        }
        if state.is_dir() {
            fs::remove_dir(&state).unwrap();
        }
        fs::create_dir_all(&cache).unwrap();
        fs::write(&state, &good).unwrap();
    };
    let cold = |case: &str| {
        let stats = warm_rebuild(&root, LoadOptions::default(), false, &cache);
        assert_cold(stats, case);
    };

    restore();
    fs::write(&state, &good[..good.len() / 2]).unwrap();
    cold("truncated");

    restore();
    let mut flipped = good.clone();
    flipped[good.len() / 2] ^= 0x01;
    fs::write(&state, flipped).unwrap();
    cold("flipped byte");

    restore();
    fs::write(&state, b"").unwrap();
    cold("empty");

    restore();
    fs::remove_file(&state).unwrap();
    fs::create_dir(&state).unwrap();
    cold("state is a directory");

    restore();
    fs::remove_dir_all(&cache).unwrap();
    fs::write(&cache, b"not a folder").unwrap();
    cold("cache is a file");

    restore();
    fs::write(cache.join("state.tmp-1-2"), &good[..10]).unwrap();
    let stats = warm_rebuild(&root, LoadOptions::default(), false, &cache);
    assert_eq!(stats.rendered, 0, "stray temp file: {stats:?}");
}

#[test]
fn save_leaves_no_temp_files_and_replaces_atomically() {
    let (_dir, root) = site();
    let session = saved(&root);
    let cache = cache_dir(&root);
    assert!(session.save(&cache).unwrap());
    let names: Vec<String> = fs::read_dir(&cache)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["state"]);

    remove_cache(&cache).unwrap();
    assert!(!cache.exists());
    remove_cache(&cache).unwrap();
}

#[test]
fn two_sessions_saving_at_once_leave_a_readable_cache() {
    let (_dir, root) = site();
    let a = saved(&root);
    let b = saved(&root);
    let cache = cache_dir(&root);
    std::thread::scope(|scope| {
        for session in [&a, &b] {
            let cache = &cache;
            scope.spawn(move || {
                for _ in 0..20 {
                    assert!(session.save(cache).unwrap());
                }
            });
        }
    });
    let stats = warm_rebuild(&root, LoadOptions::default(), false, &cache);
    assert_eq!(stats.rendered, 0, "{stats:?}");
    let names: Vec<String> = fs::read_dir(&cache)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["state"]);
}

#[test]
fn save_without_a_rebuild_saves_nothing() {
    let (_dir, root) = site();
    let cache = cache_dir(&root);
    let session = Incremental::new(&root, LoadOptions::default(), options(false));
    assert!(!session.save(&cache).unwrap());
    assert!(!cache.join("state").exists());
}
