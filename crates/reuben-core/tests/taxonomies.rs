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
