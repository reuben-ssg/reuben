use std::fs;
use std::num::NonZeroU32;

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_a11y::Rule;
use reuben_core::ErrorKind;
use reuben_core::site::{BuildOptions, BuildReport, Failure, InstanceRef, Site};

fn site_of(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

fn build_with(tmp: &TempDir, drafts: bool) -> Result<(), Failure> {
    Site::load(tmp.path())?
        .build(&BuildOptions {
            drafts,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .map(|_| ())
}

fn build(tmp: &TempDir) -> Result<(), Failure> {
    build_with(tmp, false)
}

fn page(body: &str) -> String {
    format!("---\ntitle: T\n---\n{body}\n")
}

fn built(tmp: &TempDir, file: &str) -> String {
    fs::read_to_string(tmp.path().join("dist").join(file)).unwrap()
}

#[test]
fn links_build_to_page_urls() {
    let tmp = site_of(&[
        ("content/a/b.md", &page("[x](@/c.md#top) and [y](../c.md)")),
        ("content/c.md", &page("# Top")),
    ]);
    build(&tmp).unwrap();
    let html = built(&tmp, "a/b/index.html");
    assert!(html.contains("href=\"/c/#top\""), "{html}");
    assert!(html.contains("href=\"/c/\""), "{html}");
}

#[test]
fn base_path_is_prefixed() {
    let tmp = site_of(&[
        (
            "reuben.toml",
            "title = \"S\"\nbase_url = \"https://x.dev/sub/\"\n",
        ),
        ("content/b.md", &page("[y](c.md)")),
        ("content/c.md", &page("c")),
    ]);
    build(&tmp).unwrap();
    assert!(
        built(&tmp, "b/index.html").contains("href=\"/sub/c/\""),
        "{}",
        built(&tmp, "b/index.html")
    );
}

#[test]
fn every_bad_link_is_reported() {
    let tmp = site_of(&[
        ("reuben.toml", "[markdown]\nmath = true\n"),
        (
            "content/p.md",
            &page(
                "[a](@/nope.md)\n\n[b](@/_index.md)\n\n[c](../../x.md)\n\n[d](@/d)\n\n$\\frac{1}{$",
            ),
        ),
        ("content/index.md", &page("home")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let on_page: Vec<_> = errors.iter().filter(|e| e.path.ends_with("p.md")).collect();
    assert_eq!(on_page.len(), 5, "{errors:?}");
    let message = |line: usize| {
        on_page
            .iter()
            .find(|e| e.location().is_some_and(|l| l.line == line))
            .unwrap_or_else(|| panic!("no error on line {line}: {on_page:?}"))
            .kind
            .to_string()
    };
    assert_eq!(message(4), "no page `nope.md`");
    assert_eq!(message(6), "no page `_index.md`; did you mean `index.md`?");
    assert_eq!(message(8), "link `../../x.md` points outside content/");
    assert_eq!(message(10), "link `@/d` must name a .md file");
    assert!(message(12).starts_with("math:"));
    assert_eq!(
        on_page
            .iter()
            .filter(|e| matches!(e.kind, ErrorKind::Link { .. }))
            .count(),
        4
    );
}

#[test]
fn block_error_keeps_link_errors() {
    let tmp = site_of(&[("content/p.md", &page("{{ nope( }}\n\n[a](@/nope.md)"))]);
    let errors = build(&tmp).unwrap_err();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors
            .iter()
            .any(|e| matches!(e.kind, ErrorKind::Script(_))),
        "{errors:?}"
    );
    assert!(
        errors
            .iter()
            .any(|e| e.kind.to_string() == "no page `nope.md`"),
        "{errors:?}"
    );
}

#[test]
fn images_are_left_alone() {
    let tmp = site_of(&[("content/p.md", &page("![alt](x.md)"))]);
    build(&tmp).unwrap();
    assert!(
        built(&tmp, "p/index.html").contains("src=\"x.md\""),
        "{}",
        built(&tmp, "p/index.html")
    );
}

#[test]
fn percent_encoded_fragment_matches_a_non_ascii_id() {
    let tmp = site_of(&[
        ("content/b.md", &page("[c](@/c.md#caf%C3%A9)")),
        ("content/c.md", &page("# Café")),
    ]);
    build(&tmp).unwrap();
}

#[test]
fn markdown_in_data_needs_a_page() {
    let tmp = site_of(&[
        ("data/x.rhai", "#{ h: markdown(\"[c](@/c.md)\") }\n"),
        ("content/c.md", &page("c")),
    ]);
    let errors = build(&tmp).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.kind.to_string().contains("needs a page being built")),
        "{errors:?}"
    );
}

#[test]
fn drafts_need_the_flag() {
    let tmp = site_of(&[
        ("content/a.md", &page("[d](@/d.md)")),
        ("content/d.md", "---\ntitle: D\ndraft: true\n---\nd\n"),
    ]);
    let errors = build(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(
        errors[0].kind.to_string(),
        "links to `d.md`, a draft that isn't built without --drafts"
    );
    build_with(&tmp, true).unwrap();
    assert!(built(&tmp, "a/index.html").contains("href=\"/d/\""));
}

#[test]
fn failed_target_is_not_doubled() {
    let tmp = site_of(&[
        ("content/b.md", &page("[c](@/c.md)")),
        ("content/c.md", "---\ntitle: [\n---\nc\n"),
    ]);
    let errors = build(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].path.ends_with("c.md"));
}

#[test]
fn anchors_must_exist() {
    let tmp = site_of(&[
        ("content/b.md", &page("[x](@/c.md#top)\n\n[y](@/c.md#nope)")),
        ("content/c.md", &page("# Top")),
    ]);
    let errors = build(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].path.ends_with("b.md"));
    assert_eq!(errors[0].location().unwrap().line, 6);
    assert_eq!(
        errors[0].kind.to_string(),
        "links to `#nope` on `c.md`, which has no such id"
    );
}

#[test]
fn layout_and_raw_ids_count() {
    let tmp = site_of(&[
        (
            "layouts/wide.html",
            "<!doctype html><html lang=\"en\"><head><title>T</title></head><body><nav id=\"menu\"></nav><main>{{ content }}</main></body></html>",
        ),
        ("content/b.md", &page("[m](@/c.md#menu) [r](@/c.md#raw)")),
        (
            "content/c.md",
            "---\ntitle: C\nlayout: wide\n---\n<div id=\"raw\">x</div>\n",
        ),
    ]);
    build(&tmp).unwrap();
}

#[test]
fn self_anchor_via_file() {
    let tmp = site_of(&[("content/b.md", &page("[l](b.md#later)\n\n## Later"))]);
    build(&tmp).unwrap();
}

#[test]
fn link_errors_are_identical_across_jobs() {
    let mut files: Vec<(String, String)> = Vec::new();
    for i in 0..40 {
        files.push((
            format!("content/p{i}.md"),
            page(&format!(
                "# H{i}\n\n[a](@/p{}.md#nope{i})\n\n[b](@/p{}.md#h{})",
                (i + 1) % 40,
                (i + 2) % 40,
                (i + 2) % 40
            )),
        ));
    }
    files.push(("content/bad.md".into(), page("[z](@/missing.md)")));
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let tmp = site_of(&refs);
    let run = |jobs| {
        let failure = Site::load(tmp.path())
            .unwrap()
            .build(&BuildOptions {
                drafts: false,
                out: tmp.path().join("dist"),
                jobs,
            })
            .unwrap_err();
        failure
            .errors
            .iter()
            .map(|e| format!("{e} {:?}", e.location()))
            .collect::<Vec<_>>()
    };
    let one = run(Some(1));
    assert!(one.len() >= 41, "{one:?}");
    assert_eq!(one, run(None));
}

fn messages(errors: &[reuben_core::Error]) -> Vec<String> {
    errors
        .iter()
        .map(|e| {
            format!(
                "{}: {}",
                e.path.file_name().unwrap().to_string_lossy(),
                e.kind
            )
        })
        .collect()
}

#[test]
fn anchor_errors_survive_a_bad_link() {
    let tmp = site_of(&[
        (
            "content/b.md",
            &page("[a](@/missing.md)\n\n[b](@/c.md#nope)"),
        ),
        ("content/c.md", &page("# Top")),
    ]);
    let errors = build(&tmp).unwrap_err();
    assert_eq!(
        messages(&errors),
        [
            "b.md: no page `missing.md`",
            "b.md: links to `#nope` on `c.md`, which has no such id"
        ]
    );
}

#[test]
fn anchor_errors_survive_a_layout_error() {
    let tmp = site_of(&[
        (
            "content/b.md",
            "---\ntitle: B\nlayout: nolayout\n---\n[b](@/c.md#nope)\n",
        ),
        ("content/c.md", &page("# Top")),
    ]);
    let errors = build(&tmp).unwrap_err();
    assert_eq!(
        messages(&errors),
        [
            "b.md: layout `nolayout` not found in the site or its theme",
            "b.md: links to `#nope` on `c.md`, which has no such id"
        ]
    );
}

#[test]
fn failed_target_anchor_is_skipped() {
    let tmp = site_of(&[
        ("content/b.md", &page("[x](@/c.md#x)")),
        ("content/c.md", &page("{{ nope( }}")),
    ]);
    let errors = build(&tmp).unwrap_err();
    assert!(
        errors.iter().all(|e| e.path.ends_with("c.md")),
        "{errors:?}"
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
}

#[test]
fn template_pages_are_not_targets() {
    let tmp = site_of(&[
        ("content/b.md", &page("[t](@/t.md#x) [c](@/c.md#top)")),
        ("content/c.md", &page("# Top")),
        ("content/t.html", "<div id=\"x\">x</div>"),
    ]);
    let errors = build(&tmp).unwrap_err();
    let messages = messages(&errors);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].starts_with("b.md: no page `t.md`"),
        "{messages:?}"
    );
}

#[test]
fn url_for_in_a_layout() {
    let tmp = site_of(&[
        (
            "reuben.toml",
            "title = \"S\"\nbase_url = \"https://x.dev/sub/\"\n",
        ),
        (
            "layouts/l.html",
            "<!doctype html><html lang=\"en\"><head><title>T</title></head><body><main><a href=\"{{ url_for(\"@/c.md#top\") }}\">c</a>{{ content }}</main></body></html>",
        ),
        ("content/b.md", "---\ntitle: B\nlayout: l\n---\nb\n"),
        ("content/c.md", &page("# Top")),
    ]);
    build(&tmp).unwrap();
    let html = built(&tmp, "b/index.html");
    assert!(html.contains("href=\"https://x.dev/sub/c/#top\""), "{html}");
}

#[test]
fn url_for_relative_follows_the_page() {
    let tmp = site_of(&[
        ("modules/card.rhai", "fn card() { url_for(\"c.md\") }\n"),
        ("content/_dir.toml", "modules = [\"card\"]\n"),
        ("content/a/b.md", &page("[{{ card::card() }}]()")),
        ("content/a/c.md", &page("c")),
        ("content/x.md", &page("[{{ card::card() }}]()")),
        ("content/c.md", &page("c")),
    ]);
    build(&tmp).unwrap();
    let b = built(&tmp, "a/b/index.html");
    assert!(b.contains("<a href=\"\">/a/c/</a>"), "{b}");
    let x = built(&tmp, "x/index.html");
    assert!(x.contains("<a href=\"\">/c/</a>"), "{x}");
}

#[test]
fn url_for_errors_are_script_errors() {
    let tmp = site_of(&[(
        "content/p.md",
        &page("text\n\n{{ url_for(\"@/nope.md\") }}"),
    )]);
    let errors = build(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(matches!(errors[0].kind, ErrorKind::Script(_)), "{errors:?}");
    assert_eq!(errors[0].location().unwrap().line, 6);
    assert!(
        errors[0].kind.to_string().contains("no page `nope.md`"),
        "{errors:?}"
    );
}

#[test]
fn url_for_in_data_needs_a_page() {
    let tmp = site_of(&[
        ("data/x.rhai", "url_for(\"@/c.md\")\n"),
        ("content/c.md", &page("c")),
    ]);
    let errors = build(&tmp).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.kind.to_string().contains("needs a page being built")),
        "{errors:?}"
    );
}

#[test]
fn markdown_helper_resolves_links() {
    let tmp = site_of(&[
        ("content/b.md", &page("{{ markdown(\"[c](@/c.md)\") }}")),
        ("content/c.md", &page("c")),
    ]);
    build(&tmp).unwrap();
    assert!(built(&tmp, "b/index.html").contains("href=\"/c/\""));

    let tmp = site_of(&[("content/b.md", &page("{{ markdown(\"[n](@/nope.md)\") }}"))]);
    let errors = build(&tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(matches!(errors[0].kind, ErrorKind::Script(_)), "{errors:?}");
    assert!(errors[0].kind.to_string().contains("nope.md"), "{errors:?}");
}

fn link_errors(errors: &[reuben_core::Error]) -> Vec<(usize, usize, String)> {
    errors
        .iter()
        .map(|e| {
            let at = e.location().expect("a link error has a location");
            (at.line, at.column, e.kind.to_string())
        })
        .collect()
}

fn build_report(tmp: &TempDir) -> Result<BuildReport, Failure> {
    Site::load(tmp.path())?.build(&BuildOptions {
        drafts: false,
        out: tmp.path().join("dist"),
        jobs: None,
    })
}

fn link_target_findings(report: &BuildReport) -> Vec<(usize, usize, String)> {
    report
        .findings
        .iter()
        .filter(|f| f.rule == Rule::LinkTarget)
        .filter_map(|f| {
            let at = f.location?;
            Some((at.line, at.column, f.message.clone()))
        })
        .collect()
}

const BROKEN_PLAIN_ANCHOR: &str = "[no](/c/#nope)";

#[test]
fn plain_links_check_their_anchors() {
    let tmp = site_of(&[
        (
            "content/b.md",
            &page(
                "[ok](/c/#top)\n\n[no](/c/#nope)\n\n[idx](/c/index.html#nope2)\n\n[bare](/c#nope3)\n\n[query](/c/?x=1#nope4)",
            ),
        ),
        ("content/c.md", &page("# Top")),
    ]);
    let report = build_report(&tmp).unwrap();
    let got = link_target_findings(&report);
    let lines: Vec<usize> = got.iter().map(|g| g.0).collect();
    assert_eq!(lines, [6, 8, 10, 12], "{got:?}");
    assert_eq!(got[0].1, 1);
    assert_eq!(got[0].2, "links to `#nope` on `c.md`, which has no such id");
}

#[test]
fn plain_anchors_follow_the_base_path() {
    let tmp = site_of(&[
        (
            "reuben.toml",
            "title = \"S\"\nbase_url = \"https://x.dev/sub/\"\n",
        ),
        (
            "content/b.md",
            &page(
                "[ok](/sub/c/#top)\n\n[no](/sub/c/#nope)\n\n[other](/c/#elsewhere)\n\n[file](/f.txt#x)\n\n[ext](https://x.dev/sub/c/#nope)",
            ),
        ),
        ("content/c.md", &page("# Top")),
        ("static/f.txt", "hi"),
    ]);
    let report = build_report(&tmp).unwrap();
    let got = link_target_findings(&report);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, 6);
}

#[test]
fn plain_anchors_are_not_checked_without_link_target() {
    let tmp = site_of(&[
        (
            "reuben.toml",
            "title = \"S\"\n[a11y]\ndisable = [\"link-target\"]\n",
        ),
        ("content/b.md", &page(BROKEN_PLAIN_ANCHOR)),
        ("content/c.md", &page("# Top")),
    ]);
    let report = build_report(&tmp).unwrap();
    assert!(link_target_findings(&report).is_empty(), "{report:?}");
}

#[test]
fn plain_anchors_follow_a_pages_own_a11y_disable() {
    let tmp = site_of(&[
        (
            "content/b.md",
            &format!(
                "---\ntitle: T\na11y:\n  disable: [link-target]\n---\n{BROKEN_PLAIN_ANCHOR}\n"
            ),
        ),
        ("content/d.md", &page(BROKEN_PLAIN_ANCHOR)),
        ("content/c.md", &page("# Top")),
    ]);
    let report = build_report(&tmp).unwrap();
    let files: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.rule == Rule::LinkTarget)
        .map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files, ["d.md"], "{report:?}");
}

#[test]
fn source_link_anchors_are_errors_without_link_target() {
    let tmp = site_of(&[
        (
            "reuben.toml",
            "title = \"S\"\n[a11y]\ndisable = [\"link-target\"]\n",
        ),
        ("content/b.md", &page("[no](@/c.md#nope)")),
        ("content/c.md", &page("# Top")),
    ]);
    let errors = build(&tmp).unwrap_err();
    assert_eq!(
        link_errors(&errors)
            .into_iter()
            .map(|e| e.2)
            .collect::<Vec<_>>(),
        ["links to `#nope` on `c.md`, which has no such id"]
    );
}

#[test]
fn plain_anchors_are_not_collected_without_one() {
    let tmp = site_of(&[
        ("content/b.md", &page("[ok](/c/) [also](/c/?x=1)")),
        ("content/c.md", &page("# Top")),
    ]);
    build(&tmp).unwrap();
}

#[test]
fn raw_html_source_links_resolve() {
    let tmp = site_of(&[
        (
            "reuben.toml",
            "title = \"S\"\nbase_url = \"https://x.dev/sub/\"\n",
        ),
        (
            "content/b.md",
            &page(
                "<a class=\"button\" href=\"@/c.md#top\">Go</a>\n\nText <a href='@/c.md?x=1'>inline</a> and <img alt=\"\" src=\"@/c.md\">.\n\n```html\n<a href=\"@/c.md\">code</a>\n```\n\n`<a href=\"@/c.md\">`",
            ),
        ),
        ("content/c.md", &page("# Top")),
    ]);
    build(&tmp).unwrap();
    let html = built(&tmp, "b/index.html");
    assert!(
        html.contains("<a class=\"button\" href=\"/sub/c/#top\">"),
        "{html}"
    );
    assert!(html.contains("href='/sub/c/?x=1'"), "{html}");
    assert!(html.contains("src=\"/sub/c/\""), "{html}");
    assert_eq!(html.matches("@/c.md").count(), 2, "{html}");
}

#[test]
fn raw_html_source_links_are_checked() {
    let tmp = site_of(&[
        (
            "content/b.md",
            &page(
                "<div>\n  <a href=\"@/missing.md\">gone</a>\n</div>\n\nText <a href=\"@/c.md#nope\">x</a>\n\n<a href=\"@/c.md#top\">ok</a>",
            ),
        ),
        ("content/c.md", &page("# Top")),
    ]);
    let errors = build(&tmp).unwrap_err();
    let got = link_errors(&errors);
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!((got[0].0, got[0].1), (5, 12), "{got:?}");
    assert!(got[0].2.starts_with("no page `missing.md`"), "{got:?}");
    assert_eq!((got[1].0, got[1].1), (8, 15), "{got:?}");
    assert_eq!(got[1].2, "links to `#nope` on `c.md`, which has no such id");
    assert!(errors.iter().all(|e| e.path.ends_with("b.md")));
}

#[test]
fn raw_html_source_links_beside_block_output() {
    let tmp = site_of(&[
        (
            "content/b.md",
            &page("<p>{{ 1 + 1 }} <a href=\"@/c.md\">go</a> {{ 2 + 2 }}</p>"),
        ),
        ("content/c.md", &page("# Top")),
    ]);
    build(&tmp).unwrap();
    let html = built(&tmp, "b/index.html");
    assert!(html.contains("<p>2 <a href=\"/c/\">go</a> 4</p>"), "{html}");
}

fn unbuilt_messages(report: &BuildReport) -> Vec<String> {
    report
        .findings
        .iter()
        .filter(|f| f.rule == Rule::LinkTarget)
        .map(|f| f.message.clone())
        .collect()
}

#[test]
fn other_form_link_is_a_warning() {
    let tmp = site_of(&[
        ("content/index.md", &page("[a](/about)")),
        ("content/about.md", &page("about")),
    ]);
    let report = build_report(&tmp).unwrap();
    let got = unbuilt_messages(&report);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].contains("served at `/about/`"), "{got:?}");
}

#[test]
fn no_slash_site_links_resolve() {
    let tmp = site_of(&[
        ("reuben.toml", "title = \"S\"\ntrailing_slash = false\n"),
        (
            "content/index.md",
            &page("[a](/blog/hello) [b](@/blog/hello.md) [c](/blog/hello/) [d](/blog/hello#top)"),
        ),
        ("content/blog/hello.md", &page("## Top")),
    ]);
    let report = build_report(&tmp).unwrap();
    let got = unbuilt_messages(&report);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].contains("/blog/hello/"), "{got:?}");
    assert!(built(&tmp, "blog/hello.html").contains("Top"));
}

#[test]
fn plain_anchors_reach_pages_through_their_html_address() {
    let tmp = site_of(&[
        (
            "content/b.md",
            &page("[a](/2019/hello#top)\n\n[b](/2019/hello.html#nope)\n\n[c](/2019/hello#nope2)"),
        ),
        (
            "content/2019/hello.md",
            "---\ntitle: T\naddress: /2019/hello.html\n---\n# Top\n",
        ),
    ]);
    let report = build_report(&tmp).unwrap();
    let got = link_target_findings(&report);
    let lines: Vec<usize> = got.iter().map(|g| g.0).collect();
    assert_eq!(lines, [6, 8], "{got:?}");
}

#[test]
fn link_to_a_redirect_is_a_warning() {
    for pages in [true, false] {
        let tmp = site_of(&[
            ("reuben.toml", &format!("[redirects]\npages = {pages}\n")),
            (
                "content/index.md",
                &page("[prev](/posts/hello/), [bare](/posts/hello) and [new](@/blog/hello.md)"),
            ),
            (
                "content/blog/hello.md",
                "---\ntitle: Hello\naliases: [\"/posts/hello/\"]\n---\nhi\n",
            ),
        ]);
        let report = build_report(&tmp).unwrap();
        let found: Vec<&String> = report
            .findings
            .iter()
            .filter(|f| f.rule == Rule::LinkTarget)
            .map(|f| &f.message)
            .collect();
        assert_eq!(
            found,
            [
                "links to `/posts/hello/`, which redirects to `/blog/hello/`; link to the page",
                "links to `/posts/hello`, which redirects to `/blog/hello/`; link to the page",
            ],
            "pages = {pages}"
        );
    }
}

#[test]
fn a_quoted_attribute_left_open_at_the_end_doesnt_stop_the_build() {
    for body in [
        "<div>\n<a href=\"x.md>foo</a>\n",
        "<div>\n<a href=\"@/x.md\n",
        "<div><a href",
    ] {
        let tmp = site_of(&[("content/index.md", &page(body))]);
        let _ = build(&tmp);
    }
}

const TEAM: (&str, &str) = (
    "data/team.toml",
    "[alice]\nname = \"Alice\"\n\n[bob]\nname = \"Bob\"\n",
);

/// A page for each member of `data.team` at `/team/<slug>/`, with a heading named after the member.
fn member(body: &str) -> String {
    format!(
        "---\ntitle: T\ngenerate:\n  from: data.team\n  address: /team/:slug/\n---\n{{{{ markdown(\"## \" + item.name) }}}}\n\n{body}\n"
    )
}

#[test]
fn plain_links_to_a_generated_page_resolve_and_check_its_own_anchors() {
    let tmp = site_of(&[
        TEAM,
        ("content/team/member.md", &member("")),
        (
            "content/index.md",
            &page(
                "[a](/team/alice/)\n\n[a](/team/alice/#alice)\n\n[b](/team/bob/#bob)\n\n[no](/team/alice/#bob)",
            ),
        ),
    ]);
    let report = build_report(&tmp).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    assert_eq!(
        link_target_findings(&report),
        [(
            10,
            1,
            "links to `#bob` on `team/member.md` (item \"alice\"), which has no such id"
                .to_string()
        )],
        "{:#?}",
        report.findings
    );
    assert!(
        report
            .findings
            .iter()
            .all(|f| f.rule != Rule::LinkTarget || f.location.is_some()),
        "{:#?}",
        report.findings
    );
}

#[test]
fn a_link_on_a_generated_page_to_its_own_anchor_is_checked_against_that_page() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/member.md",
            &member("[me](/team/alice/#alice)"),
        ),
    ]);
    let report = build_report(&tmp).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    let found: Vec<(Option<InstanceRef>, &str)> = report
        .findings
        .iter()
        .filter(|f| f.rule == Rule::LinkTarget)
        .map(|f| (f.item(), f.message.as_str()))
        .collect();
    assert_eq!(found, [], "{:#?}", report.findings);
}

#[test]
fn a_source_link_to_a_generate_file_says_it_has_no_page_of_its_own() {
    let tmp = site_of(&[
        TEAM,
        ("content/team/member.md", &member("")),
        (
            "content/team/index.md",
            &page("[r](member.md) [s](@/team/member.md#x)"),
        ),
        ("data/none.toml", ""),
        (
            "content/empty.md",
            "---\ntitle: E\ngenerate:\n  from: data.none\n  address: /none/:slug/\n---\nx\n",
        ),
        ("content/other.md", &page("[e](empty.md)")),
    ]);
    let failure = build(&tmp).unwrap_err();
    let messages: Vec<String> = failure
        .errors
        .iter()
        .filter(|e| matches!(e.kind, ErrorKind::Link { .. }))
        .map(|e| {
            let path = e.path.strip_prefix(tmp.path()).unwrap().to_string_lossy();
            format!("{path}: {}", e.kind)
        })
        .collect();
    let makes = "makes pages but has no page of its own";
    let team = "content/team/index.md: ";
    assert_eq!(messages.len(), 3, "{messages:#?}");
    assert_eq!(
        messages
            .iter()
            .filter(|m| m.starts_with(team)
                && m.contains(&format!("`team/member.md`, which {makes}"))
                && m.contains("such as `/team/alice/`"))
            .count(),
        2,
        "{messages:#?}"
    );
    assert!(
        messages.iter().any(|m| m.starts_with("content/other.md: ")
            && m.contains(&format!("`empty.md`, which {makes}"))
            && !m.contains("such as")),
        "{messages:#?}"
    );
}

#[test]
fn a_source_link_to_a_generate_file_offers_an_address_with_the_base_path() {
    let tmp = site_of(&[
        TEAM,
        (
            "reuben.toml",
            "title = \"S\"\nbase_url = \"https://x.dev/docs/\"\n",
        ),
        ("content/team/member.md", &member("")),
        ("content/index.md", &page("[m](@/team/member.md)")),
    ]);
    let failure = build(&tmp).unwrap_err();
    let messages: Vec<String> = failure
        .errors
        .iter()
        .filter(|e| matches!(e.kind, ErrorKind::Link { .. }))
        .map(|e| e.kind.to_string())
        .collect();
    assert!(
        matches!(messages.as_slice(), [m] if m.contains("such as `/docs/team/alice/`")),
        "{messages:#?}"
    );
    // The advice, followed as given, is a link that is built.
    tmp.child("content/index.md")
        .write_str(&page("[m](/docs/team/alice/)"))
        .unwrap();
    let report = build_report(&tmp).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    assert!(
        report.findings.iter().all(|f| f.rule != Rule::LinkTarget),
        "{:#?}",
        report.findings
    );
}

/// A list of three pages over `data.nums`, each with a heading of its number, so page `n` has the id `page-n`.
const NUMS: (&str, &str) = ("data/nums.toml", "list = [1, 2, 3]\n");

fn numbered_list(body: &str) -> String {
    format!(
        "---\ntitle: T\npaginate:\n  from: data.nums.list\n  size: 1\n---\n{{{{ markdown(\"## Page \" + pager.number) }}}}\n\n{body}\n"
    )
}

#[test]
fn plain_links_to_a_numbered_page_resolve_and_check_its_own_ids() {
    let tmp = site_of(&[
        NUMS,
        ("content/blog/index.md", &numbered_list("")),
        (
            "content/index.md",
            &page(
                "[a](/blog/page/2/)\n\n[a](/blog/page/2/#page-2)\n\n[b](/blog/page/3/#page-3)\n\n[no](/blog/page/2/#page-3)\n\n[one](@/blog/index.md#page-1)",
            ),
        ),
    ]);
    let report = build_report(&tmp).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    assert_eq!(
        link_target_findings(&report),
        [(
            10,
            1,
            "links to `#page-3` on `blog/index.md` (page 2), which has no such id".to_string()
        )],
        "{:#?}",
        report.findings
    );
    // A source link to the file is its page 1.
    let html = built(&tmp, "index.html");
    assert!(html.contains("href=\"/blog/#page-1\""), "{html}");
}

#[test]
fn a_link_on_a_numbered_page_to_its_own_id_is_checked_against_that_page() {
    let tmp = site_of(&[
        NUMS,
        (
            "content/blog/index.md",
            &numbered_list("[me](/blog/page/2/#page-2)\n\n[first](/blog/#page-2)"),
        ),
    ]);
    let report = build_report(&tmp).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    let found: Vec<(Option<InstanceRef>, &str)> = report
        .findings
        .iter()
        .filter(|f| f.rule == Rule::LinkTarget)
        .map(|f| (f.page().instance, f.message.as_str()))
        .collect();
    // Every page links to page 2's id, which page 2 has though pages 1 and 3 don't, so that link is checked against
    // page 2 alone; and to it on page 1, which hasn't, so each page's links are checked and found wanting.
    let page = |n| Some(InstanceRef::Page(NonZeroU32::new(n).unwrap()));
    let wrong = "links to `#page-2` on `blog/index.md`, which has no such id";
    assert_eq!(
        found,
        [(None, wrong), (page(2), wrong), (page(3), wrong)],
        "{:#?}",
        report.findings
    );
}

// ----- term pages -----

/// A site with a page per tag at `/tags/:slug/`, each with a `#more` id from its layout: `cpp` and `rust` from
/// `blog/a.md`, and `go` from the draft `blog/d.md` alone, so `/tags/go/` is built only with `--drafts`.
fn term_site(home: &str) -> TempDir {
    site_of(&[
        (
            "reuben.toml",
            "title = \"S\"\n[taxonomies.tags]\n[taxonomies.tags.slugs]\n\"C++\" = \"cpp\"\n",
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\ntags: [Rust, \"C++\"]\n---\na\n",
        ),
        (
            "content/blog/d.md",
            "---\ntitle: D\ndraft: true\ntags: [Go]\n---\nd\n",
        ),
        (
            "content/tags/term.md",
            "---\ntitle: Tag\nlayout: tag\ngenerate: {from: taxonomies.tags, address: /tags/:slug/, title: name}\n---\nterm\n",
        ),
        (
            "layouts/tag.html",
            "<h1>{{ page.title }}</h1>{{ content }}<h2 id=\"more\">More</h2>",
        ),
        ("content/index.md", &page(home)),
    ])
}

/// The link-target findings of a build of `tmp`, each as `<line>: <message>`, with line 0 for a finding found in the
/// built page rather than the source.
fn link_targets_with(tmp: &TempDir, drafts: bool) -> Vec<String> {
    let report = Site::load(tmp.path())
        .unwrap()
        .build(&BuildOptions {
            drafts,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap_or_else(|f| panic!("{:#?}", f.errors));
    report
        .findings
        .iter()
        .filter(|f| f.rule == Rule::LinkTarget)
        .map(|f| {
            let line = f.location.map_or(0, |at| at.line);
            format!("{line}: {}", f.message)
        })
        .collect()
}

#[test]
fn plain_links_to_a_term_page_resolve_and_check_its_own_anchors() {
    let tmp = term_site(
        "[r](/tags/rust/)\n\n[r](/tags/rust/#more)\n\n[c](/tags/cpp/#more)\n\n[no](/tags/rust/#nope)\n\n[gone](/tags/nope/)",
    );
    assert_eq!(
        link_targets_with(&tmp, false),
        [
            "0: links to `/tags/nope/`, which isn't built",
            "10: links to `#nope` on `tags/term.md` (item \"rust\"), which has no such id",
        ]
    );
}

#[test]
fn a_link_to_a_term_page_only_drafts_build_is_a_draft_link() {
    let tmp = term_site("[g](/tags/go/)\n\n[g](/tags/go/#more)");
    assert_eq!(
        link_targets_with(&tmp, false),
        [
            "0: links to `/tags/go/`, which isn't built",
            "0: links to `/tags/go/#more`, which isn't built",
        ]
    );
    assert_eq!(link_targets_with(&tmp, true), Vec::<String>::new());
}

#[test]
fn a_source_link_to_a_term_file_says_it_has_no_page_of_its_own() {
    let tmp = term_site("[t](@/tags/term.md)");
    let failure = build(&tmp).unwrap_err();
    let messages: Vec<String> = failure.errors.iter().map(|e| e.kind.to_string()).collect();
    assert_eq!(
        messages,
        [
            "links to `tags/term.md`, which makes pages but has no page of its own; link to the address of a page it makes, such as `/tags/cpp/`"
        ],
        "{messages:#?}"
    );
}
