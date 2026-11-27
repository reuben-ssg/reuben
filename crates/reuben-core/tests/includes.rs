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
        Some(OutputFile::Bytes(b)) => Ok(String::from_utf8(b.clone()).unwrap()),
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
        // A `.rhai` file directly in `includes/` is reported as a leftover module, so these live elsewhere.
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
            "{{ type_of(include) }} with {{ include.len() }} keys\n",
        ),
        ("content/index.md", &page("{{ include(\"plain.md\") }}\n")),
    ]);
    let html = render(&tmp).unwrap();
    assert!(html.contains("map with 0 keys"), "{html}");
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
    assert!(err.path.ends_with("content/index.md"), "{err:?}");
    let ErrorKind::Script(e) = &err.kind else {
        panic!("{err:?}")
    };
    assert_eq!(e.location.unwrap().line, 6, "{err:?}");
    let text = message(&err);
    assert!(text.contains("includes/card.md"), "{text}");
    assert!(text.contains("line 3"), "{text}");
    assert!(text.contains("`subtitle`"), "{text}");
    assert!(text.contains("subtitle: ()"), "{text}");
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
    assert!(text.contains("includes/peek.md"), "{text}");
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
    assert!(text.contains("includes/cost.md"), "{text}");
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
    assert!(text.contains("includes/fm.md"), "{text}");
    assert!(text.contains("front matter"), "{text}");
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
fn an_include_that_includes_itself_is_stopped() {
    let tmp = site(&[
        ("includes/self.md", "{{ include(\"self.md\") }}\n"),
        ("content/index.md", &page("{{ include(\"self.md\") }}\n")),
    ]);
    let err = one_error(&tmp);
    assert!(message(&err).contains("include depth limit"), "{err:?}");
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
        (&errors[0], "includes/note.md", "line 3", "`rules.md`"),
        (&errors[1], "includes/pic.md", "line 2", "`../img/a.png`"),
    ] {
        let text = message(err);
        assert!(text.contains(include), "{text}");
        assert!(text.contains(line), "{text}");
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
    assert!(text.contains("includes/parts/link.rhai"), "{text}");
    assert!(text.contains("`rules.md`"), "{text}");
    assert!(text.contains("`@/guide/rules.md`"), "{text}");
}
