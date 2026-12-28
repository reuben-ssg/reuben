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

/// Each error a render fails with, as the file it's in and its message, sorted.
fn errors_of(tmp: &TempDir, jobs: Option<usize>) -> Vec<(String, String)> {
    let errors = render_all(tmp, jobs).unwrap_err();
    let mut found: Vec<_> = errors
        .iter()
        .map(|e| {
            let ErrorKind::Script(s) = &e.kind else {
                panic!("{errors:?}")
            };
            let file = e.path.file_name().unwrap().to_string_lossy().into_owned();
            (file, s.message.clone())
        })
        .collect();
    found.sort();
    found
}

/// Whether `message` is the error for a write into a constant, with the hint to copy it first.
fn refuses_a_write(message: &str) -> bool {
    message.starts_with("Cannot modify") && message.contains("copy")
}

/// Adding a key to `data` is an error, from a page's block, its sidecar, or a function a block runs with `this` bound
/// into `data`, so no page can add to what another reads.
#[test]
fn adding_a_key_to_data_on_a_page_is_an_error() {
    let tmp = team_site(&[
        (
            "data/crew.toml",
            "[[people]]\nname = \"Ada\"\n\n[[people]]\nname = \"Lin\"\n",
        ),
        ("content/a.md", &page("{{ data.extra = 1; \"\" }}\n")),
        ("content/b.md", &page("{{ data.team.extra = 2; \"\" }}\n")),
        (
            "content/c.md",
            &page("{{ data.crew.people[0].seen = 3; \"\" }}\n"),
        ),
        (
            "content/d.md",
            &page("{{ fn mark() { this.seen = 4; this } data.crew.people.map(mark); \"\" }}\n"),
        ),
        (
            "content/e.md",
            &page("{{ data.crew.people.map(|| { this.seen = 5; this }); \"\" }}\n"),
        ),
        ("content/f.rhai", "data.crew.people[1].seen = 6;\n"),
        ("content/f.md", &page("F\n")),
        ("content/g.rhai", "fn tag() { this.seen = 7; }\n"),
        (
            "content/g.md",
            &page("{{ data.crew.people.map(Fn(\"tag\")); \"\" }}\n"),
        ),
        ("content/h.md", &page("{{ `${data.extra}` }}\n")),
    ]);
    for jobs in [Some(1), None] {
        let errors = errors_of(&tmp, jobs);
        let files: Vec<_> = errors.iter().map(|(file, _)| file.as_str()).collect();
        assert_eq!(
            files,
            ["a.md", "b.md", "c.md", "d.md", "e.md", "f.rhai", "g.md"],
            "{errors:#?}"
        );
        for (file, message) in &errors {
            assert!(refuses_a_write(message), "{file}: {message}");
        }
        let (_, a) = &errors[0];
        assert!(a.contains("`let copy = data; copy.extra = 1;`"), "{a}");
        let (_, d) = &errors[3];
        assert!(d.starts_with("Cannot modify a read-only value"), "{d}");
    }
}

/// What a page adds to a copy of `data`, through `this` too, stays on that page.
#[test]
fn keys_a_page_adds_to_a_copy_of_data_stay_on_that_page() {
    let reads = "{{ `${data.extra}-${data.team.extra}-${data.crew.people[0].seen}-${data.crew.people[1].seen}` }}\n";
    let tmp = team_site(&[
        (
            "data/crew.toml",
            "[[people]]\nname = \"Ada\"\n\n[[people]]\nname = \"Lin\"\n",
        ),
        (
            "content/a.md",
            &page(&format!(
                "{}{}{reads}",
                "{{ fn mark() { this.seen = 4; this } let d = data; d.extra = 1; d.team.extra = 2; ",
                "d.crew.people[0].seen = 3; d.crew.people.map(mark); `${d.extra}-${d.team.extra}-${d.crew.people[0].seen}-${d.crew.people[1].seen}` }}\n\n",
            )),
        ),
        ("content/b.md", &page(reads)),
        (
            "content/c.rhai",
            "let side = data;\nside.crew.people[1].seen = 6;\nfn tag() { this.seen = 7; }\n",
        ),
        (
            "content/c.md",
            &page(&format!(
                "{{{{ side.crew.people.map(Fn(\"tag\")); `${{side.crew.people[0].seen}}-${{side.crew.people[1].seen}}` }}}}\n\n{reads}"
            )),
        ),
        ("content/g.md", &page(reads)),
    ]);
    for jobs in [Some(1), None] {
        let pages = render_all(&tmp, jobs).unwrap();
        for (file, want) in [
            ("a/index.html", "<p>1-2-4-4</p>"),
            ("c/index.html", "<p>7-7</p>"),
        ] {
            let html = html_of(&pages, file);
            assert!(html.contains(want), "{file}: {html}");
        }
        for file in [
            "a/index.html",
            "b/index.html",
            "c/index.html",
            "g/index.html",
        ] {
            let html = html_of(&pages, file);
            assert!(html.contains("<p>---</p>"), "{file}: {html}");
        }
    }
}

/// `page`, `site`, `collections` and a generated page's `item` are constants too, which a copy can add to.
#[test]
fn adding_a_key_to_a_page_constant_is_an_error() {
    let generated = "---\ntitle: G\ngenerate:\n  from: data.crew.people\n  address: /crew/:slug/\n  slug: id\n---\n";
    let tmp = team_site(&[
        ("data/crew.toml", "[[people]]\nid = \"ada\"\n"),
        ("content/a.md", &page("{{ page.extra = 1; \"\" }}\n")),
        ("content/b.md", &page("{{ site.extra = 1; \"\" }}\n")),
        ("content/c.md", &page("{{ collections.extra = 1; \"\" }}\n")),
        (
            "content/d.md",
            &format!("{generated}{{{{ item.extra = 1; \"\" }}}}\n"),
        ),
    ]);
    for jobs in [Some(1), None] {
        let errors = errors_of(&tmp, jobs);
        let found: Vec<_> = errors.iter().map(|(file, _)| file.as_str()).collect();
        assert_eq!(found, ["a.md", "b.md", "c.md", "d.md"], "{errors:#?}");
        for ((file, message), name) in errors.iter().zip(["page", "site", "collections", "item"]) {
            assert!(
                message.starts_with(&format!("Cannot modify constant {name};")),
                "{file}: {message}"
            );
            assert!(
                message.contains(&format!("`let copy = {name}; copy.extra = 1;`")),
                "{file}: {message}"
            );
        }
    }
    let copies = |name: &str| format!("{{{{ let c = {name}; c.extra = \"{name}\"; c.extra }}}}");
    for (file, text) in [
        ("content/a.md", page(&format!("{}\n", copies("page")))),
        ("content/b.md", page(&format!("{}\n", copies("site")))),
        (
            "content/c.md",
            page(&format!("{}\n", copies("collections"))),
        ),
        ("content/d.md", format!("{generated}{}\n", copies("item"))),
    ] {
        tmp.child(file).write_str(&text).unwrap();
    }
    let pages = render_all(&tmp, None).unwrap();
    for (file, want) in [
        ("a/index.html", "page"),
        ("b/index.html", "site"),
        ("c/index.html", "collections"),
        ("crew/ada/index.html", "item"),
    ] {
        let html = html_of(&pages, file);
        assert!(html.contains(&format!("<p>{want}</p>")), "{file}: {html}");
    }
}

/// A layout runs for every page, so its error lists them all, and what it adds to a copy stays on each page.
#[test]
fn adding_a_key_to_data_in_a_layout_is_an_error() {
    let titled = |t: &str| format!("---\ntitle: {t}\n---\n{t}\n");
    let tmp = team_site(&[
        (
            "layouts/default.html",
            "<p>{{ data.extra = page.title; \"\" }}</p>{{ page.content }}",
        ),
        ("content/a.md", &titled("A")),
        ("content/b.md", &titled("B")),
        ("content/c.md", &titled("C")),
    ]);
    for jobs in [Some(1), None] {
        let errors = render_all(&tmp, jobs).unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:#?}");
        let ErrorKind::Script(e) = &errors[0].kind else {
            panic!("{errors:?}")
        };
        assert!(
            errors[0].path.ends_with("layouts/default.html"),
            "{errors:?}"
        );
        assert_eq!(e.pages.len(), 3, "{e:?}");
        assert!(refuses_a_write(&e.message), "{}", e.message);
    }
    tmp.child("layouts/default.html")
        .write_str(concat!(
            "<p>[{{ `${data.extra}` }}|{{ let d = data; d.extra = page.title; d.team.extra = page.title; ",
            "`${d.extra} ${d.team.extra}` }}]</p>{{ page.content }}",
        ))
        .unwrap();
    for jobs in [Some(1), None] {
        let pages = render_all(&tmp, jobs).unwrap();
        for (file, title) in [
            ("a/index.html", "A"),
            ("b/index.html", "B"),
            ("c/index.html", "C"),
        ] {
            let html = html_of(&pages, file);
            assert!(
                html.contains(&format!("<p>[|{title} {title}]</p>")),
                "{file}: {html}"
            );
        }
    }
}

/// Each page's output, by path, rendered on one thread and on several, which must be the same.
fn same_on_any_threads(tmp: &TempDir) -> Vec<(String, String)> {
    let mut one = render_all(tmp, Some(1)).unwrap();
    one.sort();
    for jobs in [Some(3), None] {
        let mut many = render_all(tmp, jobs).unwrap();
        many.sort();
        assert_eq!(one, many, "{jobs:?}");
    }
    one
}

/// `count` pages, each running `body`.
fn pages_running(count: usize, body: &str) -> Vec<(String, String)> {
    (0..count)
        .map(|i| (format!("content/p{i:02}.md"), page(body)))
        .collect()
}

fn with_files<'a>(
    pages: &'a [(String, String)],
    files: &[(&'a str, &'a str)],
) -> Vec<(&'a str, &'a str)> {
    let mut all: Vec<_> = pages
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    all.extend_from_slice(files);
    all
}

/// A function value that isn't in a page's code, from a data script or a module, called with `this` bound into
/// `data`, can't write into it, whatever the threads, so no other page sees what it would write.
#[test]
fn functions_from_outside_a_page_reach_no_other_page_through_data() {
    let crew = "[[people]]\nname = \"Ada\"\n\n[[people]]\nname = \"Lin\"\n";
    let cases: [(&str, &str, &str); 4] = [
        (
            "{{ data.counter.bump() }}",
            "data/counter.rhai",
            "#{ n: 0, bump: || { this.n += 1; this.n } }",
        ),
        (
            "{{ data.crew.people.map(m::marker()); \"\" }}",
            "modules/m.rhai",
            "fn marker() { || { this.seen = 1; this } }",
        ),
        (
            "{{ let f = m::marker(); data.crew.people.map(f); \"\" }}",
            "modules/m.rhai",
            "fn marker() { || { this.seen = 1; this } }",
        ),
        (
            "{{ fn each(f) { this.map(f) } data.crew.people.each(m::marker()); \"\" }}",
            "modules/m.rhai",
            "fn marker() { || { this.seen = 1; this } }",
        ),
    ];
    let reads = "{{ `${data.counter.n}-${data.crew.people[0].seen}` }}\n";
    for (call, file, text) in cases {
        let mut pages = pages_running(8, reads);
        pages[3].1 = page(&format!("{call}\n\n{reads}"));
        let tmp = team_site(&with_files(
            &pages,
            &[
                (file, text),
                ("data/crew.toml", crew),
                ("content/_dir.toml", "modules = [\"m\"]\n"),
            ],
        ));
        let (other, text) = if file == "modules/m.rhai" {
            ("data/counter.rhai", "#{ n: 0 }")
        } else {
            ("modules/m.rhai", "")
        };
        tmp.child(other).write_str(text).unwrap();
        for jobs in [Some(1), Some(3), None] {
            let errors = errors_of(&tmp, jobs);
            assert_eq!(errors.len(), 1, "{call} {jobs:?}: {errors:#?}");
            let (file, message) = &errors[0];
            assert_eq!(file, "p03.md", "{call} {jobs:?}: {errors:#?}");
            assert!(
                message.starts_with("Cannot modify a read-only value") && message.contains("copy"),
                "{call} {jobs:?}: {message}"
            );
        }
    }
}

/// A `data` holding a function value can't be added to or assigned into either, and its function still runs.
#[test]
fn data_holding_a_function_stays_constant_and_on_each_page() {
    let reads = "{{ `${data.extra}${data.team.extra}` }} {{ data.f.f.call() }}\n";
    let mut pages = pages_running(6, reads);
    pages[2].1 = page(&format!(
        "{{{{ let d = data; d.extra = 1; d.team.extra = 2; `${{d.extra}}${{d.team.extra}}` }}}}\n\n{reads}"
    ));
    let tmp = team_site(&with_files(&pages, &[("data/f.rhai", "#{ f: || 1 }")]));
    for (path, html) in same_on_any_threads(&tmp) {
        assert!(html.contains("<p> 1</p>"), "{path}: {html}");
        assert_eq!(
            html.contains("<p>12</p>"),
            path == "p02/index.html",
            "{path}: {html}"
        );
    }
    for (file, body) in [
        (
            "content/p02.md",
            "{{ data.extra = 1; data.team.extra = 2; \"\" }}\n",
        ),
        ("content/p00.md", "{{ data.team.lead = \"X\"; \"\" }}\n"),
    ] {
        tmp.child(file).write_str(&page(body)).unwrap();
    }
    let errors = errors_of(&tmp, None);
    let files: Vec<_> = errors.iter().map(|(file, _)| file.as_str()).collect();
    assert_eq!(files, ["p00.md", "p02.md"], "{errors:#?}");
    for (file, message) in &errors {
        assert!(
            message.starts_with("Cannot modify constant data;"),
            "{file}: {message}"
        );
    }
}

/// An include whose block calls one with a closure runs that include while it holds the shared `data` it called the
/// method on, so the inner include reads one of its own.
#[test]
fn an_include_an_include_runs_from_a_method_on_data_reads_data() {
    let tmp = team_site(&[
        (
            "content/index.md",
            &page(
                "{{ include(\"outer.md\") }}\n\n{{ data.team.tags.map(|t| include(\"inner.md\", #{ t: t })) }}\n",
            ),
        ),
        (
            "includes/outer.md",
            "{{ data.team.tags.map(|t| include(\"inner.md\", #{ t: t })) }}\n",
        ),
        (
            "includes/inner.md",
            "{{ `${include.t}${data.team.lead}` }}\n",
        ),
    ]);
    let pages = same_on_any_threads(&tmp);
    let html = html_of(&pages, "index.html");
    assert_eq!(html.matches("aGrace").count(), 2, "{html}");
    assert_eq!(html.matches("bGrace").count(), 2, "{html}");
}

/// An include renders with the site's `data` and `site` too, which it can't add to, and what it adds to a copy reaches
/// no other include.
#[test]
fn adding_a_key_to_data_in_an_include_is_an_error() {
    let reads = "{{ include(\"reads.md\") }}\n";
    let mut pages = pages_running(6, reads);
    pages[2].1 =
        page("{{ include(\"adds.md\") }}\n\n{{ include(\"reads.md\", #{ again: true }) }}\n");
    let tmp = team_site(&with_files(
        &pages,
        &[
            (
                "includes/adds.md",
                "{{ let d = data; d.extra = 1; d.team.extra = 2; let s = site; s.extra = 3; `${d.extra}${d.team.extra}${s.extra}` }}\n",
            ),
            (
                "includes/reads.md",
                "[{{ `${data.extra}${data.team.extra}${site.extra}` }}]\n",
            ),
        ],
    ));
    for (path, html) in same_on_any_threads(&tmp) {
        assert!(html.contains("[]"), "{path}: {html}");
        assert_eq!(
            html.contains("123"),
            path == "p02/index.html",
            "{path}: {html}"
        );
    }
    for (adds, name) in [
        ("{{ data.extra = 1; \"\" }}\n", "data"),
        ("{{ data.team.extra = 2; \"\" }}\n", "data"),
        ("{{ site.extra = 3; \"\" }}\n", "site"),
    ] {
        tmp.child("includes/adds.md").write_str(adds).unwrap();
        let errors = errors_of(&tmp, None);
        assert_eq!(errors.len(), 1, "{adds}: {errors:#?}");
        let (file, message) = &errors[0];
        assert_eq!(file, "adds.md", "{adds}: {errors:#?}");
        assert!(
            message.starts_with(&format!("Cannot modify constant {name};")),
            "{adds}: {message}"
        );
        assert!(
            message.contains("(called from `content/p02.md`)"),
            "{adds}: {message}"
        );
    }
}

/// A typed method a module defines, such as `fn map.poke()`, can be called on a value in `data` without the module's
/// name, with `this` bound into `data`, and so can a function value naming it. Whether a page block, sidecar, layout
/// or include calls it, it can't write there, and on a copy what it writes stays with its caller, whatever the threads.
#[test]
fn a_module_method_called_on_data_cannot_write_into_it() {
    let reads = "{{ `${data.team.seen}` }}\n\n{{ include(\"reads.md\", #{ t: page.title }) }}\n";
    // A page's bound modules are imported into a script that names one with `m::`.
    let poke = "m::id(0); data.team.poke()";
    let writer = |body: &str| format!("---\ntitle: Poke\n---\n{body}");
    let layout = format!(
        "{{{{ if page.title == \"Poke\" {{ {poke} }} \"\" }}}}{{{{ content }}}}<i>{{{{ `${{data.team.seen}}` }}}}</i>"
    );
    let cases = [
        (
            "p03.md",
            "content/p03.md",
            writer(&format!("{{{{ {poke}; \"\" }}}}\n\n{reads}")),
        ),
        (
            "p03.md",
            "content/p03.md",
            writer(&format!(
                "{{{{ m::id(0); data.team.call(Fn(\"poke\")); \"\" }}}}\n\n{reads}"
            )),
        ),
        (
            "p03.md",
            "content/p03.md",
            writer(&format!(
                "{{{{ import \"m\" as m; let f = Fn(\"poke\"); data.list.list.map(f); \"\" }}}}\n\n{reads}"
            )),
        ),
        ("p03.rhai", "content/p03.rhai", format!("{poke};\n")),
        ("default.html", "layouts/default.html", layout.clone()),
        (
            "poke.md",
            "content/p03.md",
            writer(&format!("{{{{ include(\"poke.md\") }}}}\n\n{reads}")),
        ),
    ];
    let site_with = |file: &str, text: &str| {
        let mut pages: Vec<_> = (0..8)
            .map(|i| {
                (
                    format!("content/p{i:02}.md"),
                    format!("---\ntitle: P{i}\n---\n{reads}"),
                )
            })
            .collect();
        let mut files = vec![
            (
                "modules/m.rhai",
                "fn map.poke() { this.seen = 1 }\nfn id(x) { x }\n",
            ),
            ("content/_dir.toml", "modules = [\"m\"]\n"),
            ("data/list.toml", "list = [{ a = 1 }]\n"),
            (
                "includes/reads.md",
                "[{{ `${data.team.seen}${data.list.list[0].seen}` }}]\n",
            ),
            (
                "includes/poke.md",
                "{{ import \"m\" as m; data.team.poke(); \"\" }}\n",
            ),
        ];
        if file == "content/p03.md" {
            pages[3].1 = text.to_string();
        } else {
            pages[3].1 = writer(reads);
            files.push((file, text));
        }
        team_site(&with_files(&pages, &files))
    };
    for (failing, file, text) in &cases {
        let tmp = site_with(file, text);
        for jobs in [Some(1), None] {
            let errors = errors_of(&tmp, jobs);
            assert_eq!(errors.len(), 1, "{text}: {errors:#?}");
            let (found, message) = &errors[0];
            assert_eq!(found, failing, "{text}: {errors:#?}");
            assert!(
                message.starts_with("Cannot modify a read-only value") && message.contains("copy"),
                "{text}: {message}"
            );
        }
    }
    let copies = writer(&format!(
        "{{{{ m::id(0); let team = data.team; team.poke(); `${{team.seen}}` }}}}\n\n{reads}"
    ));
    let tmp = site_with("content/p03.md", &copies);
    for (path, html) in same_on_any_threads(&tmp) {
        assert!(html.contains("[]"), "{path}: {html}");
        assert_eq!(
            html.contains("<p>1</p>"),
            path == "p03/index.html",
            "{path}: {html}"
        );
    }
}

/// Expressions that read `data` again in a closure passed to a method called on part of it, with what each gives:
/// Rhai locks a shared value for the whole method call.
const RACES: [(&str, &str); 4] = [
    ("data.team.tags.map(|t| data.team.lead + t)", "GraceaGraceb"),
    ("data.team.tags.filter(|t| t != data.team.lead)", "ab"),
    ("data.team.sub.keys().map(|k| data.team.sub[k])", "12"),
    (
        "data.posts.filter(|p| p.author == data.site.owner).map(|p| p.title)",
        "First",
    ),
];

/// What every place running [`RACES`] in order writes.
const RACED: &str = "GraceaGraceb ab 12 First";

/// Each of [`RACES`] as an output block, separated by spaces.
fn race_blocks() -> String {
    RACES
        .iter()
        .map(|(code, _)| format!("{{{{ {code} }}}}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A script setting `r0` to `r3` to [`RACES`], and a page body writing them.
fn race_script() -> (String, String) {
    let lets = RACES
        .iter()
        .enumerate()
        .map(|(i, (code, _))| format!("let r{i} = {code};\n"))
        .collect();
    (lets, page("{{ r0 }} {{ r1 }} {{ r2 }} {{ r3 }}\n"))
}

/// A site whose `data` has what [`RACES`] reads, with `files` added.
fn race_site(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    let data = [
        ("reuben.toml", "title = \"Deli\"\n"),
        (
            "data/team.toml",
            "lead = \"Grace\"\ntags = [\"a\", \"b\"]\n\n[sub]\nx = 1\ny = 2\n",
        ),
        (
            "data/posts.json",
            "[{\"author\": \"Grace\", \"title\": \"First\"}, {\"author\": \"Lin\", \"title\": \"Second\"}]",
        ),
        ("data/site.toml", "owner = \"Grace\"\n"),
        (
            "data/crew.toml",
            "[ada]\nname = \"Ada\"\n\n[lin]\nname = \"Lin\"\n",
        ),
    ];
    for (path, text) in data.iter().chain(files) {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

/// A page that reads `data` again inside a method called on it renders as with a copy of `data`, from a block, a
/// sidecar, a layout, a folder script, an include and a generated page, whatever the threads.
#[test]
fn reading_data_inside_a_method_called_on_it_renders() {
    for (code, want) in RACES {
        let tmp = race_site(&[("content/index.md", &page(&format!("{{{{ {code} }}}}\n")))]);
        let pages = same_on_any_threads(&tmp);
        let html = html_of(&pages, "index.html");
        assert!(html.contains(&format!("<p>{want}</p>")), "{code}: {html}");
    }
    let blocks = race_blocks();
    let (lets, reads) = race_script();
    let tmp = race_site(&[
        ("content/block.md", &page(&format!("{blocks}\n"))),
        ("content/sidecar.md", &reads),
        ("content/sidecar.rhai", &lets),
        ("content/folder/_dir.toml", "scripts = [\"f.rhai\"]\n"),
        ("content/folder/f.rhai", &lets),
        ("content/folder/index.md", &reads),
        (
            "layouts/race.html",
            &format!("<p>{blocks}</p>{{{{ content }}}}"),
        ),
        (
            "content/layout.md",
            "---\ntitle: L\nlayout: race\n---\nBody\n",
        ),
        ("includes/race.md", &format!("{blocks}\n")),
        ("content/include.md", &page("{{ include(\"race.md\") }}\n")),
        (
            "content/crew.md",
            &format!(
                "---\ntitle: Crew\ngenerate:\n  from: data.crew\n  address: /crew/:slug/\n---\n{{{{ item.name }}}} {blocks}\n"
            ),
        ),
    ]);
    let pages = same_on_any_threads(&tmp);
    for (file, want) in [
        ("block/index.html", format!("<p>{RACED}</p>")),
        ("sidecar/index.html", format!("<p>{RACED}</p>")),
        ("folder/index.html", format!("<p>{RACED}</p>")),
        ("layout/index.html", format!("<p>{RACED}</p><p>Body</p>")),
        ("include/index.html", format!("<p>{RACED}</p>")),
        ("crew/ada/index.html", format!("<p>Ada {RACED}</p>")),
        ("crew/lin/index.html", format!("<p>Lin {RACED}</p>")),
    ] {
        let html = html_of(&pages, file);
        assert!(html.contains(&want), "{file}: {want} in {html}");
    }
}

/// A race that a page's own copy of a value still runs into, through a variable the closure captures, is the page's
/// error, reported once, from a page and from an include alike.
#[test]
fn a_race_a_copy_still_runs_into_is_reported() {
    let code = "{{ let d = data; d.team.tags.map(|t| d.team.lead + t) }}\n";
    for (file, files) in [
        ("index.md", vec![("content/index.md", page(code))]),
        (
            "own.md",
            vec![
                ("content/index.md", page("{{ include(\"own.md\") }}\n")),
                ("includes/own.md", code.to_string()),
            ],
        ),
    ] {
        let files: Vec<_> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        let tmp = race_site(&files);
        for jobs in [Some(1), Some(3), None] {
            let errors = errors_of(&tmp, jobs);
            assert_eq!(errors.len(), 1, "{file} {jobs:?}: {errors:#?}");
            assert_eq!(errors[0].0, file, "{jobs:?}: {errors:#?}");
            assert!(
                errors[0].1.starts_with("Data race detected"),
                "{file} {jobs:?}: {errors:#?}"
            );
        }
    }
}

/// What a render that ran into a race did before it's rendered again leaves nothing behind: an include it called or
/// an asset it missed on a path the second render doesn't take adds no error, and the errors the page has either way,
/// a write into `data` among them, are reported once.
#[test]
fn a_render_given_up_on_a_race_leaves_nothing_behind() {
    let branch = "{% let ok = false; %}\n\n{% ok = data.team.tags.map(|t| data.team.lead + t).len() == 2; %}\n\n";
    let taken = "{{ if ok { \"fine\" } else { include(\"broken.md\") + asset(\"nope.css\") } }}\n";
    let tmp = race_site(&[
        ("content/index.md", &page(&format!("{branch}{taken}"))),
        ("includes/broken.md", "{{ nope() }}\n"),
        ("includes/race.md", &format!("{branch}{taken}")),
        ("content/inc.md", &page("{{ include(\"race.md\") }}\n")),
    ]);
    for (path, html) in same_on_any_threads(&tmp) {
        if path.ends_with("index.html") {
            assert!(html.contains("<p>fine</p>"), "{path}: {html}");
        }
    }
    tmp.child("content/index.md")
        .write_str(&page(&format!(
            "{branch}{taken}\n{{{{ include(\"broken.md\") }}}} {{{{ asset(\"gone.css\") }}}} {{{{ x }}}} [a](@/missing.md)\n\n{{{{ data.team.lead = \"X\"; \"\" }}}}\n"
        )))
        .unwrap();
    for jobs in [Some(1), Some(3), None] {
        let errors = render_all(&tmp, jobs).unwrap_err();
        let mut found: Vec<String> = errors
            .iter()
            .map(|e| {
                let file = e.path.file_name().unwrap().to_string_lossy();
                match &e.kind {
                    ErrorKind::Script(s) => format!("{file}: {}", s.message),
                    ErrorKind::Asset { spec, .. } => format!("{file}: asset {spec}"),
                    ErrorKind::Link { .. } => format!("{file}: link"),
                    other => format!("{file}: {other:?}"),
                }
            })
            .collect();
        found.sort();
        assert_eq!(found.len(), 5, "{jobs:?}: {found:#?}");
        assert_eq!(
            found[0], "broken.md: Function not found: nope () (called from `content/index.md`)",
            "{jobs:?}"
        );
        assert!(
            found[1].starts_with("index.md: Cannot modify constant data;"),
            "{jobs:?}: {found:#?}"
        );
        assert_eq!(found[2], "index.md: Variable not found: x", "{jobs:?}");
        assert_eq!(found[3], "index.md: asset gone.css", "{jobs:?}");
        assert_eq!(found[4], "index.md: link", "{jobs:?}");
    }
}

/// `explain` runs a page's scripts and renders it, so a sidecar or block that reads `data` again inside a method
/// called on it is no error there either, and the sidecar's variable shows its value.
#[test]
fn explain_reads_data_inside_a_method_called_on_it() {
    let (lets, reads) = race_script();
    let tmp = race_site(&[
        ("content/index.md", &format!("{reads}\n{}\n", race_blocks())),
        ("content/index.rhai", &lets),
        ("includes/race.md", &format!("{}\n", race_blocks())),
        ("content/inc.md", &page("{{ include(\"race.md\") }}\n")),
    ]);
    let site = Site::load(tmp.path()).unwrap();
    for file in ["content/index.md", "content/inc.md"] {
        let ex = site.explain(file).unwrap();
        assert!(ex.errors.is_empty(), "{file}: {:?}", ex.errors);
    }
    let ex = site.explain("content/index.md").unwrap();
    let r0 = ex.entries.iter().find(|e| e.name == "r0").unwrap();
    assert_eq!(r0.value, "[\"Gracea\", \"Graceb\"]");
}

/// What a page holds besides `data`, read again inside a method called on it, renders too, once the page renders
/// again: its own copies of `page`, `site`, `item` and `item_key` are read without a race, in a block or a layout, as
/// are an include's `include` and `site`.
#[test]
fn reading_another_constant_inside_a_method_called_on_it_renders() {
    let tmp = race_site(&[
        (
            "content/a.md",
            &format!(
                "---\ntitle: A\ntags: [x, y]\n---\n{} {{{{ page.tags.map(|t| page.title + t) }}}}\n",
                race_blocks()
            ),
        ),
        (
            "content/b.md",
            "---\ntitle: B\ntags: [u]\nlayout: tags\n---\nBody\n",
        ),
        (
            "layouts/tags.html",
            "<p>{{ page.tags.map(|t| page.title + t) }} {{ site.title }}</p>{{ content }}",
        ),
        (
            "content/crew.md",
            "---\ntitle: Crew\ngenerate:\n  from: data.crew\n  address: /crew/:slug/\n---\n{{ item.name.split(\"\").map(|c| item.name + c) }} {{ item_key.split(\"\").map(|c| item_key + c) }}\n",
        ),
    ]);
    tmp.child("includes/args.md")
        .write_str("{{ include.tags.map(|t| include.name + t) }} {{ site.title.split(\"e\").map(|p| site.title + p) }}\n")
        .unwrap();
    tmp.child("content/inc.md")
        .write_str(&page(
            "{{ include(\"args.md\", #{ name: \"N\", tags: [\"p\", \"q\"] }) }}\n",
        ))
        .unwrap();
    let pages = same_on_any_threads(&tmp);
    for (file, want) in [
        ("inc/index.html", "<p>NpNq DeliDDelili</p>".to_string()),
        ("a/index.html", format!("<p>{RACED} AxAy</p>")),
        ("b/index.html", "<p>Bu Deli</p><p>Body</p>".to_string()),
        (
            "crew/ada/index.html",
            "<p>AdaAdaAAdadAdaaAda adaadaaadadadaaada</p>".to_string(),
        ),
    ] {
        let html = html_of(&pages, file);
        assert!(html.contains(&want), "{file}: {want} in {html}");
    }
}

/// A write into a value Rhai names no constant for, a script's own constant or `this` in a function called on part
/// of `data`, says the value is read-only without guessing which, and to copy it first.
#[test]
fn a_write_into_an_unnamed_read_only_value_says_to_copy_it() {
    let tmp = team_site(&[
        ("data/crew.toml", "[[people]]\nname = \"Ada\"\n"),
        (
            "content/a.md",
            &page("{{ const X = #{ a: 1 }; X.b = 2; \"\" }}\n"),
        ),
        (
            "content/b.md",
            &page("{{ fn mark() { this.seen = 4; this } data.crew.people.map(mark); \"\" }}\n"),
        ),
    ]);
    for jobs in [Some(1), None] {
        let errors = errors_of(&tmp, jobs);
        assert_eq!(errors.len(), 2, "{errors:#?}");
        let neutral = "it's a constant or part of one, such as `data`, or `this` in a function called on one; copy it first and change the copy";
        for (file, message) in &errors {
            assert!(
                message.starts_with("Cannot modify a read-only value") && message.contains(neutral),
                "{file}: {message}"
            );
        }
        assert!(
            errors[0].1.contains("`let copy = X; copy.b = 2;`"),
            "{errors:#?}"
        );
        assert!(
            errors[1].1.contains("`let team = data.team; team.f()`"),
            "{errors:#?}"
        );
    }
}

/// A write into part of a constant says to copy that part, as the code names it, up to the end of the statement: a
/// `;`, the `}` closing the block it's in, the end of the line or a comment.
#[test]
fn a_write_into_part_of_a_constant_says_to_copy_that_part() {
    let tmp = team_site(&[
        ("content/a.md", &page("{{ data.extra = 1; \"\" }}\n")),
        ("content/b.md", &page("{{ data.team.extra = 2; \"\" }}\n")),
        (
            "content/c.md",
            &page("{% let n = 1; %}\n\n{{ data[\"team\"].tags[0] += n; \"\" }}\n"),
        ),
        ("content/d.md", &page("{{ page.title[0] = 'X'; \"\" }}\n")),
        ("content/e.rhai", "let a = 1;\ndata.team.lead = \"Lin\";\n"),
        ("content/e.md", &page("E\n")),
        (
            "content/f.md",
            &page("{% if true { data.team.extra = 3 } %}\n"),
        ),
        (
            "content/g.md",
            &page("{% data.team.extra = \"a//b\" // a note\n%}\n"),
        ),
        (
            "content/h.md",
            &page("{% data.team.extra=data.team.lead %}\n"),
        ),
        (
            "content/i.md",
            &page("{% if true { data.team.extra = #{ a: \"}\" } } %}\n"),
        ),
    ]);
    for jobs in [Some(1), None] {
        let errors = errors_of(&tmp, jobs);
        let want = [
            ("a.md", "data", "`let copy = data; copy.extra = 1;`"),
            ("b.md", "data", "`let team = data.team; team.extra = 2;`"),
            (
                "c.md",
                "data",
                "`let tags = data[\"team\"].tags; tags[0] += n;`",
            ),
            ("d.md", "page", "`let title = page.title; title[0] = 'X';`"),
            (
                "e.rhai",
                "data",
                "`let team = data.team; team.lead = \"Lin\";`",
            ),
            ("f.md", "data", "`let team = data.team; team.extra = 3;`"),
            (
                "g.md",
                "data",
                "`let team = data.team; team.extra = \"a//b\";`",
            ),
            (
                "h.md",
                "data",
                "`let team = data.team; team.extra = data.team.lead;`",
            ),
            (
                "i.md",
                "data",
                "`let team = data.team; team.extra = #{ a: \"}\" };`",
            ),
        ];
        assert_eq!(errors.len(), want.len(), "{errors:#?}");
        for ((file, message), (want_file, name, hint)) in errors.iter().zip(want) {
            assert_eq!(file, want_file, "{errors:#?}");
            assert!(
                message.starts_with(&format!("Cannot modify constant {name}"))
                    && message.contains(&format!(
                        "copy the part it changes first and change the copy, as in {hint}"
                    )),
                "{file}: {message}"
            );
        }
    }
}

/// A method that changes the value it's called on, called on a constant or part of one, says to copy it first.
#[test]
fn a_changing_method_called_on_a_constant_says_to_copy_it() {
    let tmp = team_site(&[
        (
            "content/a.md",
            &page("{{ data.team.tags.push(\"c\"); \"\" }}\n"),
        ),
        (
            "content/b.md",
            &page("## H\n\n{{ page.toc.sort(); \"\" }}\n"),
        ),
        (
            "content/c.md",
            &page("{{ const T = [2, 1]; T.sort(); \"\" }}\n"),
        ),
    ]);
    for jobs in [Some(1), None] {
        let errors = errors_of(&tmp, jobs);
        let want = [
            (
                "a.md",
                "push",
                "`let tags = data.team.tags; tags.push(\"c\");`",
            ),
            ("b.md", "sort", "`let toc = page.toc; toc.sort();`"),
            ("c.md", "sort", "`let copy = T; copy.sort();`"),
        ];
        assert_eq!(errors.len(), want.len(), "{errors:#?}");
        for ((file, message), (want_file, method, hint)) in errors.iter().zip(want) {
            assert_eq!(file, want_file, "{errors:#?}");
            assert!(
                message.starts_with(&format!("Non-pure method '{method}' cannot be called on constant"))
                    && message.contains(&format!("; the value is read-only, so copy it first and call the method on the copy, as in {hint}")),
                "{file}: {message}"
            );
        }
    }
}
