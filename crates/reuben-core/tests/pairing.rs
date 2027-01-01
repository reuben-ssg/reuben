//! `generate` and `paginate` on one file: `paginate.from: item.<key>` names a list in each item, and the load checks
//! where it may be set and what the pair may hold.

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::error::{Error, Item};
use reuben_core::mv::{MoveProblem, MoveRequest, plan};
use reuben_core::site::{BuildOptions, BuildReport, Failure, Site};

fn site_of(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

fn build(tmp: &TempDir) -> Result<BuildReport, Failure> {
    Site::load(tmp.path())?.build(&BuildOptions {
        drafts: false,
        out: tmp.path().join("dist"),
        jobs: None,
    })
}

/// Every error of a build that fails, each as `<path under the site>[ (item "<slug>")]: <message>`, sorted.
fn errors(tmp: &TempDir) -> Vec<String> {
    let failure = build(tmp).expect_err("the build should fail");
    let mut out: Vec<String> = failure.errors.iter().map(|e| shown(tmp, e)).collect();
    out.sort();
    out
}

fn shown(tmp: &TempDir, e: &Error) -> String {
    let path = e.path.strip_prefix(tmp.path()).unwrap_or(&e.path);
    let path = path.to_string_lossy().replace('\\', "/");
    format!("{path}{}: {}", Item::from(&e.instance), e.kind)
}

/// A Markdown page titled `T` with `front` as extra front matter lines.
fn fm(front: &str) -> String {
    format!("---\ntitle: T\n{front}\n---\nbody\n")
}

/// A file pairing `generate` over `from` at `address` with `paginate` over `paginate_from`, with `more` as extra lines
/// in the `paginate` table.
fn paired(from: &str, address: &str, paginate_from: &str, more: &str) -> String {
    fm(&format!(
        "generate:\n  from: {from}\n  address: {address}\npaginate:\n  from: {paginate_from}\n  size: 2\n{more}"
    ))
}

/// The refusal a pairing over a taxonomy still gets.
const REFUSED_TERMS: &str = "`paginate` can't be set beside `generate.from` `taxonomies.tags` in this build of Reuben; split a term's pages with a later one";

/// Authors with books, and two tagged posts carrying `go` and `rust`.
fn base() -> Vec<(&'static str, String)> {
    vec![
        ("reuben.toml", "title = \"T\"\n[taxonomies.tags]\n".into()),
        (
            "data/authors.toml",
            "[ann]\nname = \"Ann\"\nbooks = [\"A1\", \"A2\", \"A3\"]\nlinks = { books = [\"L1\"] }\n".into(),
        ),
        (
            "content/blog/p1.md",
            "---\ntitle: P1\ntags: [Rust, Go]\n---\none\n".into(),
        ),
        (
            "content/blog/p2.md",
            "---\ntitle: P2\ntags: [Rust]\n---\ntwo\n".into(),
        ),
    ]
}

fn site_with(extra: &[(&str, String)]) -> TempDir {
    let mut files = base();
    files.extend(extra.iter().map(|(p, t)| (*p, t.clone())));
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    site_of(&files)
}

#[test]
fn every_pairing_error_is_reported_in_one_run_beside_another_pages_error() {
    let tmp = site_with(&[
        (
            "content/a.md",
            fm("paginate:\n  from: item.links.books\n  size: 2"),
        ),
        (
            "content/b.md",
            fm("generate:\n  from: item.links.books\n  address: /b/:slug/"),
        ),
        (
            "content/c.md",
            paired("data.authors", "/c/:slug/", "data.list", ""),
        ),
        (
            "content/d.md",
            paired("data.authors", "/d/:slug/", "taxonomies.tags", ""),
        ),
        (
            "content/e.md",
            paired("collections.blog", "/e/:slug/", "item.pages", ""),
        ),
        (
            "content/tags/term.md",
            paired("taxonomies.tags", "/tags/:slug/", "item.count", ""),
        ),
        (
            "content/g.md",
            paired(
                "data.authors",
                "/g/:slug/",
                "item.books",
                "  address: /x/page/:number/",
            ),
        ),
        (
            "content/h.md",
            paired(
                "data.authors",
                "/h/:slug/",
                "item.books",
                "  address: /tags/:slug/more/",
            ),
        ),
        (
            "content/i.md",
            paired("data.authors", "/tags/:slug.html", "item.books", ""),
        ),
        ("content/untitled.md", "---\nx: 1\n---\nbody\n".into()),
    ]);
    assert_eq!(
        errors(&tmp),
        [
            "content/a.md: `paginate.from` `item.links.books` names a list in each item of `generate.from`, so it needs `generate` on the same file",
            "content/b.md: `generate.from` can't be `item.links.books`: `item.<key>` names a list in each item, for a `paginate` table beside `generate`",
            "content/c.md: beside `generate`, `paginate.from` must be `item.<key>`, a list in each item; `data.list` would split the same list on every item's page",
            "content/d.md: beside `generate`, `paginate.from` must be `item.<key>`, a list in each item; `taxonomies.tags` would split the same list on every item's page",
            "content/e.md: `paginate` can't be set beside `generate.from` `collections.blog`: a member's lists are its front matter, read only as it renders; pair it with a `data.` or `taxonomies.` source",
            "content/g.md: `paginate.address` `/x/page/:number/` has none of `:slug`, `:title`, `:year`, `:month` or `:day`, so every item's numbered pages would share it",
            "content/h.md: `paginate.address` `/tags/:slug/more/` has no `:number`, so every numbered page would share it",
            "content/i.md: each item's page is at `generate.address` `/tags/:slug.html`, which ends in `.html` and can't be followed by pages 2 onwards, so set `paginate.address` for them",
            "content/tags/term.md: `paginate.from` `item.count` fails on the terms \"go\" and \"rust\": a term's one list is `pages`, so use `item.pages`",
            "content/untitled.md: front matter: `title` is required",
        ]
    );
}

#[test]
fn a_paired_file_reports_each_of_its_problems() {
    let tmp = site_with(&[(
        "content/c.md",
        paired(
            "data.authors",
            "/c/:nope/",
            "data.list",
            "  address: /c/page/:number/",
        ),
    )]);
    assert_eq!(
        errors(&tmp),
        [
            "content/c.md: `generate.address`: address `/c/:nope/` has an unknown token `:nope`",
            "content/c.md: `paginate.address` `/c/page/:number/` has none of `:slug`, `:title`, `:year`, `:month` or `:day`, so every item's numbered pages would share it",
            "content/c.md: beside `generate`, `paginate.from` must be `item.<key>`, a list in each item; `data.list` would split the same list on every item's page",
        ]
    );
}

#[test]
fn a_paired_address_missing_both_its_number_and_an_item_token_is_two_errors() {
    let tmp = site_with(&[(
        "content/c.md",
        paired(
            "data.authors",
            "/c/:slug/",
            "item.books",
            "  address: /c/more/",
        ),
    )]);
    assert_eq!(
        errors(&tmp),
        [
            "content/c.md: `paginate.address` `/c/more/` has no `:number`, so every numbered page would share it",
            "content/c.md: `paginate.address` `/c/more/` has none of `:slug`, `:title`, `:year`, `:month` or `:day`, so every item's numbered pages would share it",
        ]
    );
}

#[test]
fn a_collection_source_is_reported_from_a_generate_table_that_does_not_type() {
    let tmp = site_with(&[(
        "content/e.md",
        fm(
            "generate:\n  from: collections.blog\n  address: /e/:slug/\n  nope: 1\npaginate:\n  from: item.pages\n  size: 2",
        ),
    )]);
    let errors = errors(&tmp);
    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert!(
        errors.contains(&"content/e.md: `paginate` can't be set beside `generate.from` `collections.blog`: a member's lists are its front matter, read only as it renders; pair it with a `data.` or `taxonomies.` source".to_string()),
        "{errors:#?}"
    );
    assert!(
        errors[0].contains("unknown field `nope`") || errors[1].contains("unknown field `nope`"),
        "{errors:#?}"
    );
}

#[test]
fn an_html_page_one_is_fine_beside_a_paginate_address_of_its_own() {
    let tmp = site_with(&[(
        "content/i.md",
        paired(
            "data.authors",
            "/i/:slug.html",
            "item.books",
            "  address: /i/:slug/page/:number/",
        ),
    )]);
    build(&tmp).unwrap();
    assert!(tmp.path().join("dist/i/ann.html").is_file());
    assert!(tmp.path().join("dist/i/ann/page/2/index.html").is_file());
}

#[test]
fn a_pairing_over_data_builds_and_one_over_a_taxonomy_gets_only_the_refusal() {
    for item in ["item.books", "item.links.books"] {
        let tmp = site_with(&[(
            "content/x/list.md",
            paired("data.authors", "/authors/:slug/", item, ""),
        )]);
        build(&tmp).unwrap_or_else(|e| panic!("{item}: {:#?}", e.errors));
    }
    let tmp = site_with(&[(
        "content/x/list.md",
        paired("taxonomies.tags", "/tags/:slug/", "item.pages", ""),
    )]);
    assert_eq!(
        errors(&tmp),
        [format!("content/x/list.md: {REFUSED_TERMS}")]
    );
}

#[test]
fn a_term_field_other_than_pages_names_every_term_it_fails_on() {
    let term = |from: &str| {
        (
            "content/tags/term.md",
            paired("taxonomies.tags", "/tags/:slug/", from, ""),
        )
    };
    // A term only a draft carries is listed too, in a build without drafts as in one with them.
    let tmp = site_with(&[
        term("item.pages.first"),
        (
            "content/blog/p3.md",
            "---\ntitle: P3\ndraft: true\ntags: [Zig]\n---\nthree\n".into(),
        ),
    ]);
    assert_eq!(
        errors(&tmp),
        [
            "content/tags/term.md: `paginate.from` `item.pages.first` fails on the terms \"go\", \"rust\" and \"zig\": a term's one list is `pages`, so use `item.pages`"
        ]
    );
    let tmp = site_of(&[
        ("reuben.toml", "title = \"T\"\n[taxonomies.tags]\n"),
        (
            "content/blog/p1.md",
            "---\ntitle: P1\ntags: [Rust]\n---\none\n",
        ),
        (
            "content/tags/term.md",
            &paired("taxonomies.tags", "/tags/:slug/", "item.count", ""),
        ),
    ]);
    assert_eq!(
        errors(&tmp),
        [
            "content/tags/term.md: `paginate.from` `item.count` fails on the term \"rust\": a term's one list is `pages`, so use `item.pages`"
        ]
    );
    // With no terms there are none to name, and the field is still wrong.
    let tmp = site_of(&[
        ("reuben.toml", "title = \"T\"\n[taxonomies.tags]\n"),
        ("content/blog/p1.md", "---\ntitle: P1\n---\none\n"),
        (
            "content/tags/term.md",
            &paired("taxonomies.tags", "/tags/:slug/", "item.count", ""),
        ),
    ]);
    assert_eq!(
        errors(&tmp),
        [
            "content/tags/term.md: `paginate.from` `item.count`: a term's one list is `pages`, so use `item.pages`"
        ]
    );
}

#[test]
fn a_term_field_error_is_reported_beside_the_files_other_errors() {
    let tmp = site_with(&[(
        "content/tags/term.md",
        fm(
            "generate:\n  from: taxonomies.tags\n  address: /tags/:slug/\n  slug: name\npaginate:\n  from: item.count\n  size: 0",
        ),
    )]);
    assert_eq!(
        errors(&tmp),
        [
            "content/tags/term.md: `generate.slug` can't be set over `taxonomies.tags`: each term's page has the term's slug, by which the term finds its page",
            "content/tags/term.md: `paginate.from` `item.count` fails on the terms \"go\" and \"rust\": a term's one list is `pages`, so use `item.pages`",
            "content/tags/term.md: `paginate`: `size` must be a whole number of at least 1, not `0`",
        ]
    );
}

#[test]
fn a_term_field_over_an_undeclared_taxonomy_names_both_problems() {
    let tmp = site_of(&[
        ("content/blog/p1.md", "---\ntitle: P1\n---\none\n"),
        (
            "content/tags/term.md",
            &paired("taxonomies.tags", "/tags/:slug/", "item.count", ""),
        ),
    ]);
    assert_eq!(
        errors(&tmp),
        [
            "content/tags/term.md: `from`: there is no taxonomy `tags`; this site declares none",
            "content/tags/term.md: `paginate.from` `item.count`: a term's one list is `pages`, so use `item.pages`",
        ]
    );
}

#[test]
fn an_item_path_of_one_key_is_refused_outside_a_pair_beside_the_tables_other_errors() {
    let tmp = site_with(&[
        (
            "content/a.md",
            fm("paginate:\n  from: item.pages\n  size: 0"),
        ),
        (
            "content/b.md",
            fm("generate:\n  from: item.books\n  address: /b/:slug/\n  nope: 1"),
        ),
        (
            "content/c.md",
            fm(
                "generate:\n  from: data.authors\n  address: /c/:slug/\npaginate:\n  from: data.list\n  size: 0",
            ),
        ),
        // A pair over `item.` can't be made, so it isn't refused as one.
        (
            "content/d.md",
            paired("item.books", "/d/:slug/", "item.pages", ""),
        ),
    ]);
    assert_eq!(
        errors(&tmp),
        [
            "content/a.md: `paginate.from` `item.pages` names a list in each item of `generate.from`, so it needs `generate` on the same file",
            "content/a.md: `paginate`: `size` must be a whole number of at least 1, not `0`",
            "content/b.md: `generate.from` can't be `item.books`: `item.<key>` names a list in each item, for a `paginate` table beside `generate`",
            "content/b.md: `generate`: unknown field `nope`, expected one of `from`, `address`, `slug`, `title`, `date`, `prev_address`",
            "content/c.md: `paginate`: `size` must be a whole number of at least 1, not `0`",
            "content/c.md: beside `generate`, `paginate.from` must be `item.<key>`, a list in each item; `data.list` would split the same list on every item's page",
            "content/d.md: `generate.from` can't be `item.books`: `item.<key>` names a list in each item, for a `paginate` table beside `generate`",
        ]
    );
}

#[test]
fn a_paginate_address_that_does_not_type_still_counts_as_set() {
    let tmp = site_with(&[(
        "content/i.md",
        paired(
            "data.authors",
            "/i/:slug.html",
            "item.books",
            "  address: 5",
        ),
    )]);
    assert_eq!(
        errors(&tmp),
        ["content/i.md: `paginate`: invalid type: integer `5`, expected a string"]
    );
}

// ----- each data item's numbered pages -----

const AUTHOR_LAYOUT: &str = "<h1>{{ page.title }}</h1><ul>{{ pager.items.reduce(|s, b| s + b + \",\", \"\") }}</ul> \
    {{ item_key }} {{ pager.number }}/{{ pager.count }} {{ pager.prev }} {{ pager.next }}|{{ item.name }}|{{ page.url }}\n{{ content }}";

const AUTHORS: &str = "[ann]\nname = \"Ann\"\nbooks = [\"A1\", \"A2\", \"A3\", \"A4\", \"A5\"]\n\
    [bob]\nname = \"Bob\"\nbooks = [\"B1\"]\n\
    [cy]\nname = \"Cy\"\nbooks = { y = \"Y\", x = \"X\" }\n\
    [dee]\nname = \"Dee\"\nbooks = []\n";

/// The author file, with `generate_more` as extra lines in its `generate` table and `paginate_more` in its
/// `paginate` table.
fn author_file(generate_more: &str, paginate_more: &str) -> String {
    format!(
        "---\ntitle: Author\nlayout: author\ngenerate:\n  from: data.authors\n  address: /authors/:slug/\n  title: name\n{generate_more}paginate:\n  from: item.books\n  size: 2\n{paginate_more}---\nBody.\n"
    )
}

/// Four authors, one with five books, one with one, one with a map of two and one with none, and a file pairing
/// `generate` over them with `paginate` over each one's books.
fn authors() -> Vec<(String, String)> {
    authors_with(&author_file("", ""), AUTHORS)
}

fn authors_with(file: &str, data: &str) -> Vec<(String, String)> {
    vec![
        ("reuben.toml".into(), "title = \"T\"\n".into()),
        ("data/authors.toml".into(), data.into()),
        ("content/authors/author.md".into(), file.into()),
        ("layouts/author.html".into(), AUTHOR_LAYOUT.into()),
    ]
}

fn site_from(files: &[(String, String)]) -> TempDir {
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    site_of(&files)
}

fn read(tmp: &TempDir, rel: &str) -> String {
    std::fs::read_to_string(tmp.path().join("dist").join(rel))
        .unwrap_or_else(|e| panic!("dist/{rel}: {e}"))
}

/// The first line of the page at `rel`, which the author layout fills.
fn line(tmp: &TempDir, rel: &str) -> String {
    read(tmp, rel)
        .lines()
        .next()
        .unwrap_or_default()
        .to_string()
}

#[test]
fn each_data_item_splits_its_list_into_numbered_pages() {
    let tmp = site_from(&authors());
    let report = build(&tmp).unwrap();
    assert_eq!(
        line(&tmp, "authors/ann/index.html"),
        "<h1>Ann</h1><ul>A1,A2,</ul> ann 1/3  /authors/ann/page/2/|Ann|/authors/ann/"
    );
    assert_eq!(
        line(&tmp, "authors/ann/page/2/index.html"),
        "<h1>Ann</h1><ul>A3,A4,</ul> ann 2/3 /authors/ann/ /authors/ann/page/3/|Ann|/authors/ann/page/2/"
    );
    assert_eq!(
        line(&tmp, "authors/ann/page/3/index.html"),
        "<h1>Ann</h1><ul>A5,</ul> ann 3/3 /authors/ann/page/2/ |Ann|/authors/ann/page/3/"
    );
    assert_eq!(
        line(&tmp, "authors/bob/index.html"),
        "<h1>Bob</h1><ul>B1,</ul> bob 1/1  |Bob|/authors/bob/"
    );
    // A map is read as its values, in key order.
    assert_eq!(
        line(&tmp, "authors/cy/index.html"),
        "<h1>Cy</h1><ul>X,Y,</ul> cy 1/1  |Cy|/authors/cy/"
    );
    assert_eq!(
        line(&tmp, "authors/dee/index.html"),
        "<h1>Dee</h1><ul></ul> dee 1/1  |Dee|/authors/dee/"
    );
    assert!(!tmp.path().join("dist/authors/bob/page").exists());
    assert_eq!(report.pages_written, 6);
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
}

#[test]
fn each_items_pages_follow_it_in_number_order() {
    let tmp = site_from(&authors());
    let site = Site::load(tmp.path()).unwrap();
    let keys: Vec<String> = site
        .pages
        .iter()
        .filter(|p| p.is_derived())
        .map(|p| format!("{:?}", p.key().instance.unwrap()))
        .collect();
    assert_eq!(
        keys,
        [
            "Item(\"ann\")",
            "ItemPage(\"ann\", 2)",
            "ItemPage(\"ann\", 3)",
            "Item(\"bob\")",
            "Item(\"cy\")",
            "Item(\"dee\")",
        ]
    );
}

#[test]
fn a_paired_paginate_address_places_each_items_numbered_pages() {
    let tmp = site_from(&authors_with(
        &author_file("", "  address: /authors/:slug/p/:number/\n"),
        AUTHORS,
    ));
    build(&tmp).unwrap();
    assert!(
        line(&tmp, "authors/ann/p/2/index.html")
            .contains(" ann 2/3 /authors/ann/ /authors/ann/p/3/|")
    );
    assert!(line(&tmp, "authors/ann/p/3/index.html").contains("<ul>A5,</ul>"));
    // `:title` reads each item's title.
    let tmp = site_from(&authors_with(
        &author_file("", "  address: /authors/:title/p/:number/\n"),
        AUTHORS,
    ));
    build(&tmp).unwrap();
    assert!(line(&tmp, "authors/ann/p/2/index.html").contains("<ul>A3,A4,</ul>"));
    // Without trailing slashes, numbered pages follow page 1's form.
    let mut files = authors_with(
        &author_file("", "").replace("/authors/:slug/", "/authors/:slug"),
        AUTHORS,
    );
    files[0].1 = "title = \"T\"\ntrailing_slash = false\n".into();
    let tmp = site_from(&files);
    build(&tmp).unwrap();
    assert!(
        line(&tmp, "authors/ann/page/2.html")
            .contains(" ann 2/3 /authors/ann /authors/ann/page/3|"),
        "{}",
        line(&tmp, "authors/ann/page/2.html")
    );
}

#[test]
fn a_paginate_address_an_item_cant_fill_is_one_error_naming_the_first_item() {
    let file = author_file("", "  address: /authors/:year/:slug/page/:number/\n");
    let tmp = site_from(&authors_with(&file, AUTHORS));
    let reason = "the item's page has no `date` (set `generate.date`)";
    assert_eq!(
        errors(&tmp),
        [format!(
            "content/authors/author.md: `paginate.address` `/authors/:year/:slug/page/:number/` can't be read for item \"ann\": {reason}"
        )]
    );
    let bob = AUTHORS.replace("books = [\"B1\"]", "books = [\"B1\", \"B2\", \"B3\"]");
    let tmp = site_from(&authors_with(&file, &bob));
    assert_eq!(
        errors(&tmp),
        [format!(
            "content/authors/author.md: `paginate.address` `/authors/:year/:slug/page/:number/` can't be read for 2 items, the first \"ann\": {reason}"
        )]
    );
    // The items it fails for keep their page 1, and the others are as they were.
    let site = Site::load(tmp.path()).unwrap();
    let keys: Vec<String> = site
        .pages
        .iter()
        .filter(|p| p.is_derived())
        .map(|p| format!("{:?}", p.key().instance.unwrap()))
        .collect();
    assert_eq!(
        keys,
        [
            "Item(\"ann\")",
            "Item(\"bob\")",
            "Item(\"cy\")",
            "Item(\"dee\")"
        ]
    );
}

#[test]
fn every_items_bad_list_is_reported_in_one_run() {
    let data = format!(
        "{AUTHORS}[eve]\nname = \"Eve\"\n[fay]\nname = \"Fay\"\nbooks = \"x\"\n[gil]\nname = \"Gil\"\nbooks = 3\n"
    );
    let tmp = site_from(&authors_with(&author_file("", ""), &data));
    assert_eq!(
        errors(&tmp),
        [
            "content/authors/author.md (item \"eve\"): the item has no field `books`, which `paginate.from` names",
            "content/authors/author.md (item \"fay\"): the item's `books` is text, but `paginate.from` takes a list (an array, or a map read as its values)",
            "content/authors/author.md (item \"gil\"): the item's `books` is a number, but `paginate.from` takes a list (an array, or a map read as its values)",
        ]
    );
    // None of them builds a page, and the others build theirs.
    let site = Site::load(tmp.path()).unwrap();
    let made: Vec<&str> = site
        .pages
        .iter()
        .filter(|p| p.is_derived())
        .map(|p| p.slug.as_str())
        .collect();
    assert_eq!(made, ["ann", "ann", "ann", "bob", "cy", "dee"]);

    // An item that isn't a map, from an array source.
    let mut files = authors();
    files.push(("data/names.toml".into(), "names = [\"x\"]\n".into()));
    files.push((
        "content/names/name.md".into(),
        "---\ntitle: N\ngenerate:\n  from: data.names.names\n  address: /names/:slug/\npaginate:\n  from: item.books\n  size: 2\n---\nn\n".into(),
    ));
    let tmp = site_from(&files);
    assert_eq!(
        errors(&tmp),
        [
            "content/names/name.md (item \"x\"): the item is text, not a map, so it has no field `books` for `paginate.from`"
        ]
    );
}

#[test]
fn a_dotted_path_names_where_it_stops() {
    let data = "[ann]\nname = \"Ann\"\nlinks = { books = [\"A1\", \"A2\", \"A3\"] }\n\
        [bob]\nname = \"Bob\"\nlinks = { films = [] }\n\
        [cy]\nname = \"Cy\"\n\
        [dee]\nname = \"Dee\"\nlinks = \"x\"\n\
        [eve]\nname = \"Eve\"\nlinks = { books = \"x\" }\n";
    let file = author_file("", "").replace("item.books", "item.links.books");
    let tmp = site_from(&authors_with(&file, data));
    assert_eq!(
        errors(&tmp),
        [
            "content/authors/author.md (item \"bob\"): the item has no `links.books`, as its `links` has no key `books`, which `paginate.from` names",
            "content/authors/author.md (item \"cy\"): the item has no `links.books`, as it has no field `links`, which `paginate.from` names",
            "content/authors/author.md (item \"dee\"): the item's `links` is text, not a map, so it has no key `books` for `paginate.from`",
            "content/authors/author.md (item \"eve\"): the item's `links.books` is text, but `paginate.from` takes a list (an array, or a map read as its values)",
        ]
    );
    // Ann's list is read down the path.
    let tmp = site_from(&authors_with(
        &file,
        "[ann]\nname = \"Ann\"\nlinks = { books = [\"A1\", \"A2\", \"A3\"] }\n",
    ));
    build(&tmp).unwrap();
    assert!(line(&tmp, "authors/ann/page/2/index.html").contains("<ul>A3,</ul>"));
}

#[test]
fn an_items_list_error_is_reported_beside_its_other_problems() {
    // An item without a slug is marked by where it is, and its list's problem is reported with it.
    let data = "list = [{ name = \"ann\", books = [] }, { books = [] }, { name = \"cy\" }]\n";
    let file = "---\ntitle: A\ngenerate:\n  from: data.authors.list\n  address: /authors/:slug/\n  slug: name\n  title: nope\npaginate:\n  from: item.books\n  size: 2\n---\nBody.\n";
    let tmp = site_from(&authors_with(file, data));
    assert_eq!(
        errors(&tmp),
        [
            "content/authors/author.md (item \"ann\"): the item has no field `nope`, which `generate.title` names",
            "content/authors/author.md (item \"cy\"): the item has no field `books`, which `paginate.from` names",
            "content/authors/author.md (item \"cy\"): the item has no field `nope`, which `generate.title` names",
            "content/authors/author.md: item [1] of `data.authors.list`: it has no field `name`, which `generate.slug` names",
            "content/authors/author.md: item [1] of `data.authors.list`: the item has no field `nope`, which `generate.title` names",
        ]
    );
}

#[test]
fn a_numbered_address_another_page_has_is_a_collision_naming_the_numbered_page() {
    let mut files = authors();
    files.push((
        "content/authors/ann/page/2.md".into(),
        "---\ntitle: Taken\n---\nx\n".into(),
    ));
    let tmp = site_from(&files);
    let errors = errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].contains("content/authors/author.md (item \"ann\", page 2)")
            && errors[0].contains("content/authors/ann/page/2.md"),
        "{errors:#?}"
    );
}

#[test]
fn generate_prev_address_redirects_each_items_numbered_pages() {
    let file = author_file("  prev_address: /people/:slug/\n", "");
    let tmp = site_from(&authors_with(&file, AUTHORS));
    let report = build(&tmp).unwrap();
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
    assert_eq!(
        read(&tmp, "_redirects"),
        "/people/ann/ /authors/ann/ 301\n\
         /people/ann/page/2/ /authors/ann/page/2/ 301\n\
         /people/ann/page/3/ /authors/ann/page/3/ 301\n\
         /people/bob/ /authors/bob/ 301\n\
         /people/cy/ /authors/cy/ 301\n\
         /people/dee/ /authors/dee/ 301\n"
    );
    // Without trailing slashes.
    let file_no_slash = author_file("  prev_address: /people/:slug\n", "")
        .replace("/authors/:slug/", "/authors/:slug");
    let mut files = authors_with(&file_no_slash, AUTHORS);
    files[0].1 = "title = \"T\"\ntrailing_slash = false\n".into();
    let tmp = site_from(&files);
    build(&tmp).unwrap();
    let redirects = read(&tmp, "_redirects");
    assert!(
        redirects.contains("/people/ann/page/2 /authors/ann/page/2 301\n"),
        "{redirects}"
    );
    // Two patterns give both sets.
    let file = author_file("  prev_address: [/people/:slug/, /writers/:slug/]\n", "");
    let tmp = site_from(&authors_with(&file, AUTHORS));
    build(&tmp).unwrap();
    let redirects = read(&tmp, "_redirects");
    for from in ["/people/ann/page/3/", "/writers/ann/page/3/"] {
        assert!(
            redirects.contains(&format!("{from} /authors/ann/page/3/ 301\n")),
            "{redirects}"
        );
    }
}

#[test]
fn a_numbered_redirect_onto_another_page_is_the_redirect_clash() {
    let file = author_file("  prev_address: /people/:slug/\n", "");
    let mut files = authors_with(&file, AUTHORS);
    files.push((
        "content/people/ann/page/2.md".into(),
        "---\ntitle: Taken\n---\nx\n".into(),
    ));
    let tmp = site_from(&files);
    let errors = errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].contains("content/authors/author.md (item \"ann\", page 2)"),
        "{errors:#?}"
    );
}

#[test]
fn a_paginate_address_of_its_own_beside_prev_address_warns_once_for_the_file() {
    let file = author_file(
        "  prev_address: /people/:slug/\n",
        "  address: /authors/:slug/p/:number/\n",
    );
    let tmp = site_from(&authors_with(&file, AUTHORS));
    let report = build(&tmp).unwrap();
    assert_eq!(
        read(&tmp, "_redirects"),
        "/people/ann/ /authors/ann/ 301\n\
         /people/bob/ /authors/bob/ 301\n\
         /people/cy/ /authors/cy/ 301\n\
         /people/dee/ /authors/dee/ 301\n"
    );
    assert_eq!(
        report.warnings,
        [
            "content/authors/author.md has `generate.prev_address` and its own `paginate.address`, so only each item's first page gets a redirect; the numbered pages of 1 item get none"
        ]
    );
    let bob = AUTHORS.replace("books = [\"B1\"]", "books = [\"B1\", \"B2\", \"B3\"]");
    let tmp = site_from(&authors_with(&file, &bob));
    assert_eq!(
        build(&tmp).unwrap().warnings,
        [
            "content/authors/author.md has `generate.prev_address` and its own `paginate.address`, so only each item's first page gets a redirect; the numbered pages of 2 items get none"
        ]
    );
    // With no item split into pages, or no previous address, there is nothing to say.
    let one = "[ann]\nname = \"Ann\"\nbooks = [\"A1\"]\n";
    let tmp = site_from(&authors_with(&file, one));
    assert!(build(&tmp).unwrap().warnings.is_empty());
    let tmp = site_from(&authors_with(
        &author_file("", "  address: /authors/:slug/p/:number/\n"),
        AUTHORS,
    ));
    assert!(build(&tmp).unwrap().warnings.is_empty());
}

#[test]
fn aliases_and_a_files_own_prev_address_stay_errors_on_a_paired_file() {
    let file = author_file("", "").replace(
        "layout: author\n",
        "layout: author\naliases: [/x/]\nprev_address: /y/\n",
    );
    let tmp = site_from(&authors_with(&file, AUTHORS));
    assert_eq!(
        errors(&tmp),
        [
            "content/authors/author.md: `aliases` redirect to the file's own page, which a `generate` file doesn't have",
            "content/authors/author.md: `prev_address` redirects to the file's own page, which a `generate` file doesn't have; set `generate.prev_address` for the pages it makes",
        ]
    );
}

#[test]
fn a_draft_pairing_file_makes_every_page_a_draft() {
    let file = author_file("", "").replace("layout: author\n", "layout: author\ndraft: true\n");
    let tmp = site_from(&authors_with(&file, AUTHORS));
    let report = build(&tmp).unwrap();
    assert_eq!(report.pages_written, 0);
    let report = Site::load(tmp.path())
        .unwrap()
        .build(&BuildOptions {
            drafts: true,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap();
    assert_eq!(report.pages_written, 6);
    assert!(
        tmp.path()
            .join("dist/authors/ann/page/3/index.html")
            .is_file()
    );
}

// ----- `explain` and `mv` -----

#[test]
fn explain_lists_every_page_of_a_paired_file_and_explains_a_numbered_one() {
    let tmp = site_from(&authors());
    let site = Site::load(tmp.path()).unwrap();
    let ex = site.explain("content/authors/author.md").unwrap();
    let made = ex.made.expect("the file's pages");
    let urls: Vec<&str> = made.pages.iter().map(|p| p.url.as_str()).collect();
    assert_eq!(
        urls,
        [
            "/authors/ann/",
            "/authors/ann/page/2/",
            "/authors/ann/page/3/",
            "/authors/bob/",
            "/authors/cy/",
            "/authors/dee/",
        ]
    );
    assert_eq!(made.items, Some(4));
    let ex = site.explain("/authors/ann/page/3/").unwrap();
    assert_eq!(ex.url, "/authors/ann/page/3/");
    let names: Vec<&str> = ex.entries.iter().map(|e| e.name.as_str()).collect();
    for name in ["item", "item_key", "pager"] {
        assert!(names.contains(&name), "no {name} in {names:?}");
    }
    let key = ex.entries.iter().find(|e| e.name == "item_key").unwrap();
    assert_eq!(key.value, "\"ann\"");
}

fn request(from: &str, to: &str) -> MoveRequest {
    MoveRequest {
        from: from.into(),
        to: to.into(),
    }
}

const PAIRED_MOVE: &str = "`content/authors/author.md` pairs `generate` with `paginate`, which `mv` can't move yet; move it by hand, adding its previous address pattern to `generate.prev_address`";

#[test]
fn mv_refuses_a_paired_file_and_a_folder_holding_one() {
    let mut files = authors();
    files.push((
        "content/authors/index.md".into(),
        "---\ntitle: Authors\n---\nAll.\n".into(),
    ));
    let tmp = site_from(&files);
    let site = Site::load(tmp.path()).unwrap();
    for (from, to) in [
        ("content/authors/author.md", "content/people/author.md"),
        ("content/authors", "content/people"),
    ] {
        let plan = plan(&site, &request(from, to));
        let problems: Vec<String> = plan.problems.iter().map(|p| p.to_string()).collect();
        assert_eq!(problems, [PAIRED_MOVE], "{from}");
        assert!(
            matches!(&plan.problems[0], MoveProblem::Paired { file } if file == std::path::Path::new("content/authors/author.md")),
            "{from}"
        );
    }
}

#[test]
fn mv_moves_another_page_of_a_paired_site_as_before() {
    let mut files = authors();
    files.push((
        "content/about.md".into(),
        "---\ntitle: About\n---\n[Ann](/authors/ann/page/2/)\n".into(),
    ));
    files.push((
        "content/index.md".into(),
        "---\ntitle: Home\n---\n[About](about.md)\n".into(),
    ));
    let tmp = site_from(&files);
    let site = Site::load(tmp.path()).unwrap();
    let plan = plan(&site, &request("content/about.md", "content/info.md"));
    assert!(plan.problems.is_empty(), "{:#?}", plan.problems);
    assert_eq!(plan.renames.len(), 1);
    assert!(
        plan.notes
            .iter()
            .all(|n| !n.text.contains("/authors/ann/page/2/")),
        "{:#?}",
        plan.notes
    );
}

#[test]
fn every_page_of_an_item_sees_its_item_and_collection() {
    let mut files = authors();
    files.push((
        "content/authors/index.md".into(),
        "---\ntitle: Authors\n---\nAll.\n".into(),
    ));
    files[3].1 =
        "{{ item.name }}|{{ item_key }}|{{ page.collection }}|{{ pager.number }}\n{{ content }}"
            .into();
    let tmp = site_from(&files);
    build(&tmp).unwrap();
    for (n, rel) in [
        (1, "authors/ann/index.html"),
        (2, "authors/ann/page/2/index.html"),
        (3, "authors/ann/page/3/index.html"),
    ] {
        assert_eq!(line(&tmp, rel), format!("Ann|ann|authors|{n}"));
    }
}

#[test]
fn a_title_an_address_cant_use_points_to_generate_title() {
    let data = "[ann]\nname = \"🦀\"\nbooks = [\"A1\", \"A2\", \"A3\"]\n";
    let file = author_file("", "  address: /authors/:title/p/:number/\n");
    let tmp = site_from(&authors_with(&file, data));
    assert_eq!(
        errors(&tmp),
        [
            "content/authors/author.md: `paginate.address` `/authors/:title/p/:number/` can't be read for item \"ann\": the item's page has the title \"🦀\", which slugifies to nothing, so `:title` has no value (set `generate.title` to a field that gives one)"
        ]
    );
}

#[test]
fn no_redirect_warning_for_items_whose_numbered_pages_the_address_cant_place() {
    // Only Ann has pages 2 onwards, and the address can't place them, so she has none to leave unredirected.
    let file = author_file(
        "  prev_address: /people/:slug/\n",
        "  address: /authors/:year/:slug/page/:number/\n",
    );
    let tmp = site_from(&authors_with(&file, AUTHORS));
    let failure = build(&tmp).expect_err("the address can't be read for Ann");
    assert_eq!(failure.errors.len(), 1, "{:#?}", failure.errors);
    assert!(failure.warnings.is_empty(), "{:#?}", failure.warnings);
    // With Bob given a date-free address too, still none; and one placed item still counts alone.
    let both = "[ann]\nname = \"Ann\"\nbooks = [\"A1\", \"A2\", \"A3\"]\n[bob]\nname = \"Bob\"\nbooks = [\"B1\", \"B2\", \"B3\"]\n";
    let file = author_file(
        "  prev_address: /people/:slug/\n",
        "  address: /authors/:slug/p/:number/\n",
    )
    .replace(
        "/authors/:slug/p/:number/",
        "/authors/:slug/:title/p/:number/",
    );
    let tmp = site_from(&authors_with(&file, &both.replace("\"Bob\"", "\"🦀\"")));
    let failure = build(&tmp).expect_err("the address can't be read for Bob");
    assert_eq!(
        failure.warnings,
        [
            "content/authors/author.md has `generate.prev_address` and its own `paginate.address`, so only each item's first page gets a redirect; the numbered pages of 1 item get none"
        ]
    );
}
