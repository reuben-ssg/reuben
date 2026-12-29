use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::mv::{
    ApplyError, MovePlan, MoveProblem, MoveRequest, Moved, MovedKind, moved, plan,
};
use reuben_core::site::{BuildOptions, LoadOptions, Site};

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
        ("content/a.md", "content/a.md~"),
        ("content/a.md", "content/a.rhai"),
        ("content/t.html", "content/t.md"),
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
    // The default `ignore` covers dot paths under content/, which the build never reads.
    for (from, to) in [
        ("content/a.md", "content/.hidden/a.md"),
        ("content/docs", "content/.trash"),
    ] {
        let (_, problems) = run(&tmp, from, to);
        assert_eq!(
            kinds(&problems),
            ["Ignored"],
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

// Task 4: links to what moved.

use std::collections::BTreeMap;

use reuben_core::mv::{destination, link_edits};

fn fm(body: &str) -> String {
    format!("---\ntitle: T\n---\n{body}")
}

/// Every file the move edits, by its path after the move, with its whole text after the edits, and the problems.
fn edited(tmp: &TempDir, from: &str, to: &str) -> (BTreeMap<String, String>, Vec<MoveProblem>) {
    let site = Site::load(tmp.path()).unwrap();
    let req = request(from, to);
    let (moved, problems) = moved(&site, &req);
    assert!(problems.is_empty(), "{problems:?}");
    let dest = destination(&site, &req).unwrap();
    let (edits, problems) = link_edits(&site, &moved, &req.from, &dest);
    let mut by_file: BTreeMap<String, (String, Vec<_>)> = BTreeMap::new();
    for e in edits {
        let key = e.file.to_string_lossy().replace('\\', "/");
        let entry = by_file.entry(key).or_insert_with(|| {
            (
                std::fs::read_to_string(tmp.path().join(&e.source)).unwrap(),
                Vec::new(),
            )
        });
        entry.1.push((e.range, e.text));
    }
    let files = by_file
        .into_iter()
        .map(|(file, (mut text, mut changes))| {
            changes.sort_by_key(|c| std::cmp::Reverse(c.0.start));
            for (range, new) in changes {
                text.replace_range(range, &new);
            }
            (file, text)
        })
        .collect();
    (files, problems)
}

fn ok_edits(tmp: &TempDir, from: &str, to: &str) -> BTreeMap<String, String> {
    let (files, problems) = edited(tmp, from, to);
    assert!(problems.is_empty(), "{problems:?}");
    files
}

fn expect(files: &BTreeMap<String, String>, want: &[(&str, &str)]) {
    let want: BTreeMap<String, String> = want
        .iter()
        .map(|(f, t)| (f.to_string(), t.to_string()))
        .collect();
    assert_eq!(*files, want);
}

#[test]
fn source_links_to_a_moved_page_follow_it() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/a.md", &fm("no links\n")),
        (
            "content/b.md",
            &fm("[x](@/a.md) [y](@/a.md#top) [z](a.md) [q](a.md?v=1)\n"),
        ),
        (
            "content/docs/c.md",
            &fm("[w](../a.md) and [r]\n\n[r]: ../a.md\n"),
        ),
    ]);
    let files = ok_edits(&tmp, "content/a.md", "content/blog/a.md");
    expect(
        &files,
        &[
            (
                "content/b.md",
                &fm("[x](@/blog/a.md) [y](@/blog/a.md#top) [z](blog/a.md) [q](blog/a.md?v=1)\n"),
            ),
            (
                "content/docs/c.md",
                &fm("[w](../blog/a.md) and [r]\n\n[r]: ../blog/a.md\n"),
            ),
        ],
    );
}

#[test]
fn a_moved_pages_own_relative_links_are_kept_right() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        (
            "content/a.md",
            &fm("[s](b.md) [self](a.md#x) [r](@/b.md) <a href=\"b.md\">raw</a>\n"),
        ),
        ("content/b.md", &fm("")),
    ]);
    let files = ok_edits(&tmp, "content/a.md", "content/blog/z.md");
    expect(
        &files,
        &[(
            "content/blog/z.md",
            &fm("[s](../b.md) [self](z.md#x) [r](@/b.md) <a href=\"b.md\">raw</a>\n"),
        )],
    );
}

#[test]
fn a_moved_folder_keeps_its_inner_links_and_fixes_rooted_ones() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        (
            "content/docs/a.md",
            &fm("[b](b.md) [r](@/docs/b.md) [o](../other.md)\n"),
        ),
        ("content/docs/b.md", &fm("")),
        ("content/docs/_card.md", "[a](@/docs/a.md)\n"),
        (
            "content/other.md",
            &fm("[a](@/docs/a.md) [rel](docs/b.md) [x](@/docs/missing.md)\n"),
        ),
    ]);
    let files = ok_edits(&tmp, "content/docs", "content/guide");
    expect(
        &files,
        &[
            ("content/guide/_card.md", "[a](@/guide/a.md)\n"),
            (
                "content/guide/a.md",
                &fm("[b](b.md) [r](@/guide/b.md) [o](../other.md)\n"),
            ),
            (
                "content/other.md",
                &fm("[a](@/guide/a.md) [rel](guide/b.md) [x](@/docs/missing.md)\n"),
            ),
        ],
    );
}

#[test]
fn includes_are_rewritten_too() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/a.md", &fm("")),
        (
            "includes/note.md",
            "See [a](@/a.md) and <a href=\"@/a.md#t\">this</a>.\n",
        ),
        ("content/_card.md", "[a](@/a.md)\n"),
    ]);
    let files = ok_edits(&tmp, "content/a.md", "content/b.md");
    expect(
        &files,
        &[
            ("content/_card.md", "[a](@/b.md)\n"),
            (
                "includes/note.md",
                "See [a](@/b.md) and <a href=\"@/b.md#t\">this</a>.\n",
            ),
        ],
    );
}

#[test]
fn links_to_a_moved_static_file_under_every_base_path() {
    let tmp = site_of(&[
        ("reuben.toml", "base_url = \"https://x.github.io/repo/\"\n"),
        (
            "reuben.prod.toml",
            "base_url = \"https://example.org/site/\"\n",
        ),
        ("static/img/a.png", "png"),
        (
            "content/index.md",
            &fm(
                "![a](/img/a.png) ![r](img/a.png) ![b](/repo/img/a.png) ![p](/site/img/a.png?v=2)\n",
            ),
        ),
        (
            "content/docs/p.md",
            &fm("![u](../img/a.png) <img src=\"/img/a.png\"> ![o](/img/other.png)\n"),
        ),
        ("includes/n.md", "![a](/img/a.png)\n"),
        (
            "layouts/base.html",
            "<html><img src=\"/repo/img/a.png\" alt=\"\">{{ page.content }}</html>\n",
        ),
    ]);
    let files = ok_edits(&tmp, "static/img/a.png", "static/pics/b.png");
    expect(
        &files,
        &[
            (
                "content/docs/p.md",
                &fm("![u](../img/a.png) <img src=\"/pics/b.png\"> ![o](/img/other.png)\n"),
            ),
            (
                "content/index.md",
                &fm(
                    "![a](/pics/b.png) ![r](pics/b.png) ![b](/repo/pics/b.png) ![p](/site/pics/b.png?v=2)\n",
                ),
            ),
            ("includes/n.md", "![a](/pics/b.png)\n"),
            (
                "layouts/base.html",
                "<html><img src=\"/repo/pics/b.png\" alt=\"\">{{ page.content }}</html>\n",
            ),
        ],
    );
}

#[test]
fn a_content_asset_beside_a_moved_page_is_still_reached() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/blog/index.md", &fm("![p](pic.png)\n")),
        ("content/blog/pic.png", "png"),
    ]);
    let files = ok_edits(&tmp, "content/blog/index.md", "content/news/index.md");
    expect(
        &files,
        &[("content/news/index.md", &fm("![p](../blog/pic.png)\n"))],
    );
}

#[test]
fn new_names_are_encoded_and_unchanged_ones_keep_their_bytes() {
    let tmp = site_of(&[
        (
            "content/index.md",
            &fm("[a](/my%7Edir/a.png) [b](</my%7Edir/a.png>) <img src='/my%7Edir/a.png'>\n"),
        ),
        ("static/my~dir/a.png", "png"),
    ]);
    let files = ok_edits(&tmp, "static/my~dir/a.png", "static/my~dir/a b.png");
    expect(
        &files,
        &[(
            "content/index.md",
            &fm(
                "[a](/my%7Edir/a%20b.png) [b](</my%7Edir/a%20b.png>) <img src='/my%7Edir/a%20b.png'>\n",
            ),
        )],
    );
}

#[test]
fn links_that_need_no_change_are_left_alone() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/a.md", &fm("")),
        (
            "content/x.md",
            &fm("[n](@/blog/a.md) <a href=\"a.md\">raw</a> [e](https://e.org/a.md) [h](#a)\n"),
        ),
    ]);
    let files = ok_edits(&tmp, "content/a.md", "content/blog/a.md");
    expect(&files, &[]);
}

#[test]
fn a_destination_holding_a_block_stops_a_page_move() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/a.md", &fm("")),
        (
            "content/x.md",
            &fm("{% let base = \"@/\"; %}\n\n[x]({{ base }}a.md)\n"),
        ),
    ]);
    let (_, problems) = edited(&tmp, "content/a.md", "content/b.md");
    assert_eq!(kinds(&problems), ["Placeholder"], "{problems:?}");
    assert!(
        problems[0].to_string().contains("content/x.md:6"),
        "{}",
        problems[0]
    );
    // A static move leaves a link that a block makes as it is.
    let tmp = site_of(&[
        (
            "content/index.md",
            &fm("{% let base = \"/\"; %}\n\n![x]({{ base }}a.png)\n"),
        ),
        ("static/a.png", "png"),
    ]);
    let (_, problems) = edited(&tmp, "static/a.png", "static/b.png");
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn drafts_and_templates_are_rewritten_and_a_theme_is_not() {
    let tmp = site_of(&[
        ("reuben.toml", "theme = \"t\"\n"),
        (
            "t/layouts/page.html",
            "<img src=\"/img/a.png\">{{ page.content }}\n",
        ),
        ("content/index.md", &fm("")),
        (
            "content/d.md",
            "---\ntitle: D\ndraft: true\n---\n![a](/img/a.png)\n",
        ),
        (
            "static/feed.xml",
            "---\ntitle: F\n---\n<link href=\"/img/a.png\"/>{{ page.title }}\n",
        ),
        ("static/img/a.png", "png"),
    ]);
    let files = ok_edits(&tmp, "static/img/a.png", "static/img/b.png");
    expect(
        &files,
        &[
            (
                "content/d.md",
                "---\ntitle: D\ndraft: true\n---\n![a](/img/b.png)\n",
            ),
            (
                "static/feed.xml",
                "---\ntitle: F\n---\n<link href=\"/img/b.png\"/>{{ page.title }}\n",
            ),
        ],
    );
}

#[test]
fn blocks_only_matter_where_a_page_move_could_change_them() {
    let tmp = site_of(&[
        (
            "layouts/base.html",
            "<link href=\"{{ site.base_path }}style.css\">{{ page.content }}\n",
        ),
        (
            "static/feed.xml",
            "---\ntitle: F\n---\n<link href=\"{{ site.base_path }}x\"/>\n",
        ),
        (
            "content/index.md",
            &fm("<a href=\"{{ page.url }}\">self</a>\n"),
        ),
        ("content/a.md", &fm("")),
    ]);
    assert!(edited(&tmp, "content/a.md", "content/b.md").1.is_empty());
    // In the page that moves, a relative link a block makes may stop reaching its target.
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/a.md", &fm("<a href=\"{{ x }}\">x</a>\n")),
    ]);
    let (_, problems) = edited(&tmp, "content/a.md", "content/b.md");
    assert_eq!(kinds(&problems), ["Placeholder"], "{problems:?}");
}

#[test]
fn file_links_in_every_form_the_checker_reads() {
    let tmp = site_of(&[
        ("reuben.prod.toml", "base_url = \"https://x.io/blog/\"\n"),
        (
            "content/index.md",
            &fm(
                "![p](/blog/pic.png) [f](/files/) [g](/files) [n](/notes) <img src=\" /files/a.png \">\n",
            ),
        ),
        ("content/blog/index.md", &fm("")),
        ("content/blog/pic.png", "png"),
        (
            "content/docs/index.md",
            &fm("[ab](about/) [up](../../../files/a.png)\n"),
        ),
        ("content/docs/about.html", "---\ntitle: A\n---\n<p>a</p>\n"),
        ("static/files/index.html", "<p>i</p>"),
        ("static/files/a.png", "png"),
        ("static/notes.html", "<p>n</p>"),
        ("static/R&D/x.png", "png"),
        (
            "includes/n.MD",
            "![a](/files/a.png) <img src=\"/R&amp;D/x.png\">\n",
        ),
    ]);
    let files = ok_edits(&tmp, "content/blog", "content/news");
    expect(
        &files,
        &[(
            "content/index.md",
            &fm(
                "![p](/news/pic.png) [f](/files/) [g](/files) [n](/notes) <img src=\" /files/a.png \">\n",
            ),
        )],
    );
    let files = ok_edits(&tmp, "static/files", "static/media");
    expect(
        &files,
        &[
            (
                "content/docs/index.md",
                &fm("[ab](about/) [up](../media/a.png)\n"),
            ),
            (
                "content/index.md",
                &fm(
                    "![p](/blog/pic.png) [f](/media/) [g](/media) [n](/notes) <img src=\" /media/a.png \">\n",
                ),
            ),
            (
                "includes/n.MD",
                "![a](/media/a.png) <img src=\"/R&amp;D/x.png\">\n",
            ),
        ],
    );
    let files = ok_edits(&tmp, "static/notes.html", "static/memo.html");
    expect(
        &files,
        &[(
            "content/index.md",
            &fm(
                "![p](/blog/pic.png) [f](/files/) [g](/files) [n](/memo) <img src=\" /files/a.png \">\n",
            ),
        )],
    );
    let files = ok_edits(&tmp, "static/R&D/x.png", "static/R&D/y.png");
    expect(
        &files,
        &[(
            "includes/n.MD",
            "![a](/files/a.png) <img src=\"/R&amp;D/y.png\">\n",
        )],
    );
    let files = ok_edits(&tmp, "content/docs/index.md", "content/guide/index.md");
    expect(
        &files,
        &[(
            "content/guide/index.md",
            &fm("[ab](../docs/about/) [up](../../../files/a.png)\n"),
        )],
    );
}

#[cfg(unix)]
#[test]
fn a_backslash_is_part_of_a_name() {
    let tmp = site_of(&[
        ("content/index.md", &fm("[b](/a/b.png) [c](/a%5Cb.png)\n")),
        ("static/a\\b.png", "png"),
        ("static/a/b.png", "png"),
    ]);
    let files = ok_edits(&tmp, "static/a\\b.png", "static/c.png");
    expect(
        &files,
        &[("content/index.md", &fm("[b](/a/b.png) [c](/c.png)\n"))],
    );
}

// Task 6: the whole plan.

fn planned(tmp: &TempDir, from: &str, to: &str) -> MovePlan {
    let site = Site::load(tmp.path()).unwrap();
    plan(&site, &request(from, to))
}

fn names(problems: &[MoveProblem]) -> Vec<String> {
    let mut out: Vec<String> = problems
        .iter()
        .map(|p| {
            format!("{p:?}")
                .split([' ', '(', '{'])
                .next()
                .unwrap()
                .to_string()
        })
        .collect();
    out.sort();
    out
}

/// Each file the plan edits, as it reads after its edits, keyed by its path after the move.
fn after_edits(tmp: &TempDir, plan: &MovePlan) -> std::collections::BTreeMap<String, String> {
    let mut by_file: std::collections::BTreeMap<String, (String, Vec<_>)> = Default::default();
    for e in &plan.edits {
        let entry = by_file
            .entry(e.file.to_string_lossy().into_owned())
            .or_insert_with(|| {
                (
                    std::fs::read_to_string(tmp.path().join(&e.source)).unwrap(),
                    Vec::new(),
                )
            });
        entry.1.push((e.range.clone(), e.text.clone()));
    }
    by_file
        .into_iter()
        .map(|(file, (mut text, mut changes))| {
            changes
                .sort_by_key(|c: &(std::ops::Range<usize>, String)| std::cmp::Reverse(c.0.start));
            for (range, new) in changes {
                text.replace_range(range, &new);
            }
            (file, text)
        })
        .collect()
}

#[test]
fn a_page_move_plans_its_renames_links_and_alias() {
    let tmp = site_of(&[
        ("content/index.md", &fm("[a](@/a.md)\n")),
        ("content/a.md", "---\ntitle: A\n---\nbody\n"),
        ("content/a.rhai", "fn f() { 1 }\n"),
    ]);
    let plan = planned(&tmp, "content/a.md", "content/blog/a.md");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    assert_eq!(
        plan.renames,
        [
            (
                PathBuf::from("content/a.md"),
                PathBuf::from("content/blog/a.md")
            ),
            (
                PathBuf::from("content/a.rhai"),
                PathBuf::from("content/blog/a.rhai")
            ),
        ]
    );
    assert_eq!(
        plan.aliases,
        [(PathBuf::from("content/blog/a.md"), vec!["/a/".to_string()])]
    );
    let files = after_edits(&tmp, &plan);
    assert_eq!(files["content/index.md"], fm("[a](@/blog/a.md)\n"));
    assert_eq!(
        files["content/blog/a.md"],
        "---\ntitle: A\naliases: [\"/a/\"]\n---\nbody\n"
    );
}

#[test]
fn a_folder_move_is_one_rename_and_aliases_each_page() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/docs/index.md", &fm("")),
        ("content/docs/b.md", &fm("")),
    ]);
    let plan = planned(&tmp, "content/docs", "content/guide");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    assert_eq!(
        plan.renames,
        [(
            PathBuf::from("content/docs"),
            PathBuf::from("content/guide")
        )]
    );
    assert_eq!(
        plan.aliases,
        [
            (
                PathBuf::from("content/guide/b.md"),
                vec!["/docs/b/".to_string()]
            ),
            (
                PathBuf::from("content/guide/index.md"),
                vec!["/docs/".to_string()]
            ),
        ]
    );
}

#[test]
fn a_rename_that_keeps_the_address_adds_no_alias() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/a.md", "---\ntitle: A\naddress: /x/\n---\n"),
        ("static/f.txt", "f"),
    ]);
    let plan = planned(&tmp, "content/a.md", "content/b.md");
    assert!(
        plan.problems.is_empty() && plan.aliases.is_empty(),
        "{plan:?}"
    );
    // Nothing under static/ gets an alias.
    let plan = planned(&tmp, "static/f.txt", "static/g.txt");
    assert!(
        plan.problems.is_empty() && plan.aliases.is_empty(),
        "{plan:?}"
    );
}

#[test]
fn a_lost_prev_address_is_kept_as_an_alias() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        (
            "content/posts/_dir.toml",
            "prev_address = \"/archive/:slug/\"\n",
        ),
        ("content/posts/a.md", &fm("")),
    ]);
    let plan = planned(&tmp, "content/posts/a.md", "content/notes/a.md");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    assert_eq!(
        plan.aliases,
        [(
            PathBuf::from("content/notes/a.md"),
            vec!["/posts/a/".to_string(), "/archive/a/".to_string()]
        )]
    );
}

#[test]
fn an_alias_the_build_would_refuse_is_a_problem() {
    let tmp = site_of(&[("content/index.md", &fm("")), ("content/a:b.md", &fm(""))]);
    let plan = planned(&tmp, "content/a:b.md", "content/ab.md");
    assert_eq!(names(&plan.problems), ["BadAlias"], "{:?}", plan.problems);
    // Front matter that can't take the alias safely is a problem too.
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        (
            "content/a.md",
            "+++\ntitle = \"A\"\naliases = [\n  \"/q/\", # kept\n]\n+++\n",
        ),
    ]);
    let plan = planned(&tmp, "content/a.md", "content/b.md");
    assert_eq!(
        names(&plan.problems),
        ["FrontMatter"],
        "{:?}",
        plan.problems
    );
}

#[test]
fn the_moved_site_must_not_collide() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/a.md", &fm("")),
        ("content/c.md", "---\ntitle: C\naddress: /x/\n---\n"),
        ("content/d.md", "---\ntitle: D\naliases: [/y/]\n---\n"),
        ("content/e.md", "---\ntitle: E\naddress: /z\n---\n"),
        ("content/z.md", &fm("")),
    ]);
    for to in ["content/x.md", "content/y.md"] {
        let plan = planned(&tmp, "content/a.md", to);
        assert_eq!(
            names(&plan.problems),
            ["WouldCollide"],
            "{to}: {:?}",
            plan.problems
        );
    }
    // The alias `/z/` that z.md would leave is the other form of e.md's `/z`.
    let plan = planned(&tmp, "content/z.md", "content/w.md");
    assert_eq!(
        names(&plan.problems),
        ["WouldCollide"],
        "{:?}",
        plan.problems
    );
}

#[test]
fn a_linked_page_mustnt_move_into_a_draft_folder() {
    let tmp = site_of(&[
        ("content/index.md", &fm("[a](@/a.md)\n")),
        ("content/a.md", &fm("")),
        ("content/wip/_dir.toml", "draft = true\n"),
        ("content/wip/b.md", &fm("")),
    ]);
    let plan = planned(&tmp, "content/a.md", "content/wip/a.md");
    assert_eq!(names(&plan.problems), ["Draft"], "{:?}", plan.problems);
    match &plan.problems[0] {
        MoveProblem::Draft { page, linked_from } => {
            assert_eq!(page, Path::new("content/a.md"));
            assert_eq!(linked_from, &[PathBuf::from("content/index.md")]);
        }
        p => panic!("{p:?}"),
    }
    assert_eq!(
        plan.problems[0].to_string(),
        "`content/a.md` is a draft after the move, which the build leaves out, but `content/index.md` links to it"
    );
    // Out of one is fine, and so is a page nothing links to.
    assert!(
        planned(&tmp, "content/wip/b.md", "content/b.md")
            .problems
            .is_empty()
    );
}

#[test]
fn different_folder_defaults_are_a_note() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/a.md", &fm("")),
        ("content/blog/_dir.toml", "layout = \"post\"\n"),
        ("layouts/post.html", "{{ page.content }}"),
    ]);
    let plan = planned(&tmp, "content/a.md", "content/blog/a.md");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    assert!(
        plan.notes
            .iter()
            .any(|n| n.file == Path::new("content/blog/a.md") && n.text.contains("layout")),
        "{:?}",
        plan.notes
    );
}

#[test]
fn every_problem_is_listed_at_once() {
    let tmp = site_of(&[
        ("content/index.md", &fm("[a](@/a.md)\n")),
        (
            "content/a.md",
            "+++\ntitle = \"A\"\naliases = [\n  \"/q/\", # kept\n]\n+++\n",
        ),
        ("content/c.md", "---\ntitle: C\naddress: /wip/a/\n---\n"),
        ("content/wip/_dir.toml", "draft = true\n"),
        ("content/wip/b.md", &fm("")),
    ]);
    let plan = planned(&tmp, "content/a.md", "content/wip/a.md");
    assert_eq!(
        names(&plan.problems),
        ["Draft", "FrontMatter", "WouldCollide"],
        "{:?}",
        plan.problems
    );
}

#[test]
fn source_paths_mv_cant_rewrite_stop_the_move() {
    let base = [
        ("content/index.md", fm("")),
        ("content/a.md", fm("")),
        ("content/_card.md", "card\n".to_string()),
        ("content/blog/p.md", fm("")),
    ];
    let with = |extra: &[(&str, &str)]| {
        let mut files: Vec<(&str, &str)> = base.iter().map(|(p, t)| (*p, t.as_str())).collect();
        files.extend_from_slice(extra);
        site_of(&files)
    };
    // (extra files, from, to, the problem)
    type Case<'a> = (&'a [(&'a str, &'a str)], &'a str, &'a str, &'a str);
    let cases: &[Case] = &[
        (
            &[(
                "layouts/default.html",
                "<a href=\"{{ url_for(\"@/a.md\") }}\">a</a>{{ page.content }}",
            )],
            "content/a.md",
            "content/b.md",
            "SourceReference",
        ),
        (
            &[(
                "content/blog/q.md",
                "---\ntitle: Q\n---\n{{ markdown(\"[x](@/a.md)\") }}\n",
            )],
            "content/a.md",
            "content/b.md",
            "SourceReference",
        ),
        (
            &[(
                "content/blog/q.md",
                "---\ntitle: Q\n---\n{{ markdown(\"[x](../a.md)\") }}\n",
            )],
            "content/a.md",
            "content/b.md",
            "SourceReference",
        ),
        (
            &[("modules/m.rhai", "fn f() { url_for(\"@/a.md\") }\n")],
            "content/a.md",
            "content/b.md",
            "SourceReference",
        ),
        (
            &[(
                "content/c.md",
                "---\ntitle: C\n---\n{{ include(\"./_card.md\") }}\n",
            )],
            "content/c.md",
            "content/blog/c.md",
            "RelativeName",
        ),
        (
            &[
                ("content/c.md", &fm("")),
                ("content/c.rhai", "import \"../modules/x\" as x;\n"),
                ("modules/x.rhai", "fn y() { 1 }\n"),
            ],
            "content/c.md",
            "content/blog/c.md",
            "RelativeName",
        ),
        (
            &[
                (
                    "content/c.md",
                    "---\ntitle: C\nmodules: [\"./c2.rhai\"]\n---\nc\n",
                ),
                ("content/c2.rhai", "fn y() { 1 }\n"),
            ],
            "content/c.md",
            "content/blog/c.md",
            "RelativeName",
        ),
        (
            &[
                ("content/docs/_x.md", "x\n"),
                ("content/docs/index.md", &fm("")),
                (
                    "content/blog/r.md",
                    "---\ntitle: R\n---\n{{ include(\"../docs/_x.md\") }}\n",
                ),
            ],
            "content/docs",
            "content/guide",
            "RelativeName",
        ),
    ];
    for (extra, from, to, want) in cases {
        let tmp = with(extra);
        let plan = planned(&tmp, from, to);
        assert_eq!(
            names(&plan.problems),
            [*want],
            "{extra:?}: {:?}",
            plan.problems
        );
    }
    // Relative names inside what moves together still reach the same files.
    let tmp = with(&[
        ("content/docs/_x.md", "x\n"),
        (
            "content/docs/index.md",
            "---\ntitle: D\n---\n{{ include(\"./_x.md\") }}\n",
        ),
    ]);
    assert!(
        planned(&tmp, "content/docs", "content/guide")
            .problems
            .is_empty()
    );
}

#[test]
fn a_static_files_url_mv_cant_rewrite_stops_the_move() {
    for (path, text) in [
        ("modules/m.rhai", "fn f() { \"/img/a.png\" }\n"),
        ("static/site.css", "body { background: url(/img/a.png); }\n"),
        (
            "static/_headers",
            "/img/a.png\n  Cache-Control: max-age=60\n",
        ),
        ("data/x.toml", "pic = \"/img/a.png\"\n"),
    ] {
        let tmp = site_of(&[
            ("content/index.md", &fm("")),
            ("static/img/a.png", "png"),
            (path, text),
        ]);
        let plan = planned(&tmp, "static/img/a.png", "static/img/b.png");
        assert_eq!(
            names(&plan.problems),
            ["StaticReference"],
            "{path}: {:?}",
            plan.problems
        );
    }
}

#[test]
fn a_pages_url_mv_cant_rewrite_is_a_note() {
    let tmp = site_of(&[
        (
            "content/index.md",
            "---\ntitle: T\n---\n{{ \"/a/\" }} and [b](/blog/a/)\n\n<a href=\"/a/\">a</a>\n",
        ),
        ("content/a.md", &fm("")),
        ("data/x.toml", "link = \"/a/\"\nother = \"/blog/a/\"\n"),
    ]);
    let plan = planned(&tmp, "content/a.md", "content/blog/a.md");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    // Besides the page's own note that it joins the collection `blog`.
    let mut notes: Vec<(String, usize)> = plan
        .notes
        .iter()
        .filter(|n| !n.text.contains("collections"))
        .map(|n| (n.file.to_string_lossy().into_owned(), n.line))
        .collect();
    notes.sort();
    assert_eq!(
        notes,
        [
            ("content/index.md".to_string(), 4),
            ("content/index.md".to_string(), 6),
            ("data/x.toml".to_string(), 1)
        ],
        "{:?}",
        plan.notes
    );
}

#[test]
fn links_the_plan_rewrites_are_no_mentions() {
    let tmp = site_of(&[
        (
            "content/index.md",
            &fm("![a](/img/a.png) <img src=\"/img/a.png\">\n"),
        ),
        (
            "layouts/default.html",
            "<link href=\"/img/a.png\">{{ page.content }}",
        ),
        ("static/img/a.png", "png"),
    ]);
    let plan = planned(&tmp, "static/img/a.png", "static/img/b.png");
    assert!(
        plan.problems.is_empty() && plan.notes.is_empty(),
        "{plan:?}"
    );
    assert_eq!(plan.edits.len(), 3, "{:?}", plan.edits);
}

// The Task 6 review's cases.

#[test]
fn drafts_are_worked_out_again_for_every_page() {
    // A drafted index.md moved over pages that stay drafts them.
    let tmp = site_of(&[
        ("content/index.md", &fm("[b](@/new/b.md)\n")),
        ("content/prev/index.md", "---\ntitle: P\ndraft: true\n---\n"),
        ("content/new/b.md", &fm("")),
    ]);
    let plan = planned(&tmp, "content/prev/index.md", "content/new/index.md");
    assert_eq!(names(&plan.problems), ["Draft"], "{:?}", plan.problems);
    // A page that leaves a draft folder can't link to the drafts it leaves.
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/wip/_dir.toml", "draft = true\n"),
        ("content/wip/a.md", &fm("[b](@/wip/b.md)\n")),
        ("content/wip/b.md", &fm("")),
    ]);
    let plan = planned(&tmp, "content/wip/a.md", "content/a.md");
    assert_eq!(names(&plan.problems), ["Draft"], "{:?}", plan.problems);
    // Into a folder under a drafted index.md, as a page or a folder.
    let tmp = site_of(&[
        ("content/index.md", &fm("[a](@/a.md) [d](@/docs/x.md)\n")),
        ("content/a.md", &fm("")),
        ("content/docs/x.md", &fm("")),
        ("content/wip/index.md", "---\ntitle: W\ndraft: true\n---\n"),
    ]);
    for (from, to) in [
        ("content/a.md", "content/wip/a.md"),
        ("content/docs", "content/wip/docs"),
    ] {
        let plan = planned(&tmp, from, to);
        assert_eq!(
            names(&plan.problems),
            ["Draft"],
            "{from}: {:?}",
            plan.problems
        );
    }
}

#[test]
fn a_mention_of_a_page_that_becomes_a_draft_is_a_problem() {
    let tmp = site_of(&[
        ("content/index.md", &fm("[a](/a/)\n")),
        ("content/a.md", &fm("")),
        ("content/wip/_dir.toml", "draft = true\n"),
    ]);
    let plan = planned(&tmp, "content/a.md", "content/wip/a.md");
    assert_eq!(
        names(&plan.problems),
        ["StaticReference"],
        "{:?}",
        plan.problems
    );
}

#[test]
fn names_inside_interpolations_are_read() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/_card.md", "card\n"),
        (
            "content/c.md",
            "---\ntitle: C\n---\n{{ `${include(\"./_card.md\")}` }}\n",
        ),
    ]);
    let plan = planned(&tmp, "content/c.md", "content/blog/c.md");
    assert_eq!(
        names(&plan.problems),
        ["RelativeName"],
        "{:?}",
        plan.problems
    );
}

#[test]
fn relative_stylesheet_urls_are_checked() {
    let files = [
        ("content/index.md", fm("")),
        (
            "static/css/site.css",
            "body { background: url(../img/a.png); }\n@import \"part.css\";\na { b: url(gone.png) url(data:x) }\n".to_string(),
        ),
        ("static/css/part.css", "p {}\n".to_string()),
        ("static/img/a.png", "png".to_string()),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    let tmp = site_of(&files);
    for (from, to, count) in [
        ("static/img/a.png", "static/img/b.png", 1),
        ("static/css/site.css", "static/site.css", 2),
        ("static/css/part.css", "static/part.css", 1),
    ] {
        let plan = planned(&tmp, from, to);
        assert_eq!(
            names(&plan.problems),
            vec!["StaticReference"; count],
            "{from}: {:?}",
            plan.problems
        );
    }
    // Moved together, they still reach each other.
    let plan = planned(&tmp, "static/css", "static/styles");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
}

#[test]
fn a_bare_md_literal_isnt_a_link() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/blog/index.md", &fm("")),
        (
            "content/blog/p.md",
            "---\ntitle: P\n---\n{% if page.file == \"index.md\" { } %}\n",
        ),
    ]);
    let plan = planned(&tmp, "content/blog/p.md", "content/other/p.md");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
}

#[test]
fn different_folder_modules_are_a_note() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/a.md", &fm("")),
        ("content/blog/_dir.toml", "modules = [\"shop\"]\n"),
        ("modules/shop.rhai", "fn price() { 1 }\n"),
    ]);
    let plan = planned(&tmp, "content/a.md", "content/blog/a.md");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    assert!(
        plan.notes.iter().any(|n| n.text.contains("modules")),
        "{:?}",
        plan.notes
    );
}

#[test]
fn a_collision_the_drafts_build_has_already_isnt_new() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/wip/_dir.toml", "draft = true\n"),
        ("content/wip/a.md", "---\ntitle: A\naddress: /x/\n---\n"),
        ("content/x.md", &fm("")),
    ]);
    let plan = planned(&tmp, "content/wip/a.md", "content/wip/b.md");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
}

#[test]
fn templates_get_aliases_only_as_html_pages() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/t.html", "---\ntitle: T\n---\n<p>t</p>\n"),
        ("content/f.xml", "---\ntitle: F\n---\n<f/>\n"),
        ("content/a.md", "---\ntitle: A\naliases: [/a/]\n---\n"),
    ]);
    let plan = planned(&tmp, "content/t.html", "content/u.html");
    assert_eq!(
        plan.aliases,
        [(PathBuf::from("content/u.html"), vec!["/t/".to_string()])]
    );
    let plan = planned(&tmp, "content/f.xml", "content/g.xml");
    assert!(plan.aliases.is_empty(), "{plan:?}");
    // An alias already listed isn't added again.
    let plan = planned(&tmp, "content/a.md", "content/b.md");
    assert!(
        plan.aliases.is_empty() && plan.problems.is_empty(),
        "{plan:?}"
    );
}

#[test]
fn folder_modules_and_sidecar_links_are_resolved_where_written() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/shop/_dir.toml", "modules = [\"../disc.rhai\"]\n"),
        ("content/disc.rhai", "fn d() { 1 }\n"),
        ("content/shop/a.md", &fm("")),
    ]);
    let plan = planned(&tmp, "content/shop", "content/store/shop");
    assert_eq!(
        names(&plan.problems),
        ["RelativeName"],
        "{:?}",
        plan.problems
    );
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/b.md", &fm("")),
        ("content/a.md", &fm("")),
        ("content/a.rhai", "fn link() { markdown(\"[b](b.md)\") }\n"),
    ]);
    let plan = planned(&tmp, "content/a.md", "content/blog/a.md");
    assert_eq!(
        names(&plan.problems),
        ["SourceReference"],
        "{:?}",
        plan.problems
    );
}

#[test]
fn mentions_under_base_paths_of_sources_and_of_assets() {
    let tmp = site_of(&[
        ("reuben.prod.toml", "base_url = \"https://x.io/blog/\"\n"),
        ("content/index.md", &fm("")),
        ("content/a.md", &fm("")),
        ("data/x.toml", "a = \"/blog/a/\"\nsrc = \"content/a.md\"\n"),
    ]);
    let plan = planned(&tmp, "content/a.md", "content/b.md");
    let mut lines: Vec<usize> = plan
        .notes
        .iter()
        .filter(|n| n.file == Path::new("data/x.toml"))
        .map(|n| n.line)
        .collect();
    lines.sort();
    assert_eq!(lines, [1, 2], "{:?}", plan.notes);
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/docs/index.md", &fm("")),
        ("content/docs/pic.png", "png"),
        ("data/x.toml", "pic = \"/docs/pic.png\"\n"),
    ]);
    let plan = planned(&tmp, "content/docs", "content/guide");
    assert_eq!(
        names(&plan.problems),
        ["StaticReference"],
        "{:?}",
        plan.problems
    );
}

#[test]
fn a_draft_link_the_site_has_already_isnt_new() {
    let tmp = site_of(&[
        ("content/index.md", &fm("[w](@/wip/b.md)\n")),
        ("content/wip/_dir.toml", "draft = true\n"),
        ("content/wip/b.md", &fm("")),
        ("content/a.md", &fm("")),
    ]);
    let plan = planned(&tmp, "content/a.md", "content/c.md");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
}

// Task 7: applying a plan.

/// Every file under `root` with its bytes and, on Unix, its mode, in path order.
fn tree(root: &Path) -> Vec<(PathBuf, Vec<u8>, u32)> {
    let mut out: Vec<(PathBuf, Vec<u8>, u32)> = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(|e| {
            let rel = e.path().strip_prefix(root).unwrap().to_path_buf();
            (rel, std::fs::read(e.path()).unwrap(), mode(e.path()))
        })
        .collect();
    out.sort();
    out
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode()
}

#[cfg(not(unix))]
fn mode(_: &Path) -> u32 {
    0
}

#[test]
fn a_plan_with_problems_is_never_applied() {
    let tmp = site_of(&[
        ("content/index.md", &fm("[a](@/a.md)\n")),
        ("content/a.md", &fm("")),
        ("content/wip/_dir.toml", "draft = true\n"),
    ]);
    let plan = planned(&tmp, "content/a.md", "content/wip/a.md");
    assert!(!plan.problems.is_empty());
    let before = tree(tmp.path());
    assert!(matches!(
        plan.apply(tmp.path()),
        Err(ApplyError::HasProblems)
    ));
    assert_eq!(tree(tmp.path()), before);
}

#[test]
fn what_changed_or_an_earlier_stage_stops_the_apply() {
    let files = [
        ("content/index.md", fm("[a](@/a.md)\n")),
        ("content/b.md", fm("[a](@/a.md)\n")),
        ("content/a.md", fm("")),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    // A file the plan edits is gone by the time it's applied.
    let tmp = site_of(&files);
    let plan = planned(&tmp, "content/a.md", "content/blog/a.md");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    std::fs::remove_file(tmp.path().join("content/index.md")).unwrap();
    let before = tree(tmp.path());
    assert!(matches!(
        plan.apply(tmp.path()),
        Err(ApplyError::Changed { .. })
    ));
    assert_eq!(tree(tmp.path()), before);
    assert!(!tmp.path().join(".reuben-mv").exists());
    // A stage left by an earlier run is never reused or removed.
    let tmp = site_of(&files);
    let plan = planned(&tmp, "content/a.md", "content/blog/a.md");
    tmp.child(".reuben-mv").write_str("mine").unwrap();
    let before = tree(tmp.path());
    assert!(matches!(
        plan.apply(tmp.path()),
        Err(ApplyError::StageExists)
    ));
    assert_eq!(tree(tmp.path()), before);
}

#[test]
fn applying_moves_edits_and_keeps_permissions() {
    let tmp = site_of(&[
        ("content/index.md", &fm("[a](@/a.md)\n")),
        ("content/a.md", &fm("[i](@/index.md)\n")),
        ("content/a.rhai", "fn f() { 1 }\n"),
    ]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o640);
        std::fs::set_permissions(tmp.path().join("content/index.md"), perms).unwrap();
    }
    let plan = planned(&tmp, "content/a.md", "content/blog/a.md");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    plan.apply(tmp.path()).unwrap();
    let read = |p: &str| std::fs::read_to_string(tmp.path().join(p)).unwrap();
    assert_eq!(read("content/index.md"), fm("[a](@/blog/a.md)\n"));
    assert_eq!(
        read("content/blog/a.md"),
        "---\ntitle: T\naliases: [\"/a/\"]\n---\n[i](@/index.md)\n"
    );
    assert_eq!(read("content/blog/a.rhai"), "fn f() { 1 }\n");
    assert!(!tmp.path().join("content/a.md").exists());
    assert!(!tmp.path().join(".reuben-mv").exists());
    #[cfg(unix)]
    assert_eq!(mode(&tmp.path().join("content/index.md")) & 0o777, 0o640);
}

/// Every file `site` builds, keyed by its output path.
fn built(root: &Path, out: &str) -> std::collections::BTreeMap<String, String> {
    let out = root.parent().unwrap().join(out);
    Site::load_and_build(
        root,
        &LoadOptions::default(),
        &BuildOptions {
            drafts: false,
            out: out.clone(),
            jobs: Some(1),
        },
    )
    .unwrap_or_else(|f| panic!("{:?}", f.errors));
    walkdir::WalkDir::new(&out)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(|e| {
            let rel = e
                .path()
                .strip_prefix(&out)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            (
                rel,
                String::from_utf8_lossy(&std::fs::read(e.path()).unwrap()).into_owned(),
            )
        })
        .collect()
}

#[test]
fn a_moved_site_builds_the_same_site_at_the_new_addresses() {
    for (from, to) in [
        ("content/a.md", "content/notes/a.md"),
        ("content/docs", "content/guide"),
    ] {
        let outer = TempDir::new().unwrap();
        let site = outer.child("site");
        for (path, text) in [
            (
                "content/index.md",
                fm("[a](@/a.md) [b](@/docs/b.md) [c](docs/index.md)\n\n![p](/img/p.png)\n"),
            ),
            ("content/a.md", fm("[b](docs/b.md) [home](@/index.md)\n")),
            ("content/docs/index.md", fm("[b](b.md) [a](../a.md)\n")),
            (
                "content/docs/b.md",
                fm("[up](index.md) [a](@/a.md) <a href=\"@/a.md\">raw</a>\n"),
            ),
            ("static/img/p.png", "png".to_string()),
            (
                "layouts/default.html",
                "<main>{{ page.content }}</main>\n".to_string(),
            ),
        ] {
            site.child(path).write_str(&text).unwrap();
        }
        builds_the_same(site.path(), from, to);
    }
}

/// That moving `from` to `to` in the site at `site` builds the same site at the new addresses: every page as before
/// once each moved URL is put back, and only redirect pages, the sitemap and the redirects added.
fn builds_the_same(site: &Path, from: &str, to: &str) {
    let before = built(site, "before");
    let loaded = Site::load(site).unwrap();
    let (moved, _) = moved(&loaded, &request(from, to));
    let plan = plan(&loaded, &request(from, to));
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    plan.apply(site).unwrap();
    let after = built(site, "after");
    let file_of = |url: &str| format!("{}index.html", &url[1..]);
    let urls: Vec<(String, String)> = moved
        .iter()
        .filter(|m| m.kind == MovedKind::Page)
        .map(|m| (m.prev_url.clone(), m.url.clone()))
        .collect();
    for (path, text) in &before {
        if path == "sitemap.xml" || path == "_redirects" {
            continue;
        }
        let new_path = urls
            .iter()
            .find(|(prev, _)| file_of(prev) == *path)
            .map_or(path.clone(), |(_, url)| file_of(url));
        let got = after
            .get(&new_path)
            .unwrap_or_else(|| panic!("{from}: no {new_path} in {:?}", after.keys()));
        // Each moved URL put back, whole URLs only.
        let mut back = got.clone();
        for (prev, url) in &urls {
            for attr in ["href", "src"] {
                back = back.replace(&format!("{attr}=\"{url}\""), &format!("{attr}=\"{prev}\""));
            }
        }
        assert_eq!(&back, text, "{from}: {path}");
    }
    // The only new files are the redirect pages at each previous address, and the sitemap and redirects.
    for path in after.keys() {
        let expected = before.contains_key(path)
            || urls
                .iter()
                .any(|(prev, url)| *path == file_of(url) || *path == file_of(prev))
            || path == "sitemap.xml"
            || path == "_redirects";
        assert!(expected, "{from}: unexpected {path}");
    }
}

// The final review's cases.

#[test]
fn apply_refuses_what_changed_since_the_plan() {
    let files = [
        ("content/index.md", fm("[a](@/a.md) [c](@/c.md)\n")),
        ("content/a.md", fm("")),
        ("content/c.md", fm("")),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    // A destination that appeared.
    let tmp = site_of(&files);
    let plan = planned(&tmp, "content/a.md", "content/b.md");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    tmp.child("content/b.md").write_str("precious").unwrap();
    let before = tree(tmp.path());
    assert!(matches!(
        plan.apply(tmp.path()),
        Err(ApplyError::Changed { .. })
    ));
    assert_eq!(tree(tmp.path()), before);
    // A file the plan edits, changed.
    let tmp = site_of(&files);
    let plan = planned(&tmp, "content/a.md", "content/b.md");
    tmp.child("content/index.md")
        .write_str(&fm("[x](@/c.md) [a](@/a.md)\n"))
        .unwrap();
    let before = tree(tmp.path());
    assert!(matches!(
        plan.apply(tmp.path()),
        Err(ApplyError::Changed { .. })
    ));
    assert_eq!(tree(tmp.path()), before);
    assert!(!tmp.path().join(".reuben-mv").exists());
    // A source that's gone: a sidecar, which nothing edits.
    let tmp = site_of(&files);
    tmp.child("content/c.rhai")
        .write_str("fn f() { 1 }\n")
        .unwrap();
    let plan = planned(&tmp, "content/c.md", "content/d.md");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    std::fs::remove_file(tmp.path().join("content/c.rhai")).unwrap();
    let before = tree(tmp.path());
    assert!(matches!(
        plan.apply(tmp.path()),
        Err(ApplyError::Changed { .. })
    ));
    assert_eq!(tree(tmp.path()), before);
}

#[test]
fn an_include_linking_to_a_new_draft_stops_the_move() {
    let tmp = site_of(&[
        (
            "content/index.md",
            "---\ntitle: T\n---\n{{ include(\"note.md\") }}\n",
        ),
        ("includes/note.md", "[a](@/a.md)\n"),
        ("content/a.md", &fm("")),
        ("content/wip/_dir.toml", "draft = true\n"),
    ]);
    let plan = planned(&tmp, "content/a.md", "content/wip/a.md");
    assert_eq!(names(&plan.problems), ["Draft"], "{:?}", plan.problems);
}

#[cfg(unix)]
#[test]
fn symlinked_layouts_are_read_and_never_replaced() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        ("content/a.md", &fm("")),
        (
            "shared/page.html",
            "<img src=\"/img/x.png\">{{ url_for(\"@/a.md\") }}{{ page.content }}",
        ),
        ("static/img/x.png", "png"),
    ]);
    std::fs::create_dir_all(tmp.path().join("layouts")).unwrap();
    std::os::unix::fs::symlink(
        tmp.path().join("shared/page.html"),
        tmp.path().join("layouts/default.html"),
    )
    .unwrap();
    let plan = planned(&tmp, "content/a.md", "content/blog/a.md");
    assert_eq!(
        names(&plan.problems),
        ["SourceReference"],
        "{:?}",
        plan.problems
    );
    // The link would be rewritten through the symbolic link, which `mv` doesn't follow.
    let plan = planned(&tmp, "static/img/x.png", "static/img/y.png");
    assert_eq!(names(&plan.problems), ["Symlink"], "{:?}", plan.problems);
}

#[test]
fn urls_in_stylesheet_strings_are_skipped() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        (
            "static/css/site.css",
            ".b{content:\"url(\";background:url(../img/x.png)}\n",
        ),
        ("static/img/x.png", "png"),
    ]);
    let plan = planned(&tmp, "static/img/x.png", "static/img/y.png");
    assert_eq!(
        names(&plan.problems),
        ["StaticReference"],
        "{:?}",
        plan.problems
    );
}

#[test]
fn moving_onto_an_index_page_is_one_problem() {
    let tmp = site_of(&[("content/index.md", &fm("")), ("content/a.md", &fm(""))]);
    let plan = planned(&tmp, "content/a.md", "content/index.md");
    assert_eq!(names(&plan.problems), ["FixedName"], "{:?}", plan.problems);
}

#[test]
fn strings_in_image_set_are_read_as_urls() {
    for css in [
        ".b{background:image-set(\"../img/x.png\" 1x, \"../img/z.png\" 2x)}\n",
        ".b{background:-webkit-image-set('../img/x.png' 1x)}\n",
        ".b{background:IMAGE-SET(url(../img/x.png) 1x)}\n",
    ] {
        let tmp = site_of(&[
            ("content/index.md", &fm("")),
            ("static/css/site.css", css),
            ("static/img/x.png", "png"),
            ("static/img/z.png", "png"),
        ]);
        let plan = planned(&tmp, "static/img/x.png", "static/img/y.png");
        assert_eq!(
            names(&plan.problems),
            ["StaticReference"],
            "{css}: {:?}",
            plan.problems
        );
    }
    // A string after the set is text again.
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        (
            "static/css/site.css",
            ".b{background:image-set(\"../img/z.png\" 1x)}.c{content:\"../img/x.png\"}\n",
        ),
        ("static/img/x.png", "png"),
        ("static/img/z.png", "png"),
    ]);
    let plan = planned(&tmp, "static/img/x.png", "static/img/y.png");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
}

#[test]
fn a_stylesheet_with_non_ascii_text_is_read() {
    let tmp = site_of(&[
        ("content/index.md", &fm("")),
        (
            "static/css/site.css",
            ".a::before{content:\"→\"}/* é€ */.b{background:url(../img/x.png)}€€€\n",
        ),
        ("static/img/x.png", "png"),
    ]);
    let plan = planned(&tmp, "static/img/x.png", "static/img/y.png");
    assert_eq!(
        names(&plan.problems),
        ["StaticReference"],
        "{:?}",
        plan.problems
    );
}

#[test]
fn a_move_from_or_to_an_ignored_path_is_refused() {
    let tmp = site_of(&[
        (
            "reuben.toml",
            "ignore = [\"content/wip\", \"static/private\"]\n",
        ),
        ("content/index.md", &page("")),
        ("content/a.md", &page("")),
        ("content/wip/b.md", &page("")),
        ("static/x.txt", "x"),
    ]);
    for (from, to, ignored) in [
        ("content/a.md", "content/wip/a.md", "content/wip/a.md"),
        ("content/wip/b.md", "content/b.md", "content/wip/b.md"),
        (
            "static/x.txt",
            "static/private/x.txt",
            "static/private/x.txt",
        ),
    ] {
        let (_, problems) = run(&tmp, from, to);
        assert!(
            problems
                .iter()
                .any(|p| format!("{p:?}").starts_with("Ignored")
                    && p.to_string().contains(ignored)
                    && p.to_string().contains("`ignore`")),
            "{from} -> {to}: {problems:?}"
        );
    }
}

#[test]
fn moving_an_included_config_file_is_refused() {
    let tmp = site_of(&[
        (
            "reuben.toml",
            "include = [\"static/conf/*.toml\"]\n[params]\nm = { include = \"content/menu.toml\" }\n",
        ),
        ("content/index.md", &page("")),
        ("content/menu.toml", "a = 1\n"),
        ("static/conf/x.toml", "title = \"X\"\n"),
    ]);
    for (from, to) in [
        ("content/menu.toml", "content/menus.toml"),
        ("static/conf", "static/configs"),
    ] {
        let (_, problems) = run(&tmp, from, to);
        assert!(
            problems
                .iter()
                .any(|p| format!("{p:?}").starts_with("ConfigFile")),
            "{from} -> {to}: {problems:?}"
        );
    }
}

#[test]
fn moving_a_config_file_only_an_environment_includes_is_refused() {
    let tmp = site_of(&[
        ("reuben.toml", ""),
        (
            "reuben.prod.toml",
            "[params]\nn = { include = \"content/sec/nav.toml\" }\n",
        ),
        ("content/index.md", &page("")),
        ("content/sec/a.md", &page("")),
        ("content/sec/nav.toml", "a = 1\n"),
    ]);
    let (_, problems) = run(&tmp, "content/sec", "content/sec2");
    assert!(
        problems
            .iter()
            .any(|p| format!("{p:?}").starts_with("ConfigFile")
                && p.to_string().contains("content/sec/nav.toml")),
        "{problems:?}"
    );
}

#[test]
fn a_mention_in_a_file_only_an_environment_includes_is_found() {
    let tmp = site_of(&[
        ("reuben.toml", ""),
        ("reuben.prod.toml", "include = [\"conf/*.toml\"]\n"),
        ("conf/links.toml", "[params]\nlogo = \"/logo.png\"\n"),
        ("content/index.md", &page("")),
        ("static/logo.png", "png"),
    ]);
    let plan = planned(&tmp, "static/logo.png", "static/img/logo.png");
    let all = format!("{:?} {:?}", plan.problems, plan.notes);
    assert!(all.contains("conf/links.toml"), "{all}");
}

#[test]
fn a_mention_in_an_included_config_file_is_found() {
    let tmp = site_of(&[
        ("reuben.toml", "include = [\"conf/*.toml\"]\n"),
        ("conf/links.toml", "[params]\nlogo = \"/logo.png\"\n"),
        ("content/index.md", &page("")),
        ("static/logo.png", "png"),
    ]);
    let plan = planned(&tmp, "static/logo.png", "static/img/logo.png");
    let all = format!("{:?} {:?}", plan.problems, plan.notes);
    assert!(all.contains("conf/links.toml"), "{all}");
}

#[test]
fn a_folder_move_that_ignores_or_unignores_a_file_inside_is_refused() {
    let tmp = site_of(&[
        (
            "reuben.toml",
            "ignore = [\"content/archive/**/*.md\", \"content/blog/x.md\"]\n",
        ),
        ("content/index.md", &page("[a](@/blog/a.md)")),
        ("content/blog/a.md", &page("")),
        ("content/blog/x.md", &page("")),
    ]);
    let (_, problems) = run(&tmp, "content/blog", "content/archive/blog");
    let ignored: Vec<String> = problems
        .iter()
        .filter(|p| format!("{p:?}").starts_with("Ignored"))
        .map(|p| p.to_string())
        .collect();
    assert!(
        ignored
            .iter()
            .any(|m| m.contains("content/archive/blog/a.md")),
        "{problems:?}"
    );
    let (_, problems) = run(&tmp, "content/blog", "content/posts");
    assert!(
        problems
            .iter()
            .any(|p| format!("{p:?}").starts_with("Ignored")
                && p.to_string().contains("content/blog/x.md")),
        "{problems:?}"
    );
}

#[test]
fn an_ignored_top_folder_is_not_scanned() {
    let tmp = site_of(&[
        ("reuben.toml", "ignore = [\"includes\"]\n"),
        ("content/index.md", &page("")),
        ("content/a.md", &page("")),
        ("includes/x.md", "[a](@/a.md) /logo.png"),
        ("static/logo.png", "png"),
    ]);
    ok(&tmp, "static/logo.png", "static/img/logo.png");
    let plan = planned(&tmp, "content/a.md", "content/b.md");
    assert!(
        plan.edits.iter().all(|e| !e.source.starts_with("includes")),
        "{:?}",
        plan.edits
    );
}

// Collections and folder scripts.

fn ok_plan(tmp: &TempDir, from: &str, to: &str) -> MovePlan {
    let plan = planned(tmp, from, to);
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    plan
}

fn notes_of(plan: &MovePlan) -> Vec<String> {
    plan.notes
        .iter()
        .map(|n| format!("{}:{}: {}", n.file.display(), n.line, n.text))
        .collect()
}

fn writing_site(config: &str) -> TempDir {
    site_of(&[
        ("reuben.toml", config),
        ("content/index.md", &page("")),
        ("content/blog/a.md", &page("")),
        ("content/blog/archived/b.md", &page("")),
        ("content/essays/e.md", &page("")),
    ])
}

#[test]
fn moving_a_folder_rewrites_folders_and_exclude() {
    let tmp = writing_site(
        "[collections.writing]\nfolders = [\"blog\", \"essays\"]\nexclude = ['./blog/archived/']\n",
    );
    let plan = ok_plan(&tmp, "content/blog", "content/posts");
    let edits = after_edits(&tmp, &plan);
    assert_eq!(
        edits["reuben.toml"],
        "[collections.writing]\nfolders = [\"posts\", \"essays\"]\nexclude = ['./posts/archived/']\n"
    );
    // A folder inside one named moves the names below it only.
    let tmp = writing_site("[collections.writing]\nfolders = [\"blog/archived\", \"essays\"]\n");
    let plan = ok_plan(&tmp, "content/blog", "content/notes/blog");
    assert_eq!(
        after_edits(&tmp, &plan)["reuben.toml"],
        "[collections.writing]\nfolders = [\"notes/blog/archived\", \"essays\"]\n"
    );
    // A folder beside a named one, sharing the start of its name, changes nothing.
    let tmp = writing_site("[collections.writing]\nfolders = [\"blog\"]\n");
    std::fs::create_dir_all(tmp.path().join("content/bl")).unwrap();
    tmp.child("content/blogroll/r.md")
        .write_str(&page(""))
        .unwrap();
    let plan = ok_plan(&tmp, "content/blogroll", "content/links");
    assert!(!after_edits(&tmp, &plan).contains_key("reuben.toml"));
}

#[test]
fn moving_an_excluded_folder_rewrites_exclude() {
    let tmp = writing_site(
        "[collections.writing]\nfolders = [\"blog\", \"essays\"]\nexclude = [\"blog/archived\"]\n",
    );
    let plan = ok_plan(&tmp, "content/blog/archived", "content/blog/past");
    assert_eq!(
        after_edits(&tmp, &plan)["reuben.toml"],
        "[collections.writing]\nfolders = [\"blog\", \"essays\"]\nexclude = [\"blog/past\"]\n"
    );
}

#[test]
fn values_in_an_included_config_file_are_rewritten() {
    let tmp = writing_site("title = \"S\"\ncollections = { include = \"collections.toml\" }\n");
    tmp.child("collections.toml")
        .write_str("[writing]\nfolders = [\"blog\", \"essays\"]\n")
        .unwrap();
    let plan = ok_plan(&tmp, "content/blog", "content/posts");
    let edits = after_edits(&tmp, &plan);
    assert_eq!(
        edits["collections.toml"],
        "[writing]\nfolders = [\"posts\", \"essays\"]\n"
    );
    assert!(!edits.contains_key("reuben.toml"), "{edits:?}");
    // And through a top-level `include`.
    let tmp = writing_site("include = [\"more.toml\"]\n");
    tmp.child("more.toml")
        .write_str("[collections.writing]\nfolders = [\"blog\"]\n")
        .unwrap();
    let plan = ok_plan(&tmp, "content/blog", "content/posts");
    assert_eq!(
        after_edits(&tmp, &plan)["more.toml"],
        "[collections.writing]\nfolders = [\"posts\"]\n"
    );
}

#[test]
fn values_in_an_environment_file_are_rewritten() {
    let tmp = writing_site("[collections.writing]\nfolders = [\"blog\", \"essays\"]\n");
    tmp.child("reuben.prod.toml")
        .write_str("[collections.writing]\nfolders = [\"blog\"]\n")
        .unwrap();
    let plan = ok_plan(&tmp, "content/blog", "content/posts");
    let edits = after_edits(&tmp, &plan);
    assert_eq!(
        edits["reuben.toml"],
        "[collections.writing]\nfolders = [\"posts\", \"essays\"]\n"
    );
    assert_eq!(
        edits["reuben.prod.toml"],
        "[collections.writing]\nfolders = [\"posts\"]\n"
    );
    // A collection only an environment sets up, in a file only it includes.
    let tmp = writing_site("title = \"S\"\n");
    tmp.child("reuben.prod.toml")
        .write_str("include = [\"prod/*.toml\"]\n")
        .unwrap();
    tmp.child("prod/c.toml")
        .write_str("[collections.extra]\nfolders = [\"blog\"]\n")
        .unwrap();
    let plan = ok_plan(&tmp, "content/blog", "content/posts");
    assert_eq!(
        after_edits(&tmp, &plan)["prod/c.toml"],
        "[collections.extra]\nfolders = [\"posts\"]\n"
    );
}

#[test]
fn moving_a_top_folder_renames_its_entry() {
    let tmp = writing_site("[collections.blog]\nname = \"journal\"\nsort = \"title\"\n");
    tmp.child("reuben.prod.toml")
        .write_str("collections.blog.sort = \"date\"\n")
        .unwrap();
    let plan = ok_plan(&tmp, "content/blog", "content/posts");
    let edits = after_edits(&tmp, &plan);
    assert_eq!(
        edits["reuben.toml"],
        "[collections.posts]\nname = \"journal\"\nsort = \"title\"\n"
    );
    assert_eq!(
        edits["reuben.prod.toml"],
        "collections.posts.sort = \"date\"\n"
    );
    // A folder moving to a top folder whose name an entry already has can't take its entry along.
    let tmp = writing_site(
        "[collections.blog]\nname = \"journal\"\n\n[collections.posts]\nname = \"p\"\nfolders = [\"essays\"]\n",
    );
    let plan = planned(&tmp, "content/blog", "content/posts");
    assert_eq!(
        names(&plan.problems),
        ["CollectionKey"],
        "{:?}",
        plan.problems
    );
    let shown = plan.problems[0].to_string();
    assert!(
        shown.contains("reuben.toml") && shown.contains("collections.posts"),
        "{shown}"
    );
}

/// A site whose home page reads the collection `blog` on line 4, and whose layout reads it on line 2.
fn read_by_name(config: &str) -> TempDir {
    site_of(&[
        ("reuben.toml", config),
        (
            "content/index.md",
            "---\ntitle: Home\n---\n{{ collections.blog.len() }}\n",
        ),
        ("content/blog/a.md", &page("")),
        (
            "layouts/default.html",
            "<main>{{ page.content }}</main>\n{{ collections[\"blog\"].len() }}\n",
        ),
        // A read on line 3 of a script, and a map's own `collections`, which isn't the site's.
        (
            "content/blog/a.rhai",
            "let a = 1;\nlet b = 2;\nlet n = collections .blog.len();\nlet d = #{ collections: 1 }.collections.blog;\n",
        ),
    ])
}

#[test]
fn a_renamed_collection_read_by_a_script_is_a_problem() {
    for config in ["[collections.blog]\nsort = \"title\"\n", ""] {
        let tmp = read_by_name(config);
        let plan = planned(&tmp, "content/blog", "content/posts");
        assert_eq!(
            names(&plan.problems),
            ["CollectionReadBy"],
            "{:?}",
            plan.problems
        );
        let MoveProblem::CollectionReadBy { name, files, .. } = &plan.problems[0] else {
            unreachable!()
        };
        assert_eq!(name, "blog");
        assert_eq!(
            *files,
            [
                (PathBuf::from("content/blog/a.rhai"), 3),
                (PathBuf::from("content/index.md"), 4),
                (PathBuf::from("layouts/default.html"), 2)
            ]
        );
        let shown = plan.problems[0].to_string();
        assert!(
            shown.contains("`posts`") && shown.contains("name = \"blog\""),
            "{shown}"
        );
        let before = tree(tmp.path());
        assert!(plan.apply(tmp.path()).is_err());
        assert_eq!(tree(tmp.path()), before);
    }
    // Moved under another folder, the collection is gone.
    let tmp = read_by_name("");
    let plan = planned(&tmp, "content/blog", "content/notes/blog");
    assert_eq!(
        names(&plan.problems),
        ["CollectionReadBy"],
        "{:?}",
        plan.problems
    );
    assert!(
        plan.problems[0].to_string().contains("gone"),
        "{}",
        plan.problems[0]
    );
}

#[test]
fn setting_name_first_lets_the_move_through() {
    let tmp = read_by_name("[collections.blog]\nname = \"blog\"\n");
    let plan = ok_plan(&tmp, "content/blog", "content/posts");
    assert_eq!(
        after_edits(&tmp, &plan)["reuben.toml"],
        "[collections.posts]\nname = \"blog\"\n"
    );
    plan.apply(tmp.path()).unwrap();
    let site = Site::load(tmp.path()).unwrap();
    assert_eq!(
        site.collections.get("posts").map(|d| d.name.as_str()),
        Some("blog")
    );
}

#[test]
fn moving_a_folder_rewrites_scripts_paths() {
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        (
            "content/blog/_dir.toml",
            "scripts = [\"../shared/x.rhai\", \"inner.rhai\", './deeper/../inner2.rhai']\n",
        ),
        ("content/blog/a.md", &page("")),
        ("content/blog/inner.rhai", "fn i() { 1 }\n"),
        ("content/blog/inner2.rhai", "fn j() { 1 }\n"),
        ("content/shared/x.rhai", "fn x() { 1 }\n"),
        ("content/shared/s.md", &page("")),
    ]);
    let plan = ok_plan(&tmp, "content/blog", "content/notes/blog");
    let edits = after_edits(&tmp, &plan);
    assert_eq!(
        edits["content/notes/blog/_dir.toml"],
        "scripts = [\"../../shared/x.rhai\", \"inner.rhai\", './deeper/../inner2.rhai']\n"
    );
    plan.apply(tmp.path()).unwrap();
    assert!(Site::load(tmp.path()).unwrap().load_errors.is_empty());
}

#[test]
fn moving_a_folder_with_a_named_script_rewrites_outside_names() {
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        ("content/_dir.toml", "scripts = [\"shared/x.rhai\"]\n"),
        (
            "content/blog/_dir.toml",
            "scripts = [\"../shared/y.rhai\"]\n",
        ),
        ("content/blog/a.md", &page("")),
        ("content/shared/x.rhai", "fn x() { 1 }\n"),
        ("content/shared/y.rhai", "fn y() { 1 }\n"),
        ("content/shared/s.md", &page("")),
    ]);
    let plan = ok_plan(&tmp, "content/shared", "content/lib");
    let edits = after_edits(&tmp, &plan);
    assert_eq!(edits["content/_dir.toml"], "scripts = [\"lib/x.rhai\"]\n");
    assert_eq!(
        edits["content/blog/_dir.toml"],
        "scripts = [\"../lib/y.rhai\"]\n"
    );
    plan.apply(tmp.path()).unwrap();
    assert!(Site::load(tmp.path()).unwrap().load_errors.is_empty());
}

#[test]
fn a_page_moving_under_other_folder_scripts_gets_a_note() {
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        ("content/a.md", &page("")),
        ("content/blog/_dir.toml", "scripts = [\"b.rhai\"]\n"),
        ("content/blog/b.rhai", "fn b() { 1 }\n"),
        ("content/blog/c.md", &page("")),
    ]);
    let plan = ok_plan(&tmp, "content/a.md", "content/blog/a.md");
    assert!(
        notes_of(&plan).iter().any(|n| n
            == "content/blog/a.md:1: takes other folder defaults at its new place, so it may look different: `scripts`"),
        "{:?}",
        notes_of(&plan)
    );
    // The same scripts named another way are no change.
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        ("content/_dir.toml", "scripts = [\"s.rhai\"]\n"),
        ("content/s.rhai", "fn s() { 1 }\n"),
        ("content/x/a.md", &page("")),
    ]);
    let plan = ok_plan(&tmp, "content/x/a.md", "content/y/a.md");
    assert!(
        !notes_of(&plan).iter().any(|n| n.contains("scripts")),
        "{:?}",
        notes_of(&plan)
    );
}

#[test]
fn a_page_leaving_a_collection_gets_a_note() {
    let tmp = site_of(&[
        (
            "reuben.toml",
            "[collections.writing]\nfolders = [\"blog\"]\n",
        ),
        ("content/index.md", &page("")),
        ("content/blog/a.md", &page("")),
        ("content/blog/b.md", &page("")),
        ("content/docs/d.md", &page("")),
        (
            "layouts/default.html",
            "<main>{{ page.content }}</main>\n{{ collections.blog.len() }} {{ collections[\"docs\"].len() }}\n",
        ),
    ]);
    let plan = ok_plan(&tmp, "content/blog/a.md", "content/docs/a.md");
    assert!(
        notes_of(&plan).iter().any(|n| n
            == "content/docs/a.md:1: is in other collections at its new place: leaves `blog` (read at \
                layouts/default.html:2), `writing`; joins `docs` (read at layouts/default.html:2)"),
        "{:?}",
        notes_of(&plan)
    );
    // A folder that moves with its collection keeps every page in it.
    std::fs::remove_file(tmp.path().join("layouts/default.html")).unwrap();
    let plan = ok_plan(&tmp, "content/blog", "content/posts");
    assert!(
        !notes_of(&plan).iter().any(|n| n.contains("collections")),
        "{:?}",
        notes_of(&plan)
    );
}

#[test]
fn a_page_moving_beside_a_folder_script_of_its_name_is_a_problem() {
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        ("content/a.md", &page("")),
        ("content/blog/_dir.toml", "scripts = [\"x.rhai\"]\n"),
        ("content/blog/x.rhai", "fn x() { 1 }\n"),
        ("content/blog/c.md", &page("")),
    ]);
    let plan = planned(&tmp, "content/a.md", "content/blog/X.md");
    assert_eq!(
        names(&plan.problems),
        ["SidecarOntoScript"],
        "{:?}",
        plan.problems
    );
    let shown = plan.problems[0].to_string();
    assert!(
        shown.contains("content/blog/X.md") && shown.contains("content/blog/x.rhai"),
        "{shown}"
    );
}

#[test]
fn a_folder_script_alone_still_cant_move() {
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        ("content/blog/_dir.toml", "scripts = [\"x.rhai\"]\n"),
        ("content/blog/x.rhai", "fn x() { 1 }\n"),
        ("content/blog/c.md", &page("")),
    ]);
    let plan = planned(&tmp, "content/blog/x.rhai", "content/blog/y.rhai");
    assert_eq!(names(&plan.problems), ["NotMovable"], "{:?}", plan.problems);
}

#[test]
fn every_collection_problem_at_once() {
    let tmp = read_by_name("[collections.writing]\nfolders = [{ include = \"folders.toml\" }]\n");
    tmp.child("folders.toml")
        .write_str("items = [\"blog\"]\n")
        .unwrap();
    tmp.child("content/notes/blog/z.md")
        .write_str(&page(""))
        .unwrap();
    let plan = planned(&tmp, "content/blog", "content/notes");
    assert_eq!(
        names(&plan.problems),
        ["CollectionReadBy", "ConfigValue", "DestinationExists"],
        "{:?}",
        plan.problems
    );
    let before = tree(tmp.path());
    assert!(plan.apply(tmp.path()).is_err());
    assert_eq!(tree(tmp.path()), before);
}

#[test]
fn a_moved_collection_site_builds_the_same() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sites/collections");
    let outer = TempDir::new().unwrap();
    let site = outer.child("site");
    for entry in walkdir::WalkDir::new(&src)
        .into_iter()
        .filter_map(Result::ok)
    {
        let rel = entry.path().strip_prefix(&src).unwrap();
        if entry.file_type().is_file() {
            site.child(rel).write_file(entry.path()).unwrap();
        }
    }
    builds_the_same(site.path(), "content/posts", "content/articles");
    let text = std::fs::read_to_string(site.path().join("reuben.toml")).unwrap();
    assert!(text.starts_with("[collections.articles]\n"), "{text}");
    // The guide is read by its name, which it takes from its folder.
    let loaded = Site::load(site.path()).unwrap();
    let plan = plan(&loaded, &request("content/guide", "content/handbook"));
    assert_eq!(
        names(&plan.problems),
        ["CollectionReadBy"],
        "{:?}",
        plan.problems
    );
}

#[test]
fn a_collection_the_move_would_break_is_a_problem() {
    // Under another folder, `blog` is no top folder, so its entry needs `folders`.
    let tmp = writing_site("[collections.blog]\nsort = \"title\"\n");
    let plan = planned(&tmp, "content/blog", "content/notes/blog");
    assert_eq!(
        names(&plan.problems),
        ["WouldCollide"],
        "{:?}",
        plan.problems
    );
    let shown = plan.problems[0].to_string();
    assert!(
        shown.contains("`[collections.blog]` isn't a folder under content/"),
        "{shown}"
    );
}

// The Task 7 review's cases.

#[test]
fn renaming_onto_a_key_another_file_sets_up_is_refused() {
    let tmp = writing_site("include = [\"more.toml\"]\n\n[collections.blog]\nsort = \"title\"\n");
    tmp.child("more.toml")
        .write_str("[collections.posts]\nfolders = [\"essays\"]\n")
        .unwrap();
    let plan = planned(&tmp, "content/blog", "content/posts");
    assert_eq!(
        names(&plan.problems),
        ["CollectionKey"],
        "{:?}",
        plan.problems
    );
    let shown = plan.problems[0].to_string();
    assert!(
        shown.starts_with("reuben.toml: `collections.blog`") && shown.contains("in `more.toml`"),
        "{shown}"
    );
    assert!(
        plan.edits
            .iter()
            .all(|e| e.file != Path::new("reuben.toml")),
        "{:?}",
        plan.edits
    );
}

#[test]
fn a_value_one_config_writes_hides_none_another_cant_place() {
    let tmp = writing_site("[collections.writing]\nfolders = [\"blog\"]\n");
    tmp.child("reuben.prod.toml")
        .write_str("[collections.writing]\nfolders = [{ include = \"f.toml\" }]\n")
        .unwrap();
    tmp.child("f.toml")
        .write_str("items = [\"blog\", \"essays\"]\n")
        .unwrap();
    let plan = planned(&tmp, "content/blog", "content/posts");
    assert_eq!(
        names(&plan.problems),
        ["ConfigValue"],
        "{:?}",
        plan.problems
    );
    assert!(
        plan.problems[0]
            .to_string()
            .starts_with("reuben.prod.toml: `collections.writing.folders`"),
        "{}",
        plan.problems[0]
    );
}

#[test]
fn an_entry_that_would_name_the_wrong_folder_is_removed() {
    let config = "[collections.writing]\nfolders = [\n  \"blog\",\n  \"essays\", # the essays\n]\nexclude = [\"blog/archived\", \"blog/drafts\"]\n";
    let site = || {
        let tmp = writing_site(config);
        tmp.child("content/blog/drafts/c.md")
            .write_str(&page(""))
            .unwrap();
        tmp
    };
    let tmp = site();
    let plan = ok_plan(&tmp, "content/blog/archived", "content/past");
    assert_eq!(
        after_edits(&tmp, &plan)["reuben.toml"],
        "[collections.writing]\nfolders = [\n  \"blog\",\n  \"essays\", # the essays\n]\nexclude = [\"blog/drafts\"]\n"
    );
    assert_eq!(
        notes_of(&plan),
        [
            "reuben.toml:6: `blog/archived` leaves `exclude` of `writing`, since `past` is outside every folder of `writing`"
        ]
    );
    let plan = ok_plan(&tmp, "content/essays", "content/blog/essays");
    assert_eq!(
        after_edits(&tmp, &plan)["reuben.toml"],
        "[collections.writing]\nfolders = [\n  \"blog\",\n]\nexclude = [\"blog/archived\", \"blog/drafts\"]\n"
    );
    assert_eq!(
        notes_of(&plan),
        [
            "reuben.toml:4: `essays` leaves `folders` of `writing`, since `blog/essays` is inside `blog`, which `writing` spans already"
        ]
    );
    // The site as the move leaves it builds.
    plan.apply(tmp.path()).unwrap();
    built(tmp.path(), "after");
    // Moving inside the collection removes nothing.
    let tmp = site();
    let plan = ok_plan(&tmp, "content/blog/archived", "content/essays/archived");
    assert!(notes_of(&plan).is_empty(), "{:?}", notes_of(&plan));
    // Neighbours that go together get a note each, at the line each was on.
    let tmp = site_of(&[
        (
            "reuben.toml",
            "[collections.writing]\nfolders = [\"blog\"]\nexclude = [\n  \"blog/x/one\",\n  \"blog/x/two\",\n]\n",
        ),
        ("content/index.md", &page("")),
        ("content/blog/a.md", &page("")),
        ("content/blog/x/one/b.md", &page("")),
        ("content/blog/x/two/c.md", &page("")),
    ]);
    let plan = ok_plan(&tmp, "content/blog/x", "content/x");
    assert_eq!(
        after_edits(&tmp, &plan)["reuben.toml"],
        "[collections.writing]\nfolders = [\"blog\"]\nexclude = [\n]\n"
    );
    assert_eq!(
        notes_of(&plan),
        [
            "reuben.toml:4: `blog/x/one` leaves `exclude` of `writing`, since `x/one` is outside every folder of `writing`",
            "reuben.toml:5: `blog/x/two` leaves `exclude` of `writing`, since `x/two` is outside every folder of `writing`",
        ]
    );
}

#[test]
fn a_page_moved_into_a_new_folder_joins_its_collection() {
    // A folder's own collection that nothing reads by name is no news.
    let tmp = writing_site("");
    let plan = ok_plan(&tmp, "content/blog/a.md", "content/notes/a.md");
    assert!(
        !notes_of(&plan).iter().any(|n| n.contains("collections")),
        "{:?}",
        notes_of(&plan)
    );
    // One a script reads is, at the script's place after the move.
    tmp.child("content/blog/a.rhai")
        .write_str("let n = collections.notes;\n")
        .unwrap();
    let plan = ok_plan(&tmp, "content/blog/a.md", "content/notes/a.md");
    assert!(
        notes_of(&plan).iter().any(|n| n
            == "content/notes/a.md:1: is in other collections at its new place: joins `notes` (read at \
                content/notes/a.rhai:1)"),
        "{:?}",
        notes_of(&plan)
    );
}

#[test]
fn a_key_that_cant_be_renamed_is_one_problem() {
    let tmp = read_by_name(
        "[collections.blog]\nname = \"blog\"\n\n[collections.posts]\nname = \"p\"\nfolders = [\"blog\"]\n",
    );
    let plan = planned(&tmp, "content/blog", "content/posts");
    assert_eq!(
        names(&plan.problems),
        ["CollectionKey"],
        "{:?}",
        plan.problems
    );
}

#[test]
fn comments_and_strings_dont_read_a_collection() {
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        ("content/blog/a.md", &page("")),
        (
            "content/blog/a.rhai",
            "// was collections.blog\nlet s = \"collections.blog\";\n/* collections[\"blog\"] */\nlet t = `${collections.blog.len()}`;\n",
        ),
    ]);
    let plan = planned(&tmp, "content/blog", "content/posts");
    let MoveProblem::CollectionReadBy { files, .. } = &plan.problems[0] else {
        panic!("{:?}", plan.problems)
    };
    assert_eq!(*files, [(PathBuf::from("content/blog/a.rhai"), 4)]);
}

#[test]
fn a_collection_error_the_site_has_is_not_one_the_move_makes() {
    let tmp = writing_site("[collections.ghost]\nsort = \"title\"\n");
    let plan = planned(&tmp, "content/blog", "content/posts");
    assert_eq!(names(&plan.problems), ["LoadError"], "{:?}", plan.problems);
}

#[test]
fn a_collection_left_empty_that_scripts_read_is_a_problem() {
    let tmp = site_of(&[
        (
            "content/index.md",
            "---\ntitle: Home\n---\n{{ collections.blog.len() }}\n",
        ),
        ("content/blog/posts/a.md", &page("")),
    ]);
    for (from, to) in [
        ("content/blog/posts", "content/posts"),
        ("content/blog/posts/a.md", "content/news/a.md"),
    ] {
        let plan = planned(&tmp, from, to);
        assert_eq!(
            names(&plan.problems),
            ["CollectionReadBy"],
            "{from}: {:?}",
            plan.problems
        );
        assert!(
            plan.problems[0].to_string().contains("would be gone"),
            "{}",
            plan.problems[0]
        );
    }
    // One that keeps a member, or is set up, stays.
    tmp.child("content/blog/b.md").write_str(&page("")).unwrap();
    ok_plan(&tmp, "content/blog/posts", "content/posts");
    std::fs::remove_file(tmp.path().join("content/blog/b.md")).unwrap();
    tmp.child("reuben.toml")
        .write_str("[collections.blog]\nsort = \"title\"\n")
        .unwrap();
    ok_plan(&tmp, "content/blog/posts/a.md", "content/news/a.md");
}

#[test]
fn a_folder_script_named_twice_on_a_path_after_the_move_is_a_problem() {
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        ("content/t.rhai", "fn t() { 1 }\n"),
        ("content/a/_dir.toml", "scripts = [\"../t.rhai\"]\n"),
        ("content/a/p.md", &page("")),
        ("content/b/_dir.toml", "scripts = [\"../t.rhai\"]\n"),
        ("content/b/q.md", &page("")),
    ]);
    let plan = planned(&tmp, "content/a", "content/b/a");
    assert_eq!(
        names(&plan.problems),
        ["ScriptTwice"],
        "{:?}",
        plan.problems
    );
    assert_eq!(
        plan.problems[0].to_string(),
        "content/a/_dir.toml: `scripts`: `content/t.rhai` would be a folder script of `content/b/_dir.toml` too, so it \
         would run twice for the pages here; remove it from one of them first"
    );
    // Beside each other is fine.
    ok_plan(&tmp, "content/a", "content/c");
    // A script that moves is named at its new place.
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        ("content/a/t.rhai", "fn t() { 1 }\n"),
        ("content/a/_dir.toml", "scripts = [\"t.rhai\"]\n"),
        ("content/a/p.md", &page("")),
        ("content/b/_dir.toml", "scripts = [\"../a/t.rhai\"]\n"),
        ("content/b/q.md", &page("")),
    ]);
    let plan = planned(&tmp, "content/a", "content/b/a");
    assert_eq!(
        plan.problems
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>(),
        [
            "content/a/_dir.toml: `scripts`: `content/b/a/t.rhai` would be a folder script of `content/b/_dir.toml` \
          too, so it would run twice for the pages here; remove it from one of them first"
        ]
    );
}

#[test]
fn a_folder_of_scripts_alone_moves() {
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        (
            "content/blog/_dir.toml",
            "scripts = [\"../shared/cards.rhai\"]\n",
        ),
        ("content/blog/a.md", &page("")),
        ("content/shared/cards.rhai", "fn card() { \"c\" }\n"),
    ]);
    let plan = ok_plan(&tmp, "content/shared", "content/common");
    assert_eq!(
        plan.renames,
        [(
            PathBuf::from("content/shared"),
            PathBuf::from("content/common")
        )]
    );
    assert_eq!(
        after_edits(&tmp, &plan)["content/blog/_dir.toml"],
        "scripts = [\"../common/cards.rhai\"]\n"
    );
    builds_the_same(tmp.path(), "content/shared", "content/common");
}

#[test]
fn a_destination_that_exists_is_named_once() {
    let tmp = site_of(&[
        ("content/index.md", &page("")),
        ("content/a.md", &page("")),
        ("content/blog/b.md", &page("")),
    ]);
    let plan = planned(&tmp, "content/a.md", "content/blog/b.md");
    assert_eq!(
        plan.problems
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>(),
        ["`content/a.md` can't move to `content/blog/b.md`, which exists"]
    );
}

// A paginated file and a `generate` file move as their files.

/// A site under an outer folder, which `built` writes beside it, with its root.
fn site_in(files: &[(&str, &str)]) -> (TempDir, PathBuf) {
    let outer = TempDir::new().unwrap();
    for (path, text) in files {
        outer.child("site").child(path).write_str(text).unwrap();
    }
    let root = outer.path().join("site");
    (outer, root)
}

/// What moving `from` to `to` in the site at `root` moves, as (previous URL, URL) for each page, once it is checked to
/// plan with no problems; then the move is made and the site built.
fn move_and_build(
    root: &Path,
    from: &str,
    to: &str,
) -> (
    Vec<(String, String)>,
    std::collections::BTreeMap<String, String>,
) {
    let site = Site::load(root).unwrap();
    let plan = plan(&site, &request(from, to));
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    let (moved, _) = moved(&site, &request(from, to));
    let mut pages: Vec<(String, String)> = moved
        .iter()
        .filter(|m| m.kind == MovedKind::Page)
        .map(|m| (m.prev_url.clone(), m.url.clone()))
        .collect();
    pages.sort();
    plan.apply(root).unwrap();
    (pages, built(root, "after"))
}

/// A site whose `content/blog/index.md` lists `data.nums.list` one to a page, three pages, each linking to the next.
fn paged_blog() -> (TempDir, PathBuf) {
    site_in(&[
        ("content/index.md", &fm("[blog](@/blog/index.md)\n")),
        (
            "content/blog/index.md",
            "---\ntitle: Blog\nlayout: list\npaginate:\n  from: data.nums.list\n  size: 1\n---\nlist\n",
        ),
        ("content/blog/a.md", &fm("")),
        ("data/nums.toml", "list = [1, 2, 3]\n"),
        (
            "layouts/list.html",
            "<main>{{ content }} next={{ pager.next }}</main>\n",
        ),
    ])
}

#[test]
fn a_paginated_file_moves_and_its_numbered_pages_follow() {
    let (_outer, root) = paged_blog();
    let (pages, after) = move_and_build(&root, "content/blog/index.md", "content/news/index.md");
    assert_eq!(pages, [("/blog/".to_string(), "/news/".to_string())]);
    assert!(
        after["news/index.html"].contains("next=/news/page/2/"),
        "{after:?}"
    );
    assert!(
        after["news/page/2/index.html"].contains("next=/news/page/3/"),
        "{after:?}"
    );
    assert!(after.contains_key("news/page/3/index.html"), "{after:?}");
    // Each page's previous address redirects to where it is now.
    for (prev, now) in [
        ("blog/index.html", "/news/"),
        ("blog/page/2/index.html", "/news/page/2/"),
        ("blog/page/3/index.html", "/news/page/3/"),
    ] {
        assert!(after[prev].contains(now), "{prev}: {}", after[prev]);
    }
    assert!(
        after["index.html"].contains("href=\"/news/\""),
        "{}",
        after["index.html"]
    );
}

#[test]
fn a_folder_holding_a_paginated_file_moves() {
    let (_outer, root) = paged_blog();
    let (pages, after) = move_and_build(&root, "content/blog", "content/news");
    assert_eq!(
        pages,
        [
            ("/blog/".to_string(), "/news/".to_string()),
            ("/blog/a/".to_string(), "/news/a/".to_string())
        ]
    );
    assert!(
        after["news/page/2/index.html"].contains("next=/news/page/3/"),
        "{after:?}"
    );
    assert!(
        after["blog/page/3/index.html"].contains("/news/page/3/"),
        "{after:?}"
    );
    assert!(
        after["index.html"].contains("href=\"/news/\""),
        "{}",
        after["index.html"]
    );
}

/// A site whose `content/team/member.md` makes a page at `address` for each of `data.team`'s two entries.
fn team_site(address: &str) -> (TempDir, PathBuf) {
    let member = format!(
        "---\ntitle: T\ngenerate:\n  from: data.team\n  address: \"{address}\"\n---\nmember\n"
    );
    site_in(&[
        ("content/index.md", &fm("")),
        ("content/team/member.md", &member),
        (
            "data/team.toml",
            "[alice]\nname = \"A\"\n\n[bob]\nname = \"B\"\n",
        ),
    ])
}

#[test]
fn a_generate_file_whose_pages_stay_put_moves() {
    for from in ["content/team/member.md", "content/team"] {
        let (_outer, root) = team_site("/team/:slug/");
        let to = from.replace("team", "people");
        let (pages, after) = move_and_build(&root, from, &to);
        // The file has no address of its own, and its pages keep theirs.
        assert_eq!(pages, [(String::new(), String::new())], "{from}");
        assert!(
            after.contains_key("team/alice/index.html"),
            "{from}: {after:?}"
        );
        assert!(
            after.contains_key("team/bob/index.html"),
            "{from}: {after:?}"
        );
        assert!(root.join(&to).exists(), "{from}");
    }
}

/// A site whose `content/team/member.md`, with `generate` lines `table`, makes a page for each of `data.team`'s two
/// entries, beside a home page and a layout that shows each page's URL.
fn generator_site(file: &str, table: &str) -> (TempDir, PathBuf) {
    let member = format!("---\ntitle: T\ngenerate:\n  from: data.team\n{table}---\nmember\n");
    site_in(&[
        ("content/index.md", &fm("")),
        (file, &member),
        (
            "data/team.toml",
            "[alice]\nname = \"A\"\n\n[bob]\nname = \"B\"\n",
        ),
    ])
}

/// The plan for moving `from` to `to` in the site at `root`, checked to have no problems.
fn clean_plan(root: &Path, from: &str, to: &str) -> MovePlan {
    let site = Site::load(root).unwrap();
    let plan = plan(&site, &request(from, to));
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    plan
}

/// The patterns `plan` adds, by file.
fn patterns(plan: &MovePlan) -> Vec<(String, Vec<String>)> {
    plan.prev_patterns
        .iter()
        .map(|(f, p)| (f.to_string_lossy().replace('\\', "/"), p.clone()))
        .collect()
}

/// That each of `prev` in the built site `after` redirects to `now`.
fn redirects_to(after: &std::collections::BTreeMap<String, String>, prev: &[&str], now: &str) {
    for prev in prev {
        let file = format!("{}index.html", prev.trim_start_matches('/'));
        let text = after
            .get(&file)
            .unwrap_or_else(|| panic!("no {file} in {:?}", after.keys()));
        assert!(text.contains(now), "{file}: {text}");
    }
}

#[test]
fn a_place_pattern_keeps_each_pages_previous_address() {
    for (from, to, file) in [
        (
            "content/team/member.md",
            "content/people/member.md",
            "content/people/member.md",
        ),
        ("content/team", "content/people", "content/people/member.md"),
    ] {
        let (_outer, root) =
            generator_site("content/team/member.md", "  address: \"/:path/:slug/\"\n");
        let plan = clean_plan(&root, from, to);
        assert_eq!(
            patterns(&plan),
            [(file.to_string(), vec!["/team/:slug/".to_string()])],
            "{from}"
        );
        let (_, after) = move_and_build(&root, from, to);
        assert_eq!(
            std::fs::read_to_string(root.join(file)).unwrap(),
            "---\ntitle: T\ngenerate:\n  from: data.team\n  address: \"/:path/:slug/\"\n  prev_address: \
             [\"/team/:slug/\"]\n---\nmember\n"
        );
        assert!(after.contains_key("people/alice/index.html"), "{after:?}");
        redirects_to(&after, &["/team/alice/"], "/people/alice/");
        redirects_to(&after, &["/team/bob/"], "/people/bob/");
    }
    // Moved again, it gains the second previous pattern, and both redirect.
    let (_outer, root) = generator_site("content/team/member.md", "  address: \"/:path/:slug/\"\n");
    move_and_build(&root, "content/team", "content/people");
    let plan = clean_plan(&root, "content/people", "content/crew");
    assert_eq!(
        patterns(&plan),
        [(
            "content/crew/member.md".to_string(),
            vec!["/people/:slug/".to_string()]
        )]
    );
    let (_, after) = move_and_build(&root, "content/people", "content/crew");
    redirects_to(&after, &["/team/alice/", "/people/alice/"], "/crew/alice/");
}

#[test]
fn section_filename_date_and_title_tokens_are_frozen() {
    // (where the file is, its `generate` lines, where it goes, the pattern added, a previous address and its page).
    for (file, table, to, pattern, prev, now) in [
        (
            "content/team/sub/member.md",
            "  address: /:section/:slug/\n",
            "content/crew/sub/member.md",
            "/team/:slug/",
            "/team/alice/",
            "/crew/alice/",
        ),
        (
            "content/team/member.md",
            "  address: /:filename/:slug/\n",
            "content/team/crew.md",
            "/member/:slug/",
            "/member/alice/",
            "/crew/alice/",
        ),
        // The file's own date, from its name, stands for each item's without `generate.date`.
        (
            "content/team/2024-05-01-member.md",
            "  address: /:year/:month/:filename/:slug/\n",
            "content/team/2025-06-02-crew.md",
            "/2024/05/member/:slug/",
            "/2024/05/member/alice/",
            "/2025/06/crew/alice/",
        ),
        // The item's own date isn't frozen.
        (
            "content/team/member.md",
            "  address: /:path/:year/:slug/\n  date: when\n",
            "content/crew/member.md",
            "/team/:year/:slug/",
            "/team/2020/alice/",
            "/crew/2020/alice/",
        ),
    ] {
        let (_outer, root) = generator_site(file, table);
        if table.contains("date: when") {
            std::fs::write(
                root.join("data/team.toml"),
                "[alice]\nwhen = \"2020-01-01\"\n\n[bob]\nwhen = \"2021-01-01\"\n",
            )
            .unwrap();
        }
        let plan = clean_plan(&root, file, to);
        assert_eq!(
            patterns(&plan),
            [(to.to_string(), vec![pattern.to_string()])],
            "{file}"
        );
        let (_, after) = move_and_build(&root, file, to);
        redirects_to(&after, &[prev], now);
    }
}

#[test]
fn toml_front_matter_gets_its_pattern_too() {
    let member = "+++\ntitle = \"T\"\n\n[generate]\nfrom = \"data.team\"\naddress = \"/:path/:slug/\"\n+++\nmember\n";
    let (_outer, root) = site_in(&[
        ("content/index.md", &fm("")),
        ("content/team/member.md", member),
        ("data/team.toml", "[alice]\nname = \"A\"\n"),
    ]);
    let (_, after) = move_and_build(&root, "content/team", "content/people");
    assert_eq!(
        std::fs::read_to_string(root.join("content/people/member.md")).unwrap(),
        "+++\ntitle = \"T\"\n\n[generate]\nprev_address = [\"/team/:slug/\"]\nfrom = \"data.team\"\naddress = \
         \"/:path/:slug/\"\n+++\nmember\n"
    );
    redirects_to(&after, &["/team/alice/"], "/people/alice/");
}

#[test]
fn a_title_from_a_dir_toml_is_frozen_without_generate_title() {
    let member = "---\ngenerate:\n  from: data.team\n  address: /:title/:slug/\n---\nmember\n";
    let (_outer, root) = site_in(&[
        ("content/index.md", &fm("")),
        ("content/team/_dir.toml", "title = \"The Crew\"\n"),
        ("content/team/member.md", member),
        ("content/people/_dir.toml", "title = \"People\"\n"),
        ("data/team.toml", "[alice]\nname = \"A\"\n"),
    ]);
    let plan = clean_plan(&root, "content/team/member.md", "content/people/member.md");
    assert_eq!(
        patterns(&plan),
        [(
            "content/people/member.md".to_string(),
            vec!["/the-crew/:slug/".to_string()]
        )]
    );
    let (_, after) = move_and_build(&root, "content/team/member.md", "content/people/member.md");
    redirects_to(&after, &["/the-crew/alice/"], "/people/alice/");
}

#[test]
fn a_prev_address_string_becomes_a_list() {
    let (_outer, root) = generator_site(
        "content/team/member.md",
        "  address: /:path/:slug/\n  prev_address: /crew/:slug/\n",
    );
    let (_, after) = move_and_build(&root, "content/team", "content/people");
    assert_eq!(
        std::fs::read_to_string(root.join("content/people/member.md")).unwrap(),
        "---\ntitle: T\ngenerate:\n  from: data.team\n  address: /:path/:slug/\n  prev_address: [/crew/:slug/, \
         \"/team/:slug/\"]\n---\nmember\n"
    );
    redirects_to(&after, &["/crew/alice/", "/team/alice/"], "/people/alice/");
}

#[test]
fn a_place_token_only_in_prev_address_is_frozen_there() {
    // The address stays, but the redirects the previous pattern gives would move with the file.
    let (_outer, root) = generator_site(
        "content/team/member.md",
        "  address: /team/:slug/\n  prev_address:\n    - /:section/x/:slug/\n",
    );
    let plan = clean_plan(&root, "content/team", "content/people");
    assert!(patterns(&plan).is_empty(), "{:?}", patterns(&plan));
    assert_eq!(
        plan.replaced_patterns,
        [(
            PathBuf::from("content/people/member.md"),
            vec![(
                "/:section/x/:slug/".to_string(),
                "/team/x/:slug/".to_string()
            )]
        )]
    );
    let (_, after) = move_and_build(&root, "content/team", "content/people");
    assert_eq!(
        std::fs::read_to_string(root.join("content/people/member.md")).unwrap(),
        "---\ntitle: T\ngenerate:\n  from: data.team\n  address: /team/:slug/\n  prev_address:\n    - \
         \"/team/x/:slug/\"\n---\nmember\n"
    );
    redirects_to(&after, &["/team/x/alice/"], "/team/alice/");
    redirects_to(&after, &["/team/x/bob/"], "/team/bob/");
}

#[test]
fn a_prev_address_that_covers_the_move_already_gets_nothing() {
    let table = "  address: /:path/:slug/\n  prev_address: [/team/:slug/]\n";
    let (_outer, root) = generator_site("content/team/member.md", table);
    let plan = clean_plan(&root, "content/team/member.md", "content/people/member.md");
    assert!(plan.prev_patterns.is_empty(), "{:?}", plan.prev_patterns);
    assert!(plan.edits.is_empty(), "{:?}", plan.edits);
    let (_, after) = move_and_build(&root, "content/team/member.md", "content/people/member.md");
    redirects_to(&after, &["/team/alice/"], "/people/alice/");
}

#[test]
fn a_member_move_that_renames_an_unmoved_generators_page_is_a_problem() {
    let card = "---\ntitle: Card\ngenerate:\n  from: collections.blog\n  address: /cards/:slug/\n---\ncard\n";
    let (_outer, root) = site_in(&[
        ("content/index.md", &fm("")),
        ("content/blog/a.md", &fm("")),
        ("content/blog/b.md", &fm("")),
        ("content/cards/card.md", card),
    ]);
    let site = Site::load(&root).unwrap();
    let plan = plan(&site, &request("content/blog/a.md", "content/blog/c.md"));
    let shown: Vec<String> = plan.problems.iter().map(|p| p.to_string()).collect();
    assert_eq!(names(&plan.problems), ["Unredirected"], "{shown:?}");
    assert!(
        shown[0].starts_with(
            "`content/cards/card.md` makes pages whose addresses the move changes, such as `/cards/a/` to \
             `/cards/c/`, with no redirect from them"
        ),
        "{shown:?}"
    );
}

#[test]
fn an_item_error_the_site_has_already_doesnt_stop_a_move() {
    let (_outer, root) = generator_site(
        "content/team/member.md",
        "  address: /:path/:slug/\n  title: name\n",
    );
    std::fs::write(
        root.join("data/team.toml"),
        "[alice]\nname = \"A\"\n\n[bob]\nx = 1\n",
    )
    .unwrap();
    let plan = clean_plan(&root, "content/team", "content/people");
    assert_eq!(
        patterns(&plan),
        [(
            "content/people/member.md".to_string(),
            vec!["/team/:slug/".to_string()]
        )]
    );
}

#[test]
fn an_address_that_no_longer_expands_stops_the_move() {
    let (_outer, root) = generator_site("content/team/member.md", "  address: /:filename/:slug/\n");
    let site = Site::load(&root).unwrap();
    let plan = plan(
        &site,
        &request("content/team/member.md", "content/team/a:b.md"),
    );
    let shown: Vec<String> = plan.problems.iter().map(|p| p.to_string()).collect();
    assert_eq!(
        names(&plan.problems),
        ["WouldCollide", "WouldCollide"],
        "{shown:?}"
    );
    assert!(shown.iter().all(|s| s.contains("`a:b`")), "{shown:?}");
}

#[test]
fn numbered_pages_at_their_own_address_move_with_a_note() {
    let list = |address: &str| {
        format!(
            "---\ntitle: Blog\npaginate:\n  from: data.nums.list\n  size: 1\n  address: \"{address}\"\n---\nlist\n"
        )
    };
    let (_outer, root) = site_in(&[
        ("content/index.md", &fm("")),
        ("content/blog/list.md", &list("/:path/p:number/")),
        ("data/nums.toml", "list = [1, 2, 3]\n"),
    ]);
    let plan = clean_plan(&root, "content/blog/list.md", "content/news/list.md");
    assert_eq!(
        plan.aliases,
        [(
            PathBuf::from("content/news/list.md"),
            vec!["/blog/list/".to_string()]
        )]
    );
    assert_eq!(
        notes_of(&plan),
        [
            "content/news/list.md:1: has its own `paginate.address`, so only page 1 gets a redirect; pages 2 \
             onwards move with none: `/blog/p2/` to `/news/p2/`, `/blog/p3/` to `/news/p3/`"
        ]
    );
    let (_, after) = move_and_build(&root, "content/blog/list.md", "content/news/list.md");
    redirects_to(&after, &["/blog/list/"], "/news/list/");
    assert!(after.contains_key("news/p3/index.html"), "{after:?}");
    // Pages 2 onwards that keep their addresses need no note.
    let (_outer, root) = site_in(&[
        ("content/index.md", &fm("")),
        ("content/blog/list.md", &list("/archive/p:number/")),
        ("data/nums.toml", "list = [1, 2, 3]\n"),
    ]);
    let plan = clean_plan(&root, "content/blog/list.md", "content/news/list.md");
    assert!(notes_of(&plan).is_empty(), "{:?}", notes_of(&plan));
}

#[test]
fn a_site_without_generate_or_paginate_plans_no_patterns() {
    let tmp = site_of(&[("content/index.md", &fm("")), ("content/a.md", &fm(""))]);
    let plan = planned(&tmp, "content/a.md", "content/b/a.md");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    assert!(plan.prev_patterns.is_empty());
}

#[test]
fn a_page_moved_into_an_empty_collection_a_generator_reads_is_checked() {
    let card = "---\ntitle: Card\ngenerate:\n  from: collections.blog\n  address: /cards/:slug/\n---\ncard\n";
    let (_outer, root) = site_in(&[
        ("reuben.toml", "[collections.blog]\nfolders = [\"blog\"]\n"),
        ("content/index.md", &fm("")),
        ("content/blog/_dir.toml", ""),
        ("content/a.md", &fm("")),
        ("content/cards/card.md", card),
        ("content/cards/a.md", &fm("")),
    ]);
    let site = Site::load(&root).unwrap();
    let plan = plan(&site, &request("content/a.md", "content/blog/a.md"));
    let shown: Vec<String> = plan.problems.iter().map(|p| p.to_string()).collect();
    assert_eq!(names(&plan.problems), ["WouldCollide"], "{shown:?}");
    assert!(
        shown[0].contains("card.md (item \"a\") also builds to"),
        "{shown:?}"
    );
}

#[test]
fn a_one_page_list_that_grows_is_checked() {
    let list = "---\ntitle: Blog\npaginate:\n  from: collections.blog\n  size: 1\n---\nlist\n";
    let (_outer, root) = site_in(&[
        ("content/index.md", &fm("")),
        ("content/blog/index.md", list),
        ("content/blog/a.md", &fm("")),
        ("content/b.md", &fm("")),
        ("content/x.md", &page("aliases: [/blog/page/2/]")),
    ]);
    let site = Site::load(&root).unwrap();
    let plan = plan(&site, &request("content/b.md", "content/blog/b.md"));
    let shown: Vec<String> = plan.problems.iter().map(|p| p.to_string()).collect();
    assert_eq!(names(&plan.problems), ["WouldCollide"], "{shown:?}");
    assert!(shown[0].contains("/blog/page/2/"), "{shown:?}");
}

#[test]
fn a_numbered_page_that_goes_with_redirects_gets_a_note() {
    let list = "---\ntitle: Blog\nprev_address: /news/\npaginate:\n  from: collections.blog\n  size: 1\n---\nlist\n";
    let (_outer, root) = site_in(&[
        ("content/index.md", &fm("")),
        ("content/blog/index.md", list),
        ("content/blog/a.md", &fm("")),
        ("content/blog/b.md", &fm("")),
        ("content/blog/c.md", &fm("")),
    ]);
    let plan = clean_plan(&root, "content/blog/c.md", "content/c.md");
    assert_eq!(
        notes_of(&plan)
            .into_iter()
            .filter(|n| n.contains("page 3"))
            .collect::<Vec<_>>(),
        [
            "content/blog/index.md:1: page 3 (`/blog/page/3/`) is no longer made, so its redirects go away: \
             `/news/page/3/`"
        ],
        "{:?}",
        notes_of(&plan)
    );
    // A numbered page with no redirects goes with no note.
    let list = "---\ntitle: Blog\npaginate:\n  from: collections.blog\n  size: 1\n---\nlist\n";
    std::fs::write(root.join("content/blog/index.md"), list).unwrap();
    let plan = clean_plan(&root, "content/blog/c.md", "content/c.md");
    assert!(
        !notes_of(&plan).iter().any(|n| n.contains("page 3")),
        "{:?}",
        notes_of(&plan)
    );
}

#[test]
fn an_item_error_excuses_only_the_page_it_names() {
    let card = "---\ntitle: Card\ngenerate:\n  from: collections.blog\n  address: /cards/:slug/\n  title: name\n---\ncard\n";
    let (_outer, root) = site_in(&[
        (
            "reuben.toml",
            "[collections.blog]\nfolders = [\"blog\"]\nwhere = \"page.keep == true\"\n",
        ),
        ("content/index.md", &fm("")),
        ("content/blog/_dir.toml", "name = \"N\"\nkeep = true\n"),
        ("content/blog/new/_dir.toml", "name = \"\"\nkeep = false\n"),
        ("content/blog/new/x.md", &page("name: X")),
        // At its new place, `a` stays in the collection with an empty name, and `b` leaves it.
        ("content/blog/sub/a.md", &page("keep: true")),
        ("content/blog/sub/b.md", &page("name: B")),
        ("content/cards/card.md", card),
    ]);
    let site = Site::load(&root).unwrap();
    let plan = plan(&site, &request("content/blog/sub", "content/blog/new/sub"));
    let shown: Vec<String> = plan.problems.iter().map(|p| p.to_string()).collect();
    assert_eq!(
        names(&plan.problems),
        ["LostPage", "WouldCollide"],
        "{shown:?}"
    );
    assert!(
        shown
            .iter()
            .any(|s| s.contains("(item \"a\")") && s.contains("empty text")),
        "{shown:?}"
    );
    assert!(
        shown.iter().any(|s| s.contains("its page at `/cards/b/`")),
        "{shown:?}"
    );
}

/// The notes of `plan` that say a file mentions an address.
fn mention_notes(plan: &MovePlan) -> Vec<String> {
    plan.notes
        .iter()
        .filter(|n| n.text.starts_with("mentions"))
        .map(|n| format!("{}:{}: {}", n.file.display(), n.line, n.text))
        .collect()
}

#[test]
fn text_naming_a_generated_or_numbered_page_a_move_changes_gets_a_note() {
    let member =
        "---\ntitle: T\ngenerate:\n  from: data.team\n  address: \"/:path/:slug/\"\n---\nmember\n";
    let (_outer, root) = site_in(&[
        (
            "content/index.md",
            &fm("See /team/alice/ and\n/blog/page/2/ or /team/bob/x.\n"),
        ),
        ("content/team/member.md", member),
        (
            "data/team.toml",
            "[alice]\nname = \"A\"\n\n[bob]\nname = \"B\"\n",
        ),
        (
            "content/blog/index.md",
            "---\ntitle: Blog\npaginate:\n  from: data.nums.list\n  size: 1\n---\nlist\n",
        ),
        ("data/nums.toml", "list = [1, 2, 3]\n"),
    ]);
    // The numbered pages stay where they are, so only the generated page gets a note.
    let plan = clean_plan(&root, "content/team", "content/people");
    assert_eq!(
        mention_notes(&plan),
        ["content/index.md:4: mentions `/team/alice/`, which moves to `/people/alice/`"]
    );
    move_and_build(&root, "content/team", "content/people");
    // The generated pages stay where they are now, so only the numbered page gets a note.
    let plan = clean_plan(&root, "content/blog", "content/news");
    assert_eq!(
        mention_notes(&plan),
        ["content/index.md:5: mentions `/blog/page/2/`, which moves to `/news/page/2/`"]
    );
    let (_, after) = move_and_build(&root, "content/blog", "content/news");
    redirects_to(&after, &["/team/alice/"], "/people/alice/");
    redirects_to(&after, &["/blog/page/2/"], "/news/page/2/");
}

#[test]
fn an_item_slug_error_excuses_only_its_own_page() {
    let card = "---\ntitle: Card\ngenerate:\n  from: collections.blog\n  address: /cards/:slug/\n  slug: name\n---\ncard\n";
    let (_outer, root) = site_in(&[
        (
            "reuben.toml",
            "[collections.blog]\nfolders = [\"blog\"]\nwhere = \"page.keep == true\"\n",
        ),
        ("content/index.md", &fm("")),
        ("content/blog/_dir.toml", "name = \"a\"\nkeep = true\n"),
        ("content/blog/new/_dir.toml", "name = \"\"\nkeep = false\n"),
        ("content/blog/new/x.md", &page("name: x")),
        // At its new place, `a` stays in the collection with an empty slug field, and `b` leaves it.
        ("content/blog/sub/a.md", &page("keep: true")),
        ("content/blog/sub/b.md", &page("name: b")),
        ("content/cards/card.md", card),
    ]);
    let site = Site::load(&root).unwrap();
    assert!(site.load_errors.is_empty(), "{:?}", site.load_errors);
    let plan = plan(&site, &request("content/blog/sub", "content/blog/new/sub"));
    let shown: Vec<String> = plan.problems.iter().map(|p| p.to_string()).collect();
    assert!(
        shown
            .iter()
            .any(|s| s.contains("item `blog/new/sub/a.md`") && s.contains("can't be empty")),
        "{shown:?}"
    );
    assert!(
        shown.iter().any(|s| s.contains("its page at `/cards/b/`")),
        "{shown:?}"
    );
    assert!(
        !shown.iter().any(|s| s.contains("its page at `/cards/a/`")),
        "{shown:?}"
    );
}

/// Every page a `generate` file would no longer make is named, in one problem for the file, not only the first.
#[test]
fn every_page_a_generate_file_loses_is_reported() {
    let card = "---\ntitle: Card\ngenerate:\n  from: collections.blog\n  address: /cards/:slug/\n---\ncard\n";
    let (_outer, root) = site_in(&[
        (
            "reuben.toml",
            "[collections.blog]\nfolders = [\"blog\"]\nwhere = \"page.keep == true\"\n",
        ),
        ("content/index.md", &fm("")),
        ("content/blog/_dir.toml", "keep = true\n"),
        ("content/blog/new/_dir.toml", "keep = false\n"),
        ("content/blog/new/x.md", &page("keep: true")),
        // At their new place, `a` and `b` leave the collection, so the cards lose both their pages.
        ("content/blog/sub/a.md", &fm("")),
        ("content/blog/sub/b.md", &fm("")),
        ("content/cards/card.md", card),
    ]);
    let site = Site::load(&root).unwrap();
    let plan = plan(&site, &request("content/blog/sub", "content/blog/new/sub"));
    let shown: Vec<String> = plan.problems.iter().map(|p| p.to_string()).collect();
    assert_eq!(names(&plan.problems), ["LostPage"], "{shown:?}");
    assert_eq!(
        shown[0],
        "`content/cards/card.md` would no longer make its pages at `/cards/a/` and `/cards/b/` after the move, so \
         those addresses would break; move it by hand and accept that they break",
    );
}

#[test]
fn a_pattern_mv_cant_replace_is_named_with_the_one_it_replaces() {
    // A pattern written over several lines can't be rewritten in place.
    let (_outer, root) = generator_site(
        "content/team/member.md",
        "  address: /:section/:slug/\n  prev_address:\n    - >-\n      /:section/x/:slug/\n",
    );
    let site = Site::load(&root).unwrap();
    let plan = plan(&site, &request("content/team", "content/people"));
    let shown: Vec<String> = plan.problems.iter().map(|p| p.to_string()).collect();
    assert_eq!(names(&plan.problems), ["PrevPatterns"], "{shown:?}");
    assert!(
        shown[0].contains(
            "can't take the previous address patterns `/team/:slug/`, `/team/x/:slug/`: `generate.prev_address` \
             has items written over several lines; in `generate.prev_address`, replace `/:section/x/:slug/` with \
             `/team/x/:slug/` and add `/team/:slug/` by hand and run `mv` again"
        ),
        "{shown:?}"
    );
}

#[test]
fn text_naming_a_numbered_page_with_no_redirect_says_the_link_breaks() {
    // With `trailing_slash = false`, an address written without one names its page the same way.
    for (config, address, prev, new) in [
        ("", "/:path/p:number/", "/blog/p2/", "/news/p2/"),
        (
            "trailing_slash = false\n",
            "/:path/p:number",
            "/blog/p2",
            "/news/p2",
        ),
    ] {
        let list = format!(
            "---\ntitle: Blog\npaginate:\n  from: data.nums.list\n  size: 1\n  address: \"{address}\"\n---\nlist\n"
        );
        let (_outer, root) = site_in(&[
            ("reuben.toml", config),
            ("content/index.md", &fm(&format!("See {prev} here.\n"))),
            ("content/blog/list.md", &list),
            ("data/nums.toml", "list = [1, 2]\n"),
        ]);
        let plan = clean_plan(&root, "content/blog/list.md", "content/news/list.md");
        assert_eq!(
            mention_notes(&plan),
            [format!(
                "content/index.md:4: mentions `{prev}`, which moves to `{new}` with no redirect, so the link breaks"
            )],
            "{config:?}"
        );
    }
}

#[test]
fn a_mapped_category_slug_stays_in_the_new_address_and_the_alias() {
    let tmp = site_of(&[
        (
            "reuben.toml",
            "[taxonomies.categories.slugs]\n\"Sour Things\" = \"sour\"\n",
        ),
        ("content/index.md", &fm("")),
        (
            "content/blog/a.md",
            "---\ntitle: A\naddress: /:categories/:slug/\ncategories: [Sour Things]\n---\nbody\n",
        ),
    ]);
    let m = &ok(&tmp, "content/blog/a.md", "content/blog/b.md")[0];
    assert_eq!(
        (m.prev_url.as_str(), m.url.as_str()),
        ("/sour/a/", "/sour/b/")
    );
    let plan = planned(&tmp, "content/blog/a.md", "content/blog/b.md");
    assert!(plan.problems.is_empty(), "{:?}", plan.problems);
    assert_eq!(
        plan.aliases,
        [(
            PathBuf::from("content/blog/b.md"),
            vec!["/sour/a/".to_string()]
        )]
    );
}

/// A page moved to the root of `content/` carries no terms there, so a term it alone carries loses its page, as a
/// collection member that leaves its collection does.
#[test]
fn moving_a_terms_only_page_out_of_its_folder_loses_the_term_page() {
    let term =
        "---\ntitle: Tag\ngenerate:\n  from: taxonomies.tags\n  address: /tags/:slug/\n---\ntag\n";
    let (_outer, root) = site_in(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        ("content/index.md", &fm("")),
        ("content/blog/a.md", &page("tags: [x, y]")),
        ("content/blog/b.md", &page("tags: [y]")),
        ("content/tags/term.md", term),
    ]);
    let site = Site::load(&root).unwrap();
    assert!(site.load_errors.is_empty(), "{:?}", site.load_errors);
    let plan = plan(&site, &request("content/blog/a.md", "content/a.md"));
    let shown: Vec<String> = plan.problems.iter().map(|p| p.to_string()).collect();
    assert_eq!(names(&plan.problems), ["LostTermPage"], "{shown:?}");
    assert_eq!(
        shown[0],
        "`content/tags/term.md` would no longer make its page at `/tags/x/` after the move, as no page would carry \
         the `tags` term \"x\"; keep a page that carries it, or redirect that address in `static/_redirects`",
    );
}

/// A bad taxonomy field in a `_dir.toml` with no page under it is the site's error already, so a move that gives it a
/// page refuses for that error alone and doesn't repeat it as one the move makes.
#[test]
fn a_bad_taxonomy_field_a_move_gives_a_page_is_the_sites_already() {
    let (_outer, root) = site_in(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        ("content/index.md", &fm("")),
        ("content/blog/_dir.toml", "tags = [\"x\"]\n"),
        ("content/blog/a.md", &page("")),
        ("content/blog/b.md", &page("")),
        ("content/notes/_dir.toml", "tags = \"Web\"\n"),
        ("content/tags/term.md", TERM_FILE),
    ]);
    let site = Site::load(&root).unwrap();
    assert_eq!(site.load_errors.len(), 1, "{:?}", site.load_errors);
    let plan = plan(&site, &request("content/blog/a.md", "content/notes/a.md"));
    let shown: Vec<String> = plan.problems.iter().map(|p| p.to_string()).collect();
    assert_eq!(names(&plan.problems), ["LoadError"], "{shown:?}");
    assert!(
        shown[0].ends_with(
            "content/notes/_dir.toml: `tags` must be a list, even of one term; write it as `[\"Web\"]`"
        ),
        "{shown:?}"
    );
}

const TERM_FILE: &str =
    "---\ntitle: Tag\ngenerate:\n  from: taxonomies.tags\n  address: /tags/:slug/\n---\ntag\n";

/// A `generate` file over data that sorts before a page carrying terms makes pages ahead of it, which the moved site's
/// terms must not count when they point at its pages.
#[test]
fn a_data_generator_ahead_of_a_term_carrier_is_checked() {
    let (_outer, root) = site_in(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        ("content/index.md", &fm("")),
        (
            "content/a/gen.md",
            "---\ntitle: G\ngenerate: { from: data.things, address: /things/:slug/, slug: slug }\n---\nhi\n",
        ),
        (
            "data/things.json",
            r#"[{"slug":"one"},{"slug":"two"},{"slug":"three"}]"#,
        ),
        ("content/z/z.md", &page("tags: [t]")),
        ("content/z/y.md", &page("")),
    ]);
    clean_plan(&root, "content/z/y.md", "content/z/y2.md");
    // And with a term page too, made after the data generator's pages.
    std::fs::create_dir_all(root.join("content/tags")).unwrap();
    std::fs::write(root.join("content/tags/term.md"), TERM_FILE).unwrap();
    let plan = clean_plan(&root, "content/z/y.md", "content/z/y2.md");
    assert_eq!(plan.renames.len(), 1, "{:?}", plan.renames);
}

/// A site that already has load errors is checked after the move too, and refused only for those errors.
#[test]
fn a_site_with_load_errors_and_terms_is_refused_for_its_errors() {
    for term_file in [None, Some(TERM_FILE)] {
        let mut files = vec![
            ("reuben.toml", "[taxonomies.tags]\n"),
            ("content/index.md", "---\ntitle: Home\n---\nhi\n"),
            (
                "content/a/gen.md",
                "---\ntitle: G\ngenerate: { from: data.things, address: /things/:slug/, slug: slug }\n---\nhi\n",
            ),
            ("data/things.json", r#"[{"slug":"one"},{"slug":"two"}]"#),
            (
                "content/blog/a.md",
                "---\ntitle: A\ntags: [Rust, Web]\n---\nA\n",
            ),
            ("content/blog/c.md", "---\ntitle: C\ntags: [Only]\n---\nC\n"),
            ("content/blog/e.md", "---\nx: 1\n---\nE\n"),
            ("content/blog/bad.md", "---\ntitle: [\n---\nx\n"),
        ];
        files.extend(term_file.map(|t| ("content/tags/term.md", t)));
        let (_outer, root) = site_in(&files);
        let site = Site::load(&root).unwrap();
        assert!(!site.load_errors.is_empty());
        let plan = plan(&site, &request("content/blog/a.md", "content/blog/a2.md"));
        let shown: Vec<String> = plan.problems.iter().map(|p| p.to_string()).collect();
        assert!(
            names(&plan.problems).iter().all(|n| n == "LoadError"),
            "{term_file:?}: {shown:?}"
        );
    }
}

/// A taxonomy error the site has already isn't one the move makes, however the moved site's terms are gathered.
#[test]
fn a_taxonomy_error_the_site_has_already_isnt_new() {
    let (_outer, root) = site_in(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        ("content/index.md", &fm("")),
        ("content/blog/a.md", &page("tags: [x]")),
        ("content/blog/b.md", &page("")),
        ("content/blog/e.md", &page("tags: Bad")),
        ("content/notes/_dir.toml", "tags = \"Web\"\n"),
        ("content/notes/n.md", &page("")),
        ("content/tags/term.md", TERM_FILE),
    ]);
    let site = Site::load(&root).unwrap();
    assert_eq!(site.load_errors.len(), 2, "{:?}", site.load_errors);
    let plan = plan(&site, &request("content/blog/b.md", "content/blog/b2.md"));
    let shown: Vec<String> = plan.problems.iter().map(|p| p.to_string()).collect();
    assert_eq!(
        names(&plan.problems),
        ["LoadError", "LoadError"],
        "{shown:?}"
    );
    assert!(
        shown.iter().all(|s| !s.contains("after the move")),
        "{shown:?}"
    );
}

/// A lost term is named as its pages write it, not by its slug.
#[test]
fn a_lost_term_is_named_as_written() {
    let (_outer, root) = site_in(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        ("content/index.md", &fm("")),
        ("content/blog/a.md", &page("tags: [C++, Only, kept]")),
        ("content/blog/b.md", &page("tags: [kept]")),
        ("content/tags/term.md", TERM_FILE),
    ]);
    let site = Site::load(&root).unwrap();
    assert!(site.load_errors.is_empty(), "{:?}", site.load_errors);
    let plan = plan(&site, &request("content/blog/a.md", "content/a.md"));
    let shown: Vec<String> = plan.problems.iter().map(|p| p.to_string()).collect();
    assert_eq!(names(&plan.problems), ["LostTermPage"], "{shown:?}");
    assert!(
        shown[0].contains("the `tags` terms \"C++\" and \"Only\";"),
        "{shown:?}"
    );
    let MoveProblem::LostTermPage { terms, prev, .. } = &plan.problems[0] else {
        unreachable!();
    };
    assert_eq!(terms, &["C++", "Only"]);
    assert_eq!(prev, &["/tags/c/", "/tags/only/"]);
}

/// A taxonomy error on a `_dir.toml` in a moved folder is the one the site has already, at the folder's new place,
/// so it isn't new.
#[test]
fn a_taxonomy_error_in_a_moved_folder_isnt_new() {
    let gen_file = "---\ntitle: G\ngenerate: { from: data.things, address: /things/:slug/, slug: slug }\n---\nhi\n";
    let (_outer, root) = site_in(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        ("content/index.md", &fm("")),
        ("content/a/gen.md", gen_file),
        ("data/things.json", r#"[{"slug":"one"}]"#),
        ("content/blog/a.md", &page("tags: [x]")),
        ("content/notes/_dir.toml", "tags = \"Web\"\n"),
        ("content/notes/n.md", &page("")),
        ("content/tags/term.md", TERM_FILE),
    ]);
    let site = Site::load(&root).unwrap();
    assert_eq!(site.load_errors.len(), 1, "{:?}", site.load_errors);
    let plan = plan(&site, &request("content/notes", "content/notes2"));
    let shown: Vec<String> = plan.problems.iter().map(|p| p.to_string()).collect();
    assert_eq!(names(&plan.problems), ["LoadError"], "{shown:?}");
}

/// An error the site has on a folder whose name only starts with the moved folder's is the site's already, not one
/// the move makes, as the moved folder's path is matched by whole components.
#[test]
fn an_error_beside_a_moved_folder_of_a_longer_name_isnt_new() {
    let (_outer, root) = site_in(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        ("content/index.md", &fm("")),
        ("content/notes/a.md", &page("")),
        ("content/notes2/_dir.toml", "tags = \"Web\"\n"),
        ("content/notes2/b.md", &page("")),
        ("content/blog/c.md", &page("tags: [x]")),
        ("content/tags/term.md", TERM_FILE),
    ]);
    let site = Site::load(&root).unwrap();
    assert_eq!(site.load_errors.len(), 1, "{:?}", site.load_errors);
    let moved = plan(&site, &request("content/notes", "content/n2"));
    let shown: Vec<String> = moved.problems.iter().map(|p| p.to_string()).collect();
    assert_eq!(names(&moved.problems), ["LoadError"], "{shown:?}");

    // A clash the site has between two pages there, which names both, isn't new either.
    let (_outer, root) = site_in(&[
        ("content/index.md", &fm("")),
        ("content/notes/a.md", &page("")),
        ("content/notes2/b.md", &page("address: /same/")),
        ("content/notes2/c.md", &page("address: /same/")),
    ]);
    let site = Site::load(&root).unwrap();
    assert!(site.load_errors.is_empty(), "{:?}", site.load_errors);
    let moved = plan(&site, &request("content/notes", "content/n2"));
    let shown: Vec<String> = moved.problems.iter().map(|p| p.to_string()).collect();
    assert!(
        shown.iter().all(|s| !s.contains("after the move")),
        "{shown:?}"
    );
}

/// The problems moving `from` to `to` in the site at `root` finds, which a site with an error already has refuse for
/// alone, and the texts of any that come after the move.
fn after_the_move(root: &Path, from: &str, to: &str) -> (Vec<String>, Vec<String>) {
    let site = Site::load(root).unwrap();
    let moved = plan(&site, &request(from, to));
    let shown: Vec<String> = moved.problems.iter().map(|p| p.to_string()).collect();
    let after = shown
        .iter()
        .filter(|s| s.contains("after the move"))
        .cloned()
        .collect();
    (names(&moved.problems), after)
}

/// A clash the site has between two pages in a moved folder is the site's own at the folder's new name, even when
/// that name runs on from the previous one, as `x b` does from `x`.
#[test]
fn an_error_in_a_folder_moved_to_a_longer_name_isnt_new() {
    let (_outer, root) = site_in(&[
        ("content/index.md", &fm("")),
        ("content/x/c.md", &page("address: /same/")),
        ("content/x/d.md", &page("address: /same/")),
    ]);
    let (_, after) = after_the_move(&root, "content/x", "content/x b");
    assert_eq!(after, Vec::<String>::new());
}

/// An error the site has in a folder whose name is the moved folder's and more, here after a space, isn't the moved
/// folder's, so it isn't new.
#[test]
fn an_error_beside_a_moved_folder_of_a_name_with_a_space_isnt_new() {
    let (_outer, root) = site_in(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        ("content/index.md", &fm("")),
        ("content/notes/a.md", &page("")),
        ("content/notes 2/_dir.toml", "tags = \"Web\"\n"),
        ("content/notes 2/b.md", &page("")),
        ("content/notes 2/c.md", &page("address: /same/")),
        ("content/notes 2/d.md", &page("address: /same/")),
        ("content/blog/e.md", &page("tags: [x]")),
        ("content/tags/term.md", TERM_FILE),
    ]);
    let (kinds, after) = after_the_move(&root, "content/notes", "content/n2");
    assert_eq!(kinds, ["LoadError"], "{after:?}");
    assert_eq!(after, Vec::<String>::new());
}

/// A file whose name is the moved file's and more, such as `a.md.md` beside `a.md`, keeps its path in an error the
/// site has, so the error isn't new.
#[test]
fn an_error_naming_a_file_whose_name_runs_on_from_the_moved_ones_isnt_new() {
    let (_outer, root) = site_in(&[
        ("content/index.md", &fm("")),
        ("content/a.md", &page("")),
        ("content/a.md.md", &page("address: /same/")),
        ("content/0.md", &page("address: /same/")),
    ]);
    let (_, after) = after_the_move(&root, "content/a.md", "content/b.md");
    assert_eq!(after, Vec::<String>::new());
}

/// Two `generate` files over one taxonomy are each an error naming the other by its path under the site, so moving
/// one names it at its new path and the error isn't new.
#[test]
fn a_term_file_named_in_the_other_ones_error_is_named_at_its_new_path() {
    let (_outer, root) = site_in(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        ("content/index.md", &fm("")),
        ("content/blog/e.md", &page("tags: [x]")),
        ("content/tags/term.md", TERM_FILE),
        (
            "content/labels/term.md",
            "---\ntitle: Tag\ngenerate:\n  from: taxonomies.tags\n  address: /labels/:slug/\n---\ntag\n",
        ),
    ]);
    let (kinds, after) = after_the_move(&root, "content/labels/term.md", "content/labels/each.md");
    assert!(
        kinds.iter().all(|k| k == "LoadError"),
        "{kinds:?}: {after:?}"
    );
    assert_eq!(after, Vec::<String>::new());
}

/// A `generate` file's error naming a collection member by its path under `content/`, as an item whose slug another
/// member has does, names a moved member at its new path, so the error the site has already isn't new.
#[test]
fn a_member_named_in_a_slug_error_is_named_at_its_new_path() {
    let card = "---\ntitle: Card\ngenerate:\n  from: collections.blog\n  address: /cards/:slug/\n  slug: handle\n---\ncard\n";
    let (_outer, root) = site_in(&[
        ("content/index.md", &fm("")),
        ("content/blog/a.md", &page("handle: same")),
        ("content/blog/b.md", &page("handle: same")),
        ("content/cards/card.md", card),
    ]);
    let site = Site::load(&root).unwrap();
    let shown: Vec<String> = site.load_errors.iter().map(|e| e.to_string()).collect();
    assert!(
        shown
            .iter()
            .any(|e| e.contains("same slug as item `blog/a.md`")),
        "{shown:?}"
    );
    let (_, after) = after_the_move(&root, "content/blog/a.md", "content/blog/a2.md");
    assert_eq!(after, Vec::<String>::new());
}
