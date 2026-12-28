//! A page's `generate` table: where it may appear, what it may hold, that its file builds no page of its own, and the
//! page it makes for each item of its source.

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::error::{Error, ErrorKind, Item};
use reuben_core::site::{BuildOptions, BuildReport, Failure, InstanceRef, Site};

fn site_of(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

fn build(tmp: &TempDir) -> Result<BuildReport, Failure> {
    build_with(tmp, false)
}

fn build_with(tmp: &TempDir, drafts: bool) -> Result<BuildReport, Failure> {
    Site::load(tmp.path())?.build(&BuildOptions {
        drafts,
        out: tmp.path().join("dist"),
        jobs: None,
    })
}

fn built(tmp: &TempDir) -> BuildReport {
    build(tmp).unwrap_or_else(|f| panic!("{:#?}", f.errors))
}

/// The output file at `rel` under `dist/`.
fn read(tmp: &TempDir, rel: &str) -> String {
    let path = dist(tmp).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn dist(tmp: &TempDir) -> std::path::PathBuf {
    tmp.path().join("dist")
}

/// A Markdown page with `front` as extra front matter lines.
fn fm(front: &str, body: &str) -> String {
    format!("---\ntitle: T\n{front}\n---\n{body}\n")
}

/// A `generate` table over `data.team`, with `address` as its pattern and `more` as extra lines in the table.
fn generator(address: &str, more: &str) -> String {
    fm(
        &format!("generate:\n  from: data.team\n  address: \"{address}\"\n{more}"),
        "member",
    )
}

const TEAM: (&str, &str) = (
    "data/team.toml",
    "[alice]\nname = \"Alice\"\n\n[bob]\nname = \"Bob\"\n",
);

/// The `generate` errors, each as `<path under the site>[ (item "<slug>")]: <message>`.
fn generate_errors(tmp: &TempDir, errors: &[Error]) -> Vec<String> {
    let mut out: Vec<String> = errors
        .iter()
        .filter(|e| matches!(e.kind, ErrorKind::Generate(_)))
        .map(|e| shown(tmp, e))
        .collect();
    out.sort();
    out
}

/// An error as `<path under the site>[ (item "<slug>")]: <message>`.
fn shown(tmp: &TempDir, e: &Error) -> String {
    let path = e.path.strip_prefix(tmp.path()).unwrap_or(&e.path);
    let path = path.to_string_lossy().replace('\\', "/");
    format!("{path}{}: {}", Item::from(&e.instance), e.kind)
}

fn has(errors: &[String], path: &str, words: &str) -> bool {
    errors
        .iter()
        .any(|e| e.starts_with(&format!("{path}: ")) && e.contains(words))
}

#[track_caller]
fn assert_has(errors: &[String], path: &str, words: &str) {
    assert!(
        has(errors, path, words),
        "no error on {path} containing {words:?} in {errors:#?}"
    );
}

// ----- where `generate` may appear -----

#[test]
fn a_dir_toml_cannot_set_generate() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/_dir.toml",
            "[generate]\nfrom = \"data.team\"\naddress = \"/team/:slug/\"\n",
        ),
        ("content/team/a.md", &fm("", "a")),
    ]);
    let errors = generate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/team/_dir.toml", "`generate`");
}

#[test]
fn a_bad_generate_table_is_reported_beside_a_bad_a11y_table() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/member.md",
            &generator("/team/:slug/", "  per: 3\na11y: {disable: 3}"),
        ),
    ]);
    let all: Vec<String> = build(&tmp)
        .unwrap_err()
        .errors
        .iter()
        .map(|e| shown(&tmp, e))
        .collect();
    assert_eq!(all.len(), 2, "{all:#?}");
    assert_has(&all, "content/team/member.md", "`per`");
    assert_has(&all, "content/team/member.md", "a11y");
}

#[test]
fn generate_is_an_error_on_templates_index_files_and_404() {
    let tmp = site_of(&[
        TEAM,
        ("content/index.md", &generator("/team/:slug/", "")),
        ("content/team/index.md", &generator("/team/:slug/", "")),
        ("content/404.md", &generator("/team/:slug/", "")),
        ("content/feed.xml", &generator("/team/:slug/", "")),
        ("content/team/list.html", &generator("/team/:slug/", "")),
        ("static/card.html", &generator("/team/:slug/", "")),
    ]);
    let errors = generate_errors(&tmp, &build(&tmp).unwrap_err());
    for path in ["content/index.md", "content/team/index.md"] {
        assert_has(&errors, path, "`index.md`");
    }
    assert_has(&errors, "content/404.md", "`404.md`");
    for path in [
        "content/feed.xml",
        "content/team/list.html",
        "static/card.html",
    ] {
        assert_has(&errors, path, "Markdown pages only");
    }
    assert_eq!(errors.len(), 6, "{errors:#?}");
}

#[test]
fn a_generate_file_cannot_set_its_own_address_slug_aliases_or_prev_address() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/member.md",
            &fm(
                "address: /team/\nslug: member\naliases: [/people/]\nprev_address: /crew/:slug/\ngenerate:\n  from: data.team\n  address: /team/:slug/",
                "member",
            ),
        ),
    ]);
    let errors = generate_errors(&tmp, &build(&tmp).unwrap_err());
    for field in ["`address`", "`slug`", "`aliases`", "`prev_address`"] {
        assert!(
            errors
                .iter()
                .any(|e| e.starts_with("content/team/member.md: ")
                    && e.contains(&format!("{field} "))),
            "no error naming {field}: {errors:#?}"
        );
    }
    assert_eq!(errors.len(), 4, "{errors:#?}");
}

#[test]
fn generate_address_must_parse_and_vary_by_item_without_categories() {
    let tmp = site_of(&[
        TEAM,
        ("content/team/relative.md", &generator("team/:slug/", "")),
        ("content/team/unknown.md", &generator("/team/:nope/", "")),
        ("content/team/fixed.md", &generator("/team/:section/", "")),
        (
            "content/team/categories.md",
            &generator("/team/:categories/:slug/", ""),
        ),
    ]);
    let errors = generate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/team/relative.md", "must start with `/`");
    assert_has(&errors, "content/team/unknown.md", "`:nope`");
    assert_has(&errors, "content/team/fixed.md", "`:slug`, `:title`");
    assert_has(&errors, "content/team/categories.md", "`:categories`");
    assert_eq!(errors.len(), 4, "{errors:#?}");
}

#[test]
fn generate_prev_address_takes_a_pattern_or_a_list_of_them() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/one.md",
            &generator("/team/:slug/", "  prev_address: /crew/:slug/\n"),
        ),
        (
            "content/team/list.md",
            &generator(
                "/people/:slug/",
                "  prev_address: [/crew/:slug/, /staff/:slug.html]\n",
            ),
        ),
        (
            "content/team/bad-one.md",
            &generator("/a/:slug/", "  prev_address: crew/:slug/\n"),
        ),
        (
            "content/team/bad-list.md",
            &generator("/b/:slug/", "  prev_address: [/crew/:slug/, /x/:nope/]\n"),
        ),
    ]);
    let errors = generate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/team/bad-one.md", "must start with `/`");
    assert_has(&errors, "content/team/bad-list.md", "`:nope`");
    assert_eq!(errors.len(), 2, "{errors:#?}");
}

#[test]
fn a_generate_table_must_have_the_known_keys_and_a_known_source() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/extra.md",
            &generator("/team/:slug/", "  paginate: 3\n"),
        ),
        (
            "content/team/no-address.md",
            &fm("generate:\n  from: data.team", "x"),
        ),
        (
            "content/team/expression.md",
            &fm(
                "generate:\n  from: data.team.filter(|m| m.active)\n  address: /x/:slug/",
                "x",
            ),
        ),
        (
            "content/team/other.md",
            &fm("generate:\n  from: site.team\n  address: /y/:slug/", "x"),
        ),
        (
            "content/team/bare.md",
            &fm("generate:\n  from: data\n  address: /z/:slug/", "x"),
        ),
        (
            "content/team/collection.md",
            &fm(
                "generate:\n  from: collections.team\n  address: /c/:slug/",
                "x",
            ),
        ),
        (
            "content/team/nested.md",
            &fm(
                "generate:\n  from: data.shop.products\n  address: /n/:slug/",
                "x",
            ),
        ),
    ]);
    let errors = generate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/team/extra.md", "`paginate`");
    assert_has(&errors, "content/team/no-address.md", "`address`");
    for path in [
        "content/team/expression.md",
        "content/team/other.md",
        "content/team/bare.md",
    ] {
        assert_has(&errors, path, "`data.<key>[.<key>…]`");
        assert_has(&errors, path, "`collections.<name>`");
    }
    // Well formed, so they are read, and name nothing in this site.
    assert_has(
        &errors,
        "content/team/collection.md",
        "no collection `team`",
    );
    assert_has(&errors, "content/team/nested.md", "no `data.shop.products`");
    assert_eq!(errors.len(), 7, "{errors:#?}");
}

#[test]
fn a_0_7_generate_field_is_now_an_error_naming_it() {
    let tmp = site_of(&[("content/a.md", &fm("generate: true", "a"))]);
    let errors = generate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/a.md", "`generate`");
    assert_eq!(errors.len(), 1, "{errors:#?}");
}

#[test]
fn a_generate_error_is_reported_beside_a_front_matter_error() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/member.md",
            "---\ngenerate:\n  from: data.team\n  address: /team/\n---\nmember\n",
        ),
    ]);
    let failure = build(&tmp).unwrap_err();
    let errors: Vec<String> = failure.errors.iter().map(|e| shown(&tmp, e)).collect();
    assert_has(&errors, "content/team/member.md", "front matter: ");
    assert_has(
        &errors,
        "content/team/member.md",
        "`generate.address` `/team/`",
    );
    assert_eq!(errors.len(), 2, "{errors:#?}");
}

#[test]
fn a_generate_address_is_checked_even_when_the_table_fails_to_type() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/member.md",
            &generator("/team/", "  paginate: 3\n"),
        ),
    ]);
    let errors = generate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/team/member.md", "`paginate`");
    assert_has(
        &errors,
        "content/team/member.md",
        "`generate.address` `/team/`",
    );
    assert_eq!(errors.len(), 2, "{errors:#?}");
}

#[test]
fn a_generate_prev_address_is_checked_even_when_the_table_fails_to_type() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/one.md",
            &generator("/a/:slug/", "  prev_address: crew/:slug/\n  paginate: 3\n"),
        ),
        (
            "content/team/list.md",
            &generator(
                "/b/:slug/",
                "  prev_address: [/crew/:slug/, /x/:nope/]\n  paginate: 3\n",
            ),
        ),
    ]);
    let errors = generate_errors(&tmp, &build(&tmp).unwrap_err());
    for file in ["content/team/one.md", "content/team/list.md"] {
        assert_has(&errors, file, "`paginate`");
    }
    assert_has(&errors, "content/team/one.md", "must start with `/`");
    assert_has(&errors, "content/team/list.md", "`:nope`");
    assert_eq!(errors.len(), 4, "{errors:#?}");
}

#[test]
fn every_generate_error_in_a_site_is_reported_in_one_run() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/people/_dir.toml",
            "[generate]\nfrom = \"data.team\"\naddress = \"/p/:slug/\"\n",
        ),
        ("content/people/a.md", &fm("", "a")),
        ("content/404.md", &generator("/team/:slug/", "")),
        ("content/team/index.md", &generator("/team/:slug/", "")),
        ("content/feed.xml", &generator("/team/:slug/", "")),
        (
            "content/team/own.md",
            &fm(
                "address: /own/\ngenerate:\n  from: data.team\n  address: /own/:slug/",
                "x",
            ),
        ),
        ("content/team/fixed.md", &generator("/fixed/", "")),
        (
            "content/team/categories.md",
            &generator("/c/:categories/:slug/", ""),
        ),
        ("content/team/unparsed.md", &generator("/u/:nope/", "")),
        (
            "content/team/prev.md",
            &generator("/v/:slug/", "  prev_address: v/:slug/\n"),
        ),
        ("content/team/source.md", &fm("generate: true", "x")),
        ("static/card.html", &generator("/card/:slug/", "")),
        (
            "content/team/own-slug.md",
            &fm(
                "slug: x\ngenerate:\n  from: data.team\n  address: /s/:slug/",
                "x",
            ),
        ),
        (
            "content/team/own-aliases.md",
            &fm(
                "aliases: [/a/]\ngenerate:\n  from: data.team\n  address: /a/:slug/",
                "x",
            ),
        ),
        (
            "content/team/extra.md",
            &generator("/e/:slug/", "  paginate: 3\n"),
        ),
        (
            "content/team/bad-from.md",
            &fm(
                "generate:\n  from: data.team member\n  address: /f/:slug/",
                "x",
            ),
        ),
    ]);
    let errors = generate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "static/card.html", "Markdown pages only");
    assert_has(&errors, "content/team/own-slug.md", "`slug`");
    assert_has(&errors, "content/team/own-aliases.md", "`aliases`");
    assert_has(&errors, "content/team/extra.md", "`paginate`");
    assert_has(
        &errors,
        "content/team/bad-from.md",
        "letters, digits, `_` and `-`",
    );
    for path in [
        "content/people/_dir.toml",
        "content/404.md",
        "content/team/index.md",
        "content/feed.xml",
        "content/team/own.md",
        "content/team/fixed.md",
        "content/team/categories.md",
        "content/team/unparsed.md",
        "content/team/prev.md",
        "content/team/source.md",
    ] {
        assert!(
            errors.iter().any(|e| e.starts_with(&format!("{path}: "))),
            "no error on {path}: {errors:#?}"
        );
    }
    assert_eq!(errors.len(), 15, "{errors:#?}");
}

// ----- a generate file builds no page of its own -----

#[test]
fn a_generate_file_builds_no_page_and_joins_no_collection() {
    let files = |member: &str| {
        vec![
            TEAM,
            (
                "content/index.md",
                "---\ntitle: Home\n---\npages:{{ collections.team.pages.len() }}\n",
            ),
            ("content/team/carol.md", "---\ntitle: Carol\n---\ncarol\n"),
            ("content/team/member.md", member),
        ]
        .into_iter()
        .map(|(p, t)| (p.to_string(), t.to_string()))
        .collect::<Vec<_>>()
    };
    let plain = fm("", "member");
    let with = |member: &str| {
        let files = files(member);
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(p, t)| (p.as_str(), t.as_str()))
            .collect();
        let tmp = site_of(&files);
        let report = build(&tmp).unwrap_or_else(|f| panic!("{:#?}", f.errors));
        (tmp, report)
    };
    let (plain_tmp, plain_report) = with(&plain);
    let home = std::fs::read_to_string(dist(&plain_tmp).join("index.html")).unwrap();
    assert!(home.contains("pages:2"), "{home}");
    let (tmp, report) = with(&generator("/team/:slug/", "  title: name\n"));
    // The file's own page is gone, and one is made for each of the two items.
    assert_eq!(report.pages_written, plain_report.pages_written + 1);
    assert!(!dist(&tmp).join("team/member").exists());
    assert!(dist(&tmp).join("team/alice/index.html").exists());
    let home = std::fs::read_to_string(dist(&tmp).join("index.html")).unwrap();
    assert!(
        home.contains("pages:1"),
        "the generator is in the collection: {home}"
    );
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
}

#[test]
fn two_generate_files_in_one_folder_do_not_collide() {
    let tmp = site_of(&[
        TEAM,
        ("content/index.md", &fm("", "home")),
        ("content/team/member.md", &generator("/team/:slug/", "")),
        ("content/team/card.md", &generator("/cards/:slug/", "")),
    ]);
    let report = build(&tmp).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    assert_eq!(report.pages_written, 5);
}

#[test]
fn an_inherited_address_or_prev_address_does_not_apply_to_a_generate_file() {
    // Applied, the folder's address would put both files at one address, and its previous address would redirect
    // to both.
    let tmp = site_of(&[
        TEAM,
        ("content/index.md", &fm("", "home")),
        (
            "content/team/_dir.toml",
            "address = \"/team/\"\nprev_address = \"/crew/\"\n",
        ),
        ("content/team/member.md", &generator("/team/:slug/", "")),
        ("content/team/card.md", &generator("/cards/:slug/", "")),
    ]);
    let report = build(&tmp).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    assert_eq!(report.pages_written, 5);
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
    assert!(!dist(&tmp).join("crew").exists());
    assert!(dist(&tmp).join("team/alice/index.html").exists());
    assert!(dist(&tmp).join("cards/bob/index.html").exists());
    // Nor is it carried into the pages made from the file.
    let site = Site::load(tmp.path()).unwrap();
    for page in site
        .pages
        .iter()
        .filter(|p| p.source.ends_with("member.md"))
    {
        assert_eq!(page.front_matter.address, None, "{}", page.route.url);
    }
}

#[test]
fn a_date_prefixed_generate_file_gets_no_dated_warning() {
    let tmp = site_of(&[
        TEAM,
        ("content/index.md", &fm("", "home")),
        (
            "content/team/2024-05-01-member.md",
            &generator("/team/:slug/", ""),
        ),
    ]);
    let report = build(&tmp).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
}

#[test]
fn a_source_link_to_a_generate_file_says_it_makes_pages() {
    for member in [
        generator("/team/:slug/", ""),
        // A file that fails to load as a generator is no page either.
        fm(
            "address: /team/\ngenerate:\n  from: data.team\n  address: /team/:slug/",
            "x",
        ),
    ] {
        let tmp = site_of(&[
            TEAM,
            ("content/index.md", &fm("", "[member](@/team/member.md)")),
            ("content/team/member.md", &member),
        ]);
        let failure = build(&tmp).unwrap_err();
        assert!(
            failure
                .errors
                .iter()
                .any(|e| e.path.ends_with("content/index.md")
                    && matches!(e.kind, ErrorKind::Link { .. })
                    && e.kind.to_string().contains(
                        "`team/member.md`, which makes pages but has no page of its own"
                    )),
            "{:#?}",
            failure.errors
        );
    }
}

// ----- the pages a generate file makes -----

/// A body that shows what a page sees of itself.
const SHOW: &str =
    "title={{ page.title }}|slug={{ page.slug }}|url={{ page.url }}|date={{ page.date }}";

/// A `generate` table over `from`, with `address` as its pattern, `more` as extra lines in the table and a body that
/// shows the page.
fn generator_over(from: &str, address: &str, more: &str) -> String {
    fm(
        &format!("generate:\n  from: {from}\n  address: \"{address}\"\n{more}"),
        SHOW,
    )
}

#[test]
fn a_data_map_makes_one_page_per_entry() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/member.md",
            &generator_over("data.team", "/team/:slug/", "  title: name\n"),
        ),
    ]);
    let report = built(&tmp);
    assert_eq!(report.pages_written, 2);
    let alice = read(&tmp, "team/alice/index.html");
    assert!(
        alice.contains("title=Alice|slug=alice|url=/team/alice/"),
        "{alice}"
    );
    let bob = read(&tmp, "team/bob/index.html");
    assert!(bob.contains("title=Bob|slug=bob|url=/team/bob/"), "{bob}");
}

#[test]
fn the_pages_of_a_generate_file_follow_it_in_slug_order() {
    let tmp = site_of(&[
        (
            "data/team.json",
            r#"[{"id": "zed"}, {"id": "amy"}, {"id": "mo"}]"#,
        ),
        ("content/a.md", &fm("", "a")),
        (
            "content/team/member.md",
            &generator_over("data.team", "/team/:slug/", "  slug: id\n"),
        ),
        ("content/team/zz.md", &fm("", "zz")),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
    let order: Vec<String> = site
        .pages
        .iter()
        .map(|p| {
            let rel = p.rel.to_string_lossy().replace('\\', "/");
            format!("{rel}{}", Item(p.key().instance))
        })
        .collect();
    assert_eq!(
        order,
        [
            "a.md",
            "team/member.md",
            "team/member.md (item \"amy\")",
            "team/member.md (item \"mo\")",
            "team/member.md (item \"zed\")",
            "team/zz.md",
        ]
    );
}

#[test]
fn an_array_of_maps_takes_its_slug_from_the_named_field() {
    let tmp = site_of(&[
        (
            "data/team.json",
            r#"[{"id": "alice", "name": "Alice"}, {"id": 7, "name": "Seven"}]"#,
        ),
        (
            "content/team/member.md",
            &generator_over("data.team", "/team/:slug/", "  slug: id\n  title: name\n"),
        ),
    ]);
    built(&tmp);
    assert!(read(&tmp, "team/alice/index.html").contains("title=Alice|slug=alice"));
    assert!(read(&tmp, "team/7/index.html").contains("title=Seven|slug=7"));
}

#[test]
fn an_array_of_text_makes_a_page_per_string() {
    let tmp = site_of(&[
        ("data/tags.json", r#"["rust", "web", 3]"#),
        (
            "content/tags/tag.md",
            &generator_over("data.tags", "/tags/:slug/", ""),
        ),
    ]);
    built(&tmp);
    for slug in ["rust", "web", "3"] {
        let page = read(&tmp, &format!("tags/{slug}/index.html"));
        // Without `generate.title`, every page has the file's own title.
        assert!(page.contains(&format!("title=T|slug={slug}|")), "{page}");
    }
}

#[test]
fn a_nested_data_path_is_walked_key_by_key() {
    let tmp = site_of(&[
        (
            "data/shop/products.json",
            r#"{"mug": {"name": "Mug"}, "cap": {"name": "Cap"}}"#,
        ),
        (
            "content/shop/product.md",
            &generator_over("data.shop.products", "/shop/:slug/", "  title: name\n"),
        ),
    ]);
    built(&tmp);
    assert!(read(&tmp, "shop/mug/index.html").contains("title=Mug"));
    assert!(read(&tmp, "shop/cap/index.html").contains("title=Cap"));
}

/// A blog of two posts and a draft, and a file making a card per post.
fn blog_cards() -> TempDir {
    site_of(&[
        ("content/blog/first.md", "---\ntitle: First\n---\nfirst\n"),
        (
            "content/blog/second.md",
            "---\ntitle: Second\nslug: two\n---\nsecond\n",
        ),
        (
            "content/blog/third.md",
            "---\ntitle: Third\ndraft: true\n---\nthird\n",
        ),
        (
            "content/cards/card.md",
            &generator_over("collections.blog", "/cards/:slug/", "  title: title\n"),
        ),
    ])
}

#[test]
fn a_collection_makes_one_page_per_member_by_its_slug() {
    let tmp = blog_cards();
    let report = built(&tmp);
    assert_eq!(report.pages_written, 4);
    assert!(read(&tmp, "cards/first/index.html").contains("title=First|slug=first"));
    assert!(read(&tmp, "cards/two/index.html").contains("title=Second|slug=two"));
    assert!(!dist(&tmp).join("cards/third").exists());
}

#[test]
fn a_draft_members_page_is_built_only_with_drafts() {
    let tmp = blog_cards();
    let report = build_with(&tmp, true).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    assert_eq!(report.pages_written, 6);
    assert!(read(&tmp, "cards/third/index.html").contains("title=Third|slug=third"));
}

#[test]
fn a_draft_generate_file_makes_pages_only_with_drafts() {
    let tmp = site_of(&[
        TEAM,
        ("content/index.md", &fm("", "home")),
        (
            "content/team/member.md",
            &fm(
                "draft: true\ngenerate:\n  from: data.team\n  address: /team/:slug/",
                "m",
            ),
        ),
    ]);
    let report = built(&tmp);
    assert_eq!(report.pages_written, 1);
    assert!(!dist(&tmp).join("team").exists());
    let report = build_with(&tmp, true).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    assert_eq!(report.pages_written, 3);
    assert!(dist(&tmp).join("team/alice/index.html").exists());
}

#[test]
fn title_and_date_come_from_the_named_fields() {
    let tmp = site_of(&[
        (
            "data/releases.toml",
            "[v1]\nname = \"First Release\"\nreleased = 2024-05-01\n\n[v2]\nname = \"Second\"\nreleased = \"2025-11-30T10:00:00Z\"\n",
        ),
        (
            "content/releases/release.md",
            &generator_over(
                "data.releases",
                "/r/:year/:month/:day/:title/",
                "  title: name\n  date: released\n",
            ),
        ),
    ]);
    built(&tmp);
    let first = read(&tmp, "r/2024/05/01/first-release/index.html");
    assert!(first.contains("title=First Release|slug=v1|"), "{first}");
    assert!(first.contains("date=2024-05-01"), "{first}");
    let second = read(&tmp, "r/2025/11/30/second/index.html");
    assert!(second.contains("date=2025-11-30T10:00:00Z"), "{second}");
}

#[test]
fn the_files_own_date_and_its_date_prefix_are_the_fallback_date() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/news/2023-02-03-member.md",
            &generator_over("data.team", "/n/:year/:filename/:slug/", ""),
        ),
        (
            "content/news/dated.md",
            &fm(
                "date: 2022-01-01\ngenerate:\n  from: data.team\n  address: /d/:year/:slug/",
                SHOW,
            ),
        ),
    ]);
    built(&tmp);
    let page = read(&tmp, "n/2023/member/alice/index.html");
    assert!(page.contains("date=2023-02-03"), "{page}");
    assert!(dist(&tmp).join("d/2022/bob/index.html").exists());
}

#[test]
fn the_address_ending_decides_the_form_whatever_trailing_slash_says() {
    let tmp = site_of(&[
        TEAM,
        ("reuben.toml", "title = \"S\"\ntrailing_slash = false\n"),
        (
            "content/team/member.md",
            &generator_over("data.team", "/team/:slug", ""),
        ),
        (
            "content/team/card.md",
            &generator_over("data.team", "/cards/:slug.html", ""),
        ),
        (
            "content/team/dir.md",
            &generator_over("data.team", "/dirs/:slug/", ""),
        ),
    ]);
    built(&tmp);
    assert!(read(&tmp, "team/alice.html").contains("url=/team/alice|"));
    assert!(read(&tmp, "cards/bob.html").contains("url=/cards/bob.html|"));
    assert!(read(&tmp, "dirs/bob/index.html").contains("url=/dirs/bob/|"));
}

#[test]
fn generated_pages_join_no_collection() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/index.md",
            "---\ntitle: Home\n---\nteam:{{ collections.team.pages.len() }}\n",
        ),
        ("content/team/carol.md", "---\ntitle: Carol\n---\ncarol\n"),
        (
            "content/team/member.md",
            &fm(
                "generate:\n  from: data.team\n  address: /team/:slug/",
                "in:{{ page.collections.len() }}",
            ),
        ),
    ]);
    built(&tmp);
    assert!(read(&tmp, "index.html").contains("team:1"));
    assert!(read(&tmp, "team/alice/index.html").contains("in:0"));
}

#[test]
fn a_failed_data_script_reports_only_its_own_error() {
    let tmp = site_of(&[
        ("data/team.rhai", "throw \"no team today\";"),
        (
            "content/team/member.md",
            &generator_over("data.team", "/team/:slug/", ""),
        ),
        (
            "content/team/nested.md",
            &generator_over("data.team.lead", "/lead/:slug/", ""),
        ),
    ]);
    let failure = build(&tmp).unwrap_err();
    let errors: Vec<String> = failure.errors.iter().map(|e| shown(&tmp, e)).collect();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(errors[0].starts_with("data/team.rhai: "), "{errors:#?}");
}

#[test]
fn two_items_on_one_file_are_a_collision_naming_each_item() {
    let tmp = site_of(&[
        (
            "data/dup.toml",
            "[a]\nname = \"Same\"\n\n[b]\nname = \"Same\"\n\n[c]\nname = \"Mine\"\n",
        ),
        (
            "content/s/member.md",
            &generator_over("data.dup", "/s/:title/", "  title: name\n"),
        ),
        (
            "content/s/mine.md",
            &fm("address: /s/mine/", "hand-written"),
        ),
    ]);
    let failure = build(&tmp).unwrap_err();
    let errors: Vec<String> = failure
        .errors
        .iter()
        .filter(|e| matches!(e.kind, ErrorKind::OutputCollision { .. }))
        .map(|e| shown(&tmp, e).replace(&*tmp.path().to_string_lossy(), ""))
        .collect();
    assert_eq!(errors.len(), 2, "{errors:#?}");
    let between_items = errors
        .iter()
        .find(|e| e.starts_with("content/s/member.md (item \"a\"): "))
        .unwrap_or_else(|| panic!("{errors:#?}"));
    assert!(
        between_items.contains("member.md (item \"b\")"),
        "{between_items}"
    );
    let with_a_page = errors
        .iter()
        .find(|e| e.starts_with("content/s/member.md (item \"c\"): "))
        .unwrap_or_else(|| panic!("{errors:#?}"));
    assert!(with_a_page.contains("mine.md"), "{with_a_page}");
}

#[test]
fn a_redirect_over_a_generated_page_names_its_item() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/member.md",
            &generator_over("data.team", "/team/:slug/", ""),
        ),
        ("content/about.md", &fm("aliases: [/team/bob/]", "about")),
    ]);
    let failure = build(&tmp).unwrap_err();
    let over: Vec<&ErrorKind> = failure
        .errors
        .iter()
        .map(|e| &e.kind)
        .filter(|k| matches!(k, ErrorKind::RedirectOverPage { .. }))
        .collect();
    let [ErrorKind::RedirectOverPage { page, .. }] = over.as_slice() else {
        panic!("{:#?}", failure.errors);
    };
    assert!(page.source.ends_with("content/team/member.md"), "{page:?}");
    assert_eq!(page.borrowed().instance, Some(InstanceRef::Item("bob")));
}

#[test]
fn every_item_and_source_error_in_a_site_is_reported_in_one_run() {
    let tmp = site_of(&[
        TEAM,
        ("data/meta.toml", "name = \"Site\"\n"),
        ("data/people.json", r#"[{"name": "Ann"}, {"name": "Ben"}]"#),
        ("data/tags.json", r#"["ok", "a/b", "", true]"#),
        (
            "data/crew.toml",
            "[ann]\nname = \"Ann\"\n\n[ben]\n\n[cat]\nname = true\n",
        ),
        (
            "data/rel.toml",
            "[a]\nother = 1\n\n[b]\nreleased = 5\n\n[c]\nreleased = \"May 1\"\n\n[d]\nreleased = 2024-01-02\n",
        ),
        ("content/blog/post.md", &fm("", "post")),
        (
            "content/e/missing.md",
            &generator_over("data.nope", "/m/:slug/", ""),
        ),
        (
            "content/e/scalar.md",
            &generator_over("data.meta.name", "/sc/:slug/", ""),
        ),
        (
            "content/e/through.md",
            &generator_over("data.meta.name.first", "/th/:slug/", ""),
        ),
        (
            "content/e/unknown.md",
            &generator_over("collections.nope", "/u/:slug/", ""),
        ),
        (
            "content/e/noslug.md",
            &generator_over("data.people", "/p/:slug/", ""),
        ),
        (
            "content/e/badslug.md",
            &generator_over("data.tags", "/t/:slug/", ""),
        ),
        (
            "content/e/titles.md",
            &generator_over("data.crew", "/c/:slug/", "  title: name\n"),
        ),
        (
            "content/e/dates.md",
            &generator_over("data.rel", "/d/:year/:slug/", "  date: released\n"),
        ),
        (
            "content/e/nodate.md",
            &generator_over("data.team", "/x/:year/:slug/", ""),
        ),
        (
            "content/e/fixed.md",
            &generator_over("data.team", "/fixed/", ""),
        ),
        (
            "data/dup.toml",
            "[a]\nname = \"Same\"\n\n[b]\nname = \"Same\"\n",
        ),
        (
            "content/e/clash.md",
            &generator_over("data.dup", "/s/:title/", "  title: name\n"),
        ),
    ]);
    let failure = build(&tmp).unwrap_err();
    let errors = generate_errors(&tmp, &failure.errors);
    assert_has(&errors, "content/e/missing.md", "`data.nope`");
    assert_has(&errors, "content/e/scalar.md", "not an array or a map");
    assert_has(&errors, "content/e/through.md", "`data.meta.name`");
    assert_has(&errors, "content/e/unknown.md", "`blog`");
    assert_has(&errors, "content/e/noslug.md", "`generate.slug`");
    assert_has(&errors, "content/e/noslug.md", "[1]");
    assert_has(&errors, "content/e/badslug.md", "`/`");
    assert_has(&errors, "content/e/badslug.md", "empty");
    assert_has(&errors, "content/e/badslug.md", "[3]");
    assert_has(&errors, "content/e/titles.md (item \"ben\")", "`name`");
    assert_has(&errors, "content/e/titles.md (item \"cat\")", "`name`");
    assert_has(&errors, "content/e/dates.md (item \"a\")", "`released`");
    assert_has(&errors, "content/e/dates.md (item \"b\")", "`released`");
    assert_has(&errors, "content/e/dates.md (item \"c\")", "May 1");
    assert_has(&errors, "content/e/nodate.md (item \"alice\")", "date");
    assert_has(&errors, "content/e/nodate.md (item \"bob\")", "date");
    assert_has(&errors, "content/e/fixed.md", ":slug");
    assert_eq!(errors.len(), 17, "{errors:#?}");
    let collisions: Vec<String> = failure
        .errors
        .iter()
        .filter(|e| matches!(e.kind, ErrorKind::OutputCollision { .. }))
        .map(|e| shown(&tmp, e))
        .collect();
    assert_eq!(collisions.len(), 1, "{collisions:#?}");
    assert!(
        collisions[0].starts_with("content/e/clash.md (item \"a\"): "),
        "{collisions:#?}"
    );
}

// ----- what a generated page sees -----

/// A team of two with roles, and `content/team/member.md` making a page for each, with `front` as extra front matter
/// lines, `body` as its body, and `files` added.
fn team_site(front: &str, body: &str, files: &[(&str, &str)]) -> TempDir {
    let member = fm(
        &format!("generate:\n  from: data.team\n  address: /team/:slug/\n  title: name\n{front}"),
        body,
    );
    let team = (
        "data/team.toml",
        "[alice]\nname = \"Alice\"\nrole = \"Editor\"\n\n[bob]\nname = \"Bob\"\nrole = \"Painter\"\n",
    );
    let all: Vec<(&str, &str)> = [team, ("content/team/member.md", member.as_str())]
        .into_iter()
        .chain(files.iter().copied())
        .collect();
    site_of(&all)
}

#[test]
fn blocks_scripts_and_the_layout_see_the_item_and_its_key() {
    let tmp = team_site(
        "layout: member",
        "block={{ item.role }}/{{ item_key }}/{{ page.title }}/{{ role() }}/{{ who() }}/{{ upper }}",
        &[
            ("content/team/_dir.toml", "scripts = [\"team.rhai\"]\n"),
            (
                "content/team/team.rhai",
                "const WHO = item.name;\nfn who() { global::WHO }\n",
            ),
            (
                "content/team/member.rhai",
                "const ROLE = item.role;\nfn role() { global::ROLE }\nlet upper = item.role.to_upper();\n",
            ),
            (
                "layouts/member.html",
                "layout={{ item.role }}/{{ item_key }}/{{ page.title }}/{{ role() }}/{{ who() }} {{ content }}",
            ),
        ],
    );
    built(&tmp);
    let alice = read(&tmp, "team/alice/index.html");
    assert!(
        alice.contains("layout=Editor/alice/Alice/Editor/Alice "),
        "{alice}"
    );
    assert!(
        alice.contains("block=Editor/alice/Alice/Editor/Alice/EDITOR"),
        "{alice}"
    );
    let bob = read(&tmp, "team/bob/index.html");
    assert!(bob.contains("layout=Painter/bob/Bob/Painter/Bob "), "{bob}");
    assert!(
        bob.contains("block=Painter/bob/Bob/Painter/Bob/PAINTER"),
        "{bob}"
    );
}

/// The site's script errors, each as `<path under the site>: <message> [<pages that ran into it>]`.
fn script_errors(tmp: &TempDir, errors: &[Error]) -> Vec<String> {
    errors
        .iter()
        .filter_map(|e| match &e.kind {
            ErrorKind::Script(script) => {
                let pages: Vec<String> = script
                    .pages
                    .iter()
                    .map(|p| {
                        let path = p.source.strip_prefix(tmp.path()).unwrap_or(&p.source);
                        format!("{}{}", path.display(), Item::from(&p.instance))
                    })
                    .collect();
                Some(format!("{} [{}]", shown(tmp, e), pages.join(", ")))
            }
            _ => None,
        })
        .collect()
}

/// A team of two where only alice has a role.
const TEAM_ROLE_FOR_ALICE: (&str, &str) = (
    "data/team.toml",
    "[alice]\nname = \"Alice\"\nrole = \"Editor\"\n\n[bob]\nname = \"Bob\"\n",
);

#[test]
fn a_block_error_on_one_generated_page_names_its_item() {
    let tmp = site_of(&[
        TEAM_ROLE_FOR_ALICE,
        (
            "content/team/member.md",
            &fm(
                "generate:\n  from: data.team\n  address: /team/:slug/",
                "{{ item.role.to_upper() }}",
            ),
        ),
    ]);
    let failure = build(&tmp).unwrap_err();
    let errors = script_errors(&tmp, &failure.errors);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].starts_with("content/team/member.md: ")
            && errors[0].ends_with(" [content/team/member.md (item \"bob\")]"),
        "{errors:#?}"
    );
}

#[test]
fn a_sidecar_error_on_one_generated_page_names_its_item() {
    let tmp = site_of(&[
        TEAM_ROLE_FOR_ALICE,
        ("content/team/member.md", &generator("/team/:slug/", "")),
        (
            "content/team/member.rhai",
            "let upper = item.role.to_upper();\n",
        ),
    ]);
    let failure = build(&tmp).unwrap_err();
    let errors = script_errors(&tmp, &failure.errors);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].starts_with("content/team/member.rhai: ")
            && errors[0].ends_with(" [content/team/member.md (item \"bob\")]"),
        "{errors:#?}"
    );
}

#[test]
fn a_block_error_on_every_generated_page_is_one_error_naming_each_item() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/member.md",
            &fm(
                "generate:\n  from: data.team\n  address: /team/:slug/",
                "{{ item.role.to_upper() }}",
            ),
        ),
    ]);
    let failure = build(&tmp).unwrap_err();
    let errors = script_errors(&tmp, &failure.errors);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].ends_with(
            " [content/team/member.md (item \"alice\"), content/team/member.md (item \"bob\")]"
        ),
        "{errors:#?}"
    );
}

#[test]
fn an_include_sees_the_item_only_when_it_is_passed() {
    let tmp = team_site(
        "",
        "{{ include(\"card.md\", #{ person: item }) }}",
        &[("includes/card.md", "card={{ include.person.role }}\n")],
    );
    built(&tmp);
    assert!(read(&tmp, "team/alice/index.html").contains("card=Editor"));
    assert!(read(&tmp, "team/bob/index.html").contains("card=Painter"));

    let tmp = team_site(
        "",
        "{{ include(\"peek.md\") }}",
        &[("includes/peek.md", "{{ item.role }}\n")],
    );
    let failure = build(&tmp).unwrap_err();
    let errors: Vec<String> = failure.errors.iter().map(|e| shown(&tmp, e)).collect();
    assert!(
        errors
            .iter()
            .any(|e| e.starts_with("includes/peek.md: ") && e.contains("Variable not found: item")),
        "{errors:#?}"
    );
}

#[test]
fn an_array_item_is_its_value_and_its_key_is_its_index() {
    let tmp = site_of(&[
        ("data/tags.json", r#"["rust", "web"]"#),
        (
            "content/tags/tag.md",
            &fm(
                "generate:\n  from: data.tags\n  address: /tags/:slug/",
                "[{{ item }}:{{ item_key }}:{{ type_of(item_key) }}]",
            ),
        ),
    ]);
    built(&tmp);
    assert!(read(&tmp, "tags/rust/index.html").contains("[rust:0:i64]"));
    assert!(read(&tmp, "tags/web/index.html").contains("[web:1:i64]"));
}

#[test]
fn a_collection_item_is_the_members_item_and_its_key_is_its_path() {
    let tmp = site_of(&[
        (
            "content/blog/first.md",
            "---\ntitle: First\ntopic: rust\n---\nThe first post.\n",
        ),
        (
            "content/blog/second.md",
            "---\ntitle: Second\ndescription: Two.\ntopic: web\n---\nsecond\n",
        ),
        (
            "content/cards/card.md",
            &fm(
                "generate:\n  from: collections.blog\n  address: /cards/:slug/",
                "[{{ item.title }}|{{ item.topic }}|{{ item.summary }}|{{ item.url }}|{{ item_key }}]",
            ),
        ),
    ]);
    built(&tmp);
    let first = read(&tmp, "cards/first/index.html");
    assert!(
        first.contains("[First|rust|The first post.|/blog/first/|blog/first.md]"),
        "{first}"
    );
    let second = read(&tmp, "cards/second/index.html");
    assert!(
        second.contains("[Second|web|Two.|/blog/second/|blog/second.md]"),
        "{second}"
    );
}

#[test]
fn each_generated_page_has_its_own_heading_ids_and_toc() {
    let tmp = team_site(
        "layout: toc",
        "# Top\n\n{{ markdown(\"## \" + item.name) }}\n\nbefore={{ page.toc.map(|e| e.id).reduce(|s, id| s + \",\" + id, \"\") }}",
        &[(
            "layouts/toc.html",
            "toc={{ page.toc.map(|e| e.id).reduce(|s, id| s + \",\" + id, \"\") }} {{ content }}",
        )],
    );
    built(&tmp);
    let alice = read(&tmp, "team/alice/index.html");
    assert!(alice.contains("toc=,top,alice "), "{alice}");
    assert!(alice.contains("id=\"alice\""), "{alice}");
    assert!(alice.contains("before=,top<"), "{alice}");
    let bob = read(&tmp, "team/bob/index.html");
    assert!(bob.contains("toc=,top,bob "), "{bob}");
    assert!(bob.contains("id=\"bob\""), "{bob}");
    assert!(!bob.contains("alice"), "{bob}");
}

#[test]
fn a_page_that_is_not_generated_has_no_item() {
    let tmp = site_of(&[
        TEAM,
        ("content/about.md", &fm("", "{{ item.name }}")),
        ("content/key.md", &fm("", "{{ item_key }}")),
    ]);
    let failure = build(&tmp).unwrap_err();
    let errors: Vec<String> = failure.errors.iter().map(|e| shown(&tmp, e)).collect();
    assert_has(&errors, "content/about.md", "Variable not found: item");
    assert_has(&errors, "content/key.md", "Variable not found: item_key");
}

#[test]
fn a_generated_page_is_in_its_folders_collection_only_when_it_exists() {
    let body = "[{{ page.collection }}|{{ page.collections.len() }}]";
    let generate = "generate:\n  from: data.team\n  address: /:section/:slug/";
    let tmp = site_of(&[
        TEAM,
        ("content/team/member.md", &fm(generate, body)),
        ("content/crew/member.md", &fm(generate, body)),
        ("content/crew/lead.md", &fm("", "lead")),
        ("content/staff/member.md", &fm(generate, body)),
        ("reuben.toml", "[collections.staff]\nname = \"people\"\n"),
    ]);
    built(&tmp);
    assert!(read(&tmp, "team/alice/index.html").contains("[|0]"));
    assert!(read(&tmp, "crew/alice/index.html").contains("[crew|0]"));
    assert!(read(&tmp, "staff/alice/index.html").contains("[people|0]"));
}

#[test]
fn an_item_without_a_slug_still_has_its_title_and_date_checked() {
    let tmp = site_of(&[
        ("data/people.json", r#"[{"name": true, "when": 5}]"#),
        (
            "content/p/person.md",
            &generator_over(
                "data.people",
                "/p/:slug/",
                "  slug: id\n  title: name\n  date: when\n",
            ),
        ),
    ]);
    let failure = build(&tmp).unwrap_err();
    let errors = generate_errors(&tmp, &failure.errors);
    assert_eq!(errors.len(), 3, "{errors:#?}");
    for words in ["`id`", "`name`", "`when`"] {
        assert!(
            errors.iter().any(|e| e
                .starts_with("content/p/person.md: item [0] of `data.people`: ")
                && e.contains(words)),
            "{words} in {errors:#?}"
        );
    }
}

#[test]
fn a_dropped_duplicate_slug_is_named_by_its_item() {
    let tmp = site_of(&[
        (
            "data/people.json",
            r#"[{"id": "x", "name": "A"}, {"id": "x", "name": "B"}]"#,
        ),
        (
            "content/p/person.md",
            &generator_over("data.people", "/p/:slug/", "  slug: id\n"),
        ),
    ]);
    let failure = build(&tmp).unwrap_err();
    let errors = generate_errors(&tmp, &failure.errors);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_has(&errors, "content/p/person.md (item \"x\")", "[1]");
    assert_has(&errors, "content/p/person.md (item \"x\")", "[0]");
}

#[test]
fn a_dropped_duplicate_slug_still_has_its_title_and_date_checked() {
    let tmp = site_of(&[
        (
            "data/people.json",
            r#"[{"id": "x", "name": "A", "when": "2026-01-01"}, {"id": "x", "name": true, "when": 5}]"#,
        ),
        (
            "content/p/person.md",
            &generator_over(
                "data.people",
                "/p/:slug/",
                "  slug: id\n  title: name\n  date: when\n",
            ),
        ),
    ]);
    let failure = build(&tmp).unwrap_err();
    let errors = generate_errors(&tmp, &failure.errors);
    assert_eq!(errors.len(), 3, "{errors:#?}");
    for words in ["same slug", "`name`", "`when`"] {
        assert!(
            errors.iter().any(|e| e
                .starts_with("content/p/person.md (item \"x\"): item [1] of `data.people`: ")
                && e.contains(words)),
            "{words} in {errors:#?}"
        );
    }
}

#[test]
fn an_empty_title_from_data_is_an_error_for_its_item() {
    let tmp = site_of(&[
        (
            "data/team.toml",
            "[alice]\nname = \"Alice\"\n\n[bob]\nname = \"  \"\n",
        ),
        (
            "content/team/member.md",
            &generator_over("data.team", "/team/:slug/", "  title: name\n"),
        ),
    ]);
    let failure = build(&tmp).unwrap_err();
    let errors = generate_errors(&tmp, &failure.errors);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_has(&errors, "content/team/member.md (item \"bob\")", "`name`");
}

#[test]
fn the_missing_field_check_reads_nothing_into_the_item() {
    let tmp = team_site(
        "layout: member",
        "{{ item.role }} {{ item_key }} {{ page.titel }}",
        &[
            ("reuben.toml", "[a11y]\nenable = [\"missing-field\"]\n"),
            (
                "layouts/member.html",
                "{{ item.nickname }} {{ item[\"role\"] }} {{ item_key }} {{ content }}",
            ),
        ],
    );
    let report = built(&tmp);
    let missing: Vec<&str> = report
        .findings
        .iter()
        .filter(|f| f.rule == reuben_a11y::Rule::MissingField)
        .map(|f| f.message.as_str())
        .collect();
    assert_eq!(missing.len(), 1, "{missing:#?}");
    assert!(missing[0].contains("`titel`"), "{missing:#?}");
}

#[test]
fn explain_shows_the_item_apart_from_the_script_variables() {
    let tmp = team_site(
        "",
        "{{ greeting }}",
        &[(
            "content/team/member.rhai",
            "let greeting = \"Hi \" + item.name;\n",
        )],
    );
    let site = Site::load(tmp.path()).unwrap();
    let explained = site.explain("/team/bob/").unwrap();
    assert!(explained.errors.is_empty(), "{:#?}", explained.errors);
    let names: Vec<&str> = explained.entries.iter().map(|e| e.name.as_str()).collect();
    assert!(names.contains(&"greeting"), "{names:?}");
    for name in ["item", "item_key"] {
        let rows: Vec<_> = explained
            .entries
            .iter()
            .filter(|e| e.name == name)
            .collect();
        assert_eq!(rows.len(), 1, "{name}: {rows:?}");
        assert!(
            matches!(rows[0].source, reuben_core::explain::Source::Item { .. }),
            "{rows:?}"
        );
    }
}

#[test]
fn a_folder_of_drafts_has_a_collection_only_in_a_build_with_drafts() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/member.md",
            &fm(
                "generate:\n  from: data.team\n  address: /team/:slug/",
                "[{{ page.collection }}]",
            ),
        ),
        ("content/team/lead.md", &fm("draft: true", "lead")),
    ]);
    built(&tmp);
    assert!(read(&tmp, "team/alice/index.html").contains("[]"));
    build_with(&tmp, true).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    assert!(read(&tmp, "team/alice/index.html").contains("[team]"));
}

// ----- redirects from `generate.prev_address` -----

#[test]
fn generate_prev_address_redirects_each_page_from_its_previous_address() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/member.md",
            &generator("/team/:slug/", "  prev_address: /crew/:slug/\n"),
        ),
    ]);
    built(&tmp);
    assert_eq!(
        read(&tmp, "_redirects"),
        "/crew/alice/ /team/alice/ 301\n/crew/bob/ /team/bob/ 301\n"
    );
    assert!(read(&tmp, "crew/bob/index.html").contains("url=/team/bob/"));

    let tmp = site_of(&[
        TEAM,
        (
            "content/team/member.md",
            &generator(
                "/team/:slug/",
                "  prev_address: [/crew/:slug/, /staff/:slug.html]\n",
            ),
        ),
    ]);
    built(&tmp);
    assert_eq!(
        read(&tmp, "_redirects"),
        "/crew/alice/ /team/alice/ 301\n/crew/bob/ /team/bob/ 301\n\
         /staff/alice.html /team/alice/ 301\n/staff/bob.html /team/bob/ 301\n"
    );
}

#[test]
fn a_generate_prev_address_equal_to_the_address_gives_no_redirect() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/member.md",
            &generator("/team/:slug/", "  prev_address: /team/:slug/\n"),
        ),
    ]);
    let report = built(&tmp);
    assert!(!dist(&tmp).join("_redirects").exists());
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
    let site = Site::load(tmp.path()).unwrap();
    let generated: Vec<_> = site.pages.iter().filter(|p| p.instance.is_some()).collect();
    assert_eq!(generated.len(), 2);
    for page in generated {
        let prev = page.redirects.as_deref().map(|r| &*r.prev);
        assert!(prev.is_none_or(<[_]>::is_empty), "{prev:?}");
    }

    let tmp = site_of(&[
        TEAM,
        (
            "content/team/member.md",
            &generator(
                "/team/:slug/",
                "  prev_address: [/team/:slug/, /crew/:slug/]\n",
            ),
        ),
    ]);
    built(&tmp);
    assert_eq!(
        read(&tmp, "_redirects"),
        "/crew/alice/ /team/alice/ 301\n/crew/bob/ /team/bob/ 301\n"
    );
}

#[test]
fn a_generate_prev_address_that_cant_expand_warns_naming_the_item() {
    // Every item of an undated file lacks a date, so each is named; the other pattern still redirects them.
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/member.md",
            &generator(
                "/team/:slug/",
                "  prev_address: [/:year/:slug/, /crew/:slug/]\n",
            ),
        ),
    ]);
    let report = built(&tmp);
    let why = "gets no redirect from `generate.prev_address` `/:year/:slug/`: the pattern uses a date token but \
               the page has no `date`; fix the pattern or the item if the page had that address";
    assert_eq!(
        report.warnings,
        [
            format!("content/team/member.md (item \"alice\") {why}"),
            format!("content/team/member.md (item \"bob\") {why}"),
        ]
    );
    assert_eq!(
        read(&tmp, "_redirects"),
        "/crew/alice/ /team/alice/ 301\n/crew/bob/ /team/bob/ 301\n"
    );

    // One item's title has no `:title` value, and the other item still redirects.
    let tmp = site_of(&[
        (
            "data/team.toml",
            "[alice]\nname = \"Alice\"\n\n[bob]\nname = \"日本\"\n",
        ),
        (
            "content/team/member.md",
            &generator(
                "/team/:slug/",
                "  title: name\n  prev_address: /crew/:title/\n",
            ),
        ),
    ]);
    let report = built(&tmp);
    assert_eq!(
        report.warnings,
        [
            "content/team/member.md (item \"bob\") gets no redirect from `generate.prev_address` `/crew/:title/`: \
             the title \"日本\" slugifies to nothing, so `:title` has no value; fix the pattern or the item if the \
             page had that address"
        ]
    );
    assert_eq!(read(&tmp, "_redirects"), "/crew/alice/ /team/alice/ 301\n");
}

#[test]
fn a_generate_prev_address_must_read_the_item_and_not_categories_or_number() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/member.md",
            &fm(
                "aliases: [/people/]\ngenerate:\n  from: data.team\n  address: /team/\n  prev_address: \
                 [/crew/, /c/:categories/:slug/, /n/:number/:slug/, /ok/:slug/]",
                "m",
            ),
        ),
        (
            "content/team/untyped.md",
            &generator("/u/:slug/", "  prev_address: /fixed/\n  paginate: 3\n"),
        ),
        (
            "content/team/one.md",
            &generator("/o/:slug/", "  prev_address: /:section/:filename/\n"),
        ),
    ]);
    let errors = generate_errors(&tmp, &build(&tmp).unwrap_err());
    let file = "content/team/member.md";
    assert_has(&errors, file, "`aliases`");
    assert_has(&errors, file, "`generate.address` `/team/`");
    assert_has(
        &errors,
        file,
        "`generate.prev_address` `/crew/` has none of `:slug`, `:title`, `:year`, `:month` or `:day`",
    );
    assert_has(
        &errors,
        file,
        "`generate.prev_address` `/c/:categories/:slug/` uses `:categories`",
    );
    assert!(
        errors.contains(&format!(
            "{file}: `generate.prev_address`: address `/n/:number/:slug/` uses `:number`, which only \
             `paginate.address` can hold"
        )),
        "{errors:#?}"
    );
    assert_has(&errors, "content/team/untyped.md", "`paginate`");
    assert_has(
        &errors,
        "content/team/untyped.md",
        "`generate.prev_address` `/fixed/` has none of",
    );
    assert_has(
        &errors,
        "content/team/one.md",
        "`generate.prev_address` `/:section/:filename/` has none of",
    );
    assert_eq!(errors.len(), 8, "{errors:#?}");
}

#[test]
fn two_items_whose_previous_addresses_meet_are_the_redirect_clash() {
    let tmp = site_of(&[
        (
            "data/team.toml",
            "[alice]\nname = \"Same\"\n\n[bob]\nname = \"Same\"\n",
        ),
        (
            "content/team/member.md",
            &generator(
                "/team/:slug/",
                "  title: name\n  prev_address: /crew/:title/\n",
            ),
        ),
    ]);
    let errors = build(&tmp).unwrap_err().errors;
    let [
        Error {
            instance,
            kind: ErrorKind::RedirectConflict { from, others },
            ..
        },
    ] = errors.as_slice()
    else {
        panic!("expected one RedirectConflict, got {errors:#?}");
    };
    assert_eq!(from, "/crew/same/");
    assert_eq!(Item::from(instance).to_string(), " (item \"alice\")");
    assert_eq!(others.len(), 1, "{others:?}");
    assert_eq!(
        others[0].instance.as_ref().map(|i| i.borrowed()),
        Some(InstanceRef::Item("bob"))
    );
}

#[test]
fn an_items_previous_address_that_is_another_pages_is_the_redirect_error() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/member.md",
            &generator("/team/:slug/", "  prev_address: /crew/:slug/\n"),
        ),
        ("content/crew/alice.md", &fm("", "alice")),
    ]);
    let failure = build(&tmp).unwrap_err();
    let root = tmp.path().to_string_lossy();
    let errors: Vec<String> = failure
        .errors
        .iter()
        .map(|e| shown(&tmp, e).replace(&*root, ""))
        .collect();
    assert_eq!(
        errors,
        [
            "content/team/member.md (item \"alice\"): redirects from `/crew/alice/`, but /content/crew/alice.md \
             builds to that file or to a folder clashing with it"
        ]
    );
}

#[test]
fn a_generated_pages_previous_address_in_another_case_warns_naming_its_item() {
    let tmp = site_of(&[
        TEAM,
        (
            "content/team/member.md",
            &generator("/team/:slug/", "  prev_address: /Team/:slug/\n"),
        ),
    ]);
    let report = built(&tmp);
    let warning = |slug: &str| {
        format!(
            "content/team/member.md (item \"{slug}\") gets no redirect from `/Team/{slug}/`, which differs from its \
             address `/team/{slug}/` only by case, so on macOS and Windows it is the page's own file: a host that \
             tells the two apart serves nothing there; remove it, or give the page an address of its own"
        )
    };
    assert_eq!(report.warnings, [warning("alice"), warning("bob")]);
    assert!(!dist(&tmp).join("_redirects").exists());
}
