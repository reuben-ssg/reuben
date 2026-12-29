//! Taxonomies: `[taxonomies.<name>]` in `reuben.toml` and the `terms` field Reuben keeps for a page's terms.

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::error::{Error, Item};
use reuben_core::site::{BuildOptions, BuildReport, Failure, LoadOptions, Site};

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

#[test]
fn a_page_of_its_own_terms_is_an_error_beside_its_other_front_matter_errors() {
    let tmp = site_of(&[
        ("content/a.md", "---\nterms: [a]\n---\nbody\n"),
        ("content/b.md", "---\ntitle: B\n---\nbody\n"),
    ]);
    let errors = errors(&tmp);
    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert!(
        errors
            .iter()
            .any(|e| e.starts_with("content/a.md: ") && e.contains("`terms`")),
        "{errors:#?}"
    );
    assert!(
        errors
            .iter()
            .any(|e| e.starts_with("content/a.md: ") && e.contains("`title` is required")),
        "{errors:#?}"
    );
}

#[test]
fn a_dir_toml_cannot_set_terms() {
    let tmp = site_of(&[
        ("content/guide/_dir.toml", "terms = 1\n"),
        ("content/guide/a.md", "---\ntitle: A\n---\nbody\n"),
        ("content/guide/b.md", "---\ntitle: B\n---\nbody\n"),
    ]);
    let errors = errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].starts_with("content/guide/_dir.toml: ") && errors[0].contains("`terms`"),
        "{errors:#?}"
    );
}

#[test]
fn a_declared_taxonomy_leaves_its_field_as_written() {
    let tmp = site_of(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        (
            "content/a.md",
            "---\ntitle: A\ntags: [a]\n---\nfirst={{ page.tags[0] }} len={{ page.tags.len() }} type={{ type_of(page.tags) }}\n",
        ),
    ]);
    let site = Site::load(tmp.path()).unwrap_or_else(|e| panic!("{e:#?}"));
    assert!(site.config.taxonomies.contains_key("tags"));
    let page = site.find_page("a.md").unwrap();
    assert_eq!(
        page.front_matter.extra.get("tags"),
        Some(&serde_json::json!(["a"]))
    );
    build(&tmp).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    let out = std::fs::read_to_string(tmp.path().join("dist/a/index.html")).unwrap();
    assert!(out.contains("first=a len=1 type=array"), "{out}");
}

/// The errors on `path`, each as its message after the path.
fn on(errors: &[String], path: &str) -> Vec<String> {
    let prefix = format!("{path}: ");
    errors
        .iter()
        .filter_map(|e| e.strip_prefix(&prefix).map(str::to_string))
        .collect()
}

#[test]
fn a_pages_terms_is_reported_beside_a_bad_a11y_table() {
    let tmp = site_of(&[(
        "content/a.md",
        "---\ntitle: A\nterms: [a]\na11y: {disable: 3}\n---\nbody\n",
    )]);
    let errors = errors(&tmp);
    let errors = on(&errors, "content/a.md");
    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert!(errors.iter().any(|e| e.contains("`terms`")), "{errors:#?}");
    assert!(errors.iter().any(|e| e.contains("a11y")), "{errors:#?}");
}

#[test]
fn a_pages_terms_is_reported_beside_a_bad_module() {
    let tmp = site_of(&[(
        "content/a.md",
        "---\ntitle: A\nterms: [a]\nmodules: [nope]\n---\nbody\n",
    )]);
    let errors = errors(&tmp);
    let errors = on(&errors, "content/a.md");
    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert!(errors.iter().any(|e| e.contains("`terms`")), "{errors:#?}");
    assert!(errors.iter().any(|e| e.contains("nope")), "{errors:#?}");
}

#[test]
fn a_pages_scripts_is_reported_beside_its_terms_and_missing_title() {
    let tmp = site_of(&[(
        "content/a.md",
        "---\nterms: [a]\nscripts: [x.rhai]\n---\nbody\n",
    )]);
    let errors = errors(&tmp);
    let errors = on(&errors, "content/a.md");
    assert_eq!(errors.len(), 3, "{errors:#?}");
    for words in ["`terms`", "`scripts`", "`title` is required"] {
        assert!(
            errors.iter().any(|e| e.contains(words)),
            "{words}: {errors:#?}"
        );
    }
}

#[test]
fn a_dir_tomls_terms_is_reported_beside_a_bad_address() {
    let tmp = site_of(&[
        ("content/guide/_dir.toml", "terms = 1\naddress = 3\n"),
        ("content/guide/a.md", "---\ntitle: A\n---\nbody\n"),
    ]);
    let errors = errors(&tmp);
    assert_eq!(errors.len(), 2, "{errors:#?}");
    let errors = on(&errors, "content/guide/_dir.toml");
    assert!(errors.iter().any(|e| e.contains("`terms`")), "{errors:#?}");
    assert!(
        errors
            .iter()
            .any(|e| e.contains("`address` must be a string")),
        "{errors:#?}"
    );
}

#[test]
fn every_bad_key_in_a_dir_toml_is_reported_in_one_run() {
    let tmp = site_of(&[
        (
            "content/guide/_dir.toml",
            "draft = 3\nslug = \"x\"\naliases = [\"/a/\"]\nterms = 1\naddress = 3\nprev_address = 3\nscripts = 1\n[generate]\nfrom = \"data.x\"\n[paginate]\nfrom = \"data.x\"\n",
        ),
        ("content/guide/a.md", "---\ntitle: A\n---\nbody\n"),
    ]);
    let all = errors(&tmp);
    assert_eq!(all.len(), 9, "{all:#?}");
    let errors = on(&all, "content/guide/_dir.toml");
    assert_eq!(errors.len(), 9, "{errors:#?}");
    for words in [
        "`draft`",
        "`slug`",
        "`aliases`",
        "`generate`",
        "`paginate`",
        "`terms`",
        "`address` must be a string",
        "`prev_address` must be a string",
        "`scripts`",
    ] {
        assert!(
            errors.iter().any(|e| e.contains(words)),
            "{words}: {errors:#?}"
        );
    }
}

#[test]
fn a_dir_tomls_bad_address_and_prev_address_each_name_their_key() {
    let tmp = site_of(&[
        (
            "content/guide/_dir.toml",
            "address = \"nope/\"\nprev_address = \"nope/\"\n",
        ),
        ("content/guide/a.md", "---\ntitle: A\n---\nbody\n"),
    ]);
    let errors = errors(&tmp);
    assert_eq!(errors.len(), 2, "{errors:#?}");
    let errors = on(&errors, "content/guide/_dir.toml");
    assert!(
        errors.iter().any(|e| e.starts_with("address `nope/`")),
        "{errors:#?}"
    );
    assert!(
        errors
            .iter()
            .any(|e| e.starts_with("`prev_address`: address `nope/`")),
        "{errors:#?}"
    );
}

/// Two taxonomies over pages in folders, at the site root, in a draft and under a `_dir.toml` that sets `tags`.
fn tagged() -> TempDir {
    site_of(&[
        (
            "reuben.toml",
            "title = \"T\"\n[taxonomies.tags]\n[taxonomies.tags.slugs]\n\"C++\" = \"cpp\"\n[taxonomies.categories]\nsort = \"-date\"\n",
        ),
        (
            "content/index.md",
            "---\ntitle: Home\ntags: [Web]\n---\nhome\n",
        ),
        (
            "content/about.md",
            "---\ntitle: About\ntags: [Web]\n---\nabout\n",
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\ndate: 2026-01-01\ntags: [Rust, Web, rust]\ncategories: [Sour Things]\n---\na\n",
        ),
        (
            "content/blog/b.md",
            "---\ntitle: B\ndate: 2026-02-01\ntags: [rust, \"C++\"]\n---\nb\n",
        ),
        (
            "content/blog/c.md",
            "---\ntitle: C\ndate: 2026-03-01\ndraft: true\ntags: [Rust, \" Go \"]\n---\nc\n",
        ),
        ("content/guide/_dir.toml", "tags = [\"guide\"]\n"),
        ("content/guide/one.md", "---\ntitle: One\n---\none\n"),
    ])
}

fn build_with(tmp: &TempDir, drafts: bool, jobs: Option<usize>) -> Result<BuildReport, Failure> {
    Site::load(tmp.path())?.build(&BuildOptions {
        drafts,
        out: tmp.path().join("dist"),
        jobs,
    })
}

fn warnings(tmp: &TempDir, drafts: bool) -> Vec<String> {
    build_with(tmp, drafts, None)
        .unwrap_or_else(|f| panic!("{:#?}", f.errors))
        .warnings
}

/// Without drafts, the warning lists only the pages in the build.
const RUST_MERGED_PLAIN: &str = "tags term \"rust\" is written 2 ways: \"Rust\" (content/blog/a.md) and \"rust\" (content/blog/a.md, content/blog/b.md); they are one term, named \"Rust\"; to keep them apart, give one a slug of its own in `[taxonomies.tags.slugs]`";

const RUST_MERGED: &str = "tags term \"rust\" is written 2 ways: \"Rust\" (content/blog/a.md, content/blog/c.md (draft)) and \"rust\" (content/blog/a.md, content/blog/b.md); they are one term, named \"Rust\"; to keep them apart, give one a slug of its own in `[taxonomies.tags.slugs]`";

const ROOT_PAGE: &str =
    "`tags` gives this page no terms, as a page directly under content/ is in no collection";

const TEMPLATE: &str = "`tags` gives this page no terms, as only Markdown pages and `.html` templates in a folder of content/ carry terms";

const GENERATOR: &str = "`tags` gives no terms, as the pages a `generate` file makes carry none";

#[test]
fn every_build_warns_once_of_each_term_written_two_ways() {
    let tmp = tagged();
    for drafts in [false, true] {
        let warnings = warnings(&tmp, drafts);
        let merged: Vec<&String> = warnings.iter().filter(|w| w.contains("ways")).collect();
        let want = if drafts {
            RUST_MERGED
        } else {
            RUST_MERGED_PLAIN
        };
        assert_eq!(merged, [want], "drafts {drafts}: {warnings:#?}");
    }
}

#[test]
fn a_root_page_with_a_taxonomy_field_is_warned_it_carries_no_terms() {
    let tmp = tagged();
    let warnings = warnings(&tmp, false);
    for page in ["content/about.md", "content/index.md"] {
        let want = format!("{page}: {ROOT_PAGE}");
        assert_eq!(
            warnings.iter().filter(|w| **w == want).count(),
            1,
            "{want}: {warnings:#?}"
        );
    }
}

#[test]
fn only_a_root_page_that_sets_a_taxonomy_field_itself_is_warned() {
    let tmp = site_of(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        ("content/_dir.toml", "tags = [\"x\"]\n"),
        ("content/a.md", "---\ntitle: A\n---\na\n"),
        ("content/b.md", "---\ntitle: B\n---\nb\n"),
        (
            "content/d.md",
            "---\ntitle: D\ndraft: true\ntags: [y]\n---\nd\n",
        ),
    ]);
    let want = |file: &str| format!("{file}: {ROOT_PAGE}");
    assert_eq!(warnings(&tmp, false), Vec::<String>::new());
    assert_eq!(warnings(&tmp, true), [want("content/d.md")]);
}

#[test]
fn a_merge_whose_term_only_drafts_carry_warns_only_with_drafts() {
    let tmp = site_of(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        (
            "content/blog/a.md",
            "---\ntitle: A\ndraft: true\ntags: [Go]\n---\na\n",
        ),
        (
            "content/blog/b.md",
            "---\ntitle: B\ndraft: true\ntags: [go]\n---\nb\n",
        ),
    ]);
    assert_eq!(warnings(&tmp, false), Vec::<String>::new());
    assert_eq!(warnings(&tmp, true).len(), 1);
}

#[test]
fn a_slugs_entry_no_page_uses_is_warned_in_every_build() {
    let tmp = site_of(&[
        (
            "reuben.toml",
            "[taxonomies.tags.slugs]\n\"Golang\" = \"go\"\n\"C++\" = \"cpp\"\n",
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\ntags: [\"C++\"]\n---\na\n",
        ),
    ]);
    let want = ["reuben.toml: `taxonomies.tags.slugs.Golang` maps a term no page uses".to_string()];
    for drafts in [false, true] {
        assert_eq!(warnings(&tmp, drafts), want);
    }
    let site = Site::load_with(
        tmp.path(),
        &LoadOptions {
            lint: true,
            ..Default::default()
        },
    )
    .unwrap();
    let report = site
        .build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap_or_else(|f| panic!("{:#?}", f.errors));
    assert_eq!(report.warnings, want);
}

#[test]
fn a_declared_taxonomy_no_page_uses_is_no_error() {
    let tmp = site_of(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        ("content/blog/a.md", "---\ntitle: A\n---\na\n"),
    ]);
    assert_eq!(warnings(&tmp, false), Vec::<String>::new());
}

#[test]
fn the_warnings_are_the_same_whatever_the_jobs() {
    let tmp = tagged();
    let with = |jobs| {
        build_with(&tmp, false, Some(jobs))
            .unwrap_or_else(|f| panic!("{:#?}", f.errors))
            .warnings
    };
    let one = with(1);
    assert!(one.contains(&RUST_MERGED_PLAIN.to_string()), "{one:#?}");
    assert_eq!(one, with(8));
}

#[test]
fn every_bad_taxonomy_field_is_reported_in_one_run_and_its_page_still_builds() {
    let page = |field: &str| format!("---\ntitle: P\n{field}\n---\n[x](@/nope.md)\n");
    let tmp = site_of(&[
        (
            "reuben.toml",
            "[taxonomies.tags]\n[taxonomies.categories]\n",
        ),
        ("content/blog/map.md", &page("tags: {a: 1}")),
        ("content/blog/bool.md", &page("tags: true")),
        ("content/blog/null.md", &page("tags:")),
        ("content/blog/text.md", &page("tags: Web")),
        ("content/blog/number.md", &page("tags: 7")),
        ("content/blog/nested.md", &page("tags: [Rust, [x]]")),
        ("content/blog/hole.md", &page("tags: [Rust, null]")),
        ("content/blog/blank.md", &page("tags: [\"  \"]")),
        ("content/blog/crab.md", &page("tags: [\"🦀\"]")),
        ("content/blog/two.md", &page("tags: [\"🦀\", {a: 1}, \"\"]")),
        ("content/root.md", &page("tags: [Rust, null]")),
        (
            "content/blog/feed.xml",
            "---\ntitle: F\ntags: true\n---\n<x/>\n",
        ),
        (
            "content/blog/cat.md",
            &page("tags: [ok]\ncategories: [true]"),
        ),
    ]);
    let errors = errors(&tmp);
    let want = [
        ("blank", "`tags`: entry 1 is empty"),
        (
            "bool",
            "`tags` must be a list of text or numbers, not true or false",
        ),
        (
            "cat",
            "`categories`: entry 1 is true or false, not text or a number",
        ),
        (
            "crab",
            "`tags`: \"🦀\" slugifies to nothing; give it a slug in `[taxonomies.tags.slugs]`",
        ),
        ("hole", "`tags`: entry 2 is null, not text or a number"),
        ("map", "`tags` must be a list of text or numbers, not a map"),
        ("nested", "`tags`: entry 2 is a list, not text or a number"),
        ("null", "`tags` must be a list of text or numbers, not null"),
        (
            "number",
            "`tags` must be a list, even of one term; write it as `[7]`",
        ),
        (
            "text",
            "`tags` must be a list, even of one term; write it as `[\"Web\"]`",
        ),
        (
            "two",
            "`tags`: \"🦀\" slugifies to nothing; give it a slug in `[taxonomies.tags.slugs]`",
        ),
        ("two", "`tags`: entry 2 is a map, not text or a number"),
        ("two", "`tags`: entry 3 is empty"),
    ];
    for (stem, message) in want {
        let on = on(&errors, &format!("content/blog/{stem}.md"));
        assert!(
            on.iter().any(|e| e == message),
            "{stem}: {message}: {errors:#?}"
        );
        // Each page still renders, so its link is checked.
        assert!(
            on.iter().any(|e| e.contains("nope")),
            "{stem} rendered: {errors:#?}"
        );
    }
    // Pages that carry no terms are checked too.
    for (file, message) in [
        (
            "content/root.md",
            "`tags`: entry 2 is null, not text or a number",
        ),
        (
            "content/blog/feed.xml",
            "`tags` must be a list of text or numbers, not true or false",
        ),
    ] {
        assert!(
            on(&errors, file).iter().any(|e| e == message),
            "{file}: {errors:#?}"
        );
    }
    let taxonomy = errors.iter().filter(|e| !e.contains("nope")).count();
    assert_eq!(taxonomy, want.len() + 2, "{errors:#?}");
}

#[test]
fn a_bad_field_a_dir_toml_sets_is_one_error_on_the_dir_toml() {
    let tmp = site_of(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        ("content/guide/_dir.toml", "tags = \"guide\"\n"),
        ("content/guide/a.md", "---\ntitle: A\n---\na\n"),
        ("content/guide/b.md", "---\ntitle: B\n---\nb\n"),
    ]);
    assert_eq!(
        errors(&tmp),
        [
            "content/guide/_dir.toml: `tags` must be a list, even of one term; write it as `[\"guide\"]`"
        ]
    );
}

#[test]
fn without_the_declaration_a_bad_field_is_no_error() {
    let tmp = site_of(&[("content/blog/a.md", "---\ntitle: A\ntags: true\n---\na\n")]);
    build(&tmp).unwrap_or_else(|f| panic!("{:#?}", f.errors));
}

fn url_of(tmp: &TempDir, page: &str) -> String {
    let site = Site::load(tmp.path()).unwrap_or_else(|e| panic!("{e:#?}"));
    site.find_page(page).unwrap().route.url.clone()
}

/// A page at `/:categories/:slug/` with `categories`, under `config`.
fn categorized(config: &str, categories: &str) -> TempDir {
    site_of(&[
        ("reuben.toml", config),
        (
            "content/blog/a.md",
            &format!(
                "---\ntitle: A\naddress: /:categories/:slug/\ncategories: {categories}\n---\na\n"
            ),
        ),
    ])
}

#[test]
fn categories_in_an_address_follow_a_declared_taxonomy() {
    let declared = "[taxonomies.categories.slugs]\n\"Sour Things\" = \"sour\"\n";
    for (categories, url) in [
        ("[Sour Things]", "/sour/a/"),
        ("[Web, web]", "/web/a/"),
        ("[Web, 3]", "/web/3/a/"),
        ("[Web, 1.5]", "/web/1-5/a/"),
        ("[Web, 2.0, 1e3]", "/web/2/1000/a/"),
    ] {
        let tmp = categorized(declared, categories);
        assert_eq!(url_of(&tmp, "blog/a.md"), url, "{categories}");
    }
    // A page with a bad entry carries none of its categories, so the address has none either.
    for categories in ["[Web, \"🦀\"]", "[Web, true]", "[Web, \" \"]"] {
        let tmp = categorized(declared, categories);
        assert_eq!(url_of(&tmp, "blog/a.md"), "/a/", "{categories}");
        let errors = errors(&tmp);
        assert_eq!(errors.len(), 1, "{errors:#?}");
        assert!(errors[0].starts_with("content/blog/a.md: "), "{errors:#?}");
    }
}

#[test]
fn categories_in_an_address_are_unchanged_without_the_declaration() {
    let other = "[taxonomies.tags.slugs]\n\"Sour Things\" = \"sour\"\n";
    for config in ["", other] {
        for (categories, url) in [
            ("[Sour Things]", "/sour-things/a/"),
            ("[Web, web]", "/web/web/a/"),
            ("[Web, 3]", "/web/a/"),
            ("[Web, \"🦀\"]", "/web/a/"),
            ("Web", "/web/a/"),
        ] {
            let tmp = categorized(config, categories);
            assert_eq!(url_of(&tmp, "blog/a.md"), url, "{config:?} {categories}");
        }
    }
}

#[test]
fn every_file_that_sets_a_taxonomy_field_it_cant_carry_is_warned_once() {
    let fm = |rest: &str| format!("---\ntitle: T\ntags: [x]\ncategories: [y]\n{rest}---\nbody\n");
    let tmp = site_of(&[
        (
            "reuben.toml",
            "[taxonomies.tags]\n[taxonomies.categories]\n",
        ),
        ("content/blog/feed.xml", &fm("")),
        ("content/blog/_dir.toml", "tags = [\"z\"]\n"),
        ("content/blog/plain.xml", "---\ntitle: P\n---\n<x/>\n"),
        (
            "content/people/team.md",
            &fm("generate: {from: data.team, address: /t/:slug/}\n"),
        ),
        (
            "data/team.toml",
            "[alice]\nname = \"Alice\"\n[bob]\nname = \"Bob\"\n",
        ),
        ("static/s.html", &fm("")),
    ]);
    let mut warnings = warnings(&tmp, false);
    warnings.sort();
    let mut want = Vec::new();
    for field in ["categories", "tags"] {
        let field = |text: &str| text.replace("`tags`", &format!("`{field}`"));
        want.push(format!("content/blog/feed.xml: {}", field(TEMPLATE)));
        want.push(format!("content/people/team.md: {}", field(GENERATOR)));
        want.push(format!("static/s.html: {}", field(TEMPLATE)));
    }
    want.sort();
    assert_eq!(warnings, want);
}

#[test]
fn categories_on_a_root_page_are_checked_when_declared() {
    let tmp = site_of(&[
        ("reuben.toml", "[taxonomies.categories]\n"),
        (
            "content/a.md",
            "---\ntitle: A\naddress: /:categories/:slug/\ncategories: [Web, \"🦀\"]\n---\na\n",
        ),
    ]);
    assert_eq!(
        errors(&tmp),
        [
            "content/a.md: `categories`: \"🦀\" slugifies to nothing; give it a slug in `[taxonomies.categories.slugs]`"
        ]
    );
}

#[test]
fn a_merge_only_drafts_cause_warns_only_with_drafts() {
    let tmp = site_of(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        ("content/blog/a.md", "---\ntitle: A\ntags: [Go]\n---\na\n"),
        (
            "content/blog/b.md",
            "---\ntitle: B\ndraft: true\ntags: [go]\n---\nb\n",
        ),
    ]);
    assert_eq!(warnings(&tmp, false), Vec::<String>::new());
    assert_eq!(
        warnings(&tmp, true),
        [
            "tags term \"go\" is written 2 ways: \"Go\" (content/blog/a.md) and \"go\" (content/blog/b.md (draft)); they are one term, named \"Go\"; to keep them apart, give one a slug of its own in `[taxonomies.tags.slugs]`"
        ]
    );
}

#[test]
fn a_page_that_fails_to_load_still_reports_its_taxonomy_fields() {
    let tmp = site_of(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        (
            "content/blog/a.md",
            "---\ntitle: A\naddress: /:nope/\ntags: [true]\n---\na\n",
        ),
        ("content/blog/b.md", "---\ntags: [\"🦀\"]\n---\nb\n"),
        ("content/guide/_dir.toml", "tags = 3\n"),
        ("content/guide/c.md", "---\naddress: /:nope/\n---\nc\n"),
        ("content/guide/d.md", "---\ntitle: D\n---\nd\n"),
    ]);
    let errors = errors(&tmp);
    let a = on(&errors, "content/blog/a.md");
    assert_eq!(a.len(), 2, "{errors:#?}");
    assert!(a.iter().any(|e| e.contains(":nope")), "{errors:#?}");
    assert!(
        a.contains(&"`tags`: entry 1 is true or false, not text or a number".to_string()),
        "{errors:#?}"
    );
    let b = on(&errors, "content/blog/b.md");
    assert_eq!(b.len(), 2, "{errors:#?}");
    assert!(
        b.iter().any(|e| e.contains("`title` is required")),
        "{errors:#?}"
    );
    assert!(
        b.iter().any(|e| e.contains("slugifies to nothing")),
        "{errors:#?}"
    );
    // Once on the `_dir.toml`, whether its pages load or not.
    assert_eq!(
        on(&errors, "content/guide/_dir.toml"),
        ["`tags` must be a list, even of one term; write it as `[3]`"]
    );
}

#[test]
fn a_lone_term_that_slugs_maps_is_not_also_unused() {
    let tmp = site_of(&[
        (
            "reuben.toml",
            "[taxonomies.tags.slugs]\n\"C++\" = \"cpp\"\n",
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\ntags: \"C++\"\n---\na\n",
        ),
    ]);
    let failure = build(&tmp).expect_err("the build should fail");
    assert_eq!(failure.errors.len(), 1, "{:#?}", failure.errors);
    assert_eq!(failure.warnings, Vec::<String>::new());
}

#[test]
fn a_merge_warning_lists_only_the_builds_pages() {
    let tmp = site_of(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        ("content/blog/a.md", "---\ntitle: A\ntags: [Rust]\n---\na\n"),
        ("content/blog/b.md", "---\ntitle: B\ntags: [rust]\n---\nb\n"),
        (
            "content/blog/c.md",
            "---\ntitle: C\ndraft: true\ntags: [RUST]\n---\nc\n",
        ),
    ]);
    let end = "; to keep them apart, give one a slug of its own in `[taxonomies.tags.slugs]`";
    assert_eq!(
        warnings(&tmp, false),
        [format!(
            "tags term \"rust\" is written 2 ways: \"Rust\" (content/blog/a.md) and \"rust\" (content/blog/b.md); \
             they are one term, named \"RUST\", the spelling of a draft this build leaves out{end}"
        )]
    );
    assert_eq!(
        warnings(&tmp, true),
        [format!(
            "tags term \"rust\" is written 3 ways: \"RUST\" (content/blog/c.md (draft)), \"Rust\" (content/blog/a.md) \
             and \"rust\" (content/blog/b.md); they are one term, named \"RUST\"{end}"
        )]
    );
}

#[test]
fn a_slug_over_200_bytes_is_an_error() {
    let long = "x".repeat(201);
    let tmp = site_of(&[
        (
            "reuben.toml",
            "[taxonomies.tags]\n[taxonomies.categories]\n",
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\ncategories: [1e300]\n---\na\n",
        ),
        (
            "content/blog/b.md",
            &format!("---\ntitle: B\ntags: [{long}, ok]\n---\nb\n"),
        ),
        (
            "content/blog/c.md",
            &format!("---\ntitle: C\ntags: [{}]\n---\nc\n", "x".repeat(200)),
        ),
    ]);
    let errors = errors(&tmp);
    assert_eq!(errors.len(), 2, "{errors:#?}");
    let a = on(&errors, "content/blog/a.md");
    assert!(
        a.len() == 1 && a[0].starts_with("`categories`: \"1000") && a[0].ends_with("\" makes a slug of 301 bytes, over the 200 a slug can be; give it a shorter one in `[taxonomies.categories.slugs]`"),
        "{errors:#?}"
    );
    assert_eq!(
        on(&errors, "content/blog/b.md"),
        [format!(
            "`tags`: \"{long}\" makes a slug of 201 bytes, over the 200 a slug can be; give it a shorter one in `[taxonomies.tags.slugs]`"
        )]
    );
}

#[test]
fn failing_pages_of_every_kind_report_their_taxonomy_fields() {
    let tmp = site_of(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        ("content/guide/_dir.toml", "tags = true\n"),
        ("content/guide/a.md", "---\naddress: /:nope/\n---\na\n"),
        ("content/guide/b.md", "---\naddress: /:nope/\n---\nb\n"),
        (
            "content/blog/d.md",
            "---\ndraft: true\ntags: [null]\n---\nd\n",
        ),
        ("content/root.md", "---\ntags: [\"\"]\n---\nr\n"),
    ]);
    let errors = errors(&tmp);
    assert_eq!(
        on(&errors, "content/guide/_dir.toml"),
        ["`tags` must be a list of text or numbers, not true or false"]
    );
    assert!(
        on(&errors, "content/blog/d.md")
            .contains(&"`tags`: entry 1 is null, not text or a number".to_string()),
        "{errors:#?}"
    );
    assert!(
        on(&errors, "content/root.md").contains(&"`tags`: entry 1 is empty".to_string()),
        "{errors:#?}"
    );
}

#[test]
fn a_merge_warning_lists_the_pages_that_inherit_a_spelling() {
    let tmp = site_of(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        ("content/blog/_dir.toml", "tags = [\"Go\"]\n"),
        ("content/blog/a.md", "---\ntitle: A\n---\na\n"),
        ("content/blog/b.md", "---\ntitle: B\n---\nb\n"),
        ("content/notes/c.md", "---\ntitle: C\ntags: [go]\n---\nc\n"),
    ]);
    assert_eq!(
        warnings(&tmp, false),
        [
            "tags term \"go\" is written 2 ways: \"Go\" (content/blog/a.md, content/blog/b.md) and \"go\" (content/notes/c.md); they are one term, named \"Go\"; to keep them apart, give one a slug of its own in `[taxonomies.tags.slugs]`"
        ]
    );
}

#[test]
fn a_multi_byte_entry_may_make_a_slug_of_200_bytes_but_not_201() {
    // `é` is two bytes and slugifies to the one byte `e`.
    let fits = format!("{}x", "é".repeat(199));
    let over = format!("{}xy", "é".repeat(199));
    let tmp = site_of(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        (
            "content/blog/a.md",
            &format!("---\ntitle: A\ntags: [{fits}]\n---\na\n"),
        ),
        (
            "content/blog/b.md",
            &format!("---\ntitle: B\ntags: [{over}]\n---\nb\n"),
        ),
    ]);
    assert_eq!(
        errors(&tmp),
        [format!(
            "content/blog/b.md: `tags`: \"{over}\" makes a slug of 201 bytes, over the 200 a slug can be; give it a shorter one in `[taxonomies.tags.slugs]`"
        )]
    );
}

/// `tagged()` with a page per tag at `/tags/:slug/` titled by the term's name, and an index at `/tags/`. Without
/// drafts the tags are `cpp` (b.md), `guide` (guide/one.md), `rust` (a.md, b.md) and `web` (a.md: the root pages carry
/// none); with them `go` (the draft c.md alone) too.
fn term_pages() -> TempDir {
    let tmp = tagged();
    for (path, text) in TERM_FILES {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

const TERM_FILES: [(&str, &str); 3] = [
    (
        "content/tags/term.md",
        "---\ntitle: Tag\nlayout: tag\ngenerate: {from: taxonomies.tags, address: /tags/:slug/, title: name}\n---\nterm\n",
    ),
    ("content/tags/index.md", "---\ntitle: Tags\n---\ntags\n"),
    (
        "layouts/tag.html",
        "<h1>{{ page.title }}</h1><p>{{ item_key }}</p>",
    ),
];

fn built_with(tmp: &TempDir, drafts: bool) -> BuildReport {
    let _ = std::fs::remove_dir_all(tmp.path().join("dist"));
    build_with(tmp, drafts, None).unwrap_or_else(|f| panic!("{:#?}", f.errors))
}

/// The output file at `rel` under `dist/`, if the build wrote one.
fn output(tmp: &TempDir, rel: &str) -> Option<String> {
    std::fs::read_to_string(tmp.path().join("dist").join(rel)).ok()
}

/// The term pages a build wrote under `dist/tags/`, by folder name, in order.
fn term_dirs(tmp: &TempDir) -> Vec<String> {
    let mut dirs: Vec<String> = std::fs::read_dir(tmp.path().join("dist/tags"))
        .unwrap()
        .filter_map(|e| {
            let e = e.unwrap();
            e.path()
                .join("index.html")
                .exists()
                .then(|| e.file_name().to_string_lossy().into_owned())
        })
        .collect();
    dirs.sort();
    dirs
}

#[test]
fn a_generate_file_over_a_taxonomy_makes_a_page_per_term_in_the_build() {
    let tmp = term_pages();
    // home, about, blog/a, blog/b, guide/one, the tags index and four term pages; the draft c.md and `go` are out.
    let report = built_with(&tmp, false);
    assert_eq!(term_dirs(&tmp), ["cpp", "guide", "rust", "web"]);
    assert!(output(&tmp, "tags/index.html").is_some());
    let rust = output(&tmp, "tags/rust/index.html").unwrap();
    assert!(rust.contains("<h1>Rust</h1><p>rust</p>"), "{rust}");
    let cpp = output(&tmp, "tags/cpp/index.html").unwrap();
    assert!(cpp.contains("<h1>C++</h1><p>cpp</p>"), "{cpp}");
    let guide = output(&tmp, "tags/guide/index.html").unwrap();
    assert!(guide.contains("<h1>guide</h1>"), "{guide}");
    assert_eq!(report.pages_written, 10);
    // With drafts, c.md and the term only it carries, `go`, named as c.md writes it.
    let report = built_with(&tmp, true);
    assert_eq!(term_dirs(&tmp), ["cpp", "go", "guide", "rust", "web"]);
    let go = output(&tmp, "tags/go/index.html").unwrap();
    assert!(go.contains("<h1>Go</h1><p>go</p>"), "{go}");
    assert_eq!(report.pages_written, 12);
}

#[test]
fn a_term_page_without_generate_title_has_the_files_title() {
    let tmp = term_pages();
    tmp.child("content/tags/term.md")
        .write_str("---\ntitle: Tag\nlayout: tag\ngenerate: {from: taxonomies.tags, address: /tags/:slug/}\n---\nterm\n")
        .unwrap();
    built_with(&tmp, false);
    for slug in ["cpp", "guide", "rust", "web"] {
        let page = output(&tmp, &format!("tags/{slug}/index.html")).unwrap();
        assert!(
            page.contains(&format!("<h1>Tag</h1><p>{slug}</p>")),
            "{page}"
        );
    }
}

#[test]
fn a_term_pages_title_and_address_count_drafts_so_both_builds_agree() {
    // Two drafts write `Go`, the one published page `go`: the term is named `Go` in either build.
    let tmp = site_of(&[
        ("reuben.toml", "[taxonomies.tags]\n"),
        (
            "content/blog/a.md",
            "---\ntitle: A\ntags: [go, \"C++\"]\n---\na\n",
        ),
        (
            "content/blog/b.md",
            "---\ntitle: B\ndraft: true\ntags: [Go]\n---\nb\n",
        ),
        (
            "content/blog/c.md",
            "---\ntitle: C\ndraft: true\ntags: [Go]\n---\nc\n",
        ),
        (
            "content/tags/term.md",
            "---\ntitle: Tag\nlayout: tag\ngenerate: {from: taxonomies.tags, address: \"/tags/:title/\", title: name}\n---\nterm\n",
        ),
        TERM_FILES[2],
    ]);
    for drafts in [false, true] {
        built_with(&tmp, drafts);
        // `C++` has no `slugs` entry here, so `:title` slugifies it to `c`.
        assert_eq!(term_dirs(&tmp), ["c", "go"], "drafts {drafts}");
        let go = output(&tmp, "tags/go/index.html").unwrap();
        assert!(go.contains("<h1>Go</h1><p>go</p>"), "drafts {drafts}: {go}");
        let c = output(&tmp, "tags/c/index.html").unwrap();
        assert!(c.contains("<h1>C++</h1><p>c</p>"), "drafts {drafts}: {c}");
    }
}

#[test]
fn every_problem_with_a_taxonomy_source_is_reported_beside_the_others() {
    let generator =
        |table: &str| format!("---\ntitle: T\nlayout: tag\ngenerate: {{{table}}}\n---\nt\n");
    let tmp = term_pages();
    for (path, text) in [
        (
            "content/bad.md",
            "---\nlayout: x\n---\nno title\n".to_string(),
        ),
        (
            "content/a/nope.md",
            generator("from: taxonomies.nope, address: /n/:slug/"),
        ),
        (
            "content/b/slug.md",
            generator("from: taxonomies.tags, address: /s/:slug/, slug: name"),
        ),
        (
            "content/c/count.md",
            generator("from: taxonomies.tags, address: /c/:slug/, title: count, date: pages"),
        ),
        (
            "content/d/url.md",
            generator("from: taxonomies.tags, address: /u/:slug/, title: url"),
        ),
        (
            "content/e/date.md",
            generator("from: taxonomies.categories, address: /e/:slug/, date: date"),
        ),
        (
            "content/topics/term.md",
            generator("from: taxonomies.tags, address: /topics/:slug/"),
        ),
    ] {
        tmp.child(path).write_str(&text).unwrap();
    }
    let errors = errors(&tmp);
    let want = [
        "content/a/nope.md: `from`: there is no taxonomy `nope`; the taxonomies are `categories` and `tags`",
        "content/b/slug.md: `generate.slug` can't be set over `taxonomies.tags`: each term's page has the term's slug, by which the term finds its page",
        "content/bad.md: front matter: `title` is required",
        "content/c/count.md: `generate.date` names `pages`, which a term has only once its page renders; it can name `name` or `slug`",
        "content/c/count.md: `generate.title` names `count`, which a term has only once its page renders; it can name `name` or `slug`",
        "content/d/url.md: `generate.title` names `url`, which a term has only once its page renders; it can name `name` or `slug`",
        "content/e/date.md (item \"sour-things\"): the item has no field `date`, which `generate.date` names",
        "content/tags/term.md: content/topics/term.md also makes a page for each `taxonomies.tags` term, but a term has one page; keep one of the files",
        "content/topics/term.md: content/tags/term.md also makes a page for each `taxonomies.tags` term, but a term has one page; keep one of the files",
    ];
    assert_eq!(errors, want);
}

#[test]
fn a_taxonomy_source_on_a_site_with_none_says_so() {
    let tmp = site_of(&[
        (
            "content/tags/term.md",
            "---\ntitle: Tag\ngenerate: {from: taxonomies.tags, address: /tags/:slug/}\n---\nterm\n",
        ),
        (
            "content/tags/all.md",
            "---\ntitle: All\npaginate: {from: taxonomies.tags, size: 2}\n---\nall\n",
        ),
    ]);
    assert_eq!(
        errors(&tmp),
        [
            "content/tags/all.md: `from`: there is no taxonomy `tags`; this site declares none",
            "content/tags/term.md: `from`: there is no taxonomy `tags`; this site declares none",
        ]
    );
    tmp.child("reuben.toml")
        .write_str("[taxonomies.categories]\n")
        .unwrap();
    assert_eq!(
        errors(&tmp),
        [
            "content/tags/all.md: `from`: there is no taxonomy `tags`; the one taxonomy is `categories`",
            "content/tags/term.md: `from`: there is no taxonomy `tags`; the one taxonomy is `categories`",
        ]
    );
}

#[test]
fn a_paginated_index_of_terms_counts_the_terms_in_the_build() {
    let tmp = term_pages();
    tmp.child("content/tags/all.md")
        .write_str("---\ntitle: All\npaginate: {from: taxonomies.tags, size: 2}\n---\nall\n")
        .unwrap();
    // Four terms without drafts fill two pages; `go` makes five, and a third page.
    built_with(&tmp, false);
    assert!(output(&tmp, "tags/all/index.html").is_some());
    assert!(output(&tmp, "tags/all/page/2/index.html").is_some());
    assert!(output(&tmp, "tags/all/page/3/index.html").is_none());
    built_with(&tmp, true);
    assert!(output(&tmp, "tags/all/page/3/index.html").is_some());
    assert!(output(&tmp, "tags/all/page/4/index.html").is_none());
}

#[test]
fn the_tags_folder_is_a_collection_of_its_index_alone() {
    let tmp = term_pages();
    tmp.child("content/tags/index.md")
        .write_str("---\ntitle: Tags\n---\nn={{ collections.tags.pages.len() }} first={{ collections.tags.pages[0].path }}\n")
        .unwrap();
    built_with(&tmp, true);
    let index = output(&tmp, "tags/index.html").unwrap();
    assert!(index.contains("n=1 first=tags/index.md"), "{index}");
}

#[test]
fn term_pages_follow_trailing_slash() {
    let tmp = term_pages();
    tmp.child("reuben.toml")
        .write_str("title = \"T\"\ntrailing_slash = false\n[taxonomies.tags]\n[taxonomies.tags.slugs]\n\"C++\" = \"cpp\"\n[taxonomies.categories]\n")
        .unwrap();
    tmp.child("content/tags/term.md")
        .write_str("---\ntitle: Tag\nlayout: tag\ngenerate: {from: taxonomies.tags, address: /tags/:slug, title: name}\n---\nterm\n")
        .unwrap();
    built_with(&tmp, false);
    let rust = output(&tmp, "tags/rust.html").unwrap();
    assert!(rust.contains("<h1>Rust</h1>"), "{rust}");
    let site = Site::load(tmp.path()).unwrap();
    let urls: Vec<&str> = site
        .pages
        .iter()
        .filter(|p| p.instance.is_some())
        .map(|p| p.route.url.as_str())
        .collect();
    assert_eq!(
        urls,
        [
            "/tags/cpp",
            "/tags/go",
            "/tags/guide",
            "/tags/rust",
            "/tags/web"
        ]
    );
}

/// Every error of a build with or without `drafts` that fails, as [`errors`] gives them.
fn errors_with(tmp: &TempDir, drafts: bool) -> Vec<String> {
    let failure = build_with(tmp, drafts, None).expect_err("the build should fail");
    let mut out: Vec<String> = failure.errors.iter().map(|e| shown(tmp, e)).collect();
    out.sort();
    out
}

#[test]
fn a_term_page_at_another_pages_address_is_a_collision() {
    let tmp = term_pages();
    tmp.child("content/tags/rust.md")
        .write_str("---\ntitle: R\n---\nr\n")
        .unwrap();
    for drafts in [false, true] {
        let errors = errors_with(&tmp, drafts);
        assert_eq!(errors.len(), 1, "{errors:#?}");
        assert!(
            errors[0].starts_with("content/tags/rust.md: builds to tags/rust/index.html")
                && errors[0].contains("content/tags/term.md (item \"rust\")"),
            "{errors:#?}"
        );
    }
}

#[test]
fn two_terms_whose_names_slugify_alike_collide_under_title() {
    // `C++` and `C#` have slugs of their own, but `:title` slugifies both names to `c`.
    let tmp = site_of(&[
        (
            "reuben.toml",
            "[taxonomies.tags.slugs]\n\"C++\" = \"cpp\"\n\"C#\" = \"csharp\"\n",
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\ntags: [\"C++\", \"C#\"]\n---\na\n",
        ),
        (
            "content/tags/term.md",
            "---\ntitle: Tag\ngenerate: {from: taxonomies.tags, address: \"/tags/:title/\", title: name}\n---\nterm\n",
        ),
    ]);
    let errors = errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].starts_with("content/tags/term.md (item \"cpp\"): builds to tags/c/index.html")
            && errors[0].contains("(item \"csharp\")"),
        "{errors:#?}"
    );
}

#[test]
fn two_generate_files_over_a_taxonomy_are_an_error_with_drafts_too() {
    let tmp = term_pages();
    tmp.child("content/topics/term.md")
        .write_str("---\ntitle: Topic\ndraft: true\ngenerate: {from: taxonomies.tags, address: /topics/:slug/}\n---\nt\n")
        .unwrap();
    for drafts in [false, true] {
        assert_eq!(
            errors_with(&tmp, drafts),
            [
                "content/tags/term.md: content/topics/term.md also makes a page for each `taxonomies.tags` term, but a term has one page; keep one of the files",
                "content/topics/term.md: content/tags/term.md also makes a page for each `taxonomies.tags` term, but a term has one page; keep one of the files",
            ],
            "drafts {drafts}"
        );
    }
}

#[test]
fn term_pages_come_in_slug_order_not_name_order() {
    // By name, `C++`, `Go`, `Rust`, `Web` and `guide` would put `guide` last.
    let site = Site::load(term_pages().path()).unwrap();
    let made: Vec<String> = site
        .pages
        .iter()
        .filter_map(|p| p.instance.as_ref())
        .map(|i| i.slug.to_string())
        .collect();
    assert_eq!(made, ["cpp", "go", "guide", "rust", "web"]);
}

/// Each taxonomy a page's `page.terms` has, as `<name>=` and its terms, each `name|slug|url,`, then `;`.
const SHOW_TERMS: &str = "terms={{ page.terms.keys().map(|k| k + \"=\" + page.terms[k].map(|t| t.name + \"|\" + t.slug + \"|\" + t.url + \",\").reduce(|s, x| s + x, \"\") + \";\") }}";

/// [`term_pages`] with every page, term pages included, showing its `page.terms` as [`SHOW_TERMS`] does.
fn showing_terms() -> TempDir {
    let tmp = term_pages();
    tmp.child("layouts/default.html")
        .write_str(&format!("{SHOW_TERMS}\n{{{{ content }}}}"))
        .unwrap();
    tmp.child("layouts/tag.html")
        .write_str(&format!(
            "<h1>{{{{ page.title }}}}</h1><p>{{{{ item_key }}}}</p>{SHOW_TERMS}"
        ))
        .unwrap();
    tmp
}

/// What [`SHOW_TERMS`] wrote on the page at `rel`.
fn terms_on(tmp: &TempDir, rel: &str) -> String {
    let html = output(tmp, rel).unwrap_or_else(|| panic!("no {rel}"));
    let at = html.find("terms=").unwrap_or_else(|| panic!("{html}"));
    html[at..].lines().next().unwrap().to_string()
}

const NO_TERMS: &str = "terms=categories=;tags=;";

#[test]
fn every_page_has_its_terms_with_their_urls_in_the_order_its_field_lists_them() {
    let tmp = showing_terms();
    for drafts in [false, true] {
        built_with(&tmp, drafts);
        // `rust` once, at its first place, named as most pages write it.
        assert_eq!(
            terms_on(&tmp, "blog/a/index.html"),
            "terms=categories=Sour Things|sour-things|,;tags=Rust|rust|/tags/rust/,Web|web|/tags/web/,;"
        );
        assert_eq!(
            terms_on(&tmp, "blog/b/index.html"),
            "terms=categories=;tags=Rust|rust|/tags/rust/,C++|cpp|/tags/cpp/,;"
        );
        assert_eq!(
            terms_on(&tmp, "guide/one/index.html"),
            "terms=categories=;tags=guide|guide|/tags/guide/,;"
        );
        // Root pages, the tags index, and the term pages carry none, but have every taxonomy.
        for rel in [
            "index.html",
            "about/index.html",
            "tags/index.html",
            "tags/rust/index.html",
            "tags/cpp/index.html",
        ] {
            assert_eq!(terms_on(&tmp, rel), NO_TERMS, "{rel}");
        }
    }
    // A draft lists its terms as any page does, in the one build that has it.
    assert_eq!(
        terms_on(&tmp, "blog/c/index.html"),
        "terms=categories=;tags=Rust|rust|/tags/rust/,Go|go|/tags/go/,;"
    );
}

#[test]
fn every_numbered_page_has_every_taxonomy_and_no_terms() {
    let tmp = showing_terms();
    tmp.child("content/blog/all.md")
        .write_str(
            "---\ntitle: All\ntags: [Rust]\npaginate: {from: taxonomies.tags, size: 2}\n---\nall\n",
        )
        .unwrap();
    built_with(&tmp, false);
    // Page 1 carries its file's terms, as it is the file's own page.
    assert_eq!(
        terms_on(&tmp, "blog/all/index.html"),
        "terms=categories=;tags=Rust|rust|/tags/rust/,;"
    );
    assert_eq!(terms_on(&tmp, "blog/all/page/2/index.html"), NO_TERMS);
}

#[test]
fn a_term_page_a_build_leaves_out_has_no_url_in_that_build() {
    let tmp = showing_terms();
    tmp.child("content/tags/term.md")
        .write_str("---\ntitle: Tag\nlayout: tag\ndraft: true\ngenerate: {from: taxonomies.tags, address: /tags/:slug/, title: name}\n---\nterm\n")
        .unwrap();
    built_with(&tmp, false);
    assert_eq!(
        terms_on(&tmp, "blog/b/index.html"),
        "terms=categories=;tags=Rust|rust|,C++|cpp|,;"
    );
    built_with(&tmp, true);
    assert_eq!(
        terms_on(&tmp, "blog/b/index.html"),
        "terms=categories=;tags=Rust|rust|/tags/rust/,C++|cpp|/tags/cpp/,;"
    );
}

#[test]
fn without_a_term_file_every_url_is_empty_and_the_field_stays_as_written() {
    let tmp = tagged();
    tmp.child("layouts/default.html")
        .write_str(
            "urls={{ page.terms.tags.map(|t| \"(\" + t.url + \")\") }} tags={{ page.tags.len() }} {{ page.tags[0] }}\n{{ content }}",
        )
        .unwrap();
    built_with(&tmp, false);
    let a = output(&tmp, "blog/a/index.html").unwrap();
    assert!(a.contains("urls=()() tags=3 Rust"), "{a}");
    let one = output(&tmp, "guide/one/index.html").unwrap();
    assert!(one.contains("urls=() tags=1 guide"), "{one}");
}

#[test]
fn a_site_with_no_taxonomies_gives_every_page_an_empty_map() {
    let tmp = site_of(&[
        (
            "content/index.md",
            "---\ntitle: Home\ntags: [a]\n---\nhome\n",
        ),
        ("content/blog/a.md", "---\ntitle: A\ntags: [a]\n---\na\n"),
        ("content/blog/b.md", "---\ntitle: B\n---\nb\n"),
        (
            "content/blog/all.md",
            "---\ntitle: All\npaginate: {from: collections.blog, size: 1}\n---\nall\n",
        ),
        (
            "layouts/default.html",
            "terms={{ type_of(page.terms) }} {{ page.terms.len() }} tags={{ page.tags }}\n{{ content }}",
        ),
    ]);
    built_with(&tmp, false);
    for rel in [
        "index.html",
        "blog/a/index.html",
        "blog/all/index.html",
        "blog/all/page/2/index.html",
    ] {
        let html = output(&tmp, rel).unwrap_or_else(|| panic!("no {rel}"));
        assert!(html.contains("terms=map 0"), "{rel}: {html}");
    }
    let a = output(&tmp, "blog/a/index.html").unwrap();
    assert!(a.contains("tags=a"), "{a}");
}

#[test]
fn collection_items_carry_their_pages_terms() {
    let tmp = term_pages();
    tmp.child("content/blog/index.md")
        .write_str("---\ntitle: Blog\n---\nlist={{ collections.blog.pages.map(|p| p.path + \":\" + p.terms.tags.map(|t| t.url + \",\").reduce(|s, x| s + x, \"\") + \";\") }}\n")
        .unwrap();
    built_with(&tmp, false);
    let index = output(&tmp, "blog/index.html").unwrap();
    assert!(
        index.contains("blog/a.md:/tags/rust/,/tags/web/,;")
            && index.contains("blog/b.md:/tags/rust/,/tags/cpp/,;")
            && index.contains("blog/index.md:;"),
        "{index}"
    );
}

#[test]
fn a_collections_where_sees_the_field_as_written_but_not_terms() {
    let tmp = term_pages();
    let config = std::fs::read_to_string(tmp.path().join("reuben.toml")).unwrap();
    tmp.child("reuben.toml")
        .write_str(&format!(
            "{config}[collections.tagged]\nfolders = [\"blog\"]\nwhere = \"page[\\\"terms\\\"] == () && page.tags != ()\"\n"
        ))
        .unwrap();
    tmp.child("content/blog/index.md")
        .write_str(
            "---\ntitle: Blog\n---\ntagged={{ collections.tagged.pages.map(|p| p.title) }}\n",
        )
        .unwrap();
    built_with(&tmp, false);
    let index = output(&tmp, "blog/index.html").unwrap();
    assert!(index.contains("tagged=AB"), "{index}");
}

#[test]
fn a_pages_terms_are_read_only_with_the_copy_first_hint() {
    let tmp = term_pages();
    tmp.child("content/blog/a.md")
        .write_str("---\ntitle: A\ntags: [Rust]\n---\n{{ page.terms.tags.push(1); \"\" }}\n")
        .unwrap();
    tmp.child("content/blog/b.md")
        .write_str(
            "---\ntitle: B\ntags: [Rust]\n---\n{{ page.terms.tags[0].name = \"x\"; \"\" }}\n",
        )
        .unwrap();
    let failure = build_with(&tmp, false, None).expect_err("the build should fail");
    let mut messages: Vec<(String, String)> = failure
        .errors
        .iter()
        .map(|e| {
            let reuben_core::ErrorKind::Script(s) = &e.kind else {
                panic!("{e:?}")
            };
            (shown(&tmp, e), s.message.clone())
        })
        .collect();
    messages.sort();
    assert_eq!(messages.len(), 2, "{messages:#?}");
    let (a, push) = &messages[0];
    assert!(a.starts_with("content/blog/a.md"), "{messages:#?}");
    assert!(
        push.starts_with("Non-pure method 'push' cannot be called on constant")
            && push.contains("so copy it first and call the method on the copy, as in `let tags = page.terms.tags; tags.push(1);`"),
        "{push}"
    );
    let (b, write) = &messages[1];
    assert!(b.starts_with("content/blog/b.md"), "{messages:#?}");
    assert!(
        write.starts_with("Cannot modify constant page") && write.contains("copy"),
        "{write}"
    );
}

#[test]
fn a_copy_of_a_pages_terms_changes_on_that_page_alone() {
    let tmp = showing_terms();
    // The home page shares its empty terms with every page that carries none, and `a.md` has its own.
    let change = "{{ let t = page.terms; t.tags.push(#{name: \"X\", slug: \"x\", url: \"/x/\"}); t.categories.clear(); `changed=${t.tags.len()}` }}";
    tmp.child("content/index.md")
        .write_str(&format!("---\ntitle: Home\n---\n{change}\n"))
        .unwrap();
    tmp.child("content/blog/a.md")
        .write_str(&format!(
            "---\ntitle: A\ndate: 2026-01-01\ntags: [Rust, Web, rust]\ncategories: [Sour Things]\n---\n{change}\n"
        ))
        .unwrap();
    for jobs in [Some(1), Some(8)] {
        let _ = std::fs::remove_dir_all(tmp.path().join("dist"));
        build_with(&tmp, false, jobs).unwrap_or_else(|f| panic!("{:#?}", f.errors));
        let home = output(&tmp, "index.html").unwrap();
        assert!(home.contains("changed=1"), "{home}");
        assert_eq!(terms_on(&tmp, "index.html"), NO_TERMS);
        let a = output(&tmp, "blog/a/index.html").unwrap();
        assert!(a.contains("changed=3"), "{a}");
        assert_eq!(
            terms_on(&tmp, "blog/a/index.html"),
            "terms=categories=Sour Things|sour-things|,;tags=Rust|rust|/tags/rust/,Web|web|/tags/web/,;"
        );
        for rel in [
            "about/index.html",
            "tags/index.html",
            "tags/rust/index.html",
        ] {
            assert_eq!(terms_on(&tmp, rel), NO_TERMS, "jobs {jobs:?}: {rel}");
        }
    }
}

#[test]
fn a_closure_reading_a_pages_terms_inside_a_method_on_them_renders() {
    let tmp = term_pages();
    tmp.child("content/blog/a.md")
        .write_str("---\ntitle: A\ntags: [Rust, Web]\n---\nlens={{ page.terms.tags.map(|t| page.terms.tags.len() + 1) }}\n")
        .unwrap();
    built_with(&tmp, false);
    let a = output(&tmp, "blog/a/index.html").unwrap();
    assert!(a.contains("lens=33"), "{a}");
}

#[test]
fn every_numbered_page_of_a_carrier_over_a_collection_has_every_taxonomy_and_no_terms() {
    let tmp = showing_terms();
    tmp.child("content/blog/all.md")
        .write_str("---\ntitle: All\ntags: [Rust]\npaginate: {from: collections.blog, size: 1}\n---\nall\n")
        .unwrap();
    built_with(&tmp, false);
    assert_eq!(
        terms_on(&tmp, "blog/all/index.html"),
        "terms=categories=;tags=Rust|rust|/tags/rust/,;"
    );
    assert_eq!(terms_on(&tmp, "blog/all/page/2/index.html"), NO_TERMS);
}

#[test]
fn a_collections_where_that_reads_terms_is_an_error_naming_the_field_as_written() {
    let tmp = term_pages();
    let config = std::fs::read_to_string(tmp.path().join("reuben.toml")).unwrap();
    tmp.child("reuben.toml")
        .write_str(&format!(
            "{config}[collections.rusty]\nfolders = [\"blog\"]\nwhere = \"page.terms.tags.len() > 0\"\n"
        ))
        .unwrap();
    let errors = errors(&tmp);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].contains("`where` doesn't see `page.terms`")
            && errors[0].contains("read the taxonomy field as written, such as `page.tags`"),
        "{errors:#?}"
    );
}

/// [`term_pages`] with the tags index listing every term with its count, and each term page listing its pages'
/// titles and its count.
fn listing() -> TempDir {
    let tmp = term_pages();
    tmp.child("content/tags/index.md")
        .write_str(&format!("---\ntitle: Tags\n---\n{LIST}\n"))
        .unwrap();
    tmp.child("layouts/tag.html")
        .write_str("<h1>{{ page.title }}</h1><p>{{ item_key }}</p>pages={{ item.pages.map(|p| p.title) }} count={{ item.count }}\n")
        .unwrap();
    tmp
}

const LIST: &str = "{% let list = \"\"; for t in taxonomies.tags { list += `- [${t.name}](${t.url}) (${t.count})` + \"\\n\"; } %}\n{{ markdown(list) }}";

/// The `<li>` items of the tags index, as text.
fn listed(tmp: &TempDir) -> Vec<String> {
    let html = output(tmp, "tags/index.html").unwrap();
    html.split("<li>")
        .skip(1)
        .map(|li| li.split("</li>").next().unwrap().to_string())
        .collect()
}

/// What the term page at `/tags/<slug>/` wrote after `pages=`.
fn term_line(tmp: &TempDir, slug: &str) -> String {
    let html =
        output(tmp, &format!("tags/{slug}/index.html")).unwrap_or_else(|| panic!("no {slug}"));
    let at = html.find("pages=").unwrap_or_else(|| panic!("{html}"));
    html[at..].lines().next().unwrap().to_string()
}

#[test]
fn scripts_see_every_term_with_its_count_in_slug_order() {
    let tmp = listing();
    built_with(&tmp, false);
    assert_eq!(
        listed(&tmp),
        [
            "<a href=\"/tags/cpp/\">C++</a> (1)",
            "<a href=\"/tags/guide/\">guide</a> (1)",
            "<a href=\"/tags/rust/\">Rust</a> (2)",
            "<a href=\"/tags/web/\">Web</a> (1)",
        ]
    );
    // The draft `c.md` adds `go`, which only it carries, and counts toward `rust`.
    built_with(&tmp, true);
    assert_eq!(
        listed(&tmp),
        [
            "<a href=\"/tags/cpp/\">C++</a> (1)",
            "<a href=\"/tags/go/\">Go</a> (1)",
            "<a href=\"/tags/guide/\">guide</a> (1)",
            "<a href=\"/tags/rust/\">Rust</a> (3)",
            "<a href=\"/tags/web/\">Web</a> (1)",
        ]
    );
}

#[test]
fn a_term_pages_item_lists_its_pages_in_the_taxonomys_sort() {
    let tmp = listing();
    built_with(&tmp, false);
    assert_eq!(term_line(&tmp, "rust"), "pages=AB count=2");
    assert_eq!(term_line(&tmp, "guide"), "pages=One count=1");
    built_with(&tmp, true);
    assert_eq!(term_line(&tmp, "rust"), "pages=ABC count=3");
    assert_eq!(term_line(&tmp, "go"), "pages=C count=1");
    let config = std::fs::read_to_string(tmp.path().join("reuben.toml")).unwrap();
    tmp.child("reuben.toml")
        .write_str(&config.replace(
            "[taxonomies.tags]\n",
            "[taxonomies.tags]\nsort = \"-date\"\n",
        ))
        .unwrap();
    built_with(&tmp, false);
    assert_eq!(term_line(&tmp, "rust"), "pages=BA count=2");
    built_with(&tmp, true);
    assert_eq!(term_line(&tmp, "rust"), "pages=CBA count=3");
    // Pages with the same date, or none, go by path.
    for page in ["a", "b"] {
        let path = tmp.path().join(format!("content/blog/{page}.md"));
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("date: 2026-01-01", "date: 2026-02-01")).unwrap();
    }
    built_with(&tmp, false);
    assert_eq!(term_line(&tmp, "rust"), "pages=AB count=2");
}

#[test]
fn a_terms_pages_are_items_with_summaries_and_terms_even_outside_every_collection() {
    let tmp = listing();
    let config = std::fs::read_to_string(tmp.path().join("reuben.toml")).unwrap();
    tmp.child("reuben.toml")
        .write_str(&format!("{config}[collections.blog]\nexclude = [\"blog/archived\"]\nwhere = \"page.title != \\\"Hidden\\\"\"\n"))
        .unwrap();
    tmp.child("content/blog/archived/x.md")
        .write_str("---\ntitle: X\ntags: [Web]\n---\nThe archived page.\n")
        .unwrap();
    tmp.child("content/blog/hidden.md")
        .write_str("---\ntitle: Hidden\ndescription: Not listed.\ntags: [Web, Rust]\n---\nhidden\n")
        .unwrap();
    tmp.child("layouts/tag.html")
        .write_str("pages={{ item.pages.map(|p| `${p.title}|${p.summary}|${p.collections.len()}|${p.terms.tags.map(|t| t.slug)};`) }} count={{ item.count }}\n")
        .unwrap();
    built_with(&tmp, false);
    assert_eq!(
        term_line(&tmp, "web"),
        "pages=A|a|1|[&quot;rust&quot;, &quot;web&quot;];X|The archived page.|0|[&quot;web&quot;];Hidden|Not listed.|0|[&quot;web&quot;, &quot;rust&quot;]; count=3",
    );
    assert!(listed(&tmp).contains(&"<a href=\"/tags/web/\">Web</a> (3)".to_string()));
}

#[test]
fn a_paginated_index_of_terms_has_the_term_maps_as_its_items() {
    let tmp = listing();
    tmp.child("content/tags/all.md")
        .write_str("---\ntitle: All\npaginate: {from: taxonomies.tags, size: 2}\n---\nitems={{ pager.items.map(|t| `${t.slug}:${t.count}:${t.url}:${t.pages.len()};`) }}\n")
        .unwrap();
    built_with(&tmp, false);
    let items = |rel: &str| {
        let html = output(&tmp, rel).unwrap();
        let at = html.find("items=").unwrap();
        html[at..].lines().next().unwrap().to_string()
    };
    assert_eq!(
        items("tags/all/index.html"),
        "items=cpp:1:/tags/cpp/:1;guide:1:/tags/guide/:1;</p>"
    );
    assert_eq!(
        items("tags/all/page/2/index.html"),
        "items=rust:2:/tags/rust/:2;web:1:/tags/web/:1;</p>"
    );
    built_with(&tmp, true);
    assert_eq!(
        items("tags/all/page/2/index.html"),
        "items=guide:1:/tags/guide/:1;rust:3:/tags/rust/:3;</p>"
    );
    assert_eq!(
        items("tags/all/page/3/index.html"),
        "items=web:1:/tags/web/:1;</p>"
    );
}

#[test]
fn a_draft_only_term_and_draft_pages_are_in_the_lists_only_with_drafts() {
    let tmp = listing();
    tmp.child("content/index.md")
        .write_str("---\ntitle: Home\n---\nterms={{ taxonomies.tags.map(|t| `${t.slug}:${t.count}:${t.url}:${t.pages.map(|p| p.title)};`) }}\n")
        .unwrap();
    built_with(&tmp, false);
    let home = output(&tmp, "index.html").unwrap();
    assert!(
        home.contains("terms=cpp:1:/tags/cpp/:[&quot;B&quot;];guide:1:/tags/guide/:[&quot;One&quot;];rust:2:/tags/rust/:[&quot;A&quot;, &quot;B&quot;];web:1:/tags/web/:[&quot;A&quot;];</p>"),
        "{home}"
    );
    built_with(&tmp, true);
    let home = output(&tmp, "index.html").unwrap();
    assert!(
        home.contains(";go:1:/tags/go/:[&quot;C&quot;];")
            && home.contains(";rust:3:/tags/rust/:[&quot;A&quot;, &quot;B&quot;, &quot;C&quot;];"),
        "{home}"
    );
}

#[test]
fn without_a_term_file_every_terms_url_is_empty_in_taxonomies() {
    let tmp = tagged();
    tmp.child("content/index.md")
        .write_str("---\ntitle: Home\n---\nurls={{ taxonomies.tags.map(|t| `${t.slug}=${t.url};`) }} {{ taxonomies.categories.map(|t| t.name) }}\n")
        .unwrap();
    built_with(&tmp, false);
    let home = output(&tmp, "index.html").unwrap();
    assert!(
        home.contains("urls=cpp=;guide=;rust=;web=; Sour Things"),
        "{home}"
    );
}

#[test]
fn a_site_with_no_taxonomies_gives_scripts_an_empty_taxonomies() {
    let tmp = site_of(&[
        ("reuben.toml", "title = \"T\"\n"),
        (
            "content/index.md",
            "---\ntitle: Home\ntags: [Rust]\n---\nnone={{ taxonomies == #{} }}\n",
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\ntags: [Rust]\n---\nnone={{ taxonomies.len() }}\n",
        ),
    ]);
    built_with(&tmp, false);
    assert!(output(&tmp, "index.html").unwrap().contains("none=true"));
    assert!(
        output(&tmp, "blog/a/index.html")
            .unwrap()
            .contains("none=0")
    );
}

#[test]
fn taxonomies_its_terms_and_a_term_pages_item_are_read_only_with_the_copy_first_hint() {
    let tmp = listing();
    tmp.child("content/blog/a.md")
        .write_str("---\ntitle: A\ntags: [Rust]\n---\n{{ taxonomies.tags.push(1); \"\" }}\n")
        .unwrap();
    tmp.child("content/blog/b.md")
        .write_str("---\ntitle: B\ntags: [Rust]\n---\n{{ taxonomies.extra = 1; \"\" }}\n")
        .unwrap();
    tmp.child("content/guide/one.md")
        .write_str("---\ntitle: One\n---\n{{ taxonomies.tags[0].name = \"x\"; \"\" }}\n")
        .unwrap();
    tmp.child("layouts/tag.html")
        .write_str("{{ item.pages = 1; item.count }}\n")
        .unwrap();
    tmp.child("content/tags/all.md")
        .write_str("---\ntitle: All\npaginate: {from: taxonomies.tags, size: 9}\n---\n{{ pager.items[0].count = 9; \"\" }}\n")
        .unwrap();
    let failure = build_with(&tmp, false, None).expect_err("the build should fail");
    let mut messages: Vec<(String, String)> = failure
        .errors
        .iter()
        .map(|e| {
            let reuben_core::ErrorKind::Script(s) = &e.kind else {
                panic!("{e:?}")
            };
            (shown(&tmp, e), s.message.clone())
        })
        .collect();
    messages.sort();
    let on = |path: &str| {
        messages
            .iter()
            .filter(|(at, _)| at.starts_with(path))
            .map(|(_, m)| m.as_str())
            .collect::<Vec<_>>()
    };
    let push = on("content/blog/a.md");
    assert!(
        push.len() == 1
            && push[0].starts_with("Non-pure method 'push' cannot be called on constant")
            && push[0].contains("so copy it first and call the method on the copy, as in `let tags = taxonomies.tags; tags.push(1);`"),
        "{messages:#?}"
    );
    for path in [
        "content/blog/b.md",
        "content/guide/one.md",
        "content/tags/all.md",
    ] {
        let write = on(path);
        assert!(
            write.len() == 1
                && write[0].starts_with("Cannot modify constant")
                && write[0].contains("copy"),
            "{path}: {messages:#?}"
        );
    }
    // The layout's error is one, listing every term page.
    let item = on("layouts/tag.html");
    assert!(
        item.len() == 1
            && item[0].starts_with("Cannot modify constant item")
            && item[0].contains("copy"),
        "{messages:#?}"
    );
}

/// Rhai copies a value on `let` and a collection has nothing that changes it, so this passes today by construction;
/// it guards against a regression that made the items, or the array `.pages` gives, Rhai shared values, which a
/// copy would still point into.
#[test]
fn a_copy_of_taxonomies_or_an_item_changes_on_that_page_alone() {
    let tmp = listing();
    let change = "{{ let t = taxonomies.tags; t.sort(|a, b| b.count - a.count); t[0].name = \"X\"; let p = t[0].pages.pages; p[0].title = \"Z\"; p.clear(); t.push(1); let all = taxonomies; all.tags.clear(); `changed=${t[0].slug}:${t.len()}` }}";
    for page in ["content/blog/a.md", "content/guide/one.md"] {
        let text = std::fs::read_to_string(tmp.path().join(page)).unwrap();
        tmp.child(page)
            .write_str(&format!("{text}{change}\n"))
            .unwrap();
    }
    tmp.child("layouts/tag.html")
        .write_str("{{ let i = item; i.pages = []; i.count = 0; let p = item.pages.pages; p.push(1); p[0].title = \"X\"; \"\" }}pages={{ item.pages.pages.map(|p| p.title) }} count={{ item.count }}\n")
        .unwrap();
    tmp.child("content/tags/all.md")
        .write_str("---\ntitle: All\npaginate: {from: taxonomies.tags, size: 9}\n---\n{{ let items = pager.items; items[0].count = 9; items.clear(); \"\" }}items={{ pager.items.map(|t| t.count) }}\n")
        .unwrap();
    for jobs in [Some(1), Some(8)] {
        let _ = std::fs::remove_dir_all(tmp.path().join("dist"));
        build_with(&tmp, false, jobs).unwrap_or_else(|f| panic!("{:#?}", f.errors));
        for page in ["blog/a/index.html", "guide/one/index.html"] {
            let html = output(&tmp, page).unwrap();
            assert!(html.contains("changed=rust:5"), "{jobs:?} {page}: {html}");
        }
        assert_eq!(
            listed(&tmp),
            [
                "<a href=\"/tags/cpp/\">C++</a> (1)",
                "<a href=\"/tags/guide/\">guide</a> (1)",
                "<a href=\"/tags/rust/\">Rust</a> (2)",
                "<a href=\"/tags/web/\">Web</a> (1)",
            ],
            "{jobs:?}"
        );
        assert_eq!(term_line(&tmp, "rust"), "pages=AB count=2", "{jobs:?}");
        assert_eq!(term_line(&tmp, "web"), "pages=A count=1", "{jobs:?}");
        let all = output(&tmp, "tags/all/index.html").unwrap();
        assert!(all.contains("items=1121"), "{jobs:?}: {all}");
    }
}

#[test]
fn a_closure_reading_taxonomies_inside_a_method_on_it_renders_on_many_threads() {
    let mut files: Vec<(String, String)> = vec![(
        "reuben.toml".into(),
        "title = \"T\"\n[taxonomies.tags]\n".into(),
    )];
    for i in 0..200 {
        files.push((
            format!("content/blog/p{i:03}.md"),
            format!(
                "---\ntitle: P{i}\ntags: [t{}, u{}]\n---\nlens={{{{ taxonomies.tags.map(|t| taxonomies.tags.len()) }}}}\n",
                i % 3,
                i % 2
            ),
        ));
    }
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let tmp = site_of(&files);
    build_with(&tmp, false, Some(8)).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    for i in [0, 99, 199] {
        let html = output(&tmp, &format!("blog/p{i:03}/index.html")).unwrap();
        assert!(html.contains("lens=55555"), "{html}");
    }
}

#[test]
fn an_include_sees_taxonomies_only_when_passed_and_a_where_never() {
    let tmp = listing();
    tmp.child("includes/peek.rhai")
        .write_str("include.t.tags.len()\n")
        .unwrap();
    tmp.child("content/index.md")
        .write_str(
            "---\ntitle: Home\n---\npassed={{ include(\"peek.rhai\", #{ t: taxonomies }) }}\n",
        )
        .unwrap();
    built_with(&tmp, false);
    let home = output(&tmp, "index.html").unwrap();
    assert!(home.contains("passed=<p>4</p>"), "{home}");

    tmp.child("includes/blind.rhai")
        .write_str("taxonomies.tags.len()\n")
        .unwrap();
    tmp.child("content/about.md")
        .write_str("---\ntitle: About\n---\n{{ include(\"blind.rhai\") }}\n")
        .unwrap();
    let found = errors(&tmp);
    assert!(
        found.len() == 1
            && found[0].starts_with("includes/blind.rhai: ")
            && found[0].contains("Variable not found: taxonomies"),
        "{found:#?}"
    );
    tmp.child("content/about.md")
        .write_str("---\ntitle: About\n---\nabout\n")
        .unwrap();
    let config = std::fs::read_to_string(tmp.path().join("reuben.toml")).unwrap();
    tmp.child("reuben.toml")
        .write_str(&format!(
            "{config}[collections.rusty]\nfolders = [\"blog\"]\nwhere = \"taxonomies.tags.len() > 0\"\n"
        ))
        .unwrap();
    let found = errors(&tmp);
    assert!(
        found.len() == 1 && found[0].contains("Undefined variable: taxonomies"),
        "{found:#?}"
    );
}

#[test]
fn a_terms_pages_are_a_list_as_a_collection_is() {
    let tmp = site_of(&[
        ("reuben.toml", "title = \"T\"\n[taxonomies.tags]\n"),
        ("content/blog/a.md", "---\ntitle: A\ntags: [Rust]\n---\na\n"),
        ("content/blog/b.md", "---\ntitle: B\ntags: [Rust]\n---\nb\n"),
        (
            "content/index.md",
            "---\ntitle: Home\n---\nterm={{ show(taxonomies.tags[0].pages) }}\n\ncollection={{ show(collections.blog) }}\n",
        ),
        (
            "content/index.rhai",
            "fn show(list) {\n    let titles = \"\";\n    for p in list { titles += p.title; }\n    `${type_of(list)}|${list.len()}|${list[1].title}|${titles}|${list.map(|p| p.title)}|${list.filter(|p| p.title == \"B\").len()}|${list.sort_by(\"-title\").map(|p| p.title)}|${type_of(list.pages)}|${list.pages.len()}`\n}\n",
        ),
    ]);
    built_with(&tmp, false);
    let home = output(&tmp, "index.html").unwrap();
    let line = |name: &str| {
        let at = home
            .find(&format!("{name}="))
            .unwrap_or_else(|| panic!("{home}"));
        home[at + name.len() + 1..]
            .split("</p>")
            .next()
            .unwrap()
            .to_string()
    };
    assert_eq!(line("term"), line("collection"), "{home}");
    assert!(line("term").starts_with("Collection|2|B|AB|"), "{home}");
}

#[test]
fn a_draft_term_file_gives_no_url_without_drafts_but_counts_and_lists_its_pages() {
    let tmp = listing();
    let term = std::fs::read_to_string(tmp.path().join("content/tags/term.md")).unwrap();
    tmp.child("content/tags/term.md")
        .write_str(&term.replace("title: Tag\n", "title: Tag\ndraft: true\n"))
        .unwrap();
    tmp.child("content/index.md")
        .write_str("---\ntitle: Home\n---\nterms={{ taxonomies.tags.map(|t| `${t.slug}=${t.url}:${t.count}:${t.pages.len()};`) }}\n")
        .unwrap();
    built_with(&tmp, false);
    let home = output(&tmp, "index.html").unwrap();
    assert!(
        home.contains("terms=cpp=:1:1;guide=:1:1;rust=:2:2;web=:1:1;</p>"),
        "{home}"
    );
    built_with(&tmp, true);
    let home = output(&tmp, "index.html").unwrap();
    assert!(
        home.contains("terms=cpp=/tags/cpp/:1:1;go=/tags/go/:1:1;guide=/tags/guide/:1:1;rust=/tags/rust/:3:3;web=/tags/web/:1:1;</p>"),
        "{home}"
    );
}

#[test]
fn an_indexed_item_put_in_a_scripts_own_array_can_be_changed_there() {
    let tmp = listing();
    with_blog(&tmp);
    let mut code = Vec::new();
    for list in ["collections.blog", "item.pages"] {
        for write in [
            "let a = []; a.push({L}[0]); a[0].title = \"Z\"; a[0].title",
            "let a = []; a += [{L}[0]]; a[0].title = \"Z\"; a[0].title",
            "let a = []; a.append([{L}[0]]); a[0].title = \"Z\"; a[0].title",
            "let a = []; a.push({L}[0]); a[0].tags.push(\"Z\"); a[0].tags[-1]",
            "let a = []; a.push({L}[0]); a[0] = \"Z\"; a[0]",
            "let c = {L}; let a = [c[0]]; a[0].title = \"Z\"; a[0].title",
        ] {
            code.push(format!("{{{{ {} }}}}", write.replace("{L}", list)));
        }
    }
    tmp.child("layouts/tag.html")
        .write_str(&format!("writes={}\n", code.join("|")))
        .unwrap();
    build_with(&tmp, false, Some(1)).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    let rust = output(&tmp, "tags/rust/index.html").unwrap();
    let line = rust
        .split("writes=")
        .nth(1)
        .unwrap()
        .lines()
        .next()
        .unwrap();
    assert_eq!(line, ["Z"; 12].join("|"), "{rust}");
}

/// A write through a collection's index changes a copy of the item, which is dropped, as in 0.8.
#[test]
fn a_write_through_a_collections_index_changes_nothing() {
    let tmp = listing();
    with_blog(&tmp);
    tmp.child("layouts/tag.html")
        .write_str("blog={{ let c = collections.blog; let was = c[0].title; c[0].title = \"Z\"; c[0].tags.push(\"Z\"); c[0].title == was && !c[0].tags.contains(\"Z\") }} term={{ let t = item; let was = t.pages[0].title; t.pages[0].title = \"Z\"; t.pages[0].title == was }}\n")
        .unwrap();
    build_with(&tmp, false, Some(1)).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    let rust = output(&tmp, "tags/rust/index.html").unwrap();
    assert!(rust.contains("blog=true term=true"), "{rust}");
}

#[test]
fn assigning_to_a_collections_pages_or_tree_is_an_error_naming_a_copy_that_works() {
    for (write, advice, copy) in [
        (
            "collections.blog.pages = [];",
            "`let p = collections.blog.pages; p[0].title = \"New\";`",
            "let p = collections.blog.pages; p[0].title = \"Z\"; p[0].title",
        ),
        (
            "let c = collections.blog; c.pages = [];",
            "`let p = item.pages.pages;`",
            "let p = item.pages.pages; p[0].title = \"Z\"; p[0].title",
        ),
        (
            "let c = collections.blog; c.tree = #{};",
            "`let tree = collections.blog.tree;`",
            "let tree = collections.blog.tree; tree.x = \"Z\"; tree.x",
        ),
    ] {
        let tmp = listing();
        with_blog(&tmp);
        tmp.child("layouts/tag.html")
            .write_str(&format!("{{{{ {write} \"\" }}}}\n"))
            .unwrap();
        let failure = build_with(&tmp, false, Some(1)).expect_err(write);
        let messages: Vec<String> = failure.errors.iter().map(|e| e.to_string()).collect();
        assert!(
            messages.iter().any(|m| m.contains(advice)),
            "{write}: {messages:#?}"
        );
        tmp.child("layouts/tag.html")
            .write_str(&format!("copy={{{{ {copy} }}}}\n"))
            .unwrap();
        build_with(&tmp, false, Some(1)).unwrap_or_else(|f| panic!("{copy}: {:#?}", f.errors));
        let rust = output(&tmp, "tags/rust/index.html").unwrap();
        assert!(rust.contains("copy=Z"), "{copy}: {rust}");
    }
}

/// Declares the collection `blog` on `tmp`.
fn with_blog(tmp: &TempDir) {
    let config = std::fs::read_to_string(tmp.path().join("reuben.toml")).unwrap();
    tmp.child("reuben.toml")
        .write_str(&format!("{config}[collections.blog]\n"))
        .unwrap();
}

#[test]
fn an_include_gets_a_term_an_item_or_a_collection_with_its_pages_as_a_list() {
    let tmp = listing();
    with_blog(&tmp);
    tmp.child("includes/titles.rhai")
        .write_str("let titles = \"\";\nfor p in include.pages { titles += p.title; }\n`${type_of(include.pages)}:${titles}`\n")
        .unwrap();
    tmp.child("layouts/tag.html")
        .write_str("item={{ include(\"titles.rhai\", #{ pages: item.pages }) }} whole={{ include(\"titles.rhai\", item) }}\n")
        .unwrap();
    tmp.child("content/index.md")
        .write_str("---\ntitle: Home\n---\nterm={{ include(\"titles.rhai\", taxonomies.tags[2]) }}\n\nblog={{ include(\"titles.rhai\", #{ pages: collections.blog }) }}\n\nmembers={{ include(\"titles.rhai\", #{ pages: collections.blog.pages }) }}\n")
        .unwrap();
    build_with(&tmp, false, Some(1)).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    let rust = output(&tmp, "tags/rust/index.html").unwrap();
    assert!(rust.contains("item=<p>array:AB</p>"), "{rust}");
    assert!(rust.contains("whole=<p>array:AB</p>"), "{rust}");
    let home = output(&tmp, "index.html").unwrap();
    assert!(home.contains("term=<p>array:AB</p>"), "{home}");
    let blog = home
        .split("blog=")
        .nth(1)
        .unwrap()
        .split("</p>")
        .next()
        .unwrap();
    let members = home
        .split("members=")
        .nth(1)
        .unwrap()
        .split("</p>")
        .next()
        .unwrap();
    assert!(blog.starts_with("<p>array:"), "{home}");
    assert_eq!(blog, members, "{home}");
}

/// Every pure call on an item fetched through a collection's index, which Rhai writes back through the index when the
/// collection has a setter for it.
const INDEXED_READS: [&str; 5] = [
    "{L}[0].keys().len()",
    "{L}[0].tags.contains(\"x\")",
    "{L}[0].tags.len()",
    "{L}[0].get(\"title\")",
    "{L}[0].terms.to_json()",
];

#[test]
fn a_call_that_only_reads_an_indexed_collection_item_works_on_a_constant_and_a_copy() {
    let tmp = listing();
    with_blog(&tmp);
    let mut reads = Vec::new();
    for list in ["collections.blog", "item.pages"] {
        for copy in [false, true] {
            let at = if copy { "c" } else { list };
            for read in INDEXED_READS {
                let code = read.replace("{L}", at);
                let set = if copy {
                    format!("let c = {list}; ")
                } else {
                    String::new()
                };
                reads.push(format!("{{{{ {set}type_of({code}) }}}}"));
            }
        }
    }
    reads.push("{{ let n = 0; for p in collections.blog { n += p.keys().len(); } n > 0 }}".into());
    reads.push("{{ let n = 0; for p in item.pages { n += p.keys().len(); } n > 0 }}".into());
    tmp.child("layouts/tag.html")
        .write_str(&format!("reads={}\n", reads.join("|")))
        .unwrap();
    build_with(&tmp, false, Some(1)).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    let rust = output(&tmp, "tags/rust/index.html").unwrap();
    let line = rust.split("reads=").nth(1).unwrap().lines().next().unwrap();
    let one = "i64|bool|i64|string|string";
    assert_eq!(line, format!("{one}|{one}|{one}|{one}|true|true"), "{rust}");
}

#[test]
fn a_term_no_page_carries_any_more_leaves_no_page_and_no_redirect() {
    let tmp = site_of(&[
        (
            "reuben.toml",
            "title = \"S\"\nsitemap = true\nbase_url = \"https://x.dev/\"\n[taxonomies.tags]\n",
        ),
        ("content/blog/a.md", "---\ntitle: A\ntags: [Rust]\n---\na\n"),
        (
            "content/blog/b.md",
            "---\ntitle: B\n---\n[r](/tags/rust/)\n",
        ),
        (
            "content/tags/term.md",
            "---\ntitle: Tag\ngenerate: {from: taxonomies.tags, address: /tags/:slug/, prev_address: /topics/:slug/, title: name}\n---\nterm\n",
        ),
    ]);
    let broken = |report: &BuildReport| -> Vec<String> {
        report
            .findings
            .iter()
            .filter(|f| f.rule == reuben_a11y::Rule::LinkTarget)
            .map(|f| f.message.clone())
            .collect()
    };
    let report = build_with(&tmp, false, None).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    assert_eq!(broken(&report), Vec::<String>::new());
    assert!(output(&tmp, "tags/rust/index.html").is_some());
    // The only spelling becomes another term, built into the same output folder.
    tmp.child("content/blog/a.md")
        .write_str("---\ntitle: A\ntags: [rustlang]\n---\na\n")
        .unwrap();
    let report = build_with(&tmp, false, None).unwrap_or_else(|f| panic!("{:#?}", f.errors));
    assert_eq!(term_dirs(&tmp), ["rustlang"]);
    assert_eq!(output(&tmp, "tags/rust/index.html"), None);
    let sitemap = output(&tmp, "sitemap.xml").unwrap();
    assert!(
        sitemap.contains("<loc>https://x.dev/tags/rustlang/</loc>"),
        "{sitemap}"
    );
    assert!(!sitemap.contains("/tags/rust/"), "{sitemap}");
    assert_eq!(
        output(&tmp, "_redirects").unwrap(),
        "/topics/rustlang/ /tags/rustlang/ 301\n"
    );
    assert_eq!(output(&tmp, "topics/rust/index.html"), None);
    assert_eq!(
        broken(&report),
        ["links to `/tags/rust/`, which isn't built"]
    );
}

/// A `_dir.toml` that fails to load gives its pages none of its defaults, so its own taxonomy fields are checked on
/// it, beside its other errors, once however many pages are under it, and each entry's problem too.
#[test]
fn a_broken_dir_toml_reports_its_own_taxonomy_fields() {
    let tmp = site_of(&[
        ("reuben.toml", "[taxonomies.tags]\n[taxonomies.topics]\n"),
        (
            "content/notes/_dir.toml",
            "terms = 1\ntags = \"x\"\ntopics = [\"ok\", true]\nslug = \"a b\"\n",
        ),
        ("content/notes/n.md", "---\ntitle: N\n---\nn\n"),
        ("content/notes/m.md", "---\naddress: /:nope/\n---\nm\n"),
        ("content/notes/deep/o.md", "---\ntitle: O\n---\no\n"),
    ]);
    let all = errors(&tmp);
    // Only the `_dir.toml`'s own: the page that fails to load under it doesn't report the field again.
    assert_eq!(all.len(), 4, "{all:#?}");
    let errors = on(&all, "content/notes/_dir.toml");
    assert_eq!(errors.len(), 4, "{all:#?}");
    for words in [
        "`terms`",
        "`slug`",
        "`tags` must be a list, even of one term; write it as `[\"x\"]`",
        "`topics`: entry 2 is true or false, not text or a number",
    ] {
        assert!(
            errors.iter().any(|e| e.contains(words)),
            "{words}: {all:#?}"
        );
    }
}

/// A `_dir.toml`'s own taxonomy fields are checked whether or not it loads and whether or not any page is under it,
/// so fixing its other errors never hides one.
#[test]
fn a_dir_tomls_taxonomy_fields_are_checked_with_no_page_under_it() {
    for (text, count) in [("tags = \"x\"\n", 1), ("tags = \"x\"\nterms = 1\n", 2)] {
        let tmp = site_of(&[
            ("reuben.toml", "[taxonomies.tags]\n"),
            ("content/index.md", "---\ntitle: Home\n---\nhi\n"),
            ("content/notes/_dir.toml", text),
        ]);
        let all = errors(&tmp);
        assert_eq!(all.len(), count, "{text:?}: {all:#?}");
        assert!(
            all.contains(
                &"content/notes/_dir.toml: `tags` must be a list, even of one term; write it as `[\"x\"]`"
                    .to_string()
            ),
            "{text:?}: {all:#?}"
        );
    }
}

/// A `_dir.toml` with no page under it is checked for errors only: it uses no `slugs` entry and writes no spelling,
/// whether it loads or not, so the warnings are the pages' alone.
#[test]
fn a_pageless_dir_toml_uses_no_slugs_entry_and_writes_no_spelling() {
    for broken in ["", "terms = 1\n"] {
        let tmp = site_of(&[
            (
                "reuben.toml",
                "[taxonomies.tags.slugs]\n\"Golang\" = \"go\"\n",
            ),
            ("content/blog/a.md", "---\ntitle: A\ntags: [Rust]\n---\na\n"),
            (
                "content/notes/_dir.toml",
                &format!("{broken}tags = [\"Golang\", \"rust\"]\n"),
            ),
        ]);
        let want =
            ["reuben.toml: `taxonomies.tags.slugs.Golang` maps a term no page uses".to_string()];
        if broken.is_empty() {
            for drafts in [false, true] {
                assert_eq!(warnings(&tmp, drafts), want, "{broken:?}");
            }
        } else {
            let failure = build(&tmp).expect_err("the `_dir.toml` is broken");
            let warned: Vec<&str> = failure.warnings.iter().map(String::as_str).collect();
            assert_eq!(warned, want, "{broken:?}");
        }
    }
}

#[test]
fn a_member_that_carries_terms_keeps_its_item_for_its_own_generated_page() {
    let tmp = listing();
    with_blog(&tmp);
    tmp.child("content/cards/card.md")
        .write_str("---\ntitle: T\ngenerate:\n  from: collections.blog\n  address: /cards/:slug/\n  title: title\n---\ncard={{ item.title }}:{{ item.tags.len() }}\n")
        .unwrap();
    for jobs in [Some(1), Some(4)] {
        build_with(&tmp, false, jobs).unwrap_or_else(|f| panic!("{:#?}", f.errors));
        let card = output(&tmp, "cards/a/index.html").unwrap();
        assert!(card.contains("card=A:3"), "{card}");
        assert_eq!(term_line(&tmp, "rust"), "pages=AB count=2", "{jobs:?}");
    }
}
