use std::fs;

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::site::{BuildOptions, Failure, Site};

fn build(files: &[(&str, &str)], out: &str) -> String {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    let site = Site::load(tmp.path()).unwrap();
    site.build(&BuildOptions {
        drafts: false,
        out: tmp.path().join("dist"),
        jobs: None,
    })
    .unwrap();
    fs::read_to_string(tmp.path().join("dist").join(out)).unwrap()
}

#[test]
fn heading_from_block_output_gets_its_id() {
    let html = build(
        &[(
            "content/index.md",
            "---\ntitle: Rye Bread\n---\n# {{ page.title }}\n",
        )],
        "index.html",
    );
    assert!(
        html.contains("<h1 id=\"rye-bread\">Rye Bread</h1>"),
        "{html}"
    );
}

#[test]
fn layout_toc_matches_rendered_ids() {
    let html = build(
        &[
            (
                "content/index.md",
                "---\ntitle: Rye Bread\n---\n# {{ page.title }}\n\n## Intro\n",
            ),
            (
                "layouts/default.html",
                "[{{ page.toc.map(|e| e.id + \":\" + e.level) }}]{{ content }}",
            ),
        ],
        "index.html",
    );
    assert!(html.contains("[rye-bread:1intro:2]"), "{html}");
    assert!(html.contains("<h2 id=\"intro\">Intro</h2>"), "{html}");
}

#[test]
fn block_toc_is_the_pre_block_one() {
    let html = build(
        &[(
            "content/index.md",
            "---\ntitle: T\n---\n# A\n\n## B\n\n{{ page.toc.len() }}\n",
        )],
        "index.html",
    );
    assert!(html.contains("<p>2</p>"), "{html}");
}

#[test]
fn collection_items_carry_toc() {
    let html = build(
        &[
            (
                "content/index.md",
                "---\ntitle: Home\n---\n{{ collections.docs.map(|p| p.toc.len()) }}\n",
            ),
            ("content/docs/a.md", "---\ntitle: A\n---\n# One\n\n## Two\n"),
            ("content/docs/b.md", "---\ntitle: B\n---\nNo headings.\n"),
        ],
        "index.html",
    );
    assert!(html.contains("20"), "{html}");
}

#[test]
fn pre_block_toc_skips_placeholder_headings() {
    let docs = "---\ntitle: A\n---\n# {{ page.title }}\n\n## Section\n\n## Section\n\n{{ page.toc.len() }}\n";
    let html = build(
        &[
            (
                "content/index.md",
                "---\ntitle: Home\n---\n{{ collections.docs.map(|p| p.toc.map(|e| e.id)) }}\n",
            ),
            ("content/docs/a.md", docs),
        ],
        "index.html",
    );
    assert!(
        html.contains("section") && html.contains("section-1"),
        "{html}"
    );
    assert!(!html.contains("section-2"), "{html}");
    assert!(!html.contains("\"a\""), "{html}");
}

#[test]
fn pre_block_toc_ids_match_rendered_page() {
    let docs = "---\ntitle: A\n---\n# {{ page.title }}\n\n## Section\n\n## Section\n\n{{ page.toc.len() }}\n";
    let html = build(&[("content/docs/a.md", docs)], "docs/a/index.html");
    assert!(html.contains("id=\"section\""), "{html}");
    assert!(html.contains("id=\"section-1\""), "{html}");
    assert!(html.contains("<p>2</p>"), "{html}");
}

#[test]
fn smart_punctuation_slug() {
    let html = build(
        &[("content/index.md", "---\ntitle: T\n---\n## Rye -- it's\n")],
        "index.html",
    );
    assert!(html.contains("id=\"rye--its\""), "{html}");
}

fn try_build(files: &[(&str, &str)]) -> (TempDir, Result<(), Failure>) {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    let site = Site::load(tmp.path()).unwrap();
    let result = site
        .build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .map(|_| ());
    (tmp, result)
}

#[test]
fn layout_sees_sidecar_block_and_page() {
    let html = build(
        &[
            (
                "content/index.md",
                "---\ntitle: T\n---\n{% let blk = \"B\"; %}\n# H\n",
            ),
            ("content/index.rhai", "let side = \"S\";\n"),
            (
                "layouts/default.html",
                "{{ side }}{{ blk }}{{ page.title }}{{ page.toc.len() }}",
            ),
        ],
        "index.html",
    );
    assert!(html.contains("SBT1"), "{html}");
}

#[test]
fn layout_cannot_assign_to_page() {
    let (_tmp, result) = try_build(&[
        ("content/index.md", "---\ntitle: T\n---\nHi\n"),
        ("layouts/default.html", "{% page = 1; %}{{ content }}"),
    ]);
    assert!(result.is_err());
}

#[test]
fn layout_toc_includes_include_headings() {
    let html = build(
        &[
            ("includes/usage.md", "## Usage\n"),
            (
                "content/index.md",
                "---\ntitle: T\n---\n# Intro\n\n{{ include(\"usage.md\") }}\n",
            ),
            (
                "layouts/default.html",
                "[{{ page.toc.map(|e| e.id + \":\" + e.level) }}]{{ content }}",
            ),
        ],
        "index.html",
    );
    assert!(html.contains("[intro:1usage:2]"), "{html}");
    assert!(html.contains("<h2 id=\"usage\">Usage</h2>"), "{html}");
}

#[test]
fn markdown_helper_headings_get_ids_and_join_the_toc() {
    let html = build(
        &[
            (
                "content/index.md",
                "---\ntitle: T\n---\n# Top\n\n{{ markdown(\"## Hi\") }}\n\n## Top\n",
            ),
            (
                "layouts/default.html",
                "[{{ page.toc.map(|e| e.id + \":\" + e.level) }}]{{ content }}",
            ),
        ],
        "index.html",
    );
    assert!(html.contains("[top:1hi:2top-1:2]"), "{html}");
    assert!(html.contains("<h2 id=\"hi\">Hi</h2>"), "{html}");
}

#[test]
fn a_template_pages_markdown_headings_get_unique_ids() {
    let html = build(
        &[(
            "content/index.html",
            "---\ntitle: T\n---\n{{ markdown(\"## A\") }}{{ markdown(\"## A\") }}\n",
        )],
        "index.html",
    );
    assert!(html.contains("<h2 id=\"a\">A</h2>"), "{html}");
    assert!(html.contains("<h2 id=\"a-1\">A</h2>"), "{html}");
}

#[test]
fn a_template_pages_markdown_headings_avoid_its_own_ids() {
    let html = build(
        &[(
            "content/index.html",
            "---\ntitle: T\n---\n<h2 id=\"a\">Mine</h2><div id=\"{{ \"b\" }}\"></div>{{ markdown(\"## A\\n\\n## B\") }}\n",
        )],
        "index.html",
    );
    assert!(html.contains("<h2 id=\"a\">Mine</h2>"), "{html}");
    assert!(html.contains("<div id=\"b\"></div>"), "{html}");
    assert!(html.contains("<h2 id=\"a-1\">A</h2>"), "{html}");
    assert!(html.contains("<h2 id=\"b-1\">B</h2>"), "{html}");
}

#[test]
fn a_template_pages_layout_include_headings_avoid_the_pages_ids() {
    let html = build(
        &[
            ("includes/usage.md", "## Usage\n"),
            (
                "content/index.html",
                "---\ntitle: T\nlayout: wrap.html\n---\n<h2 id=\"usage\">Mine</h2>{{ markdown(\"## Notes\") }}\n",
            ),
            (
                "layouts/wrap.html",
                "{{ content }}{{ include(\"usage.md\") }}{{ markdown(\"## Notes\") }}",
            ),
        ],
        "index.html",
    );
    assert!(html.contains("<h2 id=\"usage\">Mine</h2>"), "{html}");
    assert!(html.contains("<h2 id=\"usage-1\">Usage</h2>"), "{html}");
    assert!(html.contains("<h2 id=\"notes\">Notes</h2>"), "{html}");
    assert!(html.contains("<h2 id=\"notes-1\">Notes</h2>"), "{html}");
}

#[test]
fn a_plain_text_template_is_left_as_it_is() {
    let text = build(
        &[(
            "content/notes.txt",
            "---\ntitle: T\n---\n<p id=\"a\"></p> {{ markdown(\"## A\") }}\n",
        )],
        "notes.txt",
    );
    assert!(text.contains("<h2 id=\"a\">A</h2>"), "{text}");
}

#[test]
fn an_xml_template_keeps_its_ids() {
    let item = "<item><description><![CDATA[{{ markdown(\"## Intro\\n\\nSee [intro](#intro).\") }}]]></description></item>";
    let xml = build(
        &[(
            "content/feed.xml",
            &format!("---\ntitle: Feed\n---\n<rss><channel>{item}{item}</channel></rss>\n"),
        )],
        "feed.xml",
    );
    assert_eq!(xml.matches("id=\"intro\"").count(), 2, "{xml}");
    assert_eq!(xml.matches("href=\"#intro\"").count(), 2, "{xml}");
    assert!(!xml.contains("intro-1"), "{xml}");
}

#[test]
fn a_template_pages_headings_avoid_other_ids_in_the_same_block() {
    let html = build(
        &[
            (
                "includes/card.md",
                "<div id=\"box\">static</div>\n\n## Inner\n",
            ),
            (
                "content/index.html",
                "---\ntitle: T\n---\n{{ include(\"card.md\") }}{{ markdown(\"## Box\\n\\n## Inner\") }}\n",
            ),
        ],
        "index.html",
    );
    assert!(html.contains("<div id=\"box\">static</div>"), "{html}");
    assert!(html.contains("<h2 id=\"box-1\">Box</h2>"), "{html}");
    assert!(html.contains("<h2 id=\"inner\">Inner</h2>"), "{html}");
    assert!(html.contains("<h2 id=\"inner-1\">Inner</h2>"), "{html}");
}

#[test]
fn a_template_pages_renamed_headings_carry_their_links() {
    let html = build(
        &[(
            "content/index.html",
            "---\ntitle: T\n---\n<h2 id=\"a\">Mine</h2>{{ markdown(\"[go](#a)\\n\\n## A\") }}\n",
        )],
        "index.html",
    );
    assert!(html.contains("href=\"#a-1\""), "{html}");
    assert!(html.contains("<h2 id=\"a-1\">A</h2>"), "{html}");
}

#[test]
fn a_plain_text_templates_layout_is_left_as_it_is() {
    let text = build(
        &[
            ("includes/usage.md", "## Usage\n"),
            (
                "content/notes.txt",
                "---\ntitle: T\nlayout: wrap.html\n---\n<p id=\"usage\"></p>\n",
            ),
            (
                "layouts/wrap.html",
                "{{ content }}{{ include(\"usage.md\") }}",
            ),
        ],
        "notes.txt",
    );
    assert!(text.contains("<h2 id=\"usage\">Usage</h2>"), "{text}");
}

#[test]
fn layout_include_headings_avoid_the_layouts_own_ids() {
    for page in [
        (
            "content/index.md",
            "---\ntitle: T\nlayout: wrap\n---\nText\n",
        ),
        (
            "content/index.html",
            "---\ntitle: T\nlayout: wrap\n---\n<p>Text</p>\n",
        ),
    ] {
        let html = build(
            &[
                ("includes/usage.md", "## Notes\n"),
                (
                    "layouts/wrap.html",
                    "<nav id=\"notes\"></nav>{{ content }}{{ include(\"usage.md\") }}",
                ),
                page,
            ],
            "index.html",
        );
        assert!(
            html.contains("<nav id=\"notes\"></nav>"),
            "{}: {html}",
            page.0
        );
        assert!(
            html.contains("<h2 id=\"notes-1\">Notes</h2>"),
            "{}: {html}",
            page.0
        );
    }
}

#[test]
fn layout_include_headings_avoid_ids_from_the_layouts_other_blocks() {
    let html = build(
        &[
            ("includes/box.md", "<div id=\"box\"></div>\n"),
            ("includes/usage.md", "## Box\n"),
            (
                "layouts/wrap.html",
                "{{ include(\"box.md\") }}{{ content }}{{ include(\"usage.md\") }}",
            ),
            (
                "content/index.md",
                "---\ntitle: T\nlayout: wrap\n---\nText\n",
            ),
        ],
        "index.html",
    );
    assert!(html.contains("<div id=\"box\"></div>"), "{html}");
    assert!(html.contains("<h2 id=\"box-1\">Box</h2>"), "{html}");
}

#[test]
fn layout_include_headings_avoid_a_markdown_pages_html_ids() {
    let html = build(
        &[
            ("includes/usage.md", "## Usage\n"),
            (
                "layouts/wrap.html",
                "{{ content }}{{ include(\"usage.md\") }}",
            ),
            (
                "content/index.md",
                "---\ntitle: T\nlayout: wrap\n---\n<div id=\"usage\"></div>\n",
            ),
        ],
        "index.html",
    );
    assert!(html.contains("<div id=\"usage\"></div>"), "{html}");
    assert!(html.contains("<h2 id=\"usage-1\">Usage</h2>"), "{html}");
}

#[test]
fn layout_include_headings_avoid_other_ids_in_their_own_block() {
    let html = build(
        &[
            ("includes/card.md", "<div id=\"inner\"></div>\n\n## Inner\n"),
            (
                "layouts/wrap.html",
                "{{ content }}{{ include(\"card.md\") }}",
            ),
            (
                "content/index.md",
                "---\ntitle: T\nlayout: wrap\n---\nText\n",
            ),
        ],
        "index.html",
    );
    assert!(html.contains("<div id=\"inner\"></div>"), "{html}");
    assert!(html.contains("<h2 id=\"inner-1\">Inner</h2>"), "{html}");
}
