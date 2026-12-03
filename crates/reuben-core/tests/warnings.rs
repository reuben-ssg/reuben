//! The `missing-field` warning: reads of a page field, data file or data key that no page or data file has.

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_a11y::Rule;
use reuben_core::check::Finding;
use reuben_core::doc::Span;
use reuben_core::site::{Failure, RenderOptions, Site};

fn site(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

/// Every `missing-field` finding of a render without drafts, whether or not it failed.
fn missing(tmp: &TempDir) -> Vec<Finding> {
    let site = Site::load(tmp.path()).unwrap();
    let findings = match site.render(&RenderOptions {
        drafts: false,
        jobs: None,
    }) {
        Ok((_, report)) => report.findings,
        Err(Failure { findings, .. }) => findings,
    };
    findings
        .into_iter()
        .filter(|f| f.rule == Rule::MissingField)
        .collect()
}

fn page(title: &str, extra: &str, body: &str) -> String {
    format!("---\ntitle: {title}\n{extra}---\n{body}\n")
}

const LAYOUT: &str =
    "<!doctype html>\n<html><body>\n<p>{{ page.titel }}</p>\n{{ content }}\n</body></html>\n";

#[test]
fn a_layout_typo_is_reported_once() {
    let tmp = site(&[
        ("layouts/default.html", LAYOUT),
        ("content/a.md", &page("A", "", "A")),
        ("content/b.md", &page("B", "", "B")),
        ("content/c.md", &page("C", "", "C")),
    ]);
    let found = missing(&tmp);
    assert_eq!(found.len(), 1, "{found:?}");
    let f = &found[0];
    assert!(f.path.ends_with("layouts/default.html"), "{f:?}");
    assert_eq!(
        f.location,
        Some(Span {
            line: 3,
            column: 12
        })
    );
    assert!(
        f.message.ends_with("did you mean `title`?"),
        "{}",
        f.message
    );
}

#[test]
fn a_field_one_page_sets_is_known() {
    let tmp = site(&[
        (
            "layouts/default.html",
            "<html><body>{{ page.hero }}{{ content }}</body></html>\n",
        ),
        ("content/a.md", &page("A", "hero: big\n", "A")),
        ("content/b.md", &page("B", "", "B")),
    ]);
    assert_eq!(missing(&tmp), vec![]);
}

#[test]
fn a_field_only_a_draft_sets_is_known() {
    let tmp = site(&[
        (
            "layouts/default.html",
            "<html><body>{{ page.hero }}{{ content }}</body></html>\n",
        ),
        ("content/a.md", &page("A", "hero: big\ndraft: true\n", "A")),
        ("content/b.md", &page("B", "", "B")),
    ]);
    assert_eq!(missing(&tmp), vec![]);
}

#[test]
fn a_theme_read_never_warns() {
    let tmp = site(&[
        ("reuben.toml", "theme = \"theme\"\n"),
        (
            "theme/layouts/default.html",
            "<html><body>{{ page.subtitle }}{{ content }}</body></html>\n",
        ),
        ("content/a.md", &page("A", "", "A")),
    ]);
    assert_eq!(missing(&tmp), vec![]);
}

#[test]
fn a_collection_item_typo_warns() {
    let tmp = site(&[
        ("reuben.toml", "[collections.posts]\n"),
        ("content/posts/a.md", &page("A", "", "A")),
        ("content/posts/b.md", &page("B", "", "B")),
        (
            "content/index.md",
            &page(
                "Home",
                "",
                "{{ let out = \"\"; for p in collections.posts { out += p.titel; } out }}",
            ),
        ),
    ]);
    let found = missing(&tmp);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].path.ends_with("content/index.md"));
    assert_eq!(
        found[0].message,
        "no page has a field named `titel`; did you mean `title`?"
    );
}

#[test]
fn a_data_typo_warns() {
    let tmp = site(&[
        ("data/team.toml", "name = \"Rye\"\n"),
        (
            "content/index.md",
            &page("Home", "", "{{ data.team.nmae }} {{ data.teem }}"),
        ),
    ]);
    let messages: Vec<String> = missing(&tmp).into_iter().map(|f| f.message).collect();
    assert_eq!(
        messages,
        [
            "no map in `data.team` has a key named `nmae`; did you mean `name`?",
            "no data file is named `teem`; did you mean `team`?",
        ]
    );
}

#[test]
fn a_key_added_with_plain_plus_does_not_warn() {
    let tmp = site(&[
        ("reuben.toml", "[collections.posts]\n"),
        ("content/posts/a.md", &page("A", "", "A")),
        (
            "content/index.md",
            &page(
                "Home",
                "",
                "{{ let out = \"\"; for p in collections.posts { p = p + #{ badge: \"b\" }; out += p.badge; } out }}\n\n\
                 {{ let q = collections.posts[0]; q = q + #{ ribbon: \"r\" }; q.ribbon }}\n\n\
                 {{ let pg = page; pg = pg + #{ stamp: \"s\" }; pg.stamp }}\n\n\
                 {{ let r = collections.posts[0]; r.titel }}",
            ),
        ),
    ]);
    // Only the item that nothing was added to is checked.
    let messages: Vec<String> = missing(&tmp).into_iter().map(|f| f.message).collect();
    assert_eq!(
        messages,
        ["no page has a field named `titel`; did you mean `title`?"]
    );
}

#[test]
fn getters_on_data_values_do_not_warn() {
    let tmp = site(&[
        (
            "data/team.toml",
            "name = \"Rye\"\nmembers = [\"a\", \"b\"]\n[[people]]\nwho = \"c\"\n",
        ),
        (
            "content/index.md",
            &page(
                "Home",
                "",
                "{{ data.team.len }} {{ data.team.name.len }} {{ data.team.members.len }} \
                 {{ data.team.members.is_empty }} {{ data.team.name.len() }} {{ data.team.people[0].who }} \
                 {{ data.team.keys().len() }} {{ data.team.nmae }}",
            ),
        ),
    ]);
    let messages: Vec<String> = missing(&tmp).into_iter().map(|f| f.message).collect();
    assert_eq!(
        messages,
        ["no map in `data.team` has a key named `nmae`; did you mean `name`?"]
    );
}

#[test]
fn assigning_a_new_key_still_works() {
    let tmp = site(&[(
        "content/index.md",
        &page(
            "Home",
            "",
            "{{ let m = #{}; m.x = 1; m.x }} and {{ page.extra = 2; page.extra }}",
        ),
    )]);
    let s = Site::load(tmp.path()).unwrap();
    let (output, report) = s
        .render(&RenderOptions {
            drafts: false,
            jobs: None,
        })
        .unwrap();
    let html = match &output.files[std::path::Path::new("index.html")] {
        reuben_core::output::OutputFile::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
        other => panic!("{other:?}"),
    };
    assert!(html.contains("1 and 2"), "{html}");
    let found: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.rule == Rule::MissingField)
        .collect();
    assert_eq!(found, Vec::<&Finding>::new());
}

#[test]
fn config_can_switch_the_rule_off() {
    let tmp = site(&[
        ("reuben.toml", "[a11y]\ndisable = [\"missing-field\"]\n"),
        ("layouts/default.html", LAYOUT),
        ("content/a.md", &page("A", "", "{{ page.colour }}")),
    ]);
    assert_eq!(missing(&tmp), vec![]);
}

#[test]
fn a_page_can_switch_the_rule_off() {
    let tmp = site(&[
        (
            "content/a.md",
            &page(
                "A",
                "a11y:\n  disable: [missing-field]\n",
                "{{ page.colour }}",
            ),
        ),
        ("content/b.md", &page("B", "", "{{ page.colur }}")),
    ]);
    let found = missing(&tmp);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].path.ends_with("content/b.md"));
}

#[test]
fn a_typo_in_a_page_that_fails_still_warns() {
    let tmp = site(&[
        ("content/a.md", &page("A", "", "{{ page.titel }}")),
        ("content/b.md", &page("B", "", "{{ undefined_function() }}")),
    ]);
    let s = Site::load(tmp.path()).unwrap();
    let failure = s
        .render(&RenderOptions {
            drafts: false,
            jobs: None,
        })
        .unwrap_err();
    let found: Vec<_> = failure
        .findings
        .iter()
        .filter(|f| f.rule == Rule::MissingField)
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].path.ends_with("content/a.md"));
}
