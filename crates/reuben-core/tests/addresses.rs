use std::path::Path;

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::error::{Error, ErrorKind};
use reuben_core::site::{BuildOptions, Failure, Site};

fn site_of(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

fn build(tmp: &TempDir) -> Result<(), Failure> {
    Site::load(tmp.path())?
        .build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .map(|_| ())
}

fn page(body: &str) -> String {
    format!("---\ntitle: T\n---\n{body}\n")
}

#[test]
fn no_slash_site_writes_html_files() {
    let tmp = site_of(&[
        ("reuben.toml", "title = \"S\"\ntrailing_slash = false\n"),
        ("content/index.md", &page("home")),
        ("content/blog/index.md", &page("blog")),
        ("content/blog/hello.md", &page("hello")),
        ("content/404.md", &page("missing")),
        (
            "content/about.html",
            "---\ntitle: About\n---\n<p>about</p>\n",
        ),
    ]);
    build(&tmp).unwrap();
    let dist = tmp.path().join("dist");
    for file in [
        "index.html",
        "blog.html",
        "blog/hello.html",
        "404.html",
        "about.html",
    ] {
        assert!(dist.join(file).is_file(), "{file} missing");
    }
    assert!(!dist.join("blog/hello/index.html").exists());
}

fn fm(front: &str, body: &str) -> String {
    format!("---\ntitle: T\n{front}\n---\n{body}\n")
}

fn dist(tmp: &TempDir) -> std::path::PathBuf {
    tmp.path().join("dist")
}

fn assert_files(tmp: &TempDir, files: &[&str]) {
    for file in files {
        assert!(dist(tmp).join(file).is_file(), "{file} missing");
    }
}

fn read(tmp: &TempDir, file: &str) -> String {
    std::fs::read_to_string(dist(tmp).join(file)).unwrap_or_else(|e| panic!("{file}: {e}"))
}

fn address_errors(errors: &[Error]) -> Vec<&Error> {
    errors
        .iter()
        .filter(|e| matches!(e.kind, ErrorKind::Address(_)))
        .collect()
}

fn ends(path: &Path, suffix: &str) -> bool {
    path.ends_with(suffix)
}

#[test]
fn a_page_without_new_fields_keeps_its_0_6_address() {
    let tmp = site_of(&[
        ("content/About Us.md", &page("about")),
        ("content/blog/hello.md", &page("hello")),
    ]);
    build(&tmp).unwrap();
    assert_files(&tmp, &["About Us/index.html", "blog/hello/index.html"]);
}

#[test]
fn slug_replaces_the_last_segment() {
    let tmp = site_of(&[(
        "content/blog/hello.md",
        &fm("slug: greetings", "{{ page.slug }}"),
    )]);
    build(&tmp).unwrap();
    assert!(read(&tmp, "blog/greetings/index.html").contains("greetings"));
    assert!(!dist(&tmp).join("blog/hello").exists());
}

#[test]
fn a_date_prefix_sets_date_and_slug() {
    let tmp = site_of(&[
        (
            "content/blog/2024-05-01-hello.md",
            &page("{{ page.date }} {{ page.slug }}"),
        ),
        (
            "content/blog/2024-05-02-dated.md",
            &fm("date: 2023-01-01", "{{ page.date }}"),
        ),
    ]);
    build(&tmp).unwrap();
    let hello = read(&tmp, "blog/hello/index.html");
    assert!(hello.contains("2024-05-01 hello"), "{hello}");
    let dated = read(&tmp, "blog/dated/index.html");
    assert!(dated.contains("2023-01-01"), "{dated}");
}

#[test]
fn a_bad_date_prefix_keeps_the_0_6_address() {
    let tmp = site_of(&[("content/blog/2024-13-01-x.md", &page("x"))]);
    build(&tmp).unwrap();
    assert_files(&tmp, &["blog/2024-13-01-x/index.html"]);
}

#[test]
fn folder_pattern_applies_to_subfolders() {
    let tmp = site_of(&[
        (
            "content/blog/_dir.toml",
            "address = \"/blog/:year/:month/:slug/\"\n",
        ),
        ("content/blog/2024/2024-05-01-hello.md", &page("hello")),
        ("content/blog/index.md", &page("blog")),
    ]);
    build(&tmp).unwrap();
    assert_files(&tmp, &["blog/2024/05/hello/index.html", "blog/index.html"]);
}

#[test]
fn exact_address_in_front_matter() {
    let tmp = site_of(&[
        ("content/a.md", &fm("address: /about-us.html", "a")),
        ("content/b.md", &fm("address: /about", "b")),
    ]);
    build(&tmp).unwrap();
    assert_files(&tmp, &["about-us.html", "about.html"]);
    assert!(!dist(&tmp).join("about/index.html").exists());
}

#[test]
fn index_honours_its_own_address_only() {
    let tmp = site_of(&[
        ("content/_dir.toml", "address = \"/x/:slug/\"\n"),
        ("content/blog/index.md", &fm("address: /writing/", "w")),
        ("content/docs/index.md", &page("docs")),
    ]);
    build(&tmp).unwrap();
    assert_files(&tmp, &["writing/index.html", "docs/index.html"]);
}

#[test]
fn unknown_token_in_a_folder_is_one_error_naming_the_folder_file() {
    let tmp = site_of(&[
        (
            "content/blog/_dir.toml",
            "address = \"/blog/:yaer/:slug/\"\n",
        ),
        ("content/blog/a.md", &page("a")),
        ("content/blog/b.md", &page("b")),
        ("content/x.md", &page("{{ nope( }}")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let address = address_errors(&errors);
    assert_eq!(address.len(), 1, "{errors:?}");
    assert!(ends(&address[0].path, "content/blog/_dir.toml"));
    assert!(address[0].to_string().contains(":yaer"), "{}", address[0]);
    assert!(
        errors.iter().any(|e| ends(&e.path, "content/x.md")),
        "{errors:?}"
    );
}

#[test]
fn missing_date_is_an_error_per_page() {
    let tmp = site_of(&[
        (
            "content/blog/_dir.toml",
            "address = \"/blog/:year/:slug/\"\n",
        ),
        ("content/blog/a.md", &page("a")),
        ("content/blog/b.md", &page("b")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let address = address_errors(&errors);
    assert_eq!(address.len(), 2, "{errors:?}");
    for (e, file) in address
        .iter()
        .zip(["content/blog/a.md", "content/blog/b.md"])
    {
        assert!(ends(&e.path, file), "{e}");
        assert!(e.to_string().contains("_dir.toml"), "{e}");
    }
}

#[test]
fn title_that_slugifies_to_nothing_is_an_error() {
    let tmp = site_of(&[(
        "content/a.md",
        "---\ntitle: 日本\naddress: /:title/\n---\nx\n",
    )]);
    let errors = build(&tmp).unwrap_err();
    let address = address_errors(&errors);
    assert_eq!(address.len(), 1, "{errors:?}");
    assert!(ends(&address[0].path, "content/a.md"));
}

#[test]
fn templates_keep_their_path_under_a_folder_address() {
    let tmp = site_of(&[
        ("content/blog/_dir.toml", "address = \"/posts/:slug/\"\n"),
        ("content/blog/feed.xml", "---\ntitle: F\n---\n<feed/>\n"),
        ("content/blog/list.html", "---\ntitle: L\n---\n<p>l</p>\n"),
    ]);
    build(&tmp).unwrap();
    assert_files(&tmp, &["blog/feed.xml", "blog/list/index.html"]);

    let tmp = site_of(&[(
        "content/own.html",
        "---\ntitle: O\naddress: /own/\n---\n<p>o</p>\n",
    )]);
    let errors = build(&tmp).unwrap_err();
    let address = address_errors(&errors);
    assert_eq!(address.len(), 1, "{errors:?}");
    assert!(ends(&address[0].path, "content/own.html"));
    assert!(
        address[0].to_string().contains("Markdown pages only"),
        "{}",
        address[0]
    );
}

#[test]
fn slug_with_a_slash_is_an_error() {
    let tmp = site_of(&[
        ("content/a.md", &fm("slug: a/b", "a")),
        ("content/b.md", &fm("slug: \"..\"", "b")),
        ("content/c.md", &fm("slug: \"\"", "c")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let address = address_errors(&errors);
    assert_eq!(address.len(), 3, "{errors:?}");
}

#[test]
fn token_values_cannot_break_out_of_the_address() {
    let tmp = site_of(&[
        (
            "content/a.md",
            &fm("slug: \"a?b\"\naddress: /p/:slug/", "a"),
        ),
        (
            "content/b.md",
            &fm("slug: \"b#c\"\naddress: /p/:slug/", "b"),
        ),
        ("content/c.md", &fm("address: /:categories.html", "c")),
        ("content/404.md", &fm("address: /missing/", "m")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let address = address_errors(&errors);
    assert_eq!(address.len(), 4, "{errors:?}");
    let e404 = address
        .iter()
        .find(|e| ends(&e.path, "content/404.md"))
        .expect("404 error");
    assert!(e404.to_string().contains("/404.html"), "{e404}");
}

#[test]
fn a_404_ignores_an_inherited_address() {
    let tmp = site_of(&[
        ("content/_dir.toml", "address = \"/p/:slug/\"\n"),
        ("content/404.md", &page("missing")),
        ("content/a.md", &page("a")),
    ]);
    build(&tmp).unwrap();
    assert_files(&tmp, &["404.html", "p/a/index.html"]);
}

#[test]
fn slug_index_is_an_ordinary_segment() {
    let tmp = site_of(&[
        ("content/blog/hello.md", &fm("slug: index", "h")),
        ("content/hello.md", &fm("slug: index", "top")),
        ("content/index.md", &page("home")),
    ]);
    build(&tmp).unwrap();
    assert_files(&tmp, &["blog/index/index.html", "index/index.html"]);
    assert!(read(&tmp, "index.html").contains("home"));

    let tmp = site_of(&[
        ("reuben.toml", "title = \"S\"\ntrailing_slash = false\n"),
        ("content/blog/hello.md", &fm("slug: index", "h")),
        ("content/blog/index.md", &page("blog")),
    ]);
    build(&tmp).unwrap();
    assert_files(&tmp, &["blog/index.html", "blog.html"]);
    assert!(read(&tmp, "blog/index.html").contains("h"));
    assert!(read(&tmp, "blog.html").contains("blog"));
}

#[test]
fn a_dated_index_file_is_an_ordinary_page() {
    let tmp = site_of(&[
        ("content/blog/2024-05-01-index.md", &page("dated")),
        ("content/blog/index.md", &page("landing")),
    ]);
    build(&tmp).unwrap();
    assert!(read(&tmp, "blog/index/index.html").contains("dated"));
    assert!(read(&tmp, "blog/index.html").contains("landing"));
}

#[test]
fn slug_404_is_not_the_404_page() {
    let tmp = site_of(&[
        ("content/x.md", &fm("slug: \"404\"", "x")),
        ("content/blog/2024-05-01-404.md", &page("dated")),
        ("content/2024-05-02-404.md", &page("top dated")),
    ]);
    // The two top-level pages share `/404/`, so this build fails on the collision alone.
    let errors = build(&tmp).unwrap_err();
    assert!(
        errors
            .iter()
            .all(|e| matches!(e.kind, ErrorKind::OutputCollision { .. })),
        "{errors:?}"
    );
    let tmp = site_of(&[
        ("content/x.md", &fm("slug: \"404\"", "x")),
        ("content/blog/2024-05-01-404.md", &page("dated")),
    ]);
    build(&tmp).unwrap();
    assert_files(&tmp, &["404/index.html", "blog/404/index.html"]);
    assert!(!dist(&tmp).join("404.html").exists());
}

#[test]
fn the_home_page_cant_move() {
    let tmp = site_of(&[
        ("content/index.md", &fm("address: /home/", "home")),
        ("content/blog/index.md", &fm("address: /writing/", "w")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let address = address_errors(&errors);
    assert_eq!(address.len(), 1, "{errors:?}");
    assert!(ends(&address[0].path, "content/index.md"));
    assert!(
        address[0].to_string().contains("always served at `/`"),
        "{}",
        address[0]
    );
}

#[test]
fn three_pages_on_one_address_are_one_error_naming_all() {
    let tmp = site_of(&[
        ("content/a.md", &fm("address: /same/", "a")),
        ("content/b.md", &fm("address: /same/", "b")),
        ("content/c.md", &fm("address: /same/", "c")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let [
        Error {
            path,
            instance: None,
            kind: ErrorKind::OutputCollision { others, file },
        },
    ] = errors.as_slice()
    else {
        panic!("expected one OutputCollision, got {errors:?}");
    };
    assert!(path.ends_with("content/a.md"), "{path:?}");
    assert!(others[0].source.ends_with("content/b.md"), "{others:?}");
    assert!(others[1].source.ends_with("content/c.md"), "{others:?}");
    assert_eq!(others.len(), 2);
    assert_eq!(file, Path::new("same/index.html"));
}

#[test]
fn a_file_colliding_with_a_folder_is_an_error() {
    for folder_spelling in ["/x.html/", "/X.html/"] {
        let tmp = site_of(&[
            (
                "content/a.md",
                &fm(&format!("address: {folder_spelling}"), "a"),
            ),
            ("content/b.md", &fm("address: /x.html", "b")),
        ]);
        let errors = build(&tmp).unwrap_err();
        let [
            Error {
                path,
                instance: None,
                kind: ErrorKind::OutputFolderCollision { file, inside },
            },
        ] = errors.as_slice()
        else {
            panic!("expected one OutputFolderCollision, got {errors:?}");
        };
        assert!(path.ends_with("content/b.md"), "{path:?}");
        assert_eq!(file, Path::new("x.html"));
        assert!(inside[0].source.ends_with("content/a.md"), "{inside:?}");
    }
}

fn warnings_of(tmp: &TempDir) -> Vec<String> {
    Site::load(tmp.path())
        .unwrap()
        .build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap()
        .warnings
}

#[test]
fn a_moved_dated_page_warns_until_resolved() {
    let tmp = site_of(&[("content/blog/2024-05-01-hello.md", &page("hi"))]);
    let warnings = warnings_of(&tmp);
    assert_eq!(
        warnings,
        [
            "content/blog/2024-05-01-hello.md moved from `/blog/2024-05-01-hello/` to `/blog/hello/`: \
             set `slug: 2024-05-01-hello` to keep the 0.6 address, \
             or redirect from it with `aliases` or `prev_address`"
        ]
    );

    let tmp = site_of(&[("content/blog/2024-05-01-hello.md", &fm("slug: hello", "hi"))]);
    assert!(warnings_of(&tmp).is_empty());

    let tmp = site_of(&[
        ("content/blog/_dir.toml", "address = \"/blog/:slug/\"\n"),
        ("content/blog/2024-05-01-hello.md", &page("hi")),
    ]);
    assert!(warnings_of(&tmp).is_empty());
}

#[test]
fn a_redirect_from_the_0_6_address_resolves_the_dated_warning() {
    let hello = "content/blog/2024-05-01-hello.md";
    let tmp = site_of(&[(hello, &fm("aliases: [\"/blog/2024-05-01-hello/\"]", "hi"))]);
    assert!(warnings_of(&tmp).is_empty());

    let tmp = site_of(&[
        (
            "content/blog/_dir.toml",
            "prev_address = \"/blog/:year-:month-:day-:slug/\"\n",
        ),
        (hello, &page("hi")),
    ]);
    assert!(warnings_of(&tmp).is_empty());
    assert_eq!(
        read(&tmp, "_redirects"),
        "/blog/2024-05-01-hello/ /blog/hello/ 301\n"
    );

    let tmp = site_of(&[(hello, &fm("aliases: [\"/somewhere/\"]", "hi"))]);
    let warnings = warnings_of(&tmp);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("prev_address"), "{warnings:?}");
}

#[test]
fn excluded_drafts_and_templates_dont_warn() {
    let tmp = site_of(&[
        (
            "content/blog/2024-05-01-draft.md",
            &fm("draft: true", "draft"),
        ),
        (
            "content/2024-05-01-list.html",
            "---\ntitle: L\n---\n<p>list</p>\n",
        ),
    ]);
    assert!(warnings_of(&tmp).is_empty());
}

#[test]
fn a_file_colliding_with_a_folder_names_the_page_inside() {
    let tmp = site_of(&[
        ("static/x.html", "<p>static</p>"),
        ("content/a.md", &fm("address: /x.html/", "a")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let [
        Error {
            path,
            instance: None,
            kind: ErrorKind::OutputFolderCollision { file, inside },
        },
    ] = errors.as_slice()
    else {
        panic!("expected one OutputFolderCollision, got {errors:?}");
    };
    assert!(path.ends_with("static/x.html"), "{path:?}");
    assert_eq!(file, Path::new("x.html"));
    assert_eq!(inside.len(), 1, "{inside:?}");
    assert!(inside[0].source.ends_with("content/a.md"), "{inside:?}");
    let message = errors[0].kind.to_string();
    assert!(
        message.contains("builds to the file x.html, but ")
            && message.contains("content/a.md writes inside a folder of that name"),
        "{message}"
    );
}

#[test]
fn two_pages_inside_one_clashing_folder_are_one_error() {
    let tmp = site_of(&[
        ("static/x.html", "<p>static</p>"),
        ("content/a.md", &fm("address: /x.html/a/", "a")),
        ("content/b.md", &fm("address: /x.html/b/", "b")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let [
        Error {
            kind: ErrorKind::OutputFolderCollision { inside, .. },
            ..
        },
    ] = errors.as_slice()
    else {
        panic!("expected one OutputFolderCollision, got {errors:?}");
    };
    assert_eq!(inside.len(), 2, "{inside:?}");
    let message = errors[0].kind.to_string();
    assert!(
        message.contains("content/a.md and ")
            && message.ends_with("content/b.md write inside a folder of that name"),
        "{message}"
    );
}

#[test]
fn output_collision_messages_agree_in_number() {
    let tmp = site_of(&[
        ("content/a.md", &fm("address: /same/", "a")),
        ("content/b.md", &fm("address: /same/", "b")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let message = errors[0].kind.to_string();
    assert!(
        message.ends_with("content/b.md also builds to"),
        "{message}"
    );

    let tmp = site_of(&[
        ("content/a.md", &fm("address: /same/", "a")),
        ("content/b.md", &fm("address: /same/", "b")),
        ("content/c.md", &fm("address: /same/", "c")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let message = errors[0].kind.to_string();
    assert!(
        message.contains("content/b.md, ") && message.ends_with("content/c.md also build to"),
        "{message}"
    );
}

#[test]
fn a_path_that_leaves_the_output_folder_is_an_address_error() {
    for (name, front) in [
        ("backslash", "slug: 'a\\b'"),
        ("drive", "slug: 'c:x'"),
        ("address drive", "address: /c:x/"),
        ("query", "slug: 'a?b'"),
        ("hash", "slug: 'a#b'"),
    ] {
        let tmp = site_of(&[("content/p.md", &fm(front, "p"))]);
        let errors = build(&tmp).unwrap_err();
        assert_eq!(errors.len(), 1, "{name}: {errors:?}");
        assert!(
            matches!(errors[0].kind, ErrorKind::Address(_)),
            "{name}: {errors:?}"
        );
        assert!(errors[0].path.ends_with("content/p.md"), "{name}");
        assert!(!dist(&tmp).join("p").exists(), "{name}");
    }
}

// `c:x.md` can't exist on Windows, where NTFS reads the colon as an alternate data stream.
#[cfg(not(windows))]
#[test]
fn a_token_that_fills_in_a_drive_prefix_is_an_address_error() {
    let tmp = site_of(&[
        ("content/_dir.toml", "address = \"/:filename/\"\n"),
        ("content/c:x.md", &page("p")),
    ]);
    let errors = build(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        matches!(errors[0].kind, ErrorKind::Address(_)),
        "{errors:?}"
    );
}

#[test]
fn slug_in_a_dir_file_is_one_error() {
    let tmp = site_of(&[
        ("content/blog/_dir.toml", "slug = \"x\"\n"),
        ("content/blog/a.md", &page("a")),
        ("content/blog/b.md", &page("b")),
    ]);
    let errors = build(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].path.ends_with("blog/_dir.toml"), "{errors:?}");
    assert!(
        errors[0]
            .kind
            .to_string()
            .contains("`slug` names one page, so it can't be set in `_dir.toml`"),
        "{errors:?}"
    );
}

#[test]
fn the_upgrade_warning_names_the_0_6_address_without_trailing_slash() {
    let tmp = site_of(&[
        ("reuben.toml", "title = \"S\"\ntrailing_slash = false\n"),
        ("content/blog/2024-05-01-hello.md", &page("hi")),
    ]);
    let warnings = warnings_of(&tmp);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("moved from `/blog/2024-05-01-hello/` to `/blog/hello`"),
        "{warnings:?}"
    );
}

#[test]
fn trailing_dots_and_spaces_name_the_same_file_as_on_windows() {
    for spelling in ["/notes./", "/notes /", "/notes. ./"] {
        let tmp = TempDir::new().unwrap();
        tmp.child("content/b.md")
            .write_str(&format!("---\ntitle: B\naddress: \"{spelling}\"\n---\nb\n"))
            .unwrap();
        tmp.child("content/c.md")
            .write_str("---\ntitle: C\naddress: /notes/\n---\nc\n")
            .unwrap();
        let errors = build(&tmp).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|e| matches!(e.kind, ErrorKind::OutputCollision { .. })),
            "{spelling}: {errors:?}"
        );
    }
    let tmp = TempDir::new().unwrap();
    tmp.child("content/a.md")
        .write_str("---\ntitle: A\naddress: \"/__reuben./x/\"\n---\na\n")
        .unwrap();
    let errors = build(&tmp).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| matches!(e.kind, ErrorKind::ReservedOutputPath(_))),
        "{errors:?}"
    );
}

#[test]
fn a_bad_address_is_reported_beside_a_bad_a11y_table() {
    let tmp = site_of(&[(
        "content/a.md",
        "---\ntitle: A\naddress: /a?b/\na11y: {disable: 3}\n---\nbody\n",
    )]);
    let errors: Vec<String> = build(&tmp)
        .unwrap_err()
        .errors
        .iter()
        .map(|e| e.kind.to_string())
        .collect();
    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert!(errors.iter().any(|e| e.contains("`?`")), "{errors:#?}");
    assert!(errors.iter().any(|e| e.contains("a11y")), "{errors:#?}");
}
