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
