use assert_fs::TempDir;
use assert_fs::prelude::*;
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
