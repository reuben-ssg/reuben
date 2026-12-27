use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::ErrorKind;
use reuben_core::error::Error;
use reuben_core::output::OutputFile;
use reuben_core::site::{BuildOptions, RenderOptions, Site};

fn fixture() -> TempDir {
    let tmp = TempDir::new().unwrap();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sites/data");
    tmp.copy_from(src, &["**"]).unwrap();
    tmp
}

#[test]
fn data_files_nest_and_scripts_compute() {
    let tmp = fixture();
    let site = Site::load(tmp.path()).unwrap();
    site.build(&BuildOptions {
        drafts: false,
        out: tmp.path().join("dist"),
        jobs: None,
    })
    .unwrap();
    let html = fs::read_to_string(tmp.path().join("dist/index.html")).unwrap();
    assert!(html.contains("Rye Nick Writer 1 Deli"), "{html}");
}

#[test]
fn data_sources_are_recorded() {
    let tmp = fixture();
    let site = Site::load(tmp.path()).unwrap();
    assert!(site.data.sources["team.members.people"].ends_with("data/team/members.toml"));
    assert!(site.data.sources["stats"].ends_with("data/stats.rhai"));
}

#[test]
fn file_and_folder_collision_is_an_error() {
    let tmp = fixture();
    tmp.child("data/team.toml").write_str("x = 1\n").unwrap();
    let errs = Site::load(tmp.path()).unwrap().load_errors;
    let text = errs.iter().map(ToString::to_string).collect::<String>();
    assert!(text.contains("team.toml"), "{text}");
    assert!(text.contains("data/team"), "{text}");
}

#[test]
fn script_colliding_with_plain_data_is_an_error() {
    let tmp = fixture();
    tmp.child("data/jobs.rhai").write_str("1").unwrap();
    let errs = Site::load(tmp.path()).unwrap().load_errors;
    let text = errs.iter().map(ToString::to_string).collect::<String>();
    assert!(
        text.contains("jobs.rhai") && text.contains("jobs.yaml"),
        "{text}"
    );
}

#[test]
fn data_script_cannot_see_collections() {
    let tmp = fixture();
    tmp.child("data/bad.rhai").write_str("collections").unwrap();
    let errs = Site::load(tmp.path()).unwrap().load_errors;
    assert!(
        errs.iter().any(|e| e.path.ends_with("bad.rhai")),
        "{errs:?}"
    );
}

#[test]
fn data_script_error_has_location() {
    let tmp = fixture();
    tmp.child("data/err.rhai").write_str("\n  nope()").unwrap();
    let errs = Site::load(tmp.path()).unwrap().load_errors;
    let e = errs.iter().find(|e| e.path.ends_with("err.rhai")).unwrap();
    let ErrorKind::Script(s) = &e.kind else {
        panic!("{e:?}")
    };
    assert_eq!(s.location.unwrap().line, 2);
}

#[test]
fn ignored_and_junk_data_files_are_skipped() {
    let tmp = TempDir::new().unwrap();
    tmp.child("reuben.toml")
        .write_str("ignore = [\"data/**/.*\"]\n")
        .unwrap();
    tmp.child("data/team.toml").write_str("n = 1\n").unwrap();
    tmp.child("data/._team.toml")
        .write_str("\u{0}\u{1}[[")
        .unwrap();
    tmp.child("data/.DS_Store").write_str("junk").unwrap();
    tmp.child("data/.hidden/x.json").write_str("{").unwrap();
    tmp.child("content/index.md")
        .write_str("---\ntitle: H\n---\n{{ data.team.n }}")
        .unwrap();
    Site::load(tmp.path())
        .unwrap()
        .build(&BuildOptions {
            drafts: false,
            out: tmp.path().join("dist"),
            jobs: None,
        })
        .unwrap();
    let html = fs::read_to_string(tmp.path().join("dist/index.html")).unwrap();
    assert!(html.contains('1'), "{html}");
}

#[test]
fn dot_files_in_data_are_read_by_default() {
    let tmp = TempDir::new().unwrap();
    tmp.child("data/.hidden/x.json").write_str("{").unwrap();
    tmp.child("content/index.md")
        .write_str("---\ntitle: H\n---\nH")
        .unwrap();
    let site = Site::load(tmp.path()).unwrap();
    assert!(
        site.load_errors
            .iter()
            .any(|e| e.path.ends_with(".hidden/x.json")),
        "{:?}",
        site.load_errors
    );
}

#[test]
fn data_script_markdown_follows_markdown_config() {
    let tmp = fixture();
    tmp.child("reuben.toml")
        .write_str("title = \"Deli\"\n\n[markdown]\nmath = true\nhighlight = true\n")
        .unwrap();
    tmp.child("data/notes.rhai")
        .write_str(
            "#{ math: markdown(\"$x$\"), code: markdown(\"```rust\\nfn main() {}\\n```\\n\") }",
        )
        .unwrap();
    tmp.child("content/index.md")
        .write_str("---\ntitle: Home\n---\n{{ data.notes.math }}\n\n{{ data.notes.code }}\n")
        .unwrap();
    let site = Site::load(tmp.path()).unwrap();
    assert!(site.load_errors.is_empty(), "{:?}", site.load_errors);
    site.build(&BuildOptions {
        drafts: false,
        out: tmp.path().join("dist"),
        jobs: None,
    })
    .unwrap();
    let html = fs::read_to_string(tmp.path().join("dist/index.html")).unwrap();
    assert!(html.contains("<math"), "{html}");
    assert!(html.contains("class=\"hl-"), "{html}");
}

/// A site whose `data.team` is `{ lead = "Grace", tags = ["a", "b"] }`, with `files` added.
fn team_site(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    tmp.child("reuben.toml")
        .write_str("title = \"Deli\"\n")
        .unwrap();
    tmp.child("data/team.toml")
        .write_str("lead = \"Grace\"\ntags = [\"a\", \"b\"]\n")
        .unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

fn render_all(tmp: &TempDir, jobs: Option<usize>) -> Result<Vec<(String, String)>, Vec<Error>> {
    let site = Site::load(tmp.path())?;
    assert!(site.load_errors.is_empty(), "{:?}", site.load_errors);
    let (output, _) = site
        .render(&RenderOptions {
            drafts: false,
            jobs,
        })
        .map_err(|f| f.errors)?;
    Ok(output
        .files
        .iter()
        .filter_map(|(path, file)| match file {
            OutputFile::Bytes(b) => Some((
                path.to_string_lossy().into_owned(),
                String::from_utf8(b.to_vec()).unwrap(),
            )),
            _ => None,
        })
        .collect())
}

fn html_of(pages: &[(String, String)], file: &str) -> String {
    let (_, html) = pages.iter().find(|(path, _)| path == file).unwrap();
    html.clone()
}

fn page(body: &str) -> String {
    format!("---\ntitle: Page\n---\n{body}")
}

#[test]
fn page_cannot_assign_into_data() {
    for (file, text) in [
        (
            "content/index.md",
            page("{{ data.team.lead = \"X\"; \"\" }}\n"),
        ),
        (
            "content/index.md",
            page("{{ data.team.tags.push(\"c\"); \"\" }}\n"),
        ),
        (
            "content/index.rhai",
            "data.team.lead = \"X\";\n".to_string(),
        ),
        ("content/all.rhai", "data.team.lead = \"X\";\n".to_string()),
    ] {
        let mut files = vec![(file, text.as_str())];
        let body = page("{{ data.team.lead }}\n");
        if file != "content/index.md" {
            files.push(("content/index.md", &body));
        }
        if file == "content/all.rhai" {
            files.push(("content/_dir.toml", "scripts = [\"all.rhai\"]\n"));
        }
        let errors = render_all(&team_site(&files), None)
            .err()
            .unwrap_or_else(|| panic!("{file}"));
        assert_eq!(errors.len(), 1, "{file}: {errors:#?}");
        let ErrorKind::Script(e) = &errors[0].kind else {
            panic!("{file}: {errors:?}")
        };
        assert!(e.message.contains("constant"), "{file}: {}", e.message);
    }
}

#[test]
fn a_copy_of_data_changes_without_changing_data() {
    let tmp = team_site(&[
        (
            "content/a.md",
            &page(concat!(
                "{{ let d = data; d.team.lead = \"Copy\"; d.team.tags.push(\"c\"); d.extra = 1; ",
                "`${d.team.lead} ${d.team.tags.len()} ${d.extra}` }}\n\n",
                "{{ `${data.team.lead} ${data.team.tags.len()} ${data.extra}` }}\n\n",
                "{{ side.team.lead }} {{ data.team.lead }}\n\n",
                "{{ fn rename(t) { t.team.lead = \"Fn\"; t.team.lead } rename(data) }} {{ data.team.lead }}\n\n",
                "{{ let team = data.team; team.lead = \"Sub\"; team.lead }} {{ data.team.lead }}\n",
            )),
        ),
        (
            "content/a.rhai",
            "let side = data; side.team.lead = \"Side\";\n",
        ),
        (
            "content/b.md",
            &page("{{ data.team.lead }} {{ data.team.tags.len() }}\n"),
        ),
        (
            "content/c.md",
            &page("{{ data.team.lead }} {{ data.team.tags.len() }}\n"),
        ),
    ]);
    for jobs in [Some(1), None] {
        let pages = render_all(&tmp, jobs).unwrap();
        let a = html_of(&pages, "a/index.html");
        for want in [
            "Copy 3 1",
            "Grace 2 </p>",
            "Side Grace",
            "Fn Grace",
            "Sub Grace",
        ] {
            assert!(a.contains(want), "{want}: {a}");
        }
        for file in ["b/index.html", "c/index.html"] {
            let html = html_of(&pages, file);
            assert!(html.contains("Grace 2"), "{file}: {html}");
        }
    }
}

#[test]
fn nested_data_reads_through() {
    let tmp = team_site(&[(
        "content/index.md",
        &page(concat!(
            "{{ data.team.lead }} {{ data.team.tags[1] }} {{ data[\"team\"].tags.len() }} ",
            "{{ type_of(data) }} {{ type_of(data.team) }} {{ data.team.contains(\"lead\") }} ",
            "{{ data.keys().len() }} {{ data.team == #{ lead: \"Grace\", tags: [\"a\", \"b\"] } }} ",
            "{{ let n = 0; for t in data.team.tags { n += t.len() } n }} {{ data.missing == () }}\n",
        )),
    )]);
    let pages = render_all(&tmp, None).unwrap();
    let html = html_of(&pages, "index.html");
    assert!(
        html.contains("Grace b 2 map map true 1 true 2 true"),
        "{html}"
    );
}

/// Rhai lets code add a key to a constant map, so a page's code can add to `data`, but no other page sees what it added.
#[test]
fn keys_a_page_adds_to_data_stay_on_that_page() {
    let reads = "{{ `${data.extra}-${data.team.extra}-${data.crew.people[0].seen}-${data.crew.people[1].seen}` }}\n";
    let tmp = team_site(&[
        (
            "data/crew.toml",
            "[[people]]\nname = \"Ada\"\n\n[[people]]\nname = \"Lin\"\n",
        ),
        (
            "content/a.md",
            &page(&format!(
                "{}{}{}{reads}",
                "{{ data.extra = 1; data.team.extra = 2; data.crew.people[0].seen = 3; \"\" }}\n\n",
                "{{ fn mark() { this.seen = 4; this } data.crew.people.map(mark); \"\" }}\n\n",
                "{{ data.crew.people.map(|| { this.seen = 5; this }); \"\" }}\n\n",
            )),
        ),
        ("content/b.md", &page(reads)),
        (
            "content/c.rhai",
            "data.crew.people[1].seen = 6;\nfn tag() { this.seen = 7; }\n",
        ),
        (
            "content/c.md",
            &page(&format!(
                "{{{{ data.crew.people.map(Fn(\"tag\")); \"\" }}}}\n\n{reads}"
            )),
        ),
        ("content/g.md", &page(reads)),
    ]);
    for jobs in [Some(1), None] {
        let pages = render_all(&tmp, jobs).unwrap();
        for (file, want) in [
            ("a/index.html", "<p>1-2-5-5</p>"),
            ("c/index.html", "<p>--7-7</p>"),
        ] {
            let html = html_of(&pages, file);
            assert!(html.contains(want), "{file}: {html}");
        }
        for file in ["b/index.html", "g/index.html"] {
            let html = html_of(&pages, file);
            assert!(html.contains("<p>---</p>"), "{file}: {html}");
        }
    }
}

#[test]
fn keys_a_layout_adds_to_data_stay_on_its_page() {
    let layout = concat!(
        "<p>[{{ `${data.extra}` }}|{{ data.extra = page.title; data.team.extra = page.title; \"\" }}",
        "{{ `${data.extra} ${data.team.extra}` }}]</p>{{ page.content }}",
    );
    let tmp = team_site(&[
        ("layouts/default.html", layout),
        ("content/a.md", &page("A\n")),
        ("content/b.md", &page("B\n")),
        ("content/c.md", &page("C\n")),
    ]);
    for jobs in [Some(1), None] {
        let pages = render_all(&tmp, jobs).unwrap();
        for file in ["a/index.html", "b/index.html", "c/index.html"] {
            let html = html_of(&pages, file);
            assert!(html.contains("<p>[|Page Page]</p>"), "{file}: {html}");
        }
    }
}
