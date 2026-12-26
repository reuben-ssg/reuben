//! The on-disk cache: a session saved to `.reuben-cache/` and warmed from it renders only what changed since, and
//! anything wrong with the cache means a render from scratch, never an error.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use reuben_core::error::ErrorKind;
use reuben_core::incremental::{Incremental, RebuildStats, cache_dir, remove_cache};
use reuben_core::output::OutputFile;
use reuben_core::site::{BuildOptions, BuildReport, Failure, LoadOptions, Site};

#[path = "incremental/common.rs"]
mod common;
#[allow(dead_code)]
#[path = "incremental/sites.rs"]
mod sites;

use common::{assert_same_files, comparable, dist_bytes, options, write_file};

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

    write_file(&root.join("reuben.x.toml"), "");
    let env = LoadOptions {
        envs: vec!["x".into()],
        ..Default::default()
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
    // Rewritten with no edit, the cache still warms, so a cold start below comes from the version alone.
    fs::write(&state, rewrite_header(&good, |_| {})).unwrap();
    let same = warm_rebuild(&root, default.clone(), false, &cache);
    assert_eq!(same.rendered, 0, "rewritten unchanged: {same:?}");
    let rewritten = rewrite_header(&good, |h| h["header"]["version"] = "0.0.0-old".into());
    fs::write(&state, rewritten).unwrap();
    assert_cold(
        warm_rebuild(&root, default.clone(), false, &cache),
        "version",
    );

    // A 0.6 cache stored one env as a string; its format number keeps it from loading.
    let prev = rewrite_header(&good, |h| {
        h["header"]["format"] = 1.into();
        h["header"]["env"] = serde_json::Value::Null;
    });
    fs::write(&state, prev).unwrap();
    assert_cold(
        warm_rebuild(&root, default.clone(), false, &cache),
        "format",
    );

    // A cache from before pages listed their collections kept items without `collections`.
    fs::write(
        &state,
        rewrite_header(&good, |h| h["header"]["format"] = 2.into()),
    )
    .unwrap();
    assert_cold(warm_rebuild(&root, default, false, &cache), "format");
}

/// A 0.7 cache keyed its pages by source alone. Whether its pages are read in that shape or in this one, the format
/// number keeps it from loading.
#[test]
fn a_cache_from_before_pages_had_keys_starts_cold() {
    let (_dir, root) = site();
    saved(&root);
    let cache = cache_dir(&root);
    let state = cache.join("state");
    let good = fs::read(&state).unwrap();
    let content = root.join("content");
    let source = |key: &serde_json::Value| {
        assert_eq!(key["instance"], serde_json::Value::Null, "{key}");
        key["source"].clone()
    };
    let shaped = rewrite_header(&good, |h| {
        h["header"]["format"] = 3.into();
        for page in h["pages"].as_array_mut().unwrap() {
            let page = page.as_object_mut().unwrap();
            let key = page.remove("key").unwrap();
            page.insert("source".into(), source(&key));
        }
        let snapshot = &mut h["snapshot"];
        let pages: serde_json::Map<String, serde_json::Value> = snapshot["pages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|pair| {
                (
                    source(&pair[0]).as_str().unwrap().to_string(),
                    pair[1].clone(),
                )
            })
            .collect();
        snapshot["pages"] = pages.into();
        for entry in snapshot["index"].as_array_mut().unwrap() {
            let at = PathBuf::from(source(&entry[0]).as_str().unwrap());
            entry[0] = at.strip_prefix(&content).unwrap().to_str().unwrap().into();
        }
    });
    fs::write(&state, shaped).unwrap();
    assert_cold(
        warm_rebuild(&root, LoadOptions::default(), false, &cache),
        "the 0.7 shape",
    );
    fs::write(
        &state,
        rewrite_header(&good, |h| h["header"]["format"] = 3.into()),
    )
    .unwrap();
    assert_cold(
        warm_rebuild(&root, LoadOptions::default(), false, &cache),
        "format 3",
    );
}

/// A cache from before generated pages kept what they took from their item has nodes without it. Whether its nodes
/// are read in that shape or in this one, the format number keeps it from loading.
#[test]
fn a_cache_from_before_item_hashes_starts_cold() {
    let (_dir, root) = site();
    saved(&root);
    let cache = cache_dir(&root);
    let state = cache.join("state");
    let good = fs::read(&state).unwrap();
    let shaped = rewrite_header(&good, |h| {
        h["header"]["format"] = 4.into();
        for page in h["pages"].as_array_mut().unwrap() {
            let node = page["node"].as_object_mut().unwrap();
            node.remove("item_hash").unwrap();
            node["reads"]
                .as_object_mut()
                .unwrap()
                .remove("item_key")
                .unwrap();
        }
    });
    fs::write(&state, shaped).unwrap();
    assert_cold(
        warm_rebuild(&root, LoadOptions::default(), false, &cache),
        "the format 4 shape",
    );
    fs::write(
        &state,
        rewrite_header(&good, |h| h["header"]["format"] = 4.into()),
    )
    .unwrap();
    assert_cold(
        warm_rebuild(&root, LoadOptions::default(), false, &cache),
        "format 4",
    );
}

/// A cache from before numbered pages kept the `pager` they rendered with has nodes without it. Whether its nodes are
/// read in that shape or in this one, the format number keeps it from loading.
#[test]
fn a_cache_from_before_pager_hashes_starts_cold() {
    let (_dir, root) = site();
    saved(&root);
    let cache = cache_dir(&root);
    let state = cache.join("state");
    let good = fs::read(&state).unwrap();
    let shaped = rewrite_header(&good, |h| {
        h["header"]["format"] = 6.into();
        for page in h["pages"].as_array_mut().unwrap() {
            let node = page["node"].as_object_mut().unwrap();
            node.remove("pager").unwrap();
            node["reads"]
                .as_object_mut()
                .unwrap()
                .remove("pager_total")
                .unwrap();
        }
    });
    fs::write(&state, shaped).unwrap();
    assert_cold(
        warm_rebuild(&root, LoadOptions::default(), false, &cache),
        "the format 6 shape",
    );
    fs::write(
        &state,
        rewrite_header(&good, |h| h["header"]["format"] = 6.into()),
    )
    .unwrap();
    assert_cold(
        warm_rebuild(&root, LoadOptions::default(), false, &cache),
        "format 6",
    );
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
fn save_deletes_another_processs_stale_temp_files_only() {
    let (_dir, root) = site();
    let session = saved(&root);
    let cache = cache_dir(&root);
    // Pid 1 is never this test's.
    let (stale, fresh) = (cache.join("state.tmp-1-1"), cache.join("state.tmp-1-2"));
    fs::write(&stale, b"left by a save stopped part way").unwrap();
    fs::write(&fresh, b"another save, still writing").unwrap();
    let file = fs::File::options().write(true).open(&stale).unwrap();
    file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(120))
        .unwrap();
    drop(file);

    assert!(session.save(&cache).unwrap());
    let mut names: Vec<String> = fs::read_dir(&cache)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["state", "state.tmp-1-2"]);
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

// ----- builds from the cache -----

fn build_options(out: &Path) -> BuildOptions {
    BuildOptions {
        drafts: false,
        out: out.to_path_buf(),
        jobs: None,
    }
}

/// A clean `Site::load_and_build` of `root` into a fresh folder in `scratch`, read back.
fn clean_build(root: &Path, scratch: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let out = scratch.join("reference");
    let _ = fs::remove_dir_all(&out);
    Site::load_and_build(root, &LoadOptions::default(), &build_options(&out)).unwrap();
    dist_bytes(&out)
}

/// A session warmed from the root's cache, built into `out` and saved again.
fn cached_build(root: &Path, out: &Path) -> Result<BuildReport, Failure> {
    let cache = cache_dir(root);
    let mut session = Incremental::warm(root, LoadOptions::default(), options(false), &cache);
    let built = session.build(out);
    session.save(&cache).unwrap();
    built
}

/// Each file under `out` by the device and inode it lives on.
#[cfg(unix)]
fn inodes(out: &Path) -> BTreeMap<PathBuf, (u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    dist_bytes(out)
        .into_keys()
        .map(|rel| {
            let meta = fs::metadata(out.join(&rel)).unwrap();
            (rel, (meta.dev(), meta.ino()))
        })
        .collect()
}

/// The output paths a render of `root` copies from `static/` or `content/` rather than generating.
fn copied(root: &Path) -> BTreeSet<PathBuf> {
    let (_, rendered) =
        Site::load_and_render(root, &LoadOptions::default(), &options(false)).unwrap();
    let (output, _) = rendered.unwrap();
    output
        .files
        .into_iter()
        .filter(|(_, f)| matches!(f, OutputFile::Copy(_)))
        .map(|(rel, _)| rel)
        .collect()
}

#[cfg(unix)]
#[test]
fn a_cached_build_links_unchanged_pages_and_writes_changed_ones() {
    let (dir, root) = site();
    let out = dir.path().join("dist");
    cached_build(&root, &out).unwrap();
    let (bytes_before, inodes_before) = (dist_bytes(&out), inodes(&out));

    let two = root.join("content/blog/two.md");
    let text = fs::read_to_string(&two).unwrap();
    write_file(&two, &text.replace("Second paragraph.", "Second, edited."));
    cached_build(&root, &out).unwrap();

    let (bytes_after, inodes_after) = (dist_bytes(&out), inodes(&out));
    assert_same_files(
        "a cached build",
        &bytes_after,
        &clean_build(&root, dir.path()),
    );
    let copied = copied(&root);
    let edited = Path::new("blog/two/index.html");
    assert_ne!(bytes_after[edited], bytes_before[edited]);
    let mut linked = 0;
    for (rel, inode) in &inodes_after {
        let same_bytes = bytes_before.get(rel) == bytes_after.get(rel);
        if copied.contains(rel) {
            assert_ne!(
                Some(inode),
                inodes_before.get(rel),
                "{} is copied",
                rel.display()
            );
        } else if same_bytes {
            assert_eq!(
                Some(inode),
                inodes_before.get(rel),
                "{} is linked",
                rel.display()
            );
            linked += 1;
        } else {
            assert_ne!(
                Some(inode),
                inodes_before.get(rel),
                "{} is written",
                rel.display()
            );
        }
    }
    assert!(linked >= 4, "{linked} files linked");
}

/// `serve` saves a cache that `build --cached` then builds from, with the output folder's index carried through.
#[test]
fn a_cache_saved_by_serve_feeds_a_cached_build() {
    let (dir, root) = site();
    let out = dir.path().join("dist");
    let cache = cache_dir(&root);
    cached_build(&root, &out).unwrap();
    let bytes_before = dist_bytes(&out);
    #[cfg(unix)]
    let inodes_before = inodes(&out);

    let mut serve = Incremental::warm(&root, LoadOptions::default(), options(false), &cache);
    let two = root.join("content/blog/two.md");
    let text = fs::read_to_string(&two).unwrap();
    write_file(&two, &text.replace("Second paragraph.", "Second, edited."));
    let rebuilt = serve.rebuild(&BTreeSet::from([two]));
    assert!(rebuilt.result.is_ok());
    assert!(
        rebuilt.stats.reused > 0 && rebuilt.stats.rendered > 0,
        "{:?}",
        rebuilt.stats
    );
    assert!(serve.save(&cache).unwrap());
    drop(serve);

    let mut build = Incremental::warm(&root, LoadOptions::default(), options(false), &cache);
    build.build(&out).unwrap();
    let bytes_after = dist_bytes(&out);
    assert_same_files(
        "a cached build after serve",
        &bytes_after,
        &clean_build(&root, dir.path()),
    );
    let edited = Path::new("blog/two/index.html");
    assert_ne!(bytes_after[edited], bytes_before[edited]);
    #[cfg(unix)]
    {
        let copied = copied(&root);
        let mut linked = 0;
        for (rel, inode) in inodes(&out) {
            if copied.contains(&rel) || bytes_before.get(&rel) != bytes_after.get(&rel) {
                continue;
            }
            assert_eq!(
                Some(&inode),
                inodes_before.get(&rel),
                "{} is linked",
                rel.display()
            );
            linked += 1;
        }
        assert!(linked >= 4, "{linked} files linked");
    }
}

#[test]
fn a_cached_build_never_links_an_output_file_changed_since() {
    let (dir, root) = site();
    let out = dir.path().join("dist");
    cached_build(&root, &out).unwrap();
    // Same length, other bytes, and a time it never had.
    let about = out.join("about/index.html");
    let len = fs::metadata(&about).unwrap().len() as usize;
    fs::write(&about, "x".repeat(len)).unwrap();
    let file = fs::File::options().write(true).open(&about).unwrap();
    file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
        .unwrap();
    drop(file);
    fs::remove_file(out.join("blog/one/index.html")).unwrap();

    cached_build(&root, &out).unwrap();
    assert_same_files(
        "a cached build",
        &dist_bytes(&out),
        &clean_build(&root, dir.path()),
    );
}

#[test]
fn a_cached_build_into_another_folder_links_nothing() {
    let (dir, root) = site();
    let (out1, out2) = (dir.path().join("out1"), dir.path().join("out2"));
    cached_build(&root, &out1).unwrap();
    cached_build(&root, &out2).unwrap();
    assert_same_files(
        "a cached build",
        &dist_bytes(&out2),
        &clean_build(&root, dir.path()),
    );
    #[cfg(unix)]
    {
        let first: BTreeSet<(u64, u64)> = inodes(&out1).into_values().collect();
        for (rel, inode) in inodes(&out2) {
            assert!(
                !first.contains(&inode),
                "{} is linked from out1",
                rel.display()
            );
        }
    }
}

#[test]
fn a_colliding_page_is_never_cached_with_another_files_bytes() {
    // `x.md` and `x/index.md` both write `x/index.html`, as in site.rs's collision test, so each page's ids are
    // collected as it renders, and whichever page streams last owns the file.
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("site");
    let files = [
        (
            "content/a.md",
            "---\ntitle: A\n---\n# A\n\n[y](@/x/index.md#only-y)\n",
        ),
        ("content/x.md", "---\ntitle: X\n---\n# X\n"),
        (
            "content/x/index.md",
            "---\ntitle: Y\n---\n# Y\n\n## Only Y\n",
        ),
    ];
    for (rel, text) in files {
        write_file(&root.join(rel), text);
    }
    let out = dir.path().join("dist");
    let cache = cache_dir(&root);
    let mut session = Incremental::new(&root, LoadOptions::default(), options(false));
    let failure = session.build(&out).unwrap_err();
    assert!(
        failure
            .errors
            .iter()
            .any(|e| matches!(e.kind, ErrorKind::OutputCollision { .. })),
        "{failure:?}"
    );
    assert!(!session.save(&cache).unwrap());

    let mut warm = Incremental::warm(&root, LoadOptions::default(), options(false), &cache);
    let rebuilt = warm.rebuild(&BTreeSet::new());
    let (_, clean) =
        Site::load_and_render(&root, &LoadOptions::default(), &options(false)).unwrap();
    assert_eq!(
        comparable(&rebuilt.result, &root),
        comparable(&clean, &root)
    );
    assert_eq!(rebuilt.stats.rendered, 3, "{:?}", rebuilt.stats);
}

#[test]
fn a_failed_cold_build_saves_nothing_and_a_failed_warm_build_saves() {
    let (dir, root) = site();
    let out = dir.path().join("dist");
    let cache = cache_dir(&root);
    let about = root.join("content/about.md");
    let good = fs::read_to_string(&about).unwrap();
    write_file(&about, &good.replace("About us.", "About {{ nope() }}."));

    let mut cold = Incremental::new(&root, LoadOptions::default(), options(false));
    cold.build(&out).unwrap_err();
    assert!(
        !cold.save(&cache).unwrap(),
        "a failed cold build saves nothing"
    );
    assert!(!cache.join("state").exists());
    assert!(!out.exists());

    write_file(&about, &good);
    cached_build(&root, &out).unwrap();
    let built = dist_bytes(&out);
    write_file(&about, &good.replace("About us.", "About {{ nope() }}."));
    let mut warm = Incremental::warm(&root, LoadOptions::default(), options(false), &cache);
    warm.build(&out).unwrap_err();
    assert!(warm.save(&cache).unwrap(), "a failed warm build saves");
    assert_same_files("a failed build's output folder", &dist_bytes(&out), &built);

    // The failed page renders again; every other page comes from the cache the failed build saved.
    let stats = warm_rebuild(&root, LoadOptions::default(), false, &cache);
    assert_eq!(stats.rendered, 1, "{stats:?}");
}

#[test]
fn a_warm_start_with_folder_scripts_renders_nothing() {
    let (_dir, root) = site();
    write_file(
        &root.join("content/blog/_dir.toml"),
        "scripts = [\"s.rhai\"]\n",
    );
    write_file(&root.join("content/blog/s.rhai"), "fn mark() { \"*\" }\n");
    write_file(
        &root.join("content/blog/two.md"),
        "---\ntitle: Two\ndate: 2026-02-01\n---\n# Two\n\n{{ mark() }}\n",
    );
    let mut memory = saved(&root);
    let stats = warm_rebuild(&root, LoadOptions::default(), false, &cache_dir(&root));
    assert_eq!(stats.rendered, 0, "{stats:?}");
    // Edited while stopped: a warm start renders what the session would have.
    write_file(&root.join("content/blog/s.rhai"), "fn mark() { \"+\" }\n");
    let warm = warm_rebuild(&root, LoadOptions::default(), false, &cache_dir(&root));
    let expected = rebuild_checked(&mut memory, &root, &LoadOptions::default(), false);
    assert_eq!(warm, expected);
    assert!(warm.rendered > 0 && warm.reused > 0, "{warm:?}");
}
