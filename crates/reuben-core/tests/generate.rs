//! A page's `generate` table: where it may appear, what it may hold, and that its file builds no page of its own.

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::error::{Error, ErrorKind};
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

/// The `generate` errors, each as `<path under the site>: <message>`.
fn generate_errors(tmp: &TempDir, errors: &[Error]) -> Vec<String> {
    let mut out: Vec<String> = errors
        .iter()
        .filter(|e| matches!(e.kind, ErrorKind::Generate(_)))
        .map(|e| {
            let path = e.path.strip_prefix(tmp.path()).unwrap_or(&e.path);
            format!("{}: {}", path.to_string_lossy().replace('\\', "/"), e.kind)
        })
        .collect();
    out.sort();
    out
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
    assert_eq!(errors.len(), 5, "{errors:#?}");
}

#[test]
fn a_0_7_generate_field_is_now_an_error_naming_it() {
    let tmp = site_of(&[("content/a.md", &fm("generate: true", "a"))]);
    let errors = generate_errors(&tmp, &build(&tmp).unwrap_err());
    assert_has(&errors, "content/a.md", "`generate`");
    assert_eq!(errors.len(), 1, "{errors:#?}");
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
    ]);
    let errors = generate_errors(&tmp, &build(&tmp).unwrap_err());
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
    assert_eq!(errors.len(), 10, "{errors:#?}");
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
    assert_eq!(report.pages_written, plain_report.pages_written - 1);
    assert!(!dist(&tmp).join("team/member").exists());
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
    assert_eq!(report.pages_written, 1);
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
    assert_eq!(report.pages_written, 1);
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
    assert!(!dist(&tmp).join("crew").exists());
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
fn a_source_link_to_a_generate_file_gets_no_made_up_address() {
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
                    && matches!(e.kind, ErrorKind::Link { .. })),
            "{:#?}",
            failure.errors
        );
    }
}
