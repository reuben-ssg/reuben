//! The script warnings: `missing-field`, reads of a page field, data file or data key that no page or data file
//! has, and `shadowed-function`, script functions that replace one of Reuben's helpers or a Rhai built-in.

use std::collections::BTreeSet;

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_a11y::Rule;
use reuben_core::check::Finding;
use reuben_core::doc::Span;
use reuben_core::incremental::{Incremental, cache_dir};
use reuben_core::site::{Failure, LoadOptions, RenderOptions, RenderResult, Site};

fn site(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

/// The load `reuben check` makes, which turns `missing-field` on unless the site switches it off.
fn lint() -> LoadOptions {
    LoadOptions {
        lint: true,
        ..Default::default()
    }
}

/// Every finding of `rule` in a result, whether or not the render failed.
fn of_rule(result: RenderResult, rule: Rule) -> Vec<Finding> {
    let findings = match result {
        Ok((_, report)) => report.findings,
        Err(Failure { findings, .. }) => findings,
    };
    findings.into_iter().filter(|f| f.rule == rule).collect()
}

/// Every finding of `rule` in a render loaded with `load`, with drafts or without.
fn findings_with(tmp: &TempDir, load: &LoadOptions, rule: Rule, drafts: bool) -> Vec<Finding> {
    let site = Site::load_with(tmp.path(), load).unwrap();
    of_rule(site.render(&RenderOptions { drafts, jobs: None }), rule)
}

/// Every finding of `rule` in a render loaded as `check` loads, with drafts or without.
fn findings(tmp: &TempDir, rule: Rule, drafts: bool) -> Vec<Finding> {
    findings_with(tmp, &lint(), rule, drafts)
}

/// Every `missing-field` finding of a render without drafts, loaded as `check` loads.
fn missing(tmp: &TempDir) -> Vec<Finding> {
    findings(tmp, Rule::MissingField, false)
}

/// Every `missing-field` finding of a render without drafts, loaded as `build` and `serve` load.
fn missing_in_build(tmp: &TempDir) -> Vec<Finding> {
    findings_with(tmp, &LoadOptions::default(), Rule::MissingField, false)
}

/// Every `shadowed-function` finding of a render without drafts, whether or not it failed.
fn shadowed(tmp: &TempDir) -> Vec<Finding> {
    findings(tmp, Rule::ShadowedFunction, false)
}

/// Every `shadowed-function` finding of a render without drafts, loaded as `build` and `serve` load.
fn shadowed_in_build(tmp: &TempDir) -> Vec<Finding> {
    findings_with(tmp, &LoadOptions::default(), Rule::ShadowedFunction, false)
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
fn assigning_a_new_key_to_a_copy_still_works() {
    let tmp = site(&[(
        "content/index.md",
        &page(
            "Home",
            "",
            "{{ let m = #{}; m.x = 1; m.x }} and {{ let p = page; p.extra = 2; p.extra }}",
        ),
    )]);
    let s = Site::load_with(tmp.path(), &lint()).unwrap();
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

/// A site whose layout reads `page.titel` on every page, with `config` as its `reuben.toml`.
fn layout_typo_site(config: &str) -> TempDir {
    site(&[
        ("reuben.toml", config),
        ("layouts/default.html", LAYOUT),
        ("content/a.md", &page("A", "", "A")),
        ("content/b.md", &page("B", "", "B")),
    ])
}

#[track_caller]
fn assert_layout_typo(found: &[Finding]) {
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
    assert_eq!(
        f.message,
        "no page has a field named `titel`; did you mean `title`?"
    );
}

#[test]
fn build_skips_missing_field_by_default() {
    let tmp = layout_typo_site("");
    assert_eq!(missing_in_build(&tmp), vec![]);
}

#[test]
fn check_reports_missing_field_by_default() {
    let tmp = layout_typo_site("");
    assert_layout_typo(&missing(&tmp));
}

#[test]
fn enable_turns_missing_field_on_for_build() {
    let tmp = layout_typo_site("[a11y]\nenable = [\"missing-field\"]\n");
    let found = missing_in_build(&tmp);
    assert_layout_typo(&found);
    assert_eq!(found, missing(&tmp));
}

/// `enable` is a site setting; a folder or a page may only switch a rule off.
#[test]
fn a11y_enable_is_rejected_outside_site_config() {
    let wanted = "unknown field `enable`, expected `disable`";
    let load_errors = |files: &[(&str, &str)]| -> String {
        let tmp = site(files);
        // A bad `_dir.toml` or page is kept in `load_errors` and the rest still loads.
        let errors = match Site::load_with(tmp.path(), &lint()) {
            Ok(site) => site.load_errors,
            Err(errors) => errors,
        };
        assert!(!errors.is_empty(), "the load should fail");
        errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let folder = load_errors(&[
        ("layouts/default.html", LAYOUT),
        (
            "content/_dir.toml",
            "[a11y]\nenable = [\"missing-field\"]\n",
        ),
        ("content/a.md", &page("A", "", "A")),
    ]);
    assert!(folder.contains(wanted), "{folder}");
    let own = load_errors(&[
        ("layouts/default.html", LAYOUT),
        (
            "content/a.md",
            &page("A", "a11y:\n  enable: [missing-field]\n", "A"),
        ),
    ]);
    assert!(own.contains(wanted), "{own}");
}

/// The scan itself running no group is asserted where its counter is reachable, in `incremental`'s unit tests.
#[test]
fn disable_beats_check_in_findings() {
    let tmp = layout_typo_site("[a11y]\ndisable = [\"missing-field\"]\n");
    assert_eq!(missing(&tmp), vec![]);
    let tmp =
        layout_typo_site("[a11y]\nenable = [\"missing-field\"]\ndisable = [\"missing-field\"]\n");
    assert_eq!(missing(&tmp), vec![]);
    assert_eq!(missing_in_build(&tmp), vec![]);
}

fn render_options() -> RenderOptions {
    RenderOptions {
        drafts: false,
        jobs: None,
    }
}

#[test]
fn serve_picks_up_enable_from_a_config_edit() {
    let tmp = layout_typo_site("");
    let root = tmp.path();
    let mut session = Incremental::new(root, LoadOptions::default(), render_options());
    let first = session.rebuild(&BTreeSet::new());
    assert_eq!(of_rule(first.result, Rule::MissingField), vec![]);

    tmp.child("reuben.toml")
        .write_str("[a11y]\nenable = [\"missing-field\"]\n")
        .unwrap();
    let second = session.rebuild(&BTreeSet::from([root.join("reuben.toml")]));
    assert_layout_typo(&of_rule(second.result, Rule::MissingField));
}

#[test]
fn a_cached_build_after_enabling_reports_findings() {
    let tmp = layout_typo_site("");
    let root = tmp.path();
    let cache = cache_dir(root);
    let mut session = Incremental::new(root, LoadOptions::default(), render_options());
    let report = session.build(&root.join("dist")).unwrap();
    assert!(
        report.findings.iter().all(|f| f.rule != Rule::MissingField),
        "{:?}",
        report.findings
    );
    assert!(session.save(&cache).unwrap());

    tmp.child("reuben.toml")
        .write_str("[a11y]\nenable = [\"missing-field\"]\n")
        .unwrap();
    let mut warm = Incremental::warm(root, LoadOptions::default(), render_options(), &cache);
    let built = warm.build(&root.join("dist"));
    let findings = match built {
        Ok(report) => report.findings,
        Err(Failure { findings, .. }) => findings,
    };
    let found: Vec<Finding> = findings
        .into_iter()
        .filter(|f| f.rule == Rule::MissingField)
        .collect();
    assert_layout_typo(&found);
}

#[test]
fn a_page_disable_still_quiets_its_reads_in_check() {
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
fn a_typo_still_warns_when_another_page_fails() {
    let tmp = site(&[
        ("content/a.md", &page("A", "", "{{ page.titel }}")),
        ("content/b.md", &page("B", "", "{{ undefined_function() }}")),
    ]);
    let s = Site::load_with(tmp.path(), &lint()).unwrap();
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

#[test]
fn a_draft_left_out_of_the_build_does_not_warn() {
    let tmp = site(&[
        (
            "content/a.md",
            &page("A", "draft: true\nhero: big\n", "{{ page.titel }}"),
        ),
        (
            "layouts/default.html",
            "<html><body>{{ page.hero }}{{ content }}</body></html>\n",
        ),
    ]);
    assert_eq!(missing(&tmp), vec![]);
    let with_drafts = findings(&tmp, Rule::MissingField, true);
    assert_eq!(with_drafts.len(), 1, "{with_drafts:?}");
    assert!(with_drafts[0].path.ends_with("content/a.md"));
}

/// The HTML a render without drafts wrote for `index.html`.
fn index_html(tmp: &TempDir) -> String {
    let s = Site::load(tmp.path()).unwrap();
    let (output, _) = s
        .render(&RenderOptions {
            drafts: false,
            jobs: None,
        })
        .unwrap();
    match &output.files[std::path::Path::new("index.html")] {
        reuben_core::output::OutputFile::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
        other => panic!("{other:?}"),
    }
}

fn helper_message(signature: &str, helper: &str) -> String {
    let name = helper.split('/').next().unwrap();
    format!(
        "`{signature}` replaces Reuben's helper `{helper}`, so inside it `{name}(..)` calls itself; rename it or change its number of parameters"
    )
}

#[test]
fn a_sidecar_escape_leaves_blocks_with_the_helper() {
    let tmp = site(&[
        (
            "content/index.md",
            &page("Home", "", "[{{ escape(\"x\") }}]"),
        ),
        ("content/index.rhai", "fn escape(s) { \"mine\" }\n"),
    ]);
    assert!(index_html(&tmp).contains("[x]"));
    let found = shadowed(&tmp);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].path.ends_with("content/index.rhai"));
    assert_eq!(found[0].location, Some(Span { line: 1, column: 4 }));
    assert_eq!(
        found[0].message,
        "`fn escape(s)` in a sidecar is hidden by Reuben's helper `escape/1`, so blocks and layouts call the helper instead; rename it"
    );
}

#[test]
fn a_sidecar_include_replaces_the_native_one_in_blocks() {
    let tmp = site(&[
        ("includes/n.md", "from include\n"),
        (
            "content/index.md",
            &page("Home", "", "[{{ include(\"n\") }}]"),
        ),
        ("content/index.rhai", "fn include(name) { \"mine\" }\n"),
    ]);
    assert!(index_html(&tmp).contains("[mine]"));
    let messages: Vec<String> = shadowed(&tmp).into_iter().map(|f| f.message).collect();
    assert_eq!(messages, [helper_message("fn include(name)", "include/1")]);
}

#[test]
fn a_block_function_named_escape_warns_at_its_name() {
    let tmp = site(&[(
        "content/index.md",
        &page(
            "Home",
            "",
            "Intro\n\nText {{ fn escape(s) { s } escape(\"x\") }}\n\n{{\n  fn raw(text) { text }\n  raw(\"y\")\n}}",
        ),
    )]);
    let found = shadowed(&tmp);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found.iter().all(|f| f.path.ends_with("content/index.md")));
    assert_eq!(
        found[0].location,
        Some(Span {
            line: 6,
            column: 12
        })
    );
    assert_eq!(found[0].message, helper_message("fn escape(s)", "escape/1"));
    assert_eq!(found[1].location, Some(Span { line: 9, column: 6 }));
    assert_eq!(found[1].message, helper_message("fn raw(text)", "raw/1"));
}

/// A site whose module defines `fn len(s)`, with `config` as its `reuben.toml`.
fn shadowing_module_site(config: &str) -> TempDir {
    site(&[
        ("reuben.toml", config),
        ("modules/m.rhai", "fn len(s) { 0 }\n"),
        ("content/index.md", &page("Home", "", "Home")),
    ])
}

#[track_caller]
fn assert_len_shadowed(found: &[Finding]) {
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].path.ends_with("modules/m.rhai"));
    assert_eq!(found[0].location, Some(Span { line: 1, column: 4 }));
}

#[test]
fn method_style_len_in_a_module_is_reported() {
    let tmp = site(&[
        ("reuben.toml", ""),
        ("modules/m.rhai", "fn len() { this.len() }\n"),
        ("content/index.md", &page("Home", "", "Home")),
    ]);
    let found = shadowed(&tmp);
    assert_len_shadowed(&found);
    assert_eq!(
        found[0].message,
        "`fn len()` replaces Rhai's built-in `len/1`, so inside it `this.len()` calls itself; rename it or change its number of parameters"
    );
}

#[test]
fn a_method_style_sidecar_escape_replaces_the_helper_for_method_calls() {
    let tmp = site(&[
        ("content/index.md", &page("Home", "", "Home")),
        ("content/index.rhai", "fn escape() { this.escape() }\n"),
    ]);
    let messages: Vec<String> = shadowed(&tmp).into_iter().map(|f| f.message).collect();
    assert_eq!(
        messages,
        [
            "`fn escape()` replaces Reuben's helper `escape/1`, so inside it `this.escape()` calls itself; rename it or change its number of parameters"
        ]
    );
}

#[test]
fn build_skips_shadowed_function_by_default() {
    let tmp = shadowing_module_site("");
    assert_eq!(shadowed_in_build(&tmp), vec![]);
}

#[test]
fn check_reports_shadowed_function_by_default() {
    let tmp = shadowing_module_site("");
    assert_len_shadowed(&shadowed(&tmp));
}

#[test]
fn enable_turns_shadowed_function_on_for_build() {
    let tmp = shadowing_module_site("[a11y]\nenable = [\"shadowed-function\"]\n");
    let found = shadowed_in_build(&tmp);
    assert_len_shadowed(&found);
    assert_eq!(found, shadowed(&tmp));
    // Enabling one script rule leaves the other off.
    assert_eq!(missing_in_build(&tmp), vec![]);
}

#[test]
fn disable_beats_check_for_shadowed_function() {
    let tmp = shadowing_module_site(
        "[a11y]\nenable = [\"shadowed-function\"]\ndisable = [\"shadowed-function\"]\n",
    );
    assert_eq!(shadowed(&tmp), vec![]);
    assert_eq!(shadowed_in_build(&tmp), vec![]);
}

#[test]
fn a_module_function_named_len_warns() {
    let tmp = site(&[
        (
            "modules/m.rhai",
            "// Helpers.\nfn len(s) { 0 }\nfn wide(a, b) { a }\n",
        ),
        ("content/index.md", &page("Home", "", "Home")),
    ]);
    let found = shadowed(&tmp);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].path.ends_with("modules/m.rhai"));
    assert_eq!(found[0].location, Some(Span { line: 2, column: 4 }));
    assert_eq!(
        found[0].message,
        "`fn len(s)` replaces Rhai's built-in `len/1`, so inside it `len(..)` calls itself; rename it or change its number of parameters"
    );
}

#[test]
fn a_layout_function_warns() {
    let tmp = site(&[
        (
            "layouts/default.html",
            "<html><body>\n{{\n  fn format_date(d, f) { d }\n  content\n}}\n</body></html>\n",
        ),
        ("content/index.md", &page("Home", "", "Home")),
    ]);
    let found = shadowed(&tmp);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].path.ends_with("layouts/default.html"));
    assert_eq!(found[0].location, Some(Span { line: 3, column: 6 }));
    assert_eq!(
        found[0].message,
        helper_message("fn format_date(d, f)", "format_date/2")
    );
}

#[test]
fn an_overload_with_another_arity_is_silent() {
    let tmp = site(&[
        ("modules/m.rhai", "fn len(a, b, c) { 0 }\n"),
        (
            "content/index.md",
            &page(
                "Home",
                "",
                "{{ fn escape(a, b) { a + b } escape(\"x\", \"y\") }}",
            ),
        ),
    ]);
    assert_eq!(shadowed(&tmp), vec![]);
}

#[test]
fn a_theme_function_never_warns() {
    let tmp = site(&[
        ("reuben.toml", "theme = \"theme\"\n"),
        ("theme/modules/t.rhai", "fn len(s) { 0 }\n"),
        (
            "theme/layouts/default.html",
            "<html><body>{{ fn escape(s) { s } content }}</body></html>\n",
        ),
        ("content/index.md", &page("Home", "", "Home")),
    ]);
    assert_eq!(shadowed(&tmp), vec![]);
}

#[test]
fn config_can_switch_shadowed_function_off() {
    let tmp = site(&[
        ("reuben.toml", "[a11y]\ndisable = [\"shadowed-function\"]\n"),
        ("modules/m.rhai", "fn len(s) { 0 }\n"),
        ("content/index.md", &page("Home", "", "{{ page.titel }}")),
    ]);
    assert_eq!(shadowed(&tmp), vec![]);
    // The other script rule still runs.
    assert_eq!(missing(&tmp).len(), 1);
}

#[test]
fn a_page_can_switch_shadowed_function_off() {
    let tmp = site(&[
        (
            "content/a.md",
            &page(
                "A",
                "a11y:\n  disable: [shadowed-function]\n",
                "{{ fn escape(s) { s } escape(\"a\") }}",
            ),
        ),
        ("content/a.rhai", "fn len(s) { 0 }\n"),
        (
            "content/b.md",
            &page("B", "", "{{ fn escape(s) { s } escape(\"b\") }}"),
        ),
    ]);
    let found = shadowed(&tmp);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].path.ends_with("content/b.md"));
}

#[test]
fn a_draft_left_out_of_the_build_has_no_shadowed_functions() {
    let tmp = site(&[
        (
            "content/a.md",
            &page(
                "A",
                "draft: true\n",
                "{{ fn escape(s) { s } escape(\"a\") }}",
            ),
        ),
        ("content/a.rhai", "fn len(s) { 0 }\n"),
    ]);
    assert_eq!(shadowed(&tmp), vec![]);
    let with_drafts = findings(&tmp, Rule::ShadowedFunction, true);
    assert_eq!(with_drafts.len(), 2, "{with_drafts:?}");
}

#[test]
fn a_module_sort_by_is_named_as_reubens_helper() {
    let tmp = site(&[
        ("modules/m.rhai", "fn sort_by(items, key) { items }\n"),
        ("content/index.md", &page("Home", "", "Home")),
    ]);
    let found = shadowed(&tmp);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].path.ends_with("modules/m.rhai"));
    assert_eq!(found[0].location, Some(Span { line: 1, column: 4 }));
    assert_eq!(
        found[0].message,
        helper_message("fn sort_by(items, key)", "sort_by/2")
    );
}

#[test]
fn a_sidecar_sort_by_gets_the_sidecar_message() {
    let tmp = site(&[
        ("content/index.md", &page("Home", "", "Home")),
        ("content/index.rhai", "fn sort_by(items, key) { items }\n"),
    ]);
    let messages: Vec<String> = shadowed(&tmp).into_iter().map(|f| f.message).collect();
    assert_eq!(
        messages,
        [
            "`fn sort_by(items, key)` in a sidecar is hidden by Reuben's helper `sort_by/2`, so blocks and layouts call the helper instead; rename it"
        ]
    );
}

#[test]
fn guarded_page_reads_do_not_warn() {
    let tmp = site(&[
        (
            "layouts/default.html",
            "<html><body>\n{{ if \"hero\" in page { page.hero } else { \"\" } }}\n\
             {{ if page.contains(\"banner\") { page.banner } else { \"\" } }}\n\
             {{ page.subtitle ?? \"\" }}\n{{ page.titel }}\n{{ content }}</body></html>\n",
        ),
        ("content/a.md", &page("A", "", "A")),
    ]);
    // The unguarded typo in the same file still warns.
    let messages: Vec<String> = missing(&tmp).into_iter().map(|f| f.message).collect();
    assert_eq!(
        messages,
        ["no page has a field named `titel`; did you mean `title`?"]
    );
}

#[test]
fn guarded_item_reads_do_not_warn() {
    let tmp = site(&[
        ("reuben.toml", "[collections.posts]\n"),
        ("content/posts/a.md", &page("A", "", "A")),
        (
            "content/index.md",
            &page(
                "Home",
                "",
                "{{ let out = \"\"; for p in collections.posts { if \"hero\" in p { out += p.hero; } } out }}\n\n\
                 {{ let out = \"\"; for p in collections.posts { if p.contains(\"banner\") { out += p.banner; } } out }}\n\n\
                 {{ let out = \"\"; for p in collections.posts { out += p.subtitle ?? \"\"; } out }}\n\n\
                 {{ let out = \"\"; for p in collections.posts { out += p.titel; } out }}",
            ),
        ),
    ]);
    let messages: Vec<String> = missing(&tmp).into_iter().map(|f| f.message).collect();
    assert_eq!(
        messages,
        ["no page has a field named `titel`; did you mean `title`?"]
    );
}

#[test]
fn a_guard_in_one_file_does_not_hide_a_read_in_another() {
    let tmp = site(&[
        (
            "layouts/default.html",
            "<html><body>{{ page.hero ?? \"\" }}{{ content }}</body></html>\n",
        ),
        ("content/a.md", &page("A", "", "{{ page.hero }}")),
    ]);
    let found = missing(&tmp);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].path.ends_with("content/a.md"), "{found:?}");
}

#[test]
fn reads_followed_by_optional_chaining_do_not_warn() {
    let tmp = site(&[
        ("data/site.toml", "name = \"S\"\n"),
        (
            "layouts/default.html",
            "<html><body>\n{{ page.eee?.url ?? \"\" }}\n{{ page.ggg?.url }}\n\
             {{ data.site?.fff ?? \"\" }}\n{{ page.titel.len }}\n{{ content }}</body></html>\n",
        ),
        ("content/a.md", &page("A", "", "A")),
    ]);
    let messages: Vec<String> = missing(&tmp).into_iter().map(|f| f.message).collect();
    assert_eq!(
        messages,
        ["no page has a field named `titel`; did you mean `title`?"]
    );
}

#[test]
fn an_item_read_followed_by_optional_chaining_does_not_warn() {
    let tmp = site(&[
        ("reuben.toml", "[collections.posts]\n"),
        ("content/posts/a.md", &page("A", "", "A")),
        (
            "content/index.md",
            &page(
                "Home",
                "",
                "{{ let out = \"\"; for p in collections.posts { out += p.eee?.x ?? \"\"; } out }}\n\n\
                 {{ let out = \"\"; for p in collections.posts { out += p.titel; } out }}",
            ),
        ),
    ]);
    let messages: Vec<String> = missing(&tmp).into_iter().map(|f| f.message).collect();
    assert_eq!(
        messages,
        ["no page has a field named `titel`; did you mean `title`?"]
    );
}

#[test]
fn contains_on_a_data_value_does_not_hide_a_typo() {
    let tmp = site(&[
        ("data/release.toml", "version = \"1.0\"\n"),
        (
            "content/index.md",
            &page(
                "Home",
                "",
                "{{ if data.release.version.contains(\"beta\") { data.release.beta } else { \"\" } }}",
            ),
        ),
    ]);
    let messages: Vec<String> = missing(&tmp).into_iter().map(|f| f.message).collect();
    assert_eq!(
        messages,
        ["no map in `data.release` has a key named `beta`"]
    );
}

#[test]
fn render_failure_carries_plain_warnings() {
    let tmp = site(&[
        ("reuben.toml", "sitemap = true\n"),
        ("content/a.md", &page("A", "", "{{ nope( }}")),
    ]);
    let site = Site::load_with(tmp.path(), &lint()).unwrap();
    let Err(Failure { warnings, .. }) = site.render(&RenderOptions {
        drafts: false,
        jobs: None,
    }) else {
        panic!("the render should fail");
    };
    assert_eq!(warnings.len(), 1, "{warnings:?}");
}

#[test]
fn a_sidecar_escape_with_two_params_is_callable_from_blocks() {
    let tmp = site(&[
        (
            "content/index.md",
            &page("Home", "", "[{{ escape(\"a\", \"-\") }}]"),
        ),
        (
            "content/index.rhai",
            "fn escape(text, quote) { text + quote }\n",
        ),
    ]);
    assert!(index_html(&tmp).contains("[a-]"), "{}", index_html(&tmp));
}

/// A page whose body is an image with no alt text, which gives it one `img-alt` finding.
fn page_with_bare_image(n: usize) -> String {
    page(&format!("P{n}"), "", "![](/x.png)")
}

#[test]
fn serve_keeps_every_page_finding_after_a_rebuild_of_many_pages() {
    const PAGES: usize = 80;
    let mut files = vec![(
        "layouts/default.html".to_string(),
        "<!doctype html>\n<html><body>\n{{ content }}\n</body></html>\n".to_string(),
    )];
    for n in 0..PAGES {
        files.push((format!("content/p{n}.md"), page_with_bare_image(n)));
    }
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let tmp = site(&refs);
    let root = tmp.path();
    let mut session = Incremental::new(root, LoadOptions::default(), render_options());
    let first = session.rebuild(&BTreeSet::new());
    assert_eq!(of_rule(first.result, Rule::ImgAlt).len(), PAGES);

    // More pages than a rebuild splices in, so the whole list is put together again.
    let mut changed = BTreeSet::new();
    for n in 0..PAGES {
        let path = root.join(format!("content/p{n}.md"));
        std::fs::write(&path, page_with_bare_image(n) + "\nMore.\n").unwrap();
        changed.insert(path);
    }
    let all = session.rebuild(&changed);
    assert_eq!(of_rule(all.result, Rule::ImgAlt).len(), PAGES);

    // The next rebuild reuses every other page's findings.
    let one = root.join("content/p0.md");
    std::fs::write(&one, page_with_bare_image(0)).unwrap();
    let next = session.rebuild(&BTreeSet::from([one]));
    assert_eq!(of_rule(next.result, Rule::ImgAlt).len(), PAGES);

    // And with nothing changed, all of them again.
    let again = session.rebuild(&BTreeSet::from([root.join("content/p1.md")]));
    assert_eq!(of_rule(again.result, Rule::ImgAlt).len(), PAGES);
}

#[test]
fn a_pages_terms_in_every_declared_taxonomy_are_known() {
    let tmp = site(&[
        (
            "reuben.toml",
            "[taxonomies.tags]\n[taxonomies.categories]\n",
        ),
        (
            "layouts/default.html",
            "<html><body>{{ page.terms.categories.len() }}{{ page.terms.tags }}{{ content }}</body></html>\n",
        ),
        ("content/blog/a.md", &page("A", "tags: [x]\n", "A")),
        ("content/blog/b.md", &page("B", "", "B")),
    ]);
    assert_eq!(missing(&tmp), vec![]);
}
