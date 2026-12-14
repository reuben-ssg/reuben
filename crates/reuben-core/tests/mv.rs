use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::mv::{MoveProblem, MoveRequest, Moved, MovedKind, moved};
use reuben_core::site::Site;

fn site_of(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

fn page(front: &str) -> String {
    format!("---\ntitle: T\n{front}\n---\nbody\n")
}

fn request(from: &str, to: &str) -> MoveRequest {
    MoveRequest {
        from: PathBuf::from(from),
        to: PathBuf::from(to),
    }
}

fn run(tmp: &TempDir, from: &str, to: &str) -> (Vec<Moved>, Vec<MoveProblem>) {
    let site = Site::load(tmp.path()).unwrap();
    moved(&site, &request(from, to))
}

fn ok(tmp: &TempDir, from: &str, to: &str) -> Vec<Moved> {
    let (moved, problems) = run(tmp, from, to);
    assert!(problems.is_empty(), "{problems:?}");
    moved
}

fn find<'a>(moved: &'a [Moved], source: &str) -> &'a Moved {
    moved
        .iter()
        .find(|m| m.source == Path::new(source))
        .unwrap_or_else(|| panic!("no {source} in {moved:?}"))
}

#[test]
fn moving_a_page_gives_its_new_address() {
    let tmp = site_of(&[("content/a.md", &page("")), ("content/index.md", &page(""))]);
    let moved = ok(&tmp, "content/a.md", "content/blog/a.md");
    assert_eq!(moved.len(), 1, "{moved:?}");
    let m = &moved[0];
    assert_eq!(m.kind, MovedKind::Page);
    assert_eq!(m.dest, Path::new("content/blog/a.md"));
    assert_eq!(m.prev_url, "/a/");
    assert_eq!(m.url, "/blog/a/");
    assert_eq!(m.sidecar, None);
}

#[test]
fn a_folder_pattern_applies_at_the_new_folder() {
    let tmp = site_of(&[
        ("content/blog/_dir.toml", "address = \"/:year/:slug/\"\n"),
        ("content/x/2024-05-01-hi.md", &page("")),
    ]);
    let moved = ok(&tmp, "content/x/2024-05-01-hi.md", "content/blog/");
    let m = &moved[0];
    assert_eq!(m.dest, Path::new("content/blog/2024-05-01-hi.md"));
    assert_eq!(
        (m.prev_url.as_str(), m.url.as_str()),
        ("/x/hi/", "/2024/hi/")
    );
}

#[test]
fn a_move_that_keeps_the_address_says_so() {
    let tmp = site_of(&[("content/a.md", &page("address: /fixed/"))]);
    let m = &ok(&tmp, "content/a.md", "content/deep/er/b.md")[0];
    assert_eq!(m.prev_url, "/fixed/");
    assert_eq!(m.url, "/fixed/");
}

#[test]
fn moving_a_folder_moves_each_page_with_its_dir_toml() {
    let tmp = site_of(&[
        ("content/docs/_dir.toml", "address = \"/d/:slug/\"\n"),
        ("content/docs/index.md", &page("")),
        ("content/docs/a.md", &page("")),
        ("content/docs/a.rhai", "fn x() { 1 }\n"),
        ("content/docs/pic.png", "png"),
        ("content/guide/_dir.toml", ""),
    ]);
    let moved = ok(&tmp, "content/docs", "content/guide/docs");
    let a = find(&moved, "content/docs/a.md");
    assert_eq!(a.dest, Path::new("content/guide/docs/a.md"));
    // The folder's own pattern moves with it.
    assert_eq!((a.prev_url.as_str(), a.url.as_str()), ("/d/a/", "/d/a/"));
    assert_eq!(
        a.sidecar,
        Some((
            PathBuf::from("content/docs/a.rhai"),
            PathBuf::from("content/guide/docs/a.rhai")
        ))
    );
    let index = find(&moved, "content/docs/index.md");
    assert_eq!(
        (index.prev_url.as_str(), index.url.as_str()),
        ("/docs/", "/guide/docs/")
    );
    let pic = find(&moved, "content/docs/pic.png");
    assert_eq!(pic.kind, MovedKind::Asset);
    assert_eq!(
        (pic.prev_url.as_str(), pic.url.as_str()),
        ("/docs/pic.png", "/guide/docs/pic.png")
    );
    assert_eq!(moved.len(), 3, "{moved:?}");
}

#[test]
fn into_an_existing_folder_and_onto_a_new_name() {
    let tmp = site_of(&[
        ("content/a.md", &page("")),
        ("content/docs/b.md", &page("")),
        ("content/guide/c.md", &page("")),
    ]);
    assert_eq!(
        ok(&tmp, "content/a.md", "content/guide")[0].dest,
        Path::new("content/guide/a.md")
    );
    assert_eq!(ok(&tmp, "content/a.md", "content/b.md")[0].url, "/b/");
    let moved = ok(&tmp, "content/docs", "content/guide/");
    assert_eq!(moved[0].dest, Path::new("content/guide/docs/b.md"));
    let moved = ok(&tmp, "content/docs", "content/manual/");
    assert_eq!(moved[0].dest, Path::new("content/manual/b.md"));
}

#[test]
fn trailing_slash_false_and_index_pages() {
    let tmp = site_of(&[
        ("reuben.toml", "trailing_slash = false\n"),
        ("content/a.md", &page("")),
    ]);
    assert_eq!(ok(&tmp, "content/a.md", "content/b/a.md")[0].url, "/b/a");

    let tmp = site_of(&[("content/docs/index.md", &page(""))]);
    let m = &ok(&tmp, "content/docs/index.md", "content/guide/index.md")[0];
    assert_eq!((m.prev_url.as_str(), m.url.as_str()), ("/docs/", "/guide/"));
}

#[test]
fn drafts_and_static_files_move_too() {
    let tmp = site_of(&[
        ("content/d.md", &page("draft: true")),
        ("static/img/a.png", "png"),
        ("static/feed.xml", "---\ntitle: F\n---\n<feed/>\n"),
    ]);
    assert_eq!(ok(&tmp, "content/d.md", "content/e.md")[0].url, "/e/");
    let m = &ok(&tmp, "static/img/a.png", "static/pics/a.png")[0];
    assert_eq!(m.kind, MovedKind::Static);
    assert_eq!(
        (m.prev_url.as_str(), m.url.as_str()),
        ("/img/a.png", "/pics/a.png")
    );
    let m = &ok(&tmp, "static/feed.xml", "static/rss.xml")[0];
    assert_eq!(m.kind, MovedKind::Template);
    assert_eq!(m.url, "/rss.xml");
}

#[test]
fn a_case_only_rename_is_allowed() {
    let tmp = site_of(&[("content/about.md", &page(""))]);
    let m = &ok(&tmp, "content/about.md", "content/About.md")[0];
    assert_eq!(m.dest, Path::new("content/About.md"));
}

fn kinds(problems: &[MoveProblem]) -> Vec<String> {
    problems
        .iter()
        .map(|p| {
            format!("{p:?}")
                .split([' ', '(', '{'])
                .next()
                .unwrap()
                .to_string()
        })
        .collect()
}

#[test]
fn each_problem_is_named() {
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        ("content/404.md", &page("")),
        ("content/a.md", &page("")),
        ("content/a.rhai", "fn x() { 1 }\n"),
        ("content/b.md", &page("")),
        ("content/z.rhai", "fn y() { 1 }\n"),
        ("content/docs/_dir.toml", ""),
        ("content/docs/_card.md", "card\n"),
        ("content/docs/pic.png", "png"),
        ("content/docs/c.md", &page("")),
        ("static/x.txt", "x"),
    ]);
    let cases = [
        ("content/missing.md", "content/x.md", "NoSource"),
        ("content/a.md", "elsewhere/a.md", "Outside"),
        ("content/a.md", "static/a.md", "Across"),
        ("content/docs/_dir.toml", "content/_dir.toml", "NotMovable"),
        ("content/docs/_card.md", "content/_card.md", "NotMovable"),
        ("content/a.rhai", "content/y.rhai", "NotMovable"),
        ("content/docs/pic.png", "content/pic.png", "NotMovable"),
        ("content/index.md", "content/home.md", "FixedName"),
        (
            "content/a.md",
            "content/404.md",
            "FixedName DestinationExists",
        ),
        ("content/docs", "content/docs/inner", "IntoItself"),
        ("content/a.md", "content/docs/c.md", "DestinationExists"),
        ("content/a.md", "content/B.md", "DestinationExists"),
        ("content/a.md", "content/docs/../b.md", "Outside"),
    ];
    for (from, to, kind) in cases {
        let (_, problems) = run(&tmp, from, to);
        assert_eq!(
            kinds(&problems).join(" "),
            kind,
            "{from} -> {to}: {problems:?}"
        );
    }
    // The sidecar's destination counts too: `a.rhai` would land on `z.rhai`.
    let (_, problems) = run(&tmp, "content/a.md", "content/Z.md");
    assert_eq!(kinds(&problems), ["DestinationExists"], "{problems:?}");
}

#[test]
fn every_problem_is_listed_in_one_run() {
    let tmp = site_of(&[("content/index.md", &page(""))]);
    let (_, problems) = run(&tmp, "content/index.md", "static/index.md");
    assert_eq!(kinds(&problems), ["Across", "FixedName"], "{problems:?}");
}

#[test]
fn a_site_with_load_errors_is_refused() {
    let tmp = site_of(&[
        ("content/a.md", &page("")),
        ("content/bad.md", "---\ntitle: [\n---\nx\n"),
    ]);
    let (_, problems) = run(&tmp, "content/a.md", "content/b.md");
    assert_eq!(kinds(&problems), ["LoadError"], "{problems:?}");
}

#[cfg(unix)]
#[test]
fn symlinks_are_refused() {
    let tmp = site_of(&[
        ("content/a.md", &page("")),
        ("content/docs/b.md", &page("")),
    ]);
    std::os::unix::fs::symlink(
        tmp.path().join("content/a.md"),
        tmp.path().join("content/docs/link.md"),
    )
    .unwrap();
    let (_, problems) = run(&tmp, "content/docs", "content/guide");
    assert_eq!(kinds(&problems), ["Symlink"], "{problems:?}");
}

#[test]
fn a_destination_that_changes_what_the_file_is_is_refused() {
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        ("content/a.md", &page("")),
        ("content/t.html", &page("")),
        ("content/t.css", &page("")),
        ("content/docs/c.md", &page("")),
        ("static/feed.xml", "---\ntitle: F\n---\nfeed\n"),
        ("static/x.txt", "x"),
        ("static/a.css", "a {}"),
        ("static/_p.css", "p {}"),
        ("static/s.rhai", "a published script"),
        ("static/dots/y.txt", "y"),
    ]);
    for (from, to) in [
        ("content/a.md", "content/b"),
        ("content/a.md", "content/b.txt"),
        ("content/a.md", "content/b.html"),
        ("content/a.md", "content/_a.md"),
        ("content/a.md", "content/.hidden/a.md"),
        ("content/a.md", "content/a.md~"),
        ("content/a.md", "content/a.rhai"),
        ("content/t.html", "content/t.md"),
        ("content/docs", "content/.trash"),
        ("static/feed.xml", "static/feed.md"),
        ("static/x.txt", "static/.DS_Store"),
        // Only `md` in lower case is Markdown, as the build reads it.
        ("content/a.md", "content/b.MD"),
        ("content/t.html", "content/t.MD"),
        ("content/a.md", "content/_a.css"),
        // A `_` stylesheet is a partial, imported and never written out.
        ("content/t.css", "content/_t.css"),
        ("static/a.css", "static/_a.css"),
        ("static/_p.css", "static/p.css"),
        // A script beside a static template is its sidecar.
        ("static/x.txt", "static/feed.rhai"),
    ] {
        let (_, problems) = run(&tmp, from, to);
        assert_eq!(
            kinds(&problems),
            ["ChangesKind"],
            "{from} -> {to}: {problems:?}"
        );
    }
    // A static file needs no particular extension.
    ok(&tmp, "static/x.txt", "static/x.html");
    ok(&tmp, "static/x.txt", "static/.well-known/x.txt");
    ok(&tmp, "static/dots", "static/.dots");
    // A script that is no template's sidecar is a static file like any other.
    ok(&tmp, "static/s.rhai", "static/t.rhai");
    ok(&tmp, "static/x.txt", "static/notes.rhai");
    // A content asset alone isn't movable, whatever its new name.
    let tmp = site_of(&[("content/index.md", &page("")), ("content/note.txt", "n")]);
    let (_, problems) = run(&tmp, "content/note.txt", "content/note.md");
    assert_eq!(
        kinds(&problems),
        ["NotMovable", "ChangesKind"],
        "{problems:?}"
    );
}

#[test]
fn a_static_templates_sidecar_moves_with_it_and_not_alone() {
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        ("static/css/side.css", "---\ntitle: S\n---\nbody {}\n"),
        ("static/css/side.rhai", "fn x() { 1 }\n"),
    ]);
    let (_, problems) = run(&tmp, "static/css/side.rhai", "static/css/other.rhai");
    assert_eq!(kinds(&problems), ["NotMovable"], "{problems:?}");
    let moved = ok(&tmp, "static/css", "static/styles");
    assert_eq!(moved.len(), 1, "{moved:?}");
    let m = find(&moved, "static/css/side.css");
    assert_eq!(m.kind, MovedKind::Template);
    assert_eq!(
        m.sidecar,
        Some((
            PathBuf::from("static/css/side.rhai"),
            PathBuf::from("static/styles/side.rhai")
        ))
    );
}

#[test]
fn a_stray_script_at_a_templates_destination_is_refused() {
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        ("static/feed.xml", "---\ntitle: F\n---\nfeed\n"),
        ("static/other.css", "---\ntitle: O\n---\na {}\n"),
        ("static/other.rhai", "fn x() { 1 }\n"),
    ]);
    let (_, problems) = run(&tmp, "static/feed.xml", "static/other.xml");
    assert_eq!(kinds(&problems), ["DestinationExists"], "{problems:?}");
}

#[test]
fn a_stray_script_at_the_destination_is_refused() {
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        ("content/a.md", &page("")),
        ("content/docs/c.md", &page("")),
        ("content/docs/c.rhai", "fn x() { 1 }\n"),
        ("content/stray/B.RHAI", "fn y() { 1 }\n"),
    ]);
    let (_, problems) = run(&tmp, "content/a.md", "content/stray/b.md");
    assert_eq!(kinds(&problems), ["DestinationExists"], "{problems:?}");
}

#[test]
fn where_the_destination_cant_be() {
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        ("content/a.md", &page("")),
        ("content/note.txt", "x"),
        ("content/docs/c.md", &page("")),
    ]);
    let cases = [
        ("content/a.md", "content/a.md", "SamePlace"),
        ("content/a.md", "content/./a.md", "SamePlace"),
        ("content/a.md", "content/note.txt/a.md", "ParentIsAFile"),
        ("content/docs", "content/Docs/inner", "IntoItself"),
        ("content/index.md", "elsewhere/x.md", "Outside FixedName"),
        ("content/index.md", "content/", "FixedName SamePlace"),
        ("content/a.md", "static/note.txt/a.md", "Across"),
        (
            "content/missing.md",
            "content/index.md",
            "NoSource FixedName",
        ),
        ("content", "content/x", "NotMovable IntoItself"),
        ("static", "static/x", "NoSource"),
    ];
    for (from, to, kind) in cases {
        let (_, problems) = run(&tmp, from, to);
        assert_eq!(
            kinds(&problems).join(" "),
            kind,
            "{from} -> {to}: {problems:?}"
        );
    }
    // A folder renamed only in case is allowed.
    let moved = ok(&tmp, "content/docs", "content/Docs");
    assert_eq!(find(&moved, "content/docs/c.md").url, "/Docs/c/");
}

#[test]
fn load_errors_are_listed_beside_an_early_problem() {
    let tmp = site_of(&[
        ("content/a.md", &page("")),
        ("content/bad.md", "---\ntitle: [\n---\nx\n"),
    ]);
    for (from, to, kind) in [
        ("content/missing.md", "content/b.md", "NoSource LoadError"),
        ("content/a.md", "elsewhere/a.md", "Outside LoadError"),
        ("content/a.md", "static/a.md", "Across LoadError"),
    ] {
        let (_, problems) = run(&tmp, from, to);
        assert_eq!(
            kinds(&problems).join(" "),
            kind,
            "{from} -> {to}: {problems:?}"
        );
    }
}

#[test]
fn nested_and_destination_folder_patterns_apply() {
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        ("content/docs/_dir.toml", "address = \"/manual/:slug/\"\n"),
        (
            "content/docs/deep/_dir.toml",
            "address = \"/deep/:slug/\"\n",
        ),
        ("content/docs/deep/d.md", &page("")),
        ("content/docs/c.md", &page("")),
        ("content/notes/_dir.toml", "address = \"/n/:slug/\"\n"),
        ("content/a.md", &page("")),
    ]);
    let moved = ok(&tmp, "content/docs", "content/guide");
    assert_eq!(find(&moved, "content/docs/c.md").url, "/manual/c/");
    assert_eq!(find(&moved, "content/docs/deep/d.md").url, "/deep/d/");
    let moved = ok(&tmp, "content/a.md", "content/notes/a.md");
    assert_eq!(moved[0].url, "/n/a/");
}

#[cfg(unix)]
#[test]
fn a_symlinked_source_or_destination_folder_is_refused() {
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        ("content/a.md", &page("")),
        ("content/real/b.md", &page("")),
    ]);
    std::os::unix::fs::symlink(
        tmp.path().join("content/a.md"),
        tmp.path().join("content/l.md"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        tmp.path().join("content/real"),
        tmp.path().join("content/linked"),
    )
    .unwrap();
    let (_, problems) = run(&tmp, "content/l.md", "content/m.md");
    assert!(
        kinds(&problems).contains(&"Symlink".to_string()),
        "{problems:?}"
    );
    let (_, problems) = run(&tmp, "content/a.md", "content/linked/a.md");
    assert_eq!(kinds(&problems), ["Symlink"], "{problems:?}");
}
