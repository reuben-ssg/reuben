use std::path::Path;

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::error::Error;
use reuben_core::site::{RenderOptions, Site};
use reuben_core::{ErrorKind, output::OutputFile};

fn site(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

fn page(body: &str) -> String {
    format!("---\ntitle: Home\n---\n{body}")
}

fn render_file(tmp: &TempDir, file: &str) -> Result<String, Vec<Error>> {
    let site = Site::load(tmp.path())?;
    if !site.load_errors.is_empty() {
        return Err(site.load_errors);
    }
    let (output, _) = site
        .render(&RenderOptions {
            drafts: false,
            jobs: None,
        })
        .map_err(|f| f.errors)?;
    match output.files.get(Path::new(file)) {
        Some(OutputFile::Bytes(b)) => Ok(String::from_utf8(b.to_vec()).unwrap()),
        other => panic!("{file}: {other:?}"),
    }
}

fn render(tmp: &TempDir) -> Result<String, Vec<Error>> {
    render_file(tmp, "index.html")
}

fn one_error(tmp: &TempDir) -> Error {
    let errors = render(tmp).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    errors.into_iter().next().unwrap()
}

fn message(err: &Error) -> String {
    match &err.kind {
        ErrorKind::Script(e) => e.message.clone(),
        other => other.to_string(),
    }
}

#[test]
fn script_include_returns_its_last_expression() {
    let tmp = site(&[
        (
            "includes/parts/greet.rhai",
            "let name = include.name;\n\"Hello, **\" + name + \"**\"\n",
        ),
        ("content/_badge.rhai", "raw(\"<span class=b>*x*</span>\")\n"),
        (
            "content/index.md",
            &page(
                "{{ include(\"parts/greet.rhai\", #{ name: \"Ada\" }) }}\n\n{{ include(\"./_badge.rhai\") }}\n",
            ),
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("Hello, <strong>Ada</strong>"), "{html}");
    assert!(html.contains("<span class=b>*x*</span>"), "{html}");
}

#[test]
fn markdown_include_renders_markdown_with_blocks() {
    let tmp = site(&[
        ("includes/warning.md", "**{{ include.type }}**\n"),
        (
            "content/index.md",
            &page("{{ include(\"warning.md\", #{ type: \"error\" }) }}\n"),
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("<strong>error</strong>"), "{html}");
}

#[test]
fn repeat_and_bool_parameters_keep_their_types() {
    let tmp = site(&[
        (
            "includes/list.md",
            "{{ if include.some_bool { \"on\" } else { \"off\" } }}\n\n{{ let out = \"\"; for x in include.repeat { out += x * 2; out += \",\"; } out }}\n",
        ),
        (
            "content/index.md",
            &page("{{ include(\"list.md\", #{ some_bool: false, repeat: [1, 2, 3] }) }}\n"),
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("<p>off</p>"), "{html}");
    assert!(html.contains("2,4,6,"), "{html}");
}

#[test]
fn include_without_a_map_gets_an_empty_map() {
    let tmp = site(&[
        (
            "includes/plain.md",
            "{{ include.len() }} keys, {{ include.is_empty() }}\n",
        ),
        ("content/index.md", &page("{{ include(\"plain.md\") }}\n")),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("0 keys, true"), "{html}");
}

#[test]
fn an_include_can_pass_its_parameters_on() {
    let tmp = site(&[
        (
            "includes/outer.md",
            "{{ include(\"inner.md\", include) }}\n",
        ),
        ("includes/inner.md", "Hi {{ include.name }}\n"),
        (
            "content/index.md",
            &page("{{ include(\"outer.md\", #{ name: \"Ada\" }) }}\n"),
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("Hi Ada"), "{html}");
}

#[test]
fn missing_parameter_is_an_error_naming_include_key_and_caller() {
    let tmp = site(&[
        (
            "includes/card.md",
            "# {{ include.title }}\n\n{{ include.subtitle }}\n",
        ),
        (
            "content/index.md",
            &page("Intro\n\n{{ include(\"card.md\", #{ title: \"Hi\" }) }}\n"),
        ),
    ]);
    let err = one_error(&tmp);
    assert!(err.path.ends_with("includes/card.md"), "{err:?}");
    assert_eq!(err.location().unwrap().line, 3, "{err:?}");
    let text = message(&err);
    assert!(text.contains("includes/card.md"), "{text}");
    assert!(text.contains("line 3"), "{text}");
    assert!(text.contains("`subtitle`"), "{text}");
    assert!(text.contains("subtitle: ()"), "{text}");
    assert!(text.contains("`content/index.md`"), "{text}");
}

#[test]
fn unit_parameter_is_a_value() {
    let tmp = site(&[
        (
            "includes/card.md",
            "{{ include.subtitle ?? \"Untitled\" }} / {{ if include.subtitle != () { \"set\" } else { \"unset\" } }}\n",
        ),
        (
            "content/index.md",
            &page("{{ include(\"card.md\", #{ subtitle: () }) }}\n"),
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("Untitled / unset"), "{html}");
}

#[test]
fn include_cannot_see_the_page() {
    let tmp = site(&[
        ("includes/peek.md", "{{ page.title }}\n"),
        ("content/index.md", &page("{{ include(\"peek.md\") }}\n")),
    ]);
    let err = one_error(&tmp);
    let text = message(&err);
    assert!(text.contains("page"), "{text}");
    assert!(err.path.ends_with("includes/peek.md"), "{err:?}");
}

#[test]
fn include_sees_site_and_data() {
    let tmp = site(&[
        ("reuben.toml", "title = \"My Site\"\n"),
        ("data/team.toml", "lead = \"Grace\"\n"),
        (
            "includes/about.md",
            "{{ site.title }} by {{ data.team.lead }}\n",
        ),
        ("content/index.md", &page("{{ include(\"about.md\") }}\n")),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("My Site by Grace"), "{html}");
}

#[test]
fn include_cannot_change_site_for_others() {
    let tmp = site(&[
        ("reuben.toml", "title = \"My Site\"\n"),
        ("data/team.toml", "lead = \"Grace\"\n"),
        ("includes/a.md", "{{ site.title = \"Changed\"; \"\" }}\n"),
        ("includes/b.md", "{{ site.title }} {{ data.team.lead }}\n"),
        (
            "content/index.md",
            &page("{{ include(\"a.md\") }}\n\n{{ include(\"b.md\") }}\n"),
        ),
    ]);
    let err = one_error(&tmp);
    let text = message(&err);
    assert!(text.contains("constant"), "{text}");
    assert!(err.path.ends_with("includes/a.md"), "{err:?}");
}

#[test]
fn include_reads_site_and_data_as_plain_maps() {
    let tmp = site(&[
        ("reuben.toml", "title = \"My Site\"\n"),
        ("data/team.toml", "lead = \"Grace\"\n"),
        (
            "includes/b.md",
            "{{ let s = site; s.title = \"Copy\"; s.title }} {{ site.title }} {{ type_of(site) }} {{ data.team.lead }}\n",
        ),
        ("content/index.md", &page("{{ include(\"b.md\") }}\n")),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("Copy My Site map Grace"), "{html}");
}

#[test]
fn include_gets_no_modules_from_the_page() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { `$${x}` }\n"),
        ("content/_dir.toml", "modules = [\"price\"]\n"),
        ("includes/cost.md", "{{ price::format(3) }}\n"),
        (
            "content/index.md",
            &page("{{ price::format(2) }}\n\n{{ include(\"cost.md\") }}\n"),
        ),
    ]);
    let err = one_error(&tmp);
    let text = message(&err);
    assert!(err.path.ends_with("includes/cost.md"), "{err:?}");
    assert!(text.contains("price"), "{text}");
}

#[test]
fn include_imports_its_own_module() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { `$${x}` }\n"),
        (
            "includes/cost.md",
            "Costs {{ import \"price\" as price; price::format(include.n) }}\n",
        ),
        (
            "content/index.md",
            &page("{{ include(\"cost.md\", #{ n: 3 }) }}\n"),
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("Costs $3"), "{html}");
}

#[test]
fn include_with_front_matter_is_an_error_saying_so() {
    let tmp = site(&[
        ("includes/fm.md", "---\ntitle: X\n---\nBody\n"),
        ("content/index.md", &page("{{ include(\"fm.md\") }}\n")),
    ]);
    let err = one_error(&tmp);
    let text = message(&err);
    assert!(err.path.ends_with("includes/fm.md"), "{err:?}");
    assert!(text.contains("front matter"), "{text}");
    assert!(text.contains("thematic break, write it as `***`"), "{text}");
}

#[test]
fn underscore_file_in_content_is_an_include_not_a_page() {
    let tmp = site(&[
        ("content/index.md", &page("Home\n")),
        ("content/guide/_note.md", "A *note* for {{ include.who }}\n"),
        ("content/guide/_logo.svg", "<svg/>"),
        (
            "content/guide/my/page.md",
            &page("{{ include(\"../_note.md\", #{ who: \"you\" }) }}\n"),
        ),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    assert!(site.load_errors.is_empty(), "{:#?}", site.load_errors);
    let (output, _) = site
        .render(&RenderOptions {
            drafts: false,
            jobs: None,
        })
        .map_err(|f| f.errors)
        .unwrap();
    let names: Vec<String> = output
        .files
        .keys()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    assert!(
        !names
            .iter()
            .any(|n| n.contains("_note") || n.contains("_logo")),
        "{names:?}"
    );
    let html = render_file(&tmp, "guide/my/page/index.html").unwrap();
    assert!(html.contains("A <em>note</em> for you"), "{html}");
}

#[test]
fn unsupported_argument_values_are_errors() {
    let tmp = site(&[
        ("includes/x.md", "x\n"),
        (
            "content/index.md",
            &page(
                "{{ include(\"x.md\", #{ body: raw(\"<b>\") }) }}\n\n{{ include(\"x.md\", #{ items: [1, #{ act: |v| v }] }) }}\n",
            ),
        ),
    ]);
    let errors = render(&tmp).unwrap_err();
    assert_eq!(errors.len(), 2, "{errors:#?}");
    let first = message(&errors[0]);
    assert!(
        first.contains("`body`") && first.contains("Html"),
        "{first}"
    );
    let second = message(&errors[1]);
    assert!(second.contains("`items[1].act`"), "{second}");
}

#[test]
fn nested_include_leaves_the_callers_position_alone() {
    let tmp = site(&[
        ("includes/outer.md", "Outer {{ include(\"inner.md\") }}\n"),
        ("includes/inner.md", "inner\n"),
        (
            "content/index.md",
            &page("Intro\n\n{{ [include(\"outer.md\"), asset(\"nope.png\")] }}\n"),
        ),
    ]);
    let err = one_error(&tmp);
    assert!(err.path.ends_with("content/index.md"), "{err:?}");
    let ErrorKind::Asset { location, .. } = &err.kind else {
        panic!("{err:?}")
    };
    assert_eq!(location.unwrap().line, 6, "{err:?}");
}

#[test]
fn chained_reads_check_the_first_key() {
    let tmp = site(&[
        (
            "includes/deep.md",
            "{{ include.user.name }} {{ include.tags[0] }}\n\n{{ include.extra.thing }}\n",
        ),
        (
            "content/index.md",
            &page("{{ include(\"deep.md\", #{ user: #{ name: \"Ada\" }, tags: [\"x\"] }) }}\n"),
        ),
    ]);
    let err = one_error(&tmp);
    let text = message(&err);
    assert!(
        text.contains("`include.extra`") && text.contains("line 3"),
        "{text}"
    );
}

#[test]
fn guarded_read_of_a_missing_parameter_is_fine() {
    let tmp = site(&[
        (
            "includes/opt.md",
            "{{ if \"x\" in include { include.x } else { \"none\" } }}\n",
        ),
        ("content/index.md", &page("{{ include(\"opt.md\") }}\n")),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("none"), "{html}");
}

#[test]
fn missing_parameter_on_an_untaken_branch_is_fine() {
    let tmp = site(&[
        // A runtime condition, as Rhai optimizes `if false` away before it runs.
        (
            "includes/opt.md",
            "{{ if include.len() > 5 { include.x } }}untaken-ok\n",
        ),
        ("content/index.md", &page("{{ include(\"opt.md\") }}\n")),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("<p>untaken-ok</p>"), "{html}");
}

#[test]
fn a_local_named_include_is_not_checked() {
    let tmp = site(&[
        (
            "includes/local.md",
            "{{ let include = #{a: 1}; include.a }}\n",
        ),
        ("content/index.md", &page("{{ include(\"local.md\") }}\n")),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("<p>1</p>"), "{html}");
}

#[test]
fn missing_head_of_an_index_chain_is_reported() {
    let tmp = site(&[
        ("includes/tags.md", "{{ include.tags[0] }}\n"),
        ("content/index.md", &page("{{ include(\"tags.md\") }}\n")),
    ]);
    let err = one_error(&tmp);
    assert!(err.path.ends_with("includes/tags.md"), "{err:?}");
    assert_eq!(err.location().unwrap().line, 1, "{err:?}");
    // At the read's `.`.
    assert_eq!(err.location().unwrap().column, 11, "{err:?}");
    let text = message(&err);
    assert!(text.contains("`tags`") && text.contains("line 1"), "{text}");
}

#[test]
fn missing_parameter_in_a_rhai_include_is_reported() {
    let tmp = site(&[
        (
            "includes/parts/greet.rhai",
            "let who = \"Hello\";\n`${who}, ${include.name}`\n",
        ),
        (
            "content/index.md",
            &page("{{ include(\"parts/greet.rhai\") }}\n"),
        ),
    ]);
    let err = one_error(&tmp);
    assert!(err.path.ends_with("includes/parts/greet.rhai"), "{err:?}");
    let text = message(&err);
    assert!(
        text.contains("`name`") && text.contains("includes/parts/greet.rhai"),
        "{text}"
    );
}

#[test]
fn include_loop_names_the_chain() {
    let tmp = site(&[
        ("includes/self.md", "{{ include(\"self.md\") }}\n"),
        ("content/index.md", &page("{{ include(\"self.md\") }}\n")),
    ]);
    let err = one_error(&tmp);
    assert!(err.path.ends_with("includes/self.md"), "{err:?}");
    assert!(message(&err).contains("self.md → self.md"), "{err:?}");

    // Whichever end a page enters the loop from, the chain reads the same and is reported once.
    let tmp = site(&[
        ("includes/a.md", "A {{ include(\"b.md\") }}\n"),
        ("includes/b.md", "B {{ include(\"a.md\") }}\n"),
        ("content/index.md", &page("{{ include(\"b.md\") }}\n")),
        ("content/other.md", &page("{{ include(\"a.md\") }}\n")),
    ]);
    let err = one_error(&tmp);
    assert!(err.path.ends_with("includes/a.md"), "{err:?}");
    let text = message(&err);
    assert!(text.contains("a.md → b.md → a.md"), "{text}");
    assert!(text.contains("2 pages"), "{text}");
}

#[test]
fn recursive_include_with_changing_arguments_is_not_a_loop() {
    let tmp = site(&[
        (
            "includes/parts/count.rhai",
            "if include.n == 0 { raw(\"done\") } else { raw(`${include.n} ` + include(\"parts/count.rhai\", #{ n: include.n - 1 }).to_string()) }\n",
        ),
        (
            "content/index.md",
            &page("{{ include(\"parts/count.rhai\", #{ n: 3 }) }}\n"),
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("3 2 1 done"), "{html}");
}

#[test]
fn endless_recursion_with_changing_arguments_is_stopped() {
    let tmp = site(&[
        (
            "includes/parts/up.rhai",
            "include(\"parts/up.rhai\", #{ n: include.n + 1 })\n",
        ),
        (
            "content/index.md",
            &page("{{ include(\"parts/up.rhai\", #{ n: 0 }) }}\n"),
        ),
    ]);
    let err = one_error(&tmp);
    assert!(err.path.ends_with("includes/parts/up.rhai"), "{err:?}");
    assert!(message(&err).contains("more than 32 deep"), "{err:?}");
}

/// A site of `count` pages, `content/p000.md` onward, each with `body`.
fn many_pages(files: &[(&str, &str)], count: usize, body: &str) -> TempDir {
    let tmp = site(files);
    for i in 0..count {
        tmp.child(format!("content/p{i:03}.md"))
            .write_str(&format!("---\ntitle: P{i}\n---\n{body}"))
            .unwrap();
    }
    tmp
}

fn render_with(site: &Site, jobs: usize) -> Result<reuben_core::output::Output, Vec<Error>> {
    site.render(&RenderOptions {
        drafts: false,
        jobs: Some(jobs),
    })
    .map(|(o, _)| o)
    .map_err(|f| f.errors)
}

#[test]
fn five_hundred_identical_calls_read_parse_and_render_once() {
    let tmp = many_pages(
        &[("includes/card.md", "**{{ include.title }}**\n")],
        500,
        "{{ include(\"card.md\", #{ title: \"Hi\" }) }}\n",
    );
    let site = Site::load(tmp.path()).unwrap();
    let output = render_with(&site, 8).unwrap();
    assert_eq!(output.files.len(), 500);
    let stats = site.engine.include_stats();
    assert_eq!((stats.reads, stats.parses, stats.renders), (1, 1, 1));
}

#[test]
fn different_argument_sets_render_separately() {
    let tmp = site(&[
        ("includes/card.md", "**{{ include.title }}**\n"),
        (
            "content/index.md",
            &page(
                "{{ include(\"card.md\", #{ title: \"A\" }) }}\n\n{{ include(\"card.md\", #{ title: \"B\" }) }}\n\n{{ include(\"card.md\", #{ title: \"A\" }) }}\n\n{{ include(\"card.md\", #{ title: 1 }) }}\n\n{{ include(\"card.md\", #{ title: \"1\" }) }}\n",
            ),
        ),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    let html = match render_with(&site, 1)
        .unwrap()
        .files
        .get(Path::new("index.html"))
    {
        Some(OutputFile::Bytes(b)) => String::from_utf8(b.to_vec()).unwrap(),
        other => panic!("{other:?}"),
    };
    assert_eq!(html.matches("<strong>A</strong>").count(), 2, "{html}");
    assert!(html.contains("<strong>B</strong>"), "{html}");
    let stats = site.engine.include_stats();
    assert_eq!((stats.parses, stats.renders), (1, 4));
}

#[test]
fn argument_key_ignores_map_insertion_order() {
    let tmp = site(&[
        (
            "includes/pair.md",
            "{{ include.a }}-{{ include.b[1].x }}{{ include.b[1].y }}\n",
        ),
        (
            "content/index.md",
            &page(
                "{{ include(\"pair.md\", #{ a: 1, b: [2, #{ x: 3, y: 4 }] }) }}\n\n{{ include(\"pair.md\", #{ b: [2, #{ y: 4, x: 3 }], a: 1 }) }}\n\n{{ let m = #{}; m.b = [2, #{ y: 4, x: 3 }]; m.a = 1; include(\"pair.md\", m) }}\n",
            ),
        ),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    render_with(&site, 1).unwrap();
    assert_eq!(site.engine.include_stats().renders, 1);
}

#[test]
fn failing_include_is_reported_once_for_the_build() {
    let tmp = many_pages(
        &[("includes/bad.md", "Fine\n\n{{ nope() }}\n")],
        500,
        "{{ include(\"bad.md\") }}\n",
    );
    let site = Site::load(tmp.path()).unwrap();
    let errors = render_with(&site, 8).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let err = &errors[0];
    assert!(err.path.ends_with("includes/bad.md"), "{err:?}");
    assert_eq!(err.location().unwrap().line, 3, "{err:?}");
    let text = message(err);
    assert!(text.contains("nope"), "{text}");
    assert!(text.contains("`content/p000.md`"), "{text}");
    assert!(text.contains("500 pages"), "{text}");
    assert_eq!(site.engine.include_stats().renders, 1);
}

#[test]
fn caught_include_failure_still_fails_the_build() {
    let tmp = site(&[
        ("includes/bad.md", "{{ nope() }}\n"),
        (
            "content/index.md",
            &page("{{ try { include(\"bad.md\") } catch (e) { `caught: ${e}` } }}\n"),
        ),
    ]);
    let err = one_error(&tmp);
    assert!(err.path.ends_with("includes/bad.md"), "{err:?}");
    assert!(message(&err).contains("`content/index.md`"), "{err:?}");
}

#[test]
fn failure_caught_inside_an_include_is_reported_the_same_at_any_job_count() {
    let tmp = many_pages(
        &[
            (
                "includes/outer.md",
                "{{ try { include(\"inner.md\") } catch { \"fallback\" } }}\n",
            ),
            ("includes/inner.md", "{{ nope() }}\n"),
        ],
        50,
        "{{ include(\"outer.md\") }}\n",
    );
    let text = |jobs: usize| -> Vec<String> {
        let site = Site::load(tmp.path()).unwrap();
        let errors = render_with(&site, jobs).unwrap_err();
        errors.iter().map(ToString::to_string).collect()
    };
    let one = text(1);
    assert_eq!(one.len(), 1, "{one:#?}");
    assert!(one[0].contains("includes/inner.md"), "{one:?}");
    assert!(
        one[0].contains("50 pages") && one[0].contains("`content/p000.md`"),
        "{one:?}"
    );
    for _ in 0..6 {
        assert_eq!(text(8), one);
    }
}

#[test]
fn failure_inside_a_nested_include_is_reported_once_at_the_inner_file() {
    let tmp = many_pages(
        &[
            ("includes/outer.md", "Outer {{ include(\"inner.md\") }}\n"),
            ("includes/inner.md", "{{ nope() }}\n"),
        ],
        20,
        "{{ include(\"outer.md\") }}\n",
    );
    let site = Site::load(tmp.path()).unwrap();
    let errors = render_with(&site, 8).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(errors[0].path.ends_with("includes/inner.md"), "{errors:?}");
    let text = message(&errors[0]);
    assert!(
        text.contains("20 pages") && text.contains("`content/p000.md`"),
        "{text}"
    );
}

#[test]
fn failing_include_in_a_layout_is_reported_once() {
    let tmp = many_pages(
        &[
            ("includes/bad.md", "{{ nope() }}\n"),
            (
                "layouts/l.html",
                "<main>{{ include(\"bad.md\") }}{{ content }}</main>",
            ),
        ],
        0,
        "",
    );
    for i in 0..3 {
        tmp.child(format!("content/p{i}.md"))
            .write_str(&format!("---\ntitle: P{i}\nlayout: l\n---\nx\n"))
            .unwrap();
    }
    let site = Site::load(tmp.path()).unwrap();
    let errors = render_with(&site, 2).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(errors[0].path.ends_with("includes/bad.md"), "{errors:?}");
    assert!(message(&errors[0]).contains("3 pages"), "{errors:?}");
}

#[test]
fn relative_link_in_an_include_is_an_error() {
    let tmp = site(&[
        ("includes/note.md", "Intro\n\nSee [rules](rules.md).\n"),
        ("includes/pic.md", "One\ntwo ![a](../img/a.png)\n"),
        (
            "content/index.md",
            &page("{{ include(\"note.md\") }}\n\n{{ include(\"pic.md\") }}\n"),
        ),
    ]);
    let errors = render(&tmp).unwrap_err();
    assert_eq!(errors.len(), 2, "{errors:#?}");
    for (err, include, line, link) in [
        (&errors[0], "includes/note.md", 3, "`rules.md`"),
        (&errors[1], "includes/pic.md", 2, "`../img/a.png`"),
    ] {
        let text = message(err);
        assert!(err.path.ends_with(include), "{err:?}");
        assert_eq!(err.location().unwrap().line, line, "{err:?}");
        assert!(text.contains(link), "{text}");
        assert!(text.contains("`@/guide/rules.md`"), "{text}");
    }
}

#[test]
fn allowed_link_forms_pass() {
    let tmp = site(&[
        (
            "content/guide/rules.md",
            "---\ntitle: Rules\n---\n## Anchor\n",
        ),
        (
            "includes/ok.md",
            "[a](@/guide/rules.md#anchor) [b](/guide/rules/) [c](https://example.com) [d](mailto:a@b.c) [e](#section) ![f](/img/f.png)\n",
        ),
        ("content/index.md", &page("{{ include(\"ok.md\") }}\n")),
    ]);
    let html = render(&tmp).unwrap();
    for href in [
        "href=\"/guide/rules/#anchor\"",
        "href=\"/guide/rules/\"",
        "href=\"https://example.com\"",
        "href=\"mailto:a@b.c\"",
        "href=\"#section\"",
        "src=\"/img/f.png\"",
    ] {
        assert!(html.contains(href), "{href}: {html}");
    }
}

#[test]
fn every_bad_link_in_an_include_is_reported() {
    let tmp = site(&[
        (
            "includes/many.md",
            "[one](a.md)\n\n[two][r] and ![three](./b.png)\n\n[r]: ../c.md\n",
        ),
        ("content/index.md", &page("{{ include(\"many.md\") }}\n")),
    ]);
    let err = one_error(&tmp);
    let text = message(&err);
    for part in ["`a.md`", "line 1", "`../c.md`", "`./b.png`", "line 3"] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

#[test]
fn relative_links_through_helpers_in_an_include_are_errors_whichever_page_renders_it() {
    let tmp = site(&[
        ("content/a/rules.md", "---\ntitle: A rules\n---\nA\n"),
        ("content/b/rules.md", "---\ntitle: B rules\n---\nB\n"),
        ("content/a/p.md", &page("{{ include(\"links.md\") }}\n")),
        ("content/b/p.md", &page("{{ include(\"links.md\") }}\n")),
        (
            "includes/links.md",
            "{{ url_for(\"rules.md\") }}\n\n{{ markdown(\"[m](rules.md)\") }}\n",
        ),
    ]);
    let errors = render_file(&tmp, "a/p/index.html").unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let err = &errors[0];
    let text = message(err);
    assert!(err.path.ends_with("includes/links.md"), "{err:?}");
    for part in [
        "line 1:",
        "line 3:",
        "`rules.md`",
        "`@/guide/rules.md`",
        "2 pages",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert_eq!(text.matches("is relative").count(), 2, "{text}");
}

#[test]
fn source_links_through_helpers_in_an_include_are_the_same_from_every_folder() {
    let tmp = site(&[
        ("content/a/rules.md", "---\ntitle: A rules\n---\nA\n"),
        ("content/a/p.md", &page("{{ include(\"links.md\") }}\n")),
        ("content/b/p.md", &page("{{ include(\"links.md\") }}\n")),
        (
            "includes/links.md",
            "<{{ url_for(\"@/a/rules.md\") }}>\n\n{{ markdown(\"[m](@/a/rules.md)\") }}\n",
        ),
    ]);
    for file in ["a/p/index.html", "b/p/index.html"] {
        let html = render_file(&tmp, file).unwrap();
        assert!(html.contains("&lt;/a/rules/&gt;"), "{file}: {html}");
        assert!(html.contains("href=\"/a/rules/\""), "{file}: {html}");
    }
}

#[test]
fn a_failing_block_and_a_relative_link_in_one_include_are_both_reported() {
    let tmp = site(&[
        ("includes/both.md", "{{ nope() }}\n\nSee [r](rules.md).\n"),
        ("content/index.md", &page("{{ include(\"both.md\") }}\n")),
    ]);
    let err = one_error(&tmp);
    let text = message(&err);
    assert!(err.path.ends_with("includes/both.md"), "{err:?}");
    for part in ["line 1:", "nope", "line 3:", "`rules.md`"] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

#[test]
fn an_import_in_one_include_block_serves_the_later_blocks() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { `$${x}` }\n"),
        (
            "includes/cost.md",
            "{{ import \"price\" as price; }}\n\nCosts {{ price::format(include.n) }}\n\nAgain {{ price::format(1) }}\n",
        ),
        (
            "content/index.md",
            &page("{{ include(\"cost.md\", #{ n: 3 }) }}\n"),
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("Costs $3"), "{html}");
    assert!(html.contains("Again $1"), "{html}");
}

#[test]
fn errors_after_a_carried_import_keep_their_columns() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(x) { `$${x}` }\n"),
        (
            "includes/cost.md",
            "{{ import \"price\" as price; }}\n\nX {{ price::format(1) + nope() }}\n",
        ),
        ("content/index.md", &page("{{ include(\"cost.md\") }}\n")),
    ]);
    let err = one_error(&tmp);
    let at = err.location().unwrap();
    assert_eq!((at.line, at.column), (3, 25), "{err:?}");
}

#[test]
fn a_missing_namespace_in_an_include_says_to_import_it() {
    let tmp = site(&[
        ("modules/shop/price.rhai", "fn format(x) { `$${x}` }\n"),
        ("includes/cost.md", "Intro\n\n{{ price::format(3) }}\n"),
        ("includes/other.md", "{{ stock::count(3) }}\n"),
        (
            "content/index.md",
            &page("{{ include(\"cost.md\") }}\n\n{{ include(\"other.md\") }}\n"),
        ),
    ]);
    let errors = render(&tmp).unwrap_err();
    assert_eq!(errors.len(), 2, "{errors:#?}");
    let text = message(&errors[0]);
    assert!(errors[0].path.ends_with("includes/cost.md"), "{errors:#?}");
    assert_eq!(errors[0].location().unwrap().line, 3);
    assert!(
        text.contains("an include gets no modules from the page")
            && text.contains("`import \"shop/price\" as price;`"),
        "{text}"
    );
    let text = message(&errors[1]);
    assert!(text.contains("`import \"stock\" as stock;`"), "{text}");
}

#[test]
fn relative_link_from_a_script_include_is_an_error() {
    let tmp = site(&[
        ("includes/parts/link.rhai", "\"See [rules](rules.md)\"\n"),
        (
            "content/index.md",
            &page("{{ include(\"parts/link.rhai\") }}\n"),
        ),
    ]);
    let err = one_error(&tmp);
    let text = message(&err);
    assert!(err.path.ends_with("includes/parts/link.rhai"), "{err:?}");
    assert!(text.contains("`rules.md`"), "{text}");
    assert!(text.contains("`@/guide/rules.md`"), "{text}");
}

/// A layout that prints the page's final table of contents as `id:level:text` entries before the content.
const TOC_LAYOUT: (&str, &str) = (
    "layouts/default.html",
    "[{{ page.toc.map(|e| e.id + \":\" + e.level + \":\" + e.text) }}]{{ content }}",
);

#[test]
fn included_heading_appears_in_page_toc_in_order() {
    let tmp = site(&[
        ("includes/usage.md", "## Usage\n\nRun it.\n"),
        (
            "content/index.md",
            &page("# Top\n\n{{ include(\"usage.md\") }}\n\n## End\n"),
        ),
        TOC_LAYOUT,
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("[top:1:Topusage:2:Usageend:2:End]"), "{html}");
    assert!(html.contains("<h2 id=\"usage\">Usage</h2>"), "{html}");
}

#[test]
fn same_include_twice_suffixes_the_second_copy_with_1_then_2() {
    let tmp = site(&[
        ("includes/usage.md", "## Usage\n"),
        (
            "content/index.md",
            &page(
                "{{ include(\"usage.md\") }}\n\n{{ include(\"usage.md\") }}\n\n{{ include(\"usage.md\") }}\n",
            ),
        ),
        TOC_LAYOUT,
    ]);
    let html = render(&tmp).unwrap();
    assert!(
        html.contains("[usage:2:Usageusage-1:2:Usageusage-2:2:Usage]"),
        "{html}"
    );
    for id in ["usage", "usage-1", "usage-2"] {
        assert!(
            html.contains(&format!("<h2 id=\"{id}\">Usage</h2>")),
            "{id}: {html}"
        );
    }
}

#[test]
fn included_heading_colliding_with_a_page_heading_gets_a_unique_id() {
    // The page's own heading keeps its id even though the include comes first.
    let tmp = site(&[
        ("includes/usage.md", "## Usage\n"),
        (
            "content/index.md",
            &page("{{ include(\"usage.md\") }}\n\n## Usage\n"),
        ),
        TOC_LAYOUT,
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("[usage-1:2:Usageusage:2:Usage]"), "{html}");
    assert!(html.contains("<h2 id=\"usage-1\">Usage</h2>"), "{html}");
    assert!(html.contains("<h2 id=\"usage\">Usage</h2>"), "{html}");
}

#[test]
fn nested_and_script_include_headings_join_the_toc() {
    let tmp = site(&[
        ("includes/usage.md", "## Usage\n"),
        (
            "includes/outer.md",
            "# Outer\n\n{{ include(\"usage.md\") }}\n\n{{ include(\"usage.md\") }}\n",
        ),
        ("includes/parts/notes.rhai", "\"## Notes\\n\\nText.\"\n"),
        (
            "content/index.md",
            &page("{{ include(\"outer.md\") }}\n\n{{ include(\"parts/notes.rhai\") }}\n"),
        ),
        TOC_LAYOUT,
    ]);
    let html = render(&tmp).unwrap();
    assert!(
        html.contains("[outer:1:Outerusage:2:Usageusage-1:2:Usagenotes:2:Notes]"),
        "{html}"
    );
    for tag in [
        "<h1 id=\"outer\">Outer</h1>",
        "<h2 id=\"usage\">Usage</h2>",
        "<h2 id=\"usage-1\">Usage</h2>",
        "<h2 id=\"notes\">Notes</h2>",
    ] {
        assert!(html.contains(tag), "{tag}: {html}");
    }
}

#[test]
fn shared_include_gets_ids_per_page_at_any_job_count() {
    let files = [
        ("includes/usage.md", "## Usage\n"),
        (
            "content/a.md",
            &page("{{ include(\"usage.md\") }}\n") as &str,
        ),
        (
            "content/b.md",
            &page("## Usage\n\n{{ include(\"usage.md\") }}\n"),
        ),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, *t)).collect();
    let tmp = site(&files);
    let pages = |jobs| {
        let site = Site::load(tmp.path()).unwrap();
        let (output, _) = site
            .render(&RenderOptions {
                drafts: false,
                jobs: Some(jobs),
            })
            .unwrap();
        ["a/index.html", "b/index.html"].map(|file| match output.files.get(Path::new(file)) {
            Some(OutputFile::Bytes(b)) => String::from_utf8(b.to_vec()).unwrap(),
            other => panic!("{file}: {other:?}"),
        })
    };
    let one = pages(1);
    assert!(one[0].contains("<h2 id=\"usage\">Usage</h2>"), "{}", one[0]);
    assert!(one[1].contains("<h2 id=\"usage\">Usage</h2>"), "{}", one[1]);
    assert!(
        one[1].contains("<h2 id=\"usage-1\">Usage</h2>"),
        "{}",
        one[1]
    );
    assert_eq!(one, pages(8));
}

#[test]
fn include_in_an_html_block_renames_its_headings_too() {
    let tmp = site(&[
        ("includes/usage.md", "## Usage\n"),
        (
            "content/index.md",
            &page(
                "## Usage\n\n<div>\n{{ include(\"usage.md\") }}\n</div>\n\n<section>\n{{ include(\"usage.md\") }}\n</section>\n",
            ),
        ),
        TOC_LAYOUT,
    ]);
    let html = render(&tmp).unwrap();
    assert!(
        html.contains("[usage:2:Usageusage-1:2:Usageusage-2:2:Usage]"),
        "{html}"
    );
    assert!(html.contains("<h2 id=\"usage-1\">Usage</h2>"), "{html}");
    assert!(html.contains("<h2 id=\"usage-2\">Usage</h2>"), "{html}");
}

/// The `id="…"` values in `html`, in order.
fn ids(html: &str) -> Vec<&str> {
    html.split("id=\"")
        .skip(1)
        .filter_map(|rest| rest.split_once('"').map(|(id, _)| id))
        .collect()
}

#[test]
fn literal_usage_1_heading_and_two_copies_stay_unique() {
    let tmp = site(&[
        ("includes/usage.md", "## Usage\n"),
        (
            "content/index.md",
            &page("## Usage 1\n\n{{ include(\"usage.md\") }}\n\n{{ include(\"usage.md\") }}\n"),
        ),
    ]);
    let html = render(&tmp).unwrap();
    let ids = ids(&html);
    assert_eq!(ids.len(), 3, "{html}");
    assert!(ids.contains(&"usage-1"), "{html}");
    let unique: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(unique.len(), 3, "{html}");
}

#[test]
fn include_in_a_layout_gets_unique_ids() {
    let tmp = site(&[
        ("includes/usage.md", "## Usage\n"),
        ("content/index.md", &page("## Usage\n")),
        (
            "layouts/default.html",
            "{{ content }}<aside>{{ include(\"usage.md\") }}</aside>",
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert_eq!(ids(&html), ["usage", "usage-1"], "{html}");
    assert!(
        html.contains("<aside><h2 id=\"usage-1\">Usage</h2>"),
        "{html}"
    );
}

#[test]
fn include_inside_a_heading_block_gets_unique_ids() {
    let tmp = site(&[
        ("includes/usage.md", "## Usage\n"),
        (
            "content/index.md",
            &page("## Usage\n\n## Note {{ include(\"usage.md\") }}\n"),
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert_eq!(ids(&html), ["usage", "note-usage", "usage-1"], "{html}");
}

#[test]
fn fragment_link_in_a_repeated_include_points_at_its_own_copy() {
    let tmp = site(&[
        ("includes/usage.md", "## Usage\n\n[see](#usage)\n"),
        (
            "content/index.md",
            &page("{{ include(\"usage.md\") }}\n\n{{ include(\"usage.md\") }}\n"),
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert_eq!(html.matches("href=\"#usage\"").count(), 1, "{html}");
    let second = html.split("<h2 id=\"usage-1\">").nth(1).unwrap_or_default();
    assert!(second.contains("href=\"#usage-1\""), "{html}");
}

/// The errors of rendering `tmp` with `jobs` threads, as their text, sorted.
fn error_texts(tmp: &TempDir, jobs: usize) -> Vec<String> {
    let site = Site::load(tmp.path()).unwrap();
    let mut errors = site.load_errors.clone();
    if errors.is_empty() {
        errors = render_with(&site, jobs).unwrap_err();
    }
    let mut texts: Vec<String> = errors.iter().map(ToString::to_string).collect();
    texts.sort();
    texts
}

const REFUSAL: &str = "calls `include(\"j.md\")` while it loads; a module's top-level code can't call `include()`, though an include may import modules";

#[test]
fn module_top_level_include_is_refused_at_any_job_count() {
    let tmp = site(&[
        ("includes/j.md", "J\n"),
        ("content/m.rhai", "include(\"j.md\");\nfn f() { 1 }\n"),
        (
            "content/index.md",
            &page("{{ import \"./m\" as m; m::f() }}\n"),
        ),
    ]);
    let one = error_texts(&tmp, 1);
    assert_eq!(one.len(), 1, "{one:#?}");
    assert!(
        one[0].contains(&format!("`content/m.rhai` {REFUSAL}")),
        "{one:#?}"
    );
    assert_eq!(one, error_texts(&tmp, 8));
}

#[test]
fn module_including_an_include_that_imports_it_is_refused_not_hung() {
    // Pages race to compile `m` and to render `j.md`, which imports `m`.
    let mut files = vec![
        (
            "includes/j.md".to_string(),
            "{{ import \"../content/m\" as m; m::f() }}\n".to_string(),
        ),
        (
            "content/m.rhai".to_string(),
            "include(\"j.md\");\nfn f() { 1 }\n".to_string(),
        ),
    ];
    for i in 0..16 {
        let body = if i % 2 == 0 {
            "{{ import \"./m\" as m; m::f() }}\n"
        } else {
            "{{ include(\"j.md\") }}\n"
        };
        files.push((format!("content/p{i:02}.md"), page(body)));
    }
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let tmp = site(&files);
    let one = error_texts(&tmp, 1);
    // The module's error is reported once, for the pages that import it and for `j.md` alike.
    assert_eq!(one.len(), 1, "{one:#?}");
    assert!(
        one[0].contains("content/m.rhai") && one[0].contains(REFUSAL),
        "{one:#?}"
    );
    for _ in 0..5 {
        assert_eq!(one, error_texts(&tmp, 8));
    }
}

#[test]
fn shared_module_top_level_include_is_refused_at_load() {
    let tmp = site(&[
        ("includes/j.md", "J\n"),
        ("modules/m.rhai", "include(\"j.md\");\nfn f() { 1 }\n"),
        ("content/index.md", &page("Hi\n")),
    ]);
    let errors = error_texts(&tmp, 1);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(
        errors[0].contains(&format!("`modules/m.rhai` {REFUSAL}")),
        "{errors:#?}"
    );
}

#[test]
fn module_function_may_call_include_when_a_page_calls_it() {
    let tmp = site(&[
        ("includes/j.md", "**J {{ include.n }}**\n"),
        (
            "modules/card.rhai",
            "fn show(n) { include(\"j.md\", #{ n: n }) }\n",
        ),
        (
            "content/m.rhai",
            "fn f() { include(\"j.md\", #{ n: 2 }) }\n",
        ),
        ("content/_dir.toml", "modules = [\"card\"]\n"),
        (
            "content/index.md",
            &page("{{ card::show(1) }}\n\n{{ import \"./m\" as m; m::f() }}\n"),
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("<strong>J 1</strong>"), "{html}");
    assert!(html.contains("<strong>J 2</strong>"), "{html}");
}

#[test]
fn failing_import_in_an_include_is_reported_once() {
    let tmp = site(&[
        (
            "includes/a.md",
            "{{ import \"nope\" as n; }}\n\none {{ 1 }}\n\ntwo {{ 2 }}\n",
        ),
        ("content/index.md", &page("{{ include(\"a.md\") }}\n")),
    ]);
    let err = one_error(&tmp);
    assert!(err.path.ends_with("includes/a.md"), "{err:?}");
    assert_eq!(err.location().unwrap().line, 1, "{err:?}");
    // An include that fails in several places lists each as `line N: ...` in its one error.
    let text = message(&err);
    assert!(!text.starts_with("line "), "{text}");
}

#[test]
fn a_failed_include_block_still_carries_its_imports() {
    let tmp = site(&[
        ("modules/price.rhai", "fn format(c) { `$${c / 100}` }"),
        (
            "includes/card.md",
            "{% import \"price\" as p; throw \"boom\"; %}\n\nA {{ p::format(100) }}\n",
        ),
        ("content/index.md", &page("{{ include(\"card.md\") }}\n")),
    ]);
    let err = one_error(&tmp);
    assert!(message(&err).contains("boom"), "{err:?}");
}

// Later blocks re-run the carried import, but the registry reports the module's error once.
#[test]
fn failing_existing_module_import_in_an_include_is_reported_once() {
    let tmp = site(&[
        ("includes/parts/bad.rhai", "fn f( {\n"),
        (
            "includes/a.md",
            "{{ import \"./parts/bad.rhai\" as b; }}\n\none {{ 1 }}\n\ntwo {{ 2 }}\n",
        ),
        ("content/index.md", &page("{{ include(\"a.md\") }}\n")),
    ]);
    let err = one_error(&tmp);
    assert!(err.path.ends_with("includes/parts/bad.rhai"), "{err:?}");
    assert_eq!(err.location().unwrap().line, 1, "{err:?}");
}

#[test]
fn include_starting_with_a_thematic_break_renders_it() {
    let tmp = site(&[
        ("includes/rule.md", "---\n\nText\n"),
        ("content/index.md", &page("{{ include(\"rule.md\") }}\n")),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("<hr"), "{html}");
    assert!(html.contains("Text"), "{html}");
}

#[test]
fn include_extensions_ignore_case() {
    let tmp = site(&[
        ("includes/a.MD", "From A\n"),
        ("includes/parts/b.RHAI", "\"From B\"\n"),
        (
            "content/index.md",
            &page("{{ include(\"a.MD\") }}\n\n{{ include(\"parts/b.RHAI\") }}\n"),
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("From A") && html.contains("From B"), "{html}");
}

#[test]
fn include_from_a_data_script_sees_site() {
    let tmp = site(&[
        ("reuben.toml", "title = \"My Site\"\n"),
        ("includes/t.md", "{{ site.title }}\n"),
        ("data/x.rhai", "include(\"t.md\").to_string()\n"),
        ("layouts/default.html", "{{ data.x }}{{ content }}"),
        ("content/index.md", &page("x\n")),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("My Site"), "{html}");
}

#[test]
fn raw_html_relative_link_in_an_include_is_an_error() {
    let tmp = site(&[
        (
            "includes/raw.md",
            "<a href=\"other.md\">x</a> <img src=\"pic.png\">\n",
        ),
        ("content/index.md", &page("{{ include(\"raw.md\") }}\n")),
    ]);
    let err = one_error(&tmp);
    let text = message(&err);
    assert_eq!(text.matches("is relative").count(), 2, "{text}");
    assert!(
        text.contains("`other.md`") && text.contains("`pic.png`"),
        "{text}"
    );
}

#[test]
fn url_for_on_a_bad_source_link_in_an_include_names_the_include() {
    let tmp = site(&[
        ("includes/bad.md", "{{ url_for(\"@/x.txt\") }}\n"),
        ("content/index.md", &page("{{ include(\"bad.md\") }}\n")),
    ]);
    let err = one_error(&tmp);
    let text = message(&err);
    assert!(text.contains("includes/bad.md"), "{text}");
    assert!(text.contains("must name a .md file"), "{text}");
    assert!(!text.contains("relative"), "{text}");
}

#[test]
fn links_in_code_autolinks_and_reference_definitions_are_not_flagged() {
    let tmp = site(&[
        ("content/guide/x.md", "---\ntitle: X\n---\nx\n"),
        (
            "includes/mixed.md",
            "Code `[a](b.md)` here.\n\n```\n[a](b.md)\n```\n\n<https://e.x>\n\nSee [r].\n\n[r]: @/guide/x.md\n",
        ),
        ("content/index.md", &page("{{ include(\"mixed.md\") }}\n")),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("href=\"/guide/x/\""), "{html}");
    assert!(html.contains("href=\"https://e.x\""), "{html}");
}

#[test]
fn script_include_returning_an_array_with_headings_joins_the_toc() {
    let tmp = site(&[
        ("includes/parts/two.rhai", "[\"## A\\n\\n\", \"## B\\n\"]\n"),
        (
            "content/index.md",
            &page("{{ include(\"parts/two.rhai\") }}\n"),
        ),
        TOC_LAYOUT,
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("[a:2:Ab:2:B]"), "{html}");
    assert!(html.contains("<h2 id=\"a\">A</h2>"), "{html}");
    assert!(html.contains("<h2 id=\"b\">B</h2>"), "{html}");
}

#[cfg(unix)]
#[test]
fn an_include_under_a_symlinked_content_folder_includes_its_sibling() {
    let outside = site(&[
        ("index.md", &page("{{ include(\"./_p.md\") }}")),
        ("_p.md", "P {{ include(\"./_q.md\") }}"),
        ("_q.md", "sibling-q"),
    ]);
    let tmp = TempDir::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), tmp.path().join("content")).unwrap();
    let out = render(&tmp).unwrap();
    assert!(out.contains("sibling-q"), "{out}");
}

#[cfg(unix)]
#[test]
fn an_error_in_an_include_under_a_symlinked_content_folder_names_it_under_content() {
    let outside = site(&[
        ("index.md", &page("{{ include(\"./_p.md\") }}")),
        ("_p.md", "P {{ include(\"./_q.md\") }}"),
        ("_q.md", "{{ include.missing }}"),
    ]);
    let tmp = TempDir::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), tmp.path().join("content")).unwrap();
    let err = one_error(&tmp);
    let shown = format!("{} {}", err.path.display(), message(&err));
    assert!(shown.contains("content/_q.md"), "{shown}");
    let real = outside.path().canonicalize().unwrap();
    assert!(!shown.contains(&real.display().to_string()), "{shown}");
}

#[test]
fn a_function_given_include_names_itself_when_it_reads_a_missing_parameter() {
    let tmp = site(&[
        ("modules/m.rhai", "fn get(p) { p.subtitle }"),
        (
            "includes/t.md",
            "{{ import \"m\" as m; m::get(include) }}\n",
        ),
        (
            "content/index.md",
            &page("{{ include(\"t.md\", #{ title: \"Hi\" }) }}\n"),
        ),
    ]);
    let err = one_error(&tmp);
    let text = message(&err);
    assert!(
        text.contains("a function given `include` reads `subtitle`"),
        "{text}"
    );
    assert!(text.contains("`modules/m.rhai`"), "{text}");
    assert!(!text.contains("include.subtitle"), "{text}");
}

#[test]
fn an_include_can_nest_its_parameters_in_a_map() {
    let tmp = site(&[
        (
            "includes/outer.md",
            "{{ include(\"inner.md\", #{ all: include, list: [include] }) }}\n",
        ),
        (
            "includes/inner.md",
            "Hi {{ include.all.name }} {{ include.list[0].name }} {{ type_of(include.all) }}\n",
        ),
        (
            "content/index.md",
            &page("{{ include(\"outer.md\", #{ name: \"Ada\" }) }}\n"),
        ),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("Hi Ada Ada map"), "{html}");
}

#[test]
fn a_data_script_include_error_names_its_line_once() {
    let tmp = site(&[
        ("includes/t.md", "{{ include.nope }}\n"),
        ("data/x.rhai", "include(\"t.md\").to_string()\n"),
        ("content/index.md", &page("x\n")),
    ]);
    let errors = render(&tmp).unwrap_err();
    let text: String = errors.iter().map(message).collect();
    assert_eq!(text.matches("line 1").count(), 1, "{text}");
    assert!(
        text.contains("`includes/t.md` line 1 reads `include.nope`"),
        "{text}"
    );
}

#[test]
fn an_include_error_with_several_parts_names_each_line_once() {
    let tmp = site(&[
        ("includes/t.md", "{{ include.a }}\n\n{{ include.b }}\n"),
        ("content/index.md", &page("{{ include(\"t.md\") }}\n")),
    ]);
    let text = message(&one_error(&tmp));
    assert_eq!(text.matches("line 1").count(), 1, "{text}");
    assert_eq!(text.matches("line 3").count(), 1, "{text}");
}
