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

fn prevs(r: &PageRedirects) -> Vec<&str> {
    r.prev.iter().map(|a| &**a).collect()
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
    assert!(r.prev.is_empty());
    assert!(r.prev_unknown.is_empty());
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
    assert_eq!(prevs(r), ["/2024/05/01/hello.html"]);
    assert!(r.aliases.is_empty());
    assert!(r.prev_unknown.is_empty());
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
    let dir = |prev: &str| format!("address = \"/blog/:slug/\"\nprev_address = \"{prev}\"\n");
    let tmp = site_of(&[
        ("content/blog/_dir.toml", &dir("/blog/:slug/")),
        ("content/blog/hello.md", &page("hello")),
    ]);
    assert_eq!(redirects(&load(&tmp), "blog/hello.md"), None);
    // Another case is kept on the page, so the build can warn that it gets no redirect.
    let tmp = site_of(&[
        ("content/blog/_dir.toml", &dir("/Blog/:slug/")),
        ("content/blog/hello.md", &page("hello")),
    ]);
    let site = load(&tmp);
    let r = redirects(&site, "blog/hello.md").expect("redirects");
    assert_eq!(prevs(r), ["/Blog/hello/"]);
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
    assert!(r.prev.is_empty());
    let [why] = &*r.prev_unknown else {
        panic!("one prev_unknown in {r:?}");
    };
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
    assert!(r.prev.is_empty());
    assert!(r.prev_unknown.is_empty());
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
    assert_eq!(prevs(r), ["/before/a/"]);
    let r = redirects(&site, "blog/index.md").expect("blog/index.md");
    assert_eq!(prevs(r), ["/writing/"]);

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
    assert_eq!(prevs(r), ["/c/2024/x/"]);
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
            instance: None,
            kind: ErrorKind::RedirectConflict { from, others },
        },
    ] = errors.as_slice()
    else {
        panic!("expected one RedirectConflict, got {errors:?}");
    };
    assert!(path.ends_with("content/a.md"), "{path:?}");
    assert_eq!(from, "/same/");
    assert_eq!(others.len(), 2, "{others:?}");
    assert!(others[0].source.ends_with("content/b.md"), "{others:?}");
    assert!(others[1].source.ends_with("content/c.md"), "{others:?}");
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
            ErrorKind::RedirectOverPage { from, page } => (from.as_str(), page.source.as_path()),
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
            instance: None,
            kind: ErrorKind::RedirectOverPage { from, page },
        },
    ] = errors.as_slice()
    else {
        panic!("expected one RedirectOverPage, got {errors:?}");
    };
    assert!(path.ends_with("content/blog/about.md"), "{path:?}");
    assert_eq!(from, "/about/");
    assert!(page.source.ends_with("content/about.md"), "{page:?}");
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
            instance: None,
            kind: ErrorKind::RedirectFolderConflict { from, inside },
        },
    ] = errors.as_slice()
    else {
        panic!("expected one RedirectFolderConflict, got {errors:?}");
    };
    assert!(path.ends_with("content/a.md"), "{path:?}");
    assert_eq!(from, "/a.html");
    assert_eq!(inside.len(), 1, "{inside:?}");
    assert!(inside[0].source.ends_with("content/b.md"), "{inside:?}");
    let message = errors[0].to_string();
    assert!(
        message.contains("inside a folder of that name"),
        "{message}"
    );
    assert!(!message.contains("also redirect"), "{message}");
}

fn build_report(tmp: &TempDir) -> reuben_core::site::BuildReport {
    Site::load(tmp.path())
        .unwrap()
        .build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap_or_else(|f| panic!("{f:?}"))
}

fn read(tmp: &TempDir, rel: &str) -> String {
    std::fs::read_to_string(tmp.path().join("dist").join(rel))
        .unwrap_or_else(|e| panic!("dist/{rel}: {e}"))
}

/// The redirect page Task 3's interface gives, written out here since `page_html` is crate-private.
fn moved(title: &str, href: &str, canonical: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>{title}</title>\n\
         <meta http-equiv=\"refresh\" content=\"0; url={href}\">\n<link rel=\"canonical\" href=\"{canonical}\">\n\
         <meta name=\"robots\" content=\"noindex\">\n</head>\n<body>\n\
         <p>This page has moved to <a href=\"{href}\">{title}</a>.</p>\n</body>\n</html>\n"
    )
}

const HELLO: &str =
    "---\ntitle: Hello\naliases: [\"/posts/hello/\", \"/2019/hello.html\"]\n---\nhi\n";

#[test]
fn redirects_write_rules_and_pages() {
    let tmp = site_of(&[("content/blog/hello.md", HELLO)]);
    let report = build_report(&tmp);
    assert_eq!(
        read(&tmp, "_redirects"),
        "/2019/hello.html /blog/hello/ 301\n/posts/hello/ /blog/hello/ 301\n"
    );
    let want = moved("Hello", "/blog/hello/", "/blog/hello/");
    assert_eq!(read(&tmp, "2019/hello.html"), want);
    assert_eq!(read(&tmp, "posts/hello/index.html"), want);
    assert_eq!(report.pages_written, 1, "redirect pages aren't counted");
}

#[test]
fn handwritten_rules_come_first_unchanged() {
    let alias = "---\ntitle: Hello\naliases: [\"/2019/hello.html\"]\n---\nhi\n";
    for (mine, want) in [
        (
            "/a /b 302",
            "/a /b 302\n/2019/hello.html /blog/hello/ 301\n",
        ),
        (
            "/a /b 302\r\n",
            "/a /b 302\r\n/2019/hello.html /blog/hello/ 301\n",
        ),
    ] {
        let tmp = site_of(&[
            ("content/blog/hello.md", alias),
            ("static/_redirects", mine),
        ]);
        build_report(&tmp);
        assert_eq!(read(&tmp, "_redirects"), want, "{mine:?}");
    }
}

#[test]
fn handwritten_rules_pass_unchanged_without_redirects() {
    let mine = b"/a /b 302\r\n/c /d  301";
    let tmp = site_of(&[("content/blog/hello.md", &page("hi"))]);
    tmp.child("static/_redirects").write_binary(mine).unwrap();
    build_report(&tmp);
    assert_eq!(
        std::fs::read(tmp.path().join("dist/_redirects")).unwrap(),
        mine
    );

    let tmp = site_of(&[("content/blog/hello.md", &page("hi"))]);
    build_report(&tmp);
    assert!(!tmp.path().join("dist/_redirects").exists());
}

#[test]
fn base_path_prefixes_both_sides() {
    let tmp = site_of(&[
        ("reuben.toml", "base_url = \"https://x.github.io/repo/\"\n"),
        (
            "content/blog/hello.md",
            "---\ntitle: Hello\naliases: [\"/2019/hello.html\"]\n---\nhi\n",
        ),
    ]);
    build_report(&tmp);
    assert_eq!(
        read(&tmp, "_redirects"),
        "/repo/2019/hello.html /repo/blog/hello/ 301\n"
    );
    assert_eq!(
        read(&tmp, "2019/hello.html"),
        moved(
            "Hello",
            "/repo/blog/hello/",
            "https://x.github.io/repo/blog/hello/"
        )
    );
}

#[test]
fn addresses_are_percent_encoded() {
    let tmp = site_of(&[(
        "content/About Us.md",
        "---\ntitle: About\naliases: [\"/caf\u{e9}/\"]\n---\nhi\n",
    )]);
    build_report(&tmp);
    assert_eq!(read(&tmp, "_redirects"), "/caf%C3%A9/ /About%20Us/ 301\n");
    assert_eq!(
        read(&tmp, "caf\u{e9}/index.html"),
        moved("About", "/About%20Us/", "/About%20Us/")
    );
}

#[test]
fn no_slash_from_addresses_follow_their_own_form() {
    for slash in [true, false] {
        let tmp = site_of(&[
            ("reuben.toml", &format!("trailing_slash = {slash}\n")),
            ("content/a.md", &fm("aliases: [\"/before\"]", "a")),
        ]);
        build_report(&tmp);
        assert!(tmp.path().join("dist/before.html").is_file(), "{slash}");
        assert!(
            !tmp.path().join("dist/before/index.html").exists(),
            "{slash}"
        );
    }
}

#[test]
fn rules_and_pages_switch_off() {
    let alias = "---\ntitle: Hello\naliases: [\"/2019/hello.html\"]\n---\nhi\n";
    let tmp = site_of(&[
        ("reuben.toml", "[redirects]\nrules = false\n"),
        ("content/blog/hello.md", alias),
        ("static/_redirects", "/a /b 302"),
    ]);
    build_report(&tmp);
    assert_eq!(read(&tmp, "_redirects"), "/a /b 302");
    assert!(tmp.path().join("dist/2019/hello.html").is_file());

    let tmp = site_of(&[
        ("reuben.toml", "[redirects]\npages = false\n"),
        ("content/blog/hello.md", alias),
    ]);
    build_report(&tmp);
    assert_eq!(
        read(&tmp, "_redirects"),
        "/2019/hello.html /blog/hello/ 301\n"
    );
    assert!(!tmp.path().join("dist/2019/hello.html").exists());
}

#[test]
fn redirect_pages_skip_the_sitemap_and_checks() {
    let tmp = site_of(&[
        (
            "reuben.toml",
            "base_url = \"https://x.dev/\"\nsitemap = true\n",
        ),
        ("content/blog/hello.md", HELLO),
    ]);
    let report = build_report(&tmp);
    let sitemap = read(&tmp, "sitemap.xml");
    assert!(
        sitemap.contains("<loc>https://x.dev/blog/hello/</loc>"),
        "{sitemap}"
    );
    assert!(!sitemap.contains("2019"), "{sitemap}");
    assert!(!sitemap.contains("posts"), "{sitemap}");
    for f in &report.findings {
        let path = f.path.to_string_lossy();
        assert!(!path.contains("2019") && !path.contains("posts"), "{f:?}");
    }
}

#[test]
fn too_many_rules_for_cloudflare_warns() {
    let list: Vec<String> = (0..2001).map(|i| format!("\"/r{i}/\"")).collect();
    let tmp = site_of(&[
        ("reuben.toml", "[redirects]\npages = false\n"),
        (
            "content/a.md",
            &fm(&format!("aliases: [{}]", list.join(", ")), "a"),
        ),
    ]);
    let report = build_report(&tmp);
    let warned: Vec<&String> = report
        .warnings
        .iter()
        .filter(|w| w.contains("2001") && w.contains("2,000"))
        .collect();
    assert_eq!(warned.len(), 1, "{:?}", report.warnings);
}

#[test]
fn a_templated_redirects_file_cant_take_rules() {
    let template = "---\ntitle: R\n---\n/a /b 302\n";
    let tmp = site_of(&[
        ("static/_redirects", template),
        ("content/a.md", &fm("aliases: [\"/before/\"]", "a")),
    ]);
    let errors = build(&tmp).unwrap_err().errors;
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].path.ends_with("static/_redirects"), "{errors:?}");
    assert!(
        errors[0].to_string().contains("rules = false"),
        "{errors:?}"
    );

    let tmp = site_of(&[
        ("static/_redirects", template),
        ("content/a.md", &page("a")),
    ]);
    build(&tmp).unwrap();
}

#[test]
fn undated_page_under_prev_address_warns() {
    let dir_toml = (
        "content/blog/_dir.toml",
        "prev_address = \"/:year/:slug/\"\n",
    );
    let tmp = site_of(&[dir_toml, ("content/blog/x.md", &page("x"))]);
    let report = build_report(&tmp);
    let warned: Vec<&String> = report
        .warnings
        .iter()
        .filter(|w| w.contains("prev_address"))
        .collect();
    assert_eq!(warned.len(), 1, "{:?}", report.warnings);
    let x_warning = "content/blog/x.md gets no redirect from `prev_address` `/:year/:slug/` \
                     (set in content/blog/_dir.toml): the pattern uses a date token but the page has no `date`; \
                     give it an `aliases` entry if it had a previous address";
    assert_eq!(warned[0], x_warning);

    // Its own `prev_address` names no file, and warned pages come in source order.
    let tmp = site_of(&[
        dir_toml,
        ("content/blog/x.md", &page("x")),
        ("content/a.md", &fm("prev_address: /:year/a/", "a")),
    ]);
    let report = build_report(&tmp);
    assert_eq!(
        report.warnings,
        [
            "content/a.md gets no redirect from `prev_address` `/:year/a/`: \
             the pattern uses a date token but the page has no `date`; \
             give it an `aliases` entry if it had a previous address",
            x_warning,
        ]
    );

    let tmp = site_of(&[
        dir_toml,
        ("content/blog/x.md", &fm("aliases: [\"/x-before/\"]", "x")),
    ]);
    assert!(build_report(&tmp).warnings.is_empty());
}

#[test]
fn a_non_utf8_redirects_file_cant_take_rules() {
    let tmp = site_of(&[("content/a.md", &fm("aliases: [\"/before/\"]", "a"))]);
    tmp.child("static/_redirects")
        .write_binary(b"/caf\xe9 /x 301\n")
        .unwrap();
    let errors = build(&tmp).unwrap_err().errors;
    assert_eq!(errors.len(), 1, "{errors:?}");
    let message = errors[0].to_string();
    assert!(
        message.contains("UTF-8") && message.contains("rules = false"),
        "{message}"
    );
}

#[test]
fn the_sites_own_rules_count_toward_the_cloudflare_limit() {
    let own: String = (0..2000).map(|i| format!("/own{i} /x 302\n")).collect();
    let tmp = site_of(&[
        ("reuben.toml", "[redirects]\npages = false\n"),
        ("static/_redirects", &own),
        ("content/a.md", &fm("aliases: [\"/before/\"]", "a")),
    ]);
    let report = build_report(&tmp);
    assert!(
        report.warnings.iter().any(|w| w.contains("2001")),
        "{:?}",
        report.warnings
    );
}

#[test]
fn an_alias_of_its_own_other_form_is_skipped() {
    let tmp = site_of(&[(
        "content/about.md",
        &fm("aliases: [\"/about\", \"/About\"]", "a"),
    )]);
    build_report(&tmp);
    // Only the exact other form: a host that tells cases apart doesn't send `/About` to the page.
    assert!(!tmp.path().join("dist/about.html").exists());
    assert!(tmp.path().join("dist/About.html").is_file());
    assert_eq!(read(&tmp, "_redirects"), "/About /about/ 301\n");

    let tmp = site_of(&[
        ("reuben.toml", "trailing_slash = false\n"),
        ("content/about.md", &fm("aliases: [\"/about/\"]", "a")),
    ]);
    build_report(&tmp);
    assert!(tmp.path().join("dist/about.html").is_file());
    assert!(!tmp.path().join("dist/about/index.html").exists());
    assert!(!tmp.path().join("dist/_redirects").exists());

    // The home page has no other form, and a page at `/b/` keeps a redirect from `/b.html`, which shares a file
    // with `/b` but isn't its other form.
    let tmp = site_of(&[("content/b.md", &fm("aliases: [\"/b.html\"]", "b"))]);
    build_report(&tmp);
    assert_eq!(read(&tmp, "_redirects"), "/b.html /b/ 301\n");
    let tmp = site_of(&[("content/index.md", &fm("aliases: [\"/home/\"]", "h"))]);
    build_report(&tmp);
    assert_eq!(read(&tmp, "_redirects"), "/home/ / 301\n");
}

#[test]
fn two_spellings_of_one_file_give_a_rule_each() {
    for pages in [true, false] {
        let tmp = site_of(&[
            ("reuben.toml", &format!("[redirects]\npages = {pages}\n")),
            (
                "content/blog/hello.md",
                "---\ntitle: Hello\naliases: [\"/x\", \"/x.html\", \"/Posts/\", \"/posts/\"]\n---\nhi\n",
            ),
        ]);
        build_report(&tmp);
        assert_eq!(
            read(&tmp, "_redirects"),
            "/Posts/ /blog/hello/ 301\n/posts/ /blog/hello/ 301\n/x /blog/hello/ 301\n/x.html /blog/hello/ 301\n",
            "pages = {pages}"
        );
        assert_eq!(tmp.path().join("dist/x.html").is_file(), pages);
    }
}

#[test]
fn an_alias_of_its_own_other_form_still_clashes() {
    // Another page builds the file, so hosts don't send `/about` to the page at `/about/`.
    let tmp = site_of(&[
        ("content/about.md", &fm("aliases: [\"/about\"]", "a")),
        ("content/b.md", &fm("address: /about", "b")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let [
        Error {
            path,
            instance: None,
            kind: ErrorKind::RedirectOverPage { from, page },
        },
    ] = errors.as_slice()
    else {
        panic!("expected one RedirectOverPage, got {errors:?}");
    };
    assert!(path.ends_with("content/about.md"), "{path:?}");
    assert_eq!(from, "/about");
    assert!(page.source.ends_with("content/b.md"), "{page:?}");

    // Another page redirects from it.
    let tmp = site_of(&[
        ("content/about.md", &fm("aliases: [\"/about\"]", "a")),
        ("content/c.md", &fm("aliases: [\"/about\"]", "c")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let [
        Error {
            path,
            instance: None,
            kind: ErrorKind::RedirectConflict { from, others },
        },
    ] = errors.as_slice()
    else {
        panic!("expected one RedirectConflict, got {errors:?}");
    };
    assert!(path.ends_with("content/about.md"), "{path:?}");
    assert_eq!(from, "/about");
    assert_eq!(others.len(), 1, "{others:?}");
    assert!(others[0].source.ends_with("content/c.md"), "{others:?}");
}

#[test]
fn spellings_of_one_file_from_two_pages_conflict() {
    let tmp = site_of(&[
        ("content/a.md", &fm("aliases: [\"/x\"]", "a")),
        ("content/b.md", &fm("aliases: [\"/x.html\"]", "b")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let [
        Error {
            path,
            instance: None,
            kind: ErrorKind::RedirectConflict { others, .. },
        },
    ] = errors.as_slice()
    else {
        panic!("expected one RedirectConflict, got {errors:?}");
    };
    assert!(path.ends_with("content/a.md"), "{path:?}");
    assert!(others[0].source.ends_with("content/b.md"), "{others:?}");
}

#[test]
fn spellings_of_one_file_over_a_page_are_one_error() {
    let tmp = site_of(&[
        ("content/x.md", &fm("address: /x", "x")),
        (
            "content/c.md",
            &fm("aliases: [\"/x\", \"/x.html\", \"/X\"]", "c"),
        ),
    ]);
    let errors = build(&tmp).unwrap_err();
    let [
        Error {
            path,
            instance: None,
            kind: ErrorKind::RedirectOverPage { from, page },
        },
    ] = errors.as_slice()
    else {
        panic!("expected one RedirectOverPage, got {errors:?}");
    };
    assert!(path.ends_with("content/c.md"), "{path:?}");
    assert_eq!(from, "/X");
    assert!(page.source.ends_with("content/x.md"), "{page:?}");
}

#[test]
fn a_redirect_folder_clash_names_every_page_inside_once() {
    let tmp = site_of(&[
        (
            "content/a.md",
            &fm("aliases: [\"/a.html\", \"/A.html\"]", "a"),
        ),
        ("content/b.md", &fm("aliases: [\"/a.html/x/\"]", "b")),
        ("content/c.md", &fm("aliases: [\"/a.html/y/\"]", "c")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let [
        Error {
            path,
            instance: None,
            kind: ErrorKind::RedirectFolderConflict { inside, .. },
        },
    ] = errors.as_slice()
    else {
        panic!("expected one RedirectFolderConflict, got {errors:?}");
    };
    assert!(path.ends_with("content/a.md"), "{path:?}");
    assert_eq!(inside.len(), 2, "{inside:?}");
    let message = errors[0].to_string();
    assert!(message.contains(" and "), "{message}");
    assert!(message.contains("c.md redirect from inside"), "{message}");
}

#[test]
fn a_reserved_spelling_is_an_error_beside_another_spelling() {
    let tmp = site_of(&[(
        "content/a.md",
        &fm("aliases: [\"/__Reuben/x/\", \"/__reuben/x/\"]", "a"),
    )]);
    let errors = build(&tmp).unwrap_err();
    let on_a = only_kinds(&errors, "content/a.md");
    assert!(
        matches!(on_a.as_slice(), [ErrorKind::ReservedOutputPath(_)]),
        "{errors:?}"
    );
}

#[test]
fn an_alias_under_the_dev_server_path_in_another_case_is_reserved() {
    let tmp = site_of(&[("content/a.md", &fm("aliases: [\"/__Reuben/x/\"]", "a"))]);
    let errors = build(&tmp).unwrap_err();
    let on_a = only_kinds(&errors, "content/a.md");
    assert!(
        matches!(on_a.as_slice(), [ErrorKind::ReservedOutputPath(_)]),
        "{errors:?}"
    );
}

#[test]
fn an_implicit_alias_takes_no_part_in_folder_clashes() {
    let tmp = site_of(&[
        ("content/a.md", &fm("aliases: [\"/a\"]", "a")),
        ("content/b.md", &fm("aliases: [\"/a.html/x/\"]", "b")),
        ("static/a.html/y.txt", "y"),
    ]);
    build_report(&tmp);
    assert_eq!(read(&tmp, "_redirects"), "/a.html/x/ /b/ 301\n");
}

fn over_page(errors: &[Error]) -> Vec<(&str, &Path, &Path)> {
    errors
        .iter()
        .map(|e| match &e.kind {
            ErrorKind::RedirectOverPage { from, page } => {
                (from.as_str(), e.path.as_path(), page.source.as_path())
            }
            other => panic!("expected RedirectOverPage, got {other:?}"),
        })
        .collect()
}

#[test]
fn an_implicit_alias_over_a_built_file_is_an_error() {
    // Under no-slash addresses, from an alias.
    let tmp = site_of(&[
        ("reuben.toml", "trailing_slash = false\n"),
        ("content/about.md", &fm("aliases: [\"/about/\"]", "a")),
        ("static/about/index.html", "<p>s</p>"),
    ]);
    let errors = build(&tmp).unwrap_err();
    let [(from, on, over)] = over_page(&errors)[..] else {
        panic!("expected one error, got {errors:?}");
    };
    assert_eq!(from, "/about/");
    assert!(on.ends_with("content/about.md"), "{on:?}");
    assert!(over.ends_with("static/about/index.html"), "{over:?}");

    // From `prev_address`.
    let tmp = site_of(&[
        ("content/blog/_dir.toml", "prev_address = \"/blog/:slug\"\n"),
        ("content/blog/x.md", &page("x")),
        ("content/y.md", &fm("address: /blog/x", "y")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let [(from, on, page)] = over_page(&errors)[..] else {
        panic!("expected one error, got {errors:?}");
    };
    assert_eq!(from, "/blog/x");
    assert!(on.ends_with("content/blog/x.md"), "{on:?}");
    assert!(page.ends_with("content/y.md"), "{page:?}");
}

#[test]
fn a_clash_names_the_spelling_that_gets_a_rule() {
    let tmp = site_of(&[
        ("content/x.md", &fm("aliases: [\"/x\", \"/x.html\"]", "x")),
        ("static/x.html", "<p>s</p>"),
    ]);
    let errors = build(&tmp).unwrap_err();
    let [(from, _, page)] = over_page(&errors)[..] else {
        panic!("expected one error, got {errors:?}");
    };
    assert_eq!(from, "/x.html");
    assert!(page.ends_with("static/x.html"), "{page:?}");
}

#[test]
fn a_folder_clash_names_the_page_that_writes_the_file() {
    let tmp = site_of(&[
        ("content/a.md", &fm("aliases: [\"/a\"]", "a")),
        ("content/b.md", &fm("aliases: [\"/a.html\"]", "b")),
        ("content/c.md", &fm("aliases: [\"/a.html/x/\"]", "c")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let folder: Vec<&Error> = errors
        .iter()
        .filter(|e| matches!(e.kind, ErrorKind::RedirectFolderConflict { .. }))
        .collect();
    let [
        Error {
            path,
            instance: None,
            kind: ErrorKind::RedirectFolderConflict { from, .. },
        },
    ] = folder[..]
    else {
        panic!("expected one RedirectFolderConflict, got {errors:?}");
    };
    assert!(path.ends_with("content/b.md"), "{path:?}");
    assert_eq!(from, "/a.html");
    assert!(
        errors
            .iter()
            .any(|e| matches!(e.kind, ErrorKind::RedirectConflict { .. })),
        "{errors:?}"
    );
}

#[test]
fn an_implicit_alias_under_the_reserved_folder_is_not_reported_twice() {
    let tmp = site_of(&[(
        "content/a.md",
        &fm("address: /__reuben/x/\naliases: [\"/__reuben/x\"]", "a"),
    )]);
    let errors = build(&tmp).unwrap_err();
    let reserved = errors
        .iter()
        .filter(|e| matches!(e.kind, ErrorKind::ReservedOutputPath(_)))
        .count();
    assert_eq!(reserved, 1, "{errors:?}");
}

#[test]
fn near_misses_of_the_dev_server_path_build() {
    let tmp = site_of(&[
        ("content/a.md", &fm("aliases: [\"/__Reuben\"]", "a")),
        ("content/b.md", &fm("address: /__reubén/x/", "b")),
        ("static/__REUBEN.txt", "s"),
    ]);
    build_report(&tmp);
    assert!(tmp.path().join("dist/__Reuben.html").is_file());
}

#[test]
fn an_alias_that_is_its_own_page_in_another_case_warns() {
    let tmp = site_of(&[(
        "content/about.md",
        &fm(
            "aliases: [\"/ABOUT/\", \"/ABOUT/\", \"/about./\", \"/about/index.html\"]",
            "a",
        ),
    )]);
    let report = build_report(&tmp);
    let warning = |from: &str, differs: &str, there: &str| {
        format!(
            "content/about.md gets no redirect from `{from}`, which differs from its address `/about/` {differs}, \
             so {there} it is the page's own file: a host that tells the two apart serves nothing there; remove it, \
             or give the page an address of its own"
        )
    };
    assert_eq!(
        report.warnings,
        [
            warning("/ABOUT/", "only by case", "on macOS and Windows"),
            warning(
                "/about./",
                "only by case, trailing dots or spaces",
                "on Windows"
            ),
        ]
    );
    assert!(!tmp.path().join("dist/_redirects").exists());
    assert!(!tmp.path().join("dist/about./index.html").exists());
}

#[test]
fn a_prev_address_that_is_each_page_in_another_case_warns() {
    let tmp = site_of(&[
        (
            "content/blog/_dir.toml",
            "prev_address = \"/Blog/:slug/\"\n",
        ),
        ("content/blog/x.md", &page("x")),
    ]);
    let report = build_report(&tmp);
    assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
    assert!(
        report.warnings[0].starts_with(
            "content/blog/x.md gets no redirect from `/Blog/x/`, which differs from its address `/blog/x/` only by case"
        ),
        "{:?}",
        report.warnings
    );
    assert!(!tmp.path().join("dist/_redirects").exists());
}

#[test]
fn a_name_of_only_dots_or_spaces_is_an_error() {
    let tmp = site_of(&[
        ("content/a.md", &fm("aliases: [\"/ /x/\"]", "a")),
        ("content/b.md", &fm("address: \"/.../\"", "b")),
    ]);
    let errors = build(&tmp).unwrap_err();
    assert_eq!(errors.len(), 2, "{errors:?}");
    for e in errors.iter() {
        let message = e.to_string();
        assert!(message.contains("only dots or spaces"), "{message}");
    }
}

#[test]
fn an_alias_of_another_pages_other_form_is_an_error() {
    for (toml, owner, from) in [
        ("", "content/about.md", "/about"),
        ("trailing_slash = false\n", "content/about.md", "/about/"),
    ] {
        let tmp = site_of(&[
            ("reuben.toml", toml),
            ("content/about.md", &page("a")),
            ("content/c.md", &fm(&format!("aliases: [\"{from}\"]"), "c")),
        ]);
        let errors = build(&tmp).unwrap_err();
        let [
            Error {
                path,
                instance: None,
                kind: ErrorKind::RedirectOverOtherForm { from: f, page },
            },
        ] = errors.as_slice()
        else {
            panic!("expected one RedirectOverOtherForm, got {errors:?}");
        };
        assert!(path.ends_with("content/c.md"), "{path:?}");
        assert_eq!(f, from);
        assert!(page.source.ends_with(owner), "{page:?}");
        let message = errors[0].to_string();
        assert!(message.contains("hosts send it there"), "{message}");
    }
    // The page's own claim of its other form is the one RedirectConflict, not a second error.
    let tmp = site_of(&[
        ("content/about.md", &fm("aliases: [\"/about\"]", "a")),
        ("content/c.md", &fm("aliases: [\"/about\"]", "c")),
    ]);
    let errors = build(&tmp).unwrap_err();
    assert!(
        matches!(
            errors.as_slice(),
            [Error {
                kind: ErrorKind::RedirectConflict { .. },
                ..
            }]
        ),
        "{errors:?}"
    );
}

#[test]
fn an_alias_of_a_static_index_files_other_form_is_an_error() {
    let tmp = site_of(&[
        ("static/docs/index.html", "<p>docs</p>"),
        ("content/c.md", &fm("aliases: [\"/docs\"]", "c")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let [
        Error {
            path,
            instance: None,
            kind: ErrorKind::RedirectOverOtherForm { from, page },
        },
    ] = errors.as_slice()
    else {
        panic!("expected one RedirectOverOtherForm, got {errors:?}");
    };
    assert!(path.ends_with("content/c.md"), "{path:?}");
    assert_eq!(from, "/docs");
    assert!(page.source.ends_with("static/docs/index.html"), "{page:?}");
    // Near-misses: the folder's own address, and a static file that isn't a folder's index.
    let tmp = site_of(&[
        ("static/docs/index.html", "<p>docs</p>"),
        ("static/notes.html", "<p>notes</p>"),
        (
            "content/c.md",
            &fm("aliases: [\"/notes/\", \"/docs.html\"]", "c"),
        ),
    ]);
    build(&tmp).unwrap();
}

#[test]
fn an_alias_of_a_generated_pages_address_is_the_clash_error_naming_its_item() {
    let tmp = site_of(&[
        ("data/team.toml", "[alice]\n\n[bob]\n"),
        (
            "content/team/member.md",
            &fm("generate:\n  from: data.team\n  address: /team/:slug/", "m"),
        ),
        (
            "content/about.md",
            &fm("aliases: [/team/bob/, /team/bob]", "a"),
        ),
    ]);
    let errors = build(&tmp).unwrap_err();
    let shown: Vec<String> = errors
        .iter()
        .map(|e| {
            let path = e.path.strip_prefix(tmp.path()).unwrap().display();
            let kind = e
                .kind
                .to_string()
                .replace(&*tmp.path().to_string_lossy(), "");
            format!("{path}: {kind}")
        })
        .collect();
    assert_eq!(
        shown,
        [
            "content/about.md: redirects from `/team/bob/`, but /content/team/member.md (item \"bob\") builds to that file or to a folder clashing with it",
            "content/about.md: redirects from `/team/bob`, but /content/team/member.md (item \"bob\") is at its other form, and hosts send it there",
        ],
        "{errors:#?}"
    );
}

#[test]
fn a_generated_page_has_one_previous_address_per_pattern() {
    let tmp = site_of(&[
        ("data/team.toml", "[alice]\n\n[bob]\n"),
        (
            "content/team/member.md",
            &fm(
                "generate:\n  from: data.team\n  address: /team/:slug/\n  \
                 prev_address: [/crew/:slug/, /team/:slug/, /:year/:slug/, /staff/:slug.html]",
                "m",
            ),
        ),
    ]);
    let site = load(&tmp);
    let generated: Vec<&Page> = site.pages.iter().filter(|p| p.instance.is_some()).collect();
    assert_eq!(generated.len(), 2);
    for (page, slug) in generated.iter().zip(["alice", "bob"]) {
        let r = page.redirects.as_deref().expect("redirects");
        assert!(r.aliases.is_empty());
        let (crew, staff) = (format!("/crew/{slug}/"), format!("/staff/{slug}.html"));
        assert_eq!(prevs(r), [crew.as_str(), staff.as_str()]);
        let [why] = &*r.prev_unknown else {
            panic!("one prev_unknown in {r:?}");
        };
        assert!(why.contains("`/:year/:slug/`"), "{why}");
        assert!(why.contains("date"), "{why}");
    }
    // The file itself makes no page, so it has nothing to redirect to.
    assert_eq!(redirects(&site, "team/member.md"), None);
}

// ----- a paginated file's redirects -----

/// A list of `count` pages over `data.nums`, one item a page, with `front` as extra front matter lines.
fn numbered(count: usize, front: &str) -> [(String, String); 2] {
    let items: Vec<String> = (1..=count).map(|i| i.to_string()).collect();
    [
        (
            "data/nums.toml".to_string(),
            format!("list = [{}]\n", items.join(", ")),
        ),
        (
            "content/blog/index.md".to_string(),
            fm(
                &format!("paginate:\n  from: data.nums.list\n  size: 1\n{front}"),
                "list",
            ),
        ),
    ]
}

fn site_with(numbered: &[(String, String)], files: &[(&str, &str)]) -> TempDir {
    let tmp = site_of(files);
    for (path, text) in numbered {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

fn build_report_with(tmp: &TempDir, drafts: bool) -> reuben_core::site::BuildReport {
    Site::load(tmp.path())
        .unwrap()
        .build(&BuildOptions {
            drafts,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap_or_else(|f| panic!("{f:?}"))
}

#[test]
fn each_alias_and_the_prev_address_of_a_paginated_file_redirect_every_page() {
    let tmp = site_with(
        &numbered(
            3,
            "aliases: [\"/posts/\", \"/feed\"]\nprev_address: /archive/",
        ),
        &[],
    );
    let report = build_report(&tmp);
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
    assert_eq!(
        read(&tmp, "_redirects"),
        "/archive/ /blog/ 301\n/archive/page/2/ /blog/page/2/ 301\n/archive/page/3/ /blog/page/3/ 301\n\
         /feed /blog/ 301\n/feed/page/2 /blog/page/2/ 301\n/feed/page/3 /blog/page/3/ 301\n\
         /posts/ /blog/ 301\n/posts/page/2/ /blog/page/2/ 301\n/posts/page/3/ /blog/page/3/ 301\n"
    );
    assert_eq!(
        read(&tmp, "posts/page/2/index.html"),
        moved("T", "/blog/page/2/", "/blog/page/2/")
    );
    assert_eq!(
        read(&tmp, "feed/page/3.html"),
        moved("T", "/blog/page/3/", "/blog/page/3/")
    );
    assert_eq!(
        read(&tmp, "archive/page/3/index.html"),
        moved("T", "/blog/page/3/", "/blog/page/3/")
    );
}

#[test]
fn a_paginated_files_aliases_number_in_page_1s_default_form() {
    // An alias of the home page numbers as the home page does, in the site's form; an `.html` alias has no
    // numbered form, as an `.html` page 1 has no default address.
    for (config, want) in [
        (
            "",
            "/ /blog/ 301\n/page/2/ /blog/page/2/ 301\n/x.html /blog/ 301\n",
        ),
        (
            "trailing_slash = false\n",
            "/ /blog 301\n/page/2 /blog/page/2 301\n/x.html /blog 301\n",
        ),
    ] {
        let tmp = site_with(
            &numbered(2, "aliases: [\"/\", \"/x.html\"]"),
            &[("reuben.toml", config)],
        );
        build_report(&tmp);
        assert_eq!(read(&tmp, "_redirects"), want, "{config}");
    }
}

#[test]
fn a_numbered_page_that_only_drafts_make_has_no_redirect_without_drafts() {
    let tmp = site_of(&[
        (
            "content/blog/index.md",
            &fm(
                "paginate:\n  from: collections.blog\n  size: 1\naliases: [\"/posts/\"]",
                "list",
            ),
        ),
        ("content/blog/a.md", &page("a")),
        ("content/blog/b.md", &fm("draft: true", "b")),
    ]);
    build_report_with(&tmp, false);
    assert_eq!(read(&tmp, "_redirects"), "/posts/ /blog/ 301\n");
    assert!(!tmp.path().join("dist/posts/page/2").exists());

    std::fs::remove_dir_all(tmp.path().join("dist")).unwrap();
    build_report_with(&tmp, true);
    assert_eq!(
        read(&tmp, "_redirects"),
        "/posts/ /blog/ 301\n/posts/page/2/ /blog/page/2/ 301\n"
    );
}

#[test]
fn a_paginate_address_of_its_own_redirects_page_1_only_and_warns() {
    let tmp = site_with(
        &numbered(3, "  address: /blog/:number/\naliases: [\"/posts/\"]"),
        &[],
    );
    let report = build_report(&tmp);
    assert_eq!(read(&tmp, "_redirects"), "/posts/ /blog/ 301\n");
    assert_eq!(
        report.warnings,
        [
            "content/blog/index.md has `aliases` and its own `paginate.address`, so only page 1 gets a redirect; \
          pages 2 onwards get none"
        ]
    );

    // A previous address numbers as an alias does, so it is warned of too.
    for (front, has) in [
        ("prev_address: /archive/", "`prev_address`"),
        (
            "aliases: [\"/posts/\"]\nprev_address: /archive/",
            "`aliases` and `prev_address`",
        ),
    ] {
        let tmp = site_with(
            &numbered(3, &format!("  address: /blog/:number/\n{front}")),
            &[],
        );
        assert_eq!(
            build_report(&tmp).warnings,
            [format!(
                "content/blog/index.md has {has} and its own `paginate.address`, so only page 1 gets a redirect; \
                 pages 2 onwards get none"
            )],
            "{front}"
        );
    }

    // Without aliases, or without a page 2, there is nothing to say.
    for front in [
        "  address: /blog/:number/",
        "  address: /blog/:number/\naliases: [\"/posts/\"]",
    ] {
        let count = if front.contains("aliases") { 1 } else { 3 };
        let tmp = site_with(&numbered(count, front), &[]);
        assert!(build_report(&tmp).warnings.is_empty(), "{front}");
    }
}

#[test]
fn a_paginated_files_alias_in_another_case_warns_for_page_1_alone() {
    // The alias is page 1's own file only in case, so it numbers for no page and is named once.
    let tmp = site_with(&numbered(3, "aliases: [\"/BLOG/\"]"), &[]);
    let report = build_report(&tmp);
    assert_eq!(
        report.warnings,
        [
            "content/blog/index.md gets no redirect from `/BLOG/`, which differs from its address `/blog/` only by \
             case, so on macOS and Windows it is the page's own file: a host that tells the two apart serves nothing \
             there; remove it, or give the page an address of its own"
        ]
    );
    assert!(!tmp.path().join("dist/_redirects").exists());
}

#[test]
fn a_numbered_pages_alias_onto_a_page_is_an_error_naming_the_page_by_number() {
    let tmp = site_with(
        &numbered(3, "aliases: [\"/posts/\"]"),
        &[("content/posts/page/2.md", &page("p"))],
    );
    let errors = build(&tmp).unwrap_err();
    let [
        Error {
            path,
            instance: Some(instance),
            kind: ErrorKind::RedirectOverPage { from, page },
        },
    ] = errors.as_slice()
    else {
        panic!("expected one RedirectOverPage, got {errors:?}");
    };
    assert!(path.ends_with("content/blog/index.md"), "{path:?}");
    assert_eq!(
        **instance,
        reuben_core::site::InstanceId::Page(std::num::NonZeroU32::new(2).unwrap())
    );
    assert_eq!(from, "/posts/page/2/");
    assert!(page.source.ends_with("content/posts/page/2.md"), "{page:?}");
}

#[test]
fn an_alias_that_is_page_1_in_another_case_warns_once() {
    let tmp = site_with(&numbered(3, "aliases: [\"/Blog/\"]"), &[]);
    let report = build_report(&tmp);
    assert_eq!(report.warnings.len(), 1, "{:#?}", report.warnings);
    assert!(
        report.warnings[0].contains("gets no redirect from `/Blog/`"),
        "{:#?}",
        report.warnings
    );
    assert!(!tmp.path().join("dist/_redirects").exists());
}

// ----- term pages' redirects -----

/// A page per tag at `/tags/:slug/`, previously at `/topics/:slug/`, for the tags `rust` and `web`, with `about`'s
/// front matter as given.
fn term_site(about: &str) -> TempDir {
    site_of(&[
        ("reuben.toml", "title = \"S\"\n[taxonomies.tags]\n"),
        ("content/blog/a.md", &fm("tags: [Rust, Web]", "a")),
        (
            "content/tags/term.md",
            &fm(
                "generate: {from: taxonomies.tags, address: /tags/:slug/, prev_address: /topics/:slug/, title: name}",
                "t",
            ),
        ),
        ("content/about.md", &fm(about, "about")),
    ])
}

#[test]
fn generate_prev_address_redirects_each_term_page() {
    let tmp = term_site("");
    build_report(&tmp);
    assert_eq!(
        read(&tmp, "_redirects"),
        "/topics/rust/ /tags/rust/ 301\n/topics/web/ /tags/web/ 301\n"
    );
    assert_eq!(
        read(&tmp, "topics/rust/index.html"),
        moved("Rust", "/tags/rust/", "/tags/rust/")
    );
    assert_eq!(
        read(&tmp, "topics/web/index.html"),
        moved("Web", "/tags/web/", "/tags/web/")
    );
}

#[test]
fn an_alias_of_a_term_pages_address_is_the_clash_error_naming_its_term() {
    let tmp = term_site("aliases: [/tags/rust/]");
    let errors = build(&tmp).unwrap_err();
    let shown: Vec<String> = errors
        .iter()
        .map(|e| {
            let path = e.path.strip_prefix(tmp.path()).unwrap().display();
            let kind = e
                .kind
                .to_string()
                .replace(&*tmp.path().to_string_lossy(), "");
            format!("{path}: {kind}")
        })
        .collect();
    assert_eq!(
        shown,
        [
            "content/about.md: redirects from `/tags/rust/`, but /content/tags/term.md (item \"rust\") builds to that file or to a folder clashing with it"
        ],
        "{errors:#?}"
    );
}
