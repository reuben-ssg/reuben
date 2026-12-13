use std::path::Path;

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::error::{Error, ErrorKind};
use reuben_core::site::{BuildOptions, Failure, Page, PageRedirects, Site};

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

fn fm(front: &str, body: &str) -> String {
    format!("---\ntitle: T\n{front}\n---\n{body}\n")
}

fn load(tmp: &TempDir) -> Site {
    let site = Site::load(tmp.path()).unwrap();
    assert!(site.load_errors.is_empty(), "{:?}", site.load_errors);
    site
}

fn find<'a>(site: &'a Site, rel: &str) -> &'a Page {
    site.pages
        .iter()
        .find(|p| p.rel == Path::new(rel))
        .unwrap_or_else(|| panic!("no page {rel}"))
}

fn redirects<'a>(site: &'a Site, rel: &str) -> Option<&'a PageRedirects> {
    find(site, rel).redirects.as_deref()
}

fn aliases(r: &PageRedirects) -> Vec<&str> {
    r.aliases.iter().map(|a| &**a).collect()
}

fn address_errors(errors: &[Error]) -> Vec<&Error> {
    errors
        .iter()
        .filter(|e| matches!(e.kind, ErrorKind::Address(_)))
        .collect()
}

#[test]
fn aliases_are_read_from_front_matter() {
    let tmp = site_of(&[(
        "content/blog/hello.md",
        &fm("aliases: [\"/2019/hello.html\", \"/posts/hello/\"]", "hi"),
    )]);
    let site = load(&tmp);
    let r = redirects(&site, "blog/hello.md").expect("redirects");
    assert_eq!(aliases(r), ["/2019/hello.html", "/posts/hello/"]);
    assert_eq!(r.prev, None);
    assert_eq!(r.prev_unknown, None);
    let page = find(&site, "blog/hello.md");
    assert!(!page.front_matter.extra.contains_key("aliases"));
}

#[test]
fn prev_address_gives_each_page_its_previous_address() {
    let tmp = site_of(&[
        (
            "content/blog/_dir.toml",
            "address = \"/:year/:month/:slug/\"\nprev_address = \"/:year/:month/:day/:slug.html\"\n",
        ),
        ("content/blog/2024-05-01-hello.md", &page("hello")),
        ("content/blog/index.md", &page("blog")),
    ]);
    let site = load(&tmp);
    let r = redirects(&site, "blog/2024-05-01-hello.md").expect("redirects");
    assert_eq!(r.prev.as_deref(), Some("/2024/05/01/hello.html"));
    assert!(r.aliases.is_empty());
    assert_eq!(r.prev_unknown, None);
    assert!(
        !find(&site, "blog/2024-05-01-hello.md")
            .front_matter
            .extra
            .contains_key("prev_address")
    );
    assert_eq!(redirects(&site, "blog/index.md"), None);
}

#[test]
fn prev_address_equal_to_the_address_is_dropped() {
    for prev in ["/blog/:slug/", "/Blog/:slug/"] {
        let tmp = site_of(&[
            (
                "content/blog/_dir.toml",
                &format!("address = \"/blog/:slug/\"\nprev_address = \"{prev}\"\n"),
            ),
            ("content/blog/hello.md", &page("hello")),
        ]);
        let site = load(&tmp);
        assert_eq!(redirects(&site, "blog/hello.md"), None, "{prev}");
    }
}

#[test]
fn prev_address_without_a_date_is_noted_not_an_error() {
    let dir_toml = (
        "content/blog/_dir.toml",
        "prev_address = \"/:year/:slug/\"\n",
    );
    let tmp = site_of(&[dir_toml, ("content/blog/x.md", &page("x"))]);
    let site = load(&tmp);
    let r = redirects(&site, "blog/x.md").expect("redirects");
    assert_eq!(r.prev, None);
    let why = r.prev_unknown.as_deref().expect("prev_unknown");
    assert!(why.contains("date"), "{why}");
    let file = Path::new("content")
        .join("blog")
        .join("_dir.toml")
        .display()
        .to_string();
    assert!(why.contains(&file), "{why}");
    build(&tmp).unwrap();

    let tmp = site_of(&[
        dir_toml,
        ("content/blog/x.md", &fm("aliases: [\"/x-before/\"]", "x")),
    ]);
    let site = load(&tmp);
    let r = redirects(&site, "blog/x.md").expect("redirects");
    assert_eq!(aliases(r), ["/x-before/"]);
    assert_eq!(r.prev, None);
    assert_eq!(r.prev_unknown, None);
}

#[test]
fn prev_address_follows_address_rules() {
    let tmp = site_of(&[
        ("content/_dir.toml", "prev_address = \"/before/:slug/\"\n"),
        ("content/blog/feed.xml", "---\ntitle: F\n---\n<feed/>\n"),
        ("content/blog/list.html", "---\ntitle: L\n---\n<p>l</p>\n"),
        ("content/404.md", &page("missing")),
        ("content/a.md", &page("a")),
        ("content/blog/index.md", &fm("prev_address: /writing/", "w")),
        ("content/docs/index.md", &page("docs")),
    ]);
    let site = load(&tmp);
    for rel in ["blog/feed.xml", "blog/list.html", "404.md", "docs/index.md"] {
        assert_eq!(redirects(&site, rel), None, "{rel}");
    }
    let r = redirects(&site, "a.md").expect("a.md");
    assert_eq!(r.prev.as_deref(), Some("/before/a/"));
    let r = redirects(&site, "blog/index.md").expect("blog/index.md");
    assert_eq!(r.prev.as_deref(), Some("/writing/"));

    let tmp = site_of(&[
        (
            "content/own.html",
            "---\ntitle: O\nprev_address: /own/\n---\n<p>o</p>\n",
        ),
        ("content/404.md", &fm("prev_address: /missing/", "m")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let address = address_errors(&errors);
    assert_eq!(address.len(), 2, "{errors:?}");
    let own = address
        .iter()
        .find(|e| e.path.ends_with("content/own.html"))
        .expect("own.html error");
    assert!(own.to_string().contains("Markdown pages only"), "{own}");
    assert!(
        address.iter().any(|e| e.path.ends_with("content/404.md")),
        "{errors:?}"
    );
}

#[test]
fn aliases_apply_to_html_pages_only() {
    let tmp = site_of(&[(
        "content/about.html",
        "---\ntitle: A\naliases: [\"/about-us/\"]\n---\n<p>a</p>\n",
    )]);
    let site = load(&tmp);
    let r = redirects(&site, "about.html").expect("redirects");
    assert_eq!(aliases(r), ["/about-us/"]);

    let tmp = site_of(&[(
        "content/feed.xml",
        "---\ntitle: F\naliases: [\"/rss/\"]\n---\n<feed/>\n",
    )]);
    let errors = build(&tmp).unwrap_err();
    let address = address_errors(&errors);
    assert_eq!(address.len(), 1, "{errors:?}");
    assert!(address[0].path.ends_with("content/feed.xml"), "{errors:?}");
    assert!(
        address[0].to_string().contains("feed.xml"),
        "{}",
        address[0]
    );
}

#[test]
fn bad_aliases_are_each_an_error() {
    let list = "aliases: [\"https://x.com/a\", \"/:year/\", \"/a:1/\", \"/ok/\"]";
    let tmp = site_of(&[("content/a.md", &fm(list, "a"))]);
    let errors = build(&tmp).unwrap_err();
    let address = address_errors(&errors);
    assert_eq!(address.len(), 3, "{errors:?}");
    assert!(
        address.iter().all(|e| e.path.ends_with("content/a.md")),
        "{errors:?}"
    );

    let tmp = site_of(&[("content/a.md", &fm(&format!("{list}\nslug: a/b"), "a"))]);
    let errors = build(&tmp).unwrap_err();
    let address = address_errors(&errors);
    assert_eq!(address.len(), 4, "{errors:?}");
    assert!(
        address.iter().any(|e| e.to_string().contains("`slug`")),
        "{errors:?}"
    );
}

#[test]
fn aliases_must_be_a_list() {
    let tmp = site_of(&[
        ("content/a.md", &fm("aliases: /x/", "a")),
        ("content/b.md", &fm("prev_address: 3", "b")),
    ]);
    let errors = build(&tmp).unwrap_err();
    assert_eq!(errors.len(), 2, "{errors:?}");
    let on = |file: &str| -> Vec<String> {
        errors
            .iter()
            .filter(|e| e.path.ends_with(file))
            .map(ToString::to_string)
            .collect()
    };
    let a = on("content/a.md");
    assert_eq!(a.len(), 1, "{errors:?}");
    assert!(a[0].contains("`aliases` must be a list"), "{}", a[0]);
    let b = on("content/b.md");
    assert_eq!(b.len(), 1, "{errors:?}");
    assert!(b[0].contains("`prev_address` must be a string"), "{}", b[0]);
}

#[test]
fn folder_files_can_set_prev_address_but_not_aliases() {
    let tmp = site_of(&[
        ("content/a/_dir.toml", "aliases = [\"/a/\"]\n"),
        ("content/b/_dir.toml", "prev_address = \"/b/:nope/\"\n"),
    ]);
    let errors = build(&tmp).unwrap_err();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors[0].path.ends_with("content/a/_dir.toml"),
        "{errors:?}"
    );
    assert!(errors[0].to_string().contains("aliases"), "{}", errors[0]);
    assert!(
        errors[1].path.ends_with("content/b/_dir.toml"),
        "{errors:?}"
    );
    assert!(errors[1].to_string().contains(":nope"), "{}", errors[1]);

    let tmp = site_of(&[
        (
            "content/c/_dir.toml",
            "prev_address = \"/c/:year/:slug/\"\n",
        ),
        ("content/c/2024-05-01-x.md", &page("x")),
    ]);
    build(&tmp).unwrap();
    let site = load(&tmp);
    let r = redirects(&site, "c/2024-05-01-x.md").expect("redirects");
    assert_eq!(r.prev.as_deref(), Some("/c/2024/x/"));
}

fn only_kinds<'a>(errors: &'a [Error], on: &str) -> Vec<&'a ErrorKind> {
    errors
        .iter()
        .filter(|e| e.path.ends_with(on))
        .map(|e| &e.kind)
        .collect()
}

#[test]
fn two_pages_redirecting_one_address_is_one_error_naming_both() {
    let tmp = site_of(&[
        ("content/a.md", &fm("aliases: [\"/same/\"]", "a")),
        ("content/b.md", &fm("aliases: [\"/same/\"]", "b")),
        ("content/c.md", &fm("aliases: [\"/Same/\"]", "c")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let [
        Error {
            path,
            kind: ErrorKind::RedirectConflict { from, others },
        },
    ] = errors.as_slice()
    else {
        panic!("expected one RedirectConflict, got {errors:?}");
    };
    assert!(path.ends_with("content/a.md"), "{path:?}");
    assert_eq!(from, "/same/");
    assert_eq!(others.len(), 2, "{others:?}");
    assert!(others[0].ends_with("content/b.md"), "{others:?}");
    assert!(others[1].ends_with("content/c.md"), "{others:?}");
}

#[test]
fn one_address_twice_to_one_page_is_one_redirect() {
    let tmp = site_of(&[
        (
            "content/blog/_dir.toml",
            "prev_address = \"/:year/:month/:day/:slug.html\"\n",
        ),
        (
            "content/blog/2024-05-01-x.md",
            &fm("aliases: [\"/2024/05/01/x.html\"]", "x"),
        ),
    ]);
    build(&tmp).unwrap();
}

#[test]
fn an_alias_onto_a_real_output_is_an_error_naming_both() {
    let tmp = site_of(&[
        (
            "content/a.md",
            &fm("aliases: [\"/b/\", \"/legacy.html\"]", "a"),
        ),
        ("content/b.md", &page("b")),
        ("static/legacy.html", "<p>legacy</p>"),
    ]);
    let errors = build(&tmp).unwrap_err();
    assert_eq!(errors.len(), 2, "{errors:?}");
    let on_a = only_kinds(&errors, "content/a.md");
    assert_eq!(on_a.len(), 2, "{errors:?}");
    let named: Vec<(&str, &Path)> = on_a
        .iter()
        .map(|k| match k {
            ErrorKind::RedirectOverPage { from, page } => (from.as_str(), page.as_path()),
            other => panic!("expected RedirectOverPage, got {other:?}"),
        })
        .collect();
    assert!(
        named
            .iter()
            .any(|(f, p)| *f == "/b/" && p.ends_with("content/b.md")),
        "{named:?}"
    );
    assert!(
        named
            .iter()
            .any(|(f, p)| *f == "/legacy.html" && p.ends_with("static/legacy.html")),
        "{named:?}"
    );
}

#[test]
fn prev_address_onto_another_page_is_one_error_naming_both() {
    let tmp = site_of(&[
        ("content/blog/_dir.toml", "prev_address = \"/:slug/\"\n"),
        ("content/blog/about.md", &page("a")),
        ("content/blog/x.md", &page("x")),
        ("content/blog/y.md", &page("y")),
        ("content/about.md", &page("top")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let [
        Error {
            path,
            kind: ErrorKind::RedirectOverPage { from, page },
        },
    ] = errors.as_slice()
    else {
        panic!("expected one RedirectOverPage, got {errors:?}");
    };
    assert!(path.ends_with("content/blog/about.md"), "{path:?}");
    assert_eq!(from, "/about/");
    assert!(page.ends_with("content/about.md"), "{page:?}");
}

#[test]
fn an_alias_of_its_own_address_is_skipped() {
    let tmp = site_of(&[(
        "content/blog/hello.md",
        &fm(
            "aliases: [\"/blog/hello/\", \"/Blog/Hello/\"]",
            "its own text",
        ),
    )]);
    build(&tmp).unwrap();
    let text = std::fs::read_to_string(tmp.path().join("dist/blog/hello/index.html")).unwrap();
    assert!(text.contains("its own text"), "{text}");
}

#[test]
fn drafts_give_no_redirects() {
    let tmp = site_of(&[
        ("content/d.md", &fm("draft: true\naliases: [\"/b/\"]", "d")),
        ("content/b.md", &page("b")),
    ]);
    build(&tmp).unwrap();
    let errors = Site::load(tmp.path())
        .unwrap()
        .build(&BuildOptions {
            drafts: true,
            out: tmp.path().join("dist-drafts"),
            jobs: None,
        })
        .unwrap_err();
    let on_d = only_kinds(&errors, "content/d.md");
    assert!(
        matches!(on_d.as_slice(), [ErrorKind::RedirectOverPage { .. }]),
        "{errors:?}"
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
}

#[test]
fn aliases_under_the_dev_server_path_are_reserved() {
    let tmp = site_of(&[("content/a.md", &fm("aliases: [\"/__reuben/x/\"]", "a"))]);
    let errors = build(&tmp).unwrap_err();
    let on_a = only_kinds(&errors, "content/a.md");
    assert!(
        matches!(on_a.as_slice(), [ErrorKind::ReservedOutputPath(_)]),
        "{errors:?}"
    );
}

#[test]
fn a_redirect_file_that_is_another_redirects_folder_is_one_error_naming_both() {
    let tmp = site_of(&[
        ("content/a.md", &fm("aliases: [\"/a.html\"]", "a")),
        ("content/b.md", &fm("aliases: [\"/a.html/x/\"]", "b")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let [
        Error {
            path,
            kind: ErrorKind::RedirectConflict { from, others },
        },
    ] = errors.as_slice()
    else {
        panic!("expected one RedirectConflict, got {errors:?}");
    };
    assert!(path.ends_with("content/a.md"), "{path:?}");
    assert_eq!(from, "/a.html");
    assert_eq!(others.len(), 1, "{others:?}");
    assert!(others[0].ends_with("content/b.md"), "{others:?}");
}
