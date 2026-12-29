use std::fs;

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::site::{BuildOptions, BuildReport, Site};

fn build(config: &str, files: &[(&str, &str)]) -> (TempDir, BuildReport) {
    let tmp = TempDir::new().unwrap();
    if !config.is_empty() {
        tmp.child("reuben.toml").write_str(config).unwrap();
    }
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    let site = Site::load(tmp.path()).unwrap();
    let report = site
        .build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap();
    (tmp, report)
}

fn page(title: &str, extra: &str) -> String {
    format!("---\ntitle: {title}\n{extra}---\nbody\n")
}

fn pages() -> Vec<(&'static str, String)> {
    vec![
        ("content/index.md", page("Home", "")),
        ("content/about.md", page("About", "")),
        ("content/404.md", page("Missing", "")),
        ("content/notes/index.md", page("Notes", "draft: true\n")),
        ("content/notes/n.md", page("N", "")),
    ]
}

fn run(config: &str, extra: &[(&str, &str)]) -> (TempDir, BuildReport) {
    let owned = pages();
    let mut files: Vec<(&str, &str)> = owned.iter().map(|(p, t)| (*p, t.as_str())).collect();
    files.extend_from_slice(extra);
    build(config, &files)
}

#[test]
fn sitemap_lists_pages_without_drafts_or_404() {
    let (tmp, report) = run("sitemap = true\nbase_url = \"https://x.dev/\"\n", &[]);
    let xml = fs::read_to_string(tmp.path().join("dist/sitemap.xml")).unwrap();
    let locs: Vec<&str> = xml
        .split("<loc>")
        .skip(1)
        .map(|s| s.split("</loc>").next().unwrap())
        .collect();
    assert_eq!(locs, ["https://x.dev/", "https://x.dev/about/"]);
    assert!(report.warnings.is_empty());
}

#[test]
fn relative_base_url_skips_with_warning() {
    let (tmp, report) = run("sitemap = true\n", &[]);
    assert!(!tmp.path().join("dist/sitemap.xml").exists());
    assert_eq!(
        report.warnings,
        ["sitemap.xml skipped: base_url must be absolute (http:// or https://)"]
    );
}

#[test]
fn user_sitemap_wins() {
    let (tmp, report) = run(
        "sitemap = true\nbase_url = \"https://x.dev/\"\n",
        &[("static/sitemap.xml", "<mine/>")],
    );
    let out = fs::read_to_string(tmp.path().join("dist/sitemap.xml")).unwrap();
    assert_eq!(out, "<mine/>");
    assert!(report.warnings.is_empty());
}

#[test]
fn sitemap_is_off_by_default() {
    let (tmp, report) = run("base_url = \"https://x.dev/\"\n", &[]);
    assert!(!tmp.path().join("dist/sitemap.xml").exists());
    assert!(report.warnings.is_empty());
}

#[test]
fn sitemap_can_be_disabled() {
    let (tmp, report) = run("sitemap = false\n", &[]);
    assert!(!tmp.path().join("dist/sitemap.xml").exists());
    assert!(report.warnings.is_empty());
}

#[test]
fn sitemap_has_lastmod() {
    let (tmp, _) = run("sitemap = true\nbase_url = \"https://x.dev/\"\n", &[]);
    let xml = fs::read_to_string(tmp.path().join("dist/sitemap.xml")).unwrap();
    let urls = xml.matches("<url>").count();
    assert!(urls > 0);
    assert_eq!(xml.matches("<lastmod>").count(), urls, "{xml}");
}

#[test]
fn sitemap_uses_each_pages_form() {
    let (tmp, _) = build(
        "sitemap = true\nbase_url = \"https://e.x/\"\ntrailing_slash = false\n",
        &[
            ("content/blog/hello.md", &page("H", "")),
            ("content/x.md", &page("X", "address: /x/\n")),
        ],
    );
    let xml = fs::read_to_string(tmp.path().join("dist/sitemap.xml")).unwrap();
    let locs: Vec<&str> = xml
        .split("<loc>")
        .skip(1)
        .map(|s| s.split("</loc>").next().unwrap())
        .collect();
    assert!(locs.contains(&"https://e.x/blog/hello"), "{locs:?}");
    assert!(locs.contains(&"https://e.x/x/"), "{locs:?}");
}

#[test]
fn sitemap_lists_every_generated_page_with_its_files_date() {
    let tmp = TempDir::new().unwrap();
    tmp.child("reuben.toml")
        .write_str("sitemap = true\nbase_url = \"https://x.dev/\"\n")
        .unwrap();
    tmp.child("data/team.toml")
        .write_str("[alice]\n\n[bob]\n")
        .unwrap();
    tmp.child("content/index.md")
        .write_str(&page("Home", ""))
        .unwrap();
    let member = tmp.child("content/team/member.md");
    member
        .write_str(&page(
            "Member",
            "generate:\n  from: data.team\n  address: /team/:slug/\n",
        ))
        .unwrap();
    // 2001-02-03, so the generated pages' date can only be their file's.
    let then = std::time::UNIX_EPOCH + std::time::Duration::from_secs(981_201_600);
    fs::File::options()
        .write(true)
        .open(member.path())
        .unwrap()
        .set_modified(then)
        .unwrap();
    Site::load(tmp.path())
        .unwrap()
        .build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap();
    let xml = fs::read_to_string(tmp.path().join("dist/sitemap.xml")).unwrap();
    let entries: Vec<&str> = xml.split("<url>").skip(1).collect();
    assert_eq!(entries.len(), 3, "{xml}");
    for url in ["https://x.dev/team/alice/", "https://x.dev/team/bob/"] {
        let entry = entries
            .iter()
            .find(|e| e.contains(&format!("<loc>{url}</loc>")))
            .unwrap_or_else(|| panic!("no {url} in {xml}"));
        assert!(entry.contains("<lastmod>2001-02-03</lastmod>"), "{xml}");
    }
    assert!(!xml.contains("member"), "{xml}");
}

#[test]
fn each_generated_page_is_listed_with_its_generators_date() {
    let (tmp, _) = build(
        "sitemap = true\nbase_url = \"https://x.dev/\"\n",
        &[
            ("data/team.toml", "[alice]\n\n[bob]\n"),
            (
                "content/team/member.md",
                &page(
                    "T",
                    "generate:\n  from: data.team\n  address: /team/:slug/\n",
                ),
            ),
        ],
    );
    let xml = fs::read_to_string(tmp.path().join("dist/sitemap.xml")).unwrap();
    for url in ["https://x.dev/team/alice/", "https://x.dev/team/bob/"] {
        assert!(xml.contains(&format!("<loc>{url}</loc>")), "{xml}");
    }
    assert_eq!(xml.matches("<url>").count(), 2, "{xml}");
    assert_eq!(xml.matches("<lastmod>").count(), 2, "{xml}");
}

#[test]
fn sitemap_lists_every_numbered_page_with_its_files_date() {
    let tmp = TempDir::new().unwrap();
    tmp.child("reuben.toml")
        .write_str("sitemap = true\nbase_url = \"https://x.dev/\"\n")
        .unwrap();
    tmp.child("data/nums.toml")
        .write_str("list = [1, 2, 3]\n")
        .unwrap();
    let list = tmp.child("content/blog/index.md");
    list.write_str(&page(
        "Blog",
        "paginate:\n  from: data.nums.list\n  size: 1\n",
    ))
    .unwrap();
    // 2001-02-03, so the numbered pages' date can only be their file's.
    let then = std::time::UNIX_EPOCH + std::time::Duration::from_secs(981_201_600);
    fs::File::options()
        .write(true)
        .open(list.path())
        .unwrap()
        .set_modified(then)
        .unwrap();
    Site::load(tmp.path())
        .unwrap()
        .build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap();
    let xml = fs::read_to_string(tmp.path().join("dist/sitemap.xml")).unwrap();
    let entries: Vec<&str> = xml.split("<url>").skip(1).collect();
    assert_eq!(entries.len(), 3, "{xml}");
    for url in [
        "https://x.dev/blog/",
        "https://x.dev/blog/page/2/",
        "https://x.dev/blog/page/3/",
    ] {
        let entry = entries
            .iter()
            .find(|e| e.contains(&format!("<loc>{url}</loc>")))
            .unwrap_or_else(|| panic!("no {url} in {xml}"));
        assert!(entry.contains("<lastmod>2001-02-03</lastmod>"), "{xml}");
    }
}

#[test]
fn sitemap_lists_every_term_page_with_its_term_files_date() {
    let tmp = TempDir::new().unwrap();
    tmp.child("reuben.toml")
        .write_str("sitemap = true\nbase_url = \"https://x.dev/\"\n[taxonomies.tags]\n")
        .unwrap();
    tmp.child("content/blog/a.md")
        .write_str(&page("A", "date: 2026-01-01\ntags: [Rust, Web]\n"))
        .unwrap();
    tmp.child("content/blog/d.md")
        .write_str(&page("D", "date: 2026-01-01\ndraft: true\ntags: [Go]\n"))
        .unwrap();
    let term = tmp.child("content/tags/term.md");
    term.write_str(&page(
        "Tag",
        "generate: {from: taxonomies.tags, address: /tags/:slug/, title: name}\n",
    ))
    .unwrap();
    // 2001-02-03, so the term pages' date can only be their file's, not a carrier's.
    let then = std::time::UNIX_EPOCH + std::time::Duration::from_secs(981_201_600);
    fs::File::options()
        .write(true)
        .open(term.path())
        .unwrap()
        .set_modified(then)
        .unwrap();
    Site::load(tmp.path())
        .unwrap()
        .build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap();
    let xml = fs::read_to_string(tmp.path().join("dist/sitemap.xml")).unwrap();
    let entries: Vec<&str> = xml.split("<url>").skip(1).collect();
    // The post and a page per term in the build; `go`, which only a draft carries, has none.
    assert_eq!(entries.len(), 3, "{xml}");
    for url in ["https://x.dev/tags/rust/", "https://x.dev/tags/web/"] {
        let entry = entries
            .iter()
            .find(|e| e.contains(&format!("<loc>{url}</loc>")))
            .unwrap_or_else(|| panic!("no {url} in {xml}"));
        assert!(entry.contains("<lastmod>2001-02-03</lastmod>"), "{xml}");
    }
    assert!(!xml.contains("term") && !xml.contains("/go/"), "{xml}");
}
