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

/// A page's output by path, or its errors as `path: message`, sorted.
fn outcome(tmp: &TempDir, jobs: Option<usize>) -> Result<Vec<(String, String)>, Vec<String>> {
    match render_all(tmp, jobs) {
        Ok(mut pages) => {
            pages.sort();
            Ok(pages)
        }
        Err(errors) => {
            let mut errors: Vec<_> = errors
                .iter()
                .map(|e| match &e.kind {
                    ErrorKind::Script(s) => format!("{}: {}", e.path.display(), s.message),
                    kind => format!("{}: {kind:?}", e.path.display()),
                })
                .collect();
            errors.sort();
            Err(errors)
        }
    }
}

/// A function value that isn't in a page's code, from a data script or a module, called with `this` bound into
/// `data`: each page sees `data` as it was, whatever the threads, or every page fails the same way.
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
        let one = outcome(&tmp, Some(1));
        for jobs in [Some(3), None] {
            assert_eq!(one, outcome(&tmp, jobs), "{call} {jobs:?}");
        }
        if let Ok(pages) = one {
            for (path, html) in pages.iter().filter(|(path, _)| path != "p03/index.html") {
                assert!(html.contains("<p>0-</p>"), "{call} {path}: {html}");
            }
        }
    }
}

/// A `data` holding a function value is copied for every page, which still can't assign into it, and keeps what it
/// adds to itself.
#[test]
fn data_holding_a_function_stays_constant_and_on_each_page() {
    let reads = "{{ `${data.extra}${data.team.extra}` }}\n";
    let mut pages = pages_running(6, reads);
    pages[2].1 = page(&format!(
        "{{{{ data.extra = 1; data.team.extra = 2; \"\" }}}}\n\n{reads}"
    ));
    let tmp = team_site(&with_files(&pages, &[("data/f.rhai", "#{ f: || 1 }")]));
    for (path, html) in same_on_any_threads(&tmp) {
        let want = if path == "p02/index.html" {
            "<p>12</p>"
        } else {
            "<p></p>"
        };
        assert!(html.contains(want), "{path}: {html}");
    }
    tmp.child("content/p00.md")
        .write_str(&page("{{ data.team.lead = \"X\"; \"\" }}\n"))
        .unwrap();
    let errors = render_all(&tmp, None).unwrap_err();
    let ErrorKind::Script(e) = &errors[0].kind else {
        panic!("{errors:?}")
    };
    assert!(e.message.contains("constant"), "{}", e.message);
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

/// An include renders with the site's `data` too, and what one adds to it reaches no other include.
#[test]
fn keys_an_include_adds_to_data_stay_in_that_include() {
    let reads = "{{ include(\"reads.md\") }}\n";
    let mut pages = pages_running(6, reads);
    pages[2].1 =
        page("{{ include(\"adds.md\") }}\n\n{{ include(\"reads.md\", #{ again: true }) }}\n");
    let tmp = team_site(&with_files(
        &pages,
        &[
            (
                "includes/adds.md",
                "{{ data.extra = 1; data.team.extra = 2; `${data.extra}${data.team.extra}` }}\n",
            ),
            (
                "includes/reads.md",
                "[{{ `${data.extra}${data.team.extra}${site.extra}` }}]\n",
            ),
        ],
    ));
    for (path, html) in same_on_any_threads(&tmp) {
        assert!(html.contains("[]"), "{path}: {html}");
        if path == "p02/index.html" {
            assert!(html.contains("12"), "{path}: {html}");
        }
    }
}

/// A typed method a module defines, such as `fn map.poke()`, can be called on a value in `data` without the module's
/// name, with `this` bound into `data`, and so can a function value naming it. What it writes stays with the page
/// block, sidecar, layout or include that called it, whatever the threads.
#[test]
fn a_module_method_called_on_data_writes_into_its_caller_only() {
    // An include's output is kept for the arguments it was given, so each page passes its own.
    let reads = "{{ `${data.team.seen}` }}\n\n{{ include(\"reads.md\", #{ t: page.title }) }}\n";
    // A page's bound modules are imported into a script that names one with `m::`.
    let poke = "m::id(0); data.team.poke()";
    let writer = |body: &str| format!("---\ntitle: Poke\n---\n{body}");
    let cases = [
        (
            "block",
            "content/p03.md",
            writer(&format!("{{{{ {poke}; \"\" }}}}\n\n{reads}")),
        ),
        (
            "block",
            "content/p03.md",
            writer(&format!(
                "{{{{ m::id(0); data.team.call(Fn(\"poke\")); \"\" }}}}\n\n{reads}"
            )),
        ),
        (
            "block",
            "content/p03.md",
            writer(&format!(
                "{{{{ import \"m\" as m; let f = Fn(\"poke\"); data.list.list.map(f); \"\" }}}}\n\n{reads}"
            )),
        ),
        ("sidecar", "content/p03.rhai", format!("{poke};\n")),
        ("layout", "content/p03.md", writer(reads)),
        (
            "include",
            "content/p03.md",
            writer(&format!("{{{{ include(\"poke.md\") }}}}\n\n{reads}")),
        ),
    ];
    for (caller, file, text) in &cases {
        let mut pages: Vec<_> = (0..8)
            .map(|i| {
                (
                    format!("content/p{i:02}.md"),
                    format!("---\ntitle: P{i}\n---\n{reads}"),
                )
            })
            .collect();
        let layout = format!(
            "{{{{ if page.title == \"Poke\" {{ {poke} }} \"\" }}}}{{{{ content }}}}<i>{{{{ `${{data.team.seen}}` }}}}</i>"
        );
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
        if *caller == "layout" {
            files.push(("layouts/default.html", &layout));
        }
        if file.ends_with(".md") {
            pages[3].1 = text.clone();
        } else {
            pages[3].1 = writer(reads);
            files.push((file, text));
        }
        let tmp = team_site(&with_files(&pages, &files));
        for (path, html) in same_on_any_threads(&tmp) {
            let mine = path == "p03/index.html";
            assert!(html.contains("[]"), "{caller} {text} {path}: {html}");
            let page_sees =
                mine && matches!(*caller, "block" | "sidecar") && !text.contains("data.list");
            assert_eq!(
                html.contains("<p>1</p>"),
                page_sees,
                "{caller} {text} {path}: {html}"
            );
            if *caller == "layout" {
                let want = if mine { "<i>1</i>" } else { "<i></i>" };
                assert!(html.contains(want), "{caller} {path}: {html}");
            }
        }
    }
}

/// The data the closure tests read: `data.team` is `{ lead = "G", tags = ["a"], sub = { x = 1 } }`.
const TEAM: &str = "lead = \"G\"\ntags = [\"a\"]\n\n[sub]\nx = 1\n";

/// Code calling a method on part of `data` with a closure that reads `data` again, and its output: an array's is its
/// items'.
const CLOSURES_READING_DATA: [(&str, &str); 3] = [
    ("data.team.tags.map(|t| data.team.lead + t)", "Ga"),
    ("data.team.tags.filter(|t| t != data.team.lead).len()", "1"),
    ("data.team.sub.keys().map(|k| data.team.sub[k])", "1"),
];

/// Rhai holds `data` locked while a method runs on part of it, and a closure reading `data` again shares the same
/// value, so the call runs on a copy of what it's called on. Each page gives what it would with `data` copied, on
/// one thread and on several.
#[test]
fn a_closure_reading_data_runs_inside_a_method_called_on_data() {
    for (code, want) in CLOSURES_READING_DATA {
        let pages = pages_running(8, &format!("[{{{{ {code} }}}}]\n"));
        let tmp = team_site(&with_files(&pages, &[("data/team.toml", TEAM)]));
        for (path, html) in same_on_any_threads(&tmp) {
            assert!(html.contains(&format!("[{want}]")), "{code} {path}: {html}");
        }
    }
}

/// So does the same code in a sidecar, a folder script, a layout and an include.
#[test]
fn a_closure_reading_data_runs_inside_a_method_on_data_wherever_the_code_is() {
    for (code, want) in CLOSURES_READING_DATA {
        let reads = "{{ include(\"reads.md\") }}\n\n({{ from_sidecar }}) ({{ from_folder }})\n";
        let mut pages = pages_running(6, reads);
        let sidecars: Vec<(String, String)> = (0..6)
            .map(|i| {
                (
                    format!("content/p{i:02}.rhai"),
                    format!("let from_sidecar = {code};\n"),
                )
            })
            .collect();
        pages.extend(sidecars);
        let folder = format!("let from_folder = {code};\n");
        let include = format!("<{{{{ {code} }}}}>\n");
        let layout =
            format!("<html><body>{{{{ content }}}}<i>{{{{ {code} }}}}</i></body></html>\n");
        let tmp = team_site(&with_files(
            &pages,
            &[
                ("data/team.toml", TEAM),
                ("content/_dir.toml", "scripts = [\"all.rhai\"]\n"),
                ("content/all.rhai", &folder),
                ("includes/reads.md", &include),
                ("layouts/default.html", &layout),
            ],
        ));
        for (path, html) in same_on_any_threads(&tmp) {
            for wrapped in [
                format!("&lt;{want}&gt;"),
                format!("({want}) ({want})"),
                format!("<i>{want}</i>"),
            ] {
                assert!(html.contains(&wrapped), "{code} {path} {wrapped}: {html}");
            }
        }
    }
}

/// The page's own `page`, and a generated page's `item`, are read-only too, and a closure reading one runs inside a
/// method called on it.
#[test]
fn a_closure_reading_page_or_item_runs_inside_a_method_called_on_it() {
    let tmp = team_site(&[
        (
            "data/crew.toml",
            "[ada]\nname = \"Ada\"\ntags = [\"x\"]\n\n[lin]\nname = \"Lin\"\ntags = [\"y\"]\n",
        ),
        (
            "content/a.md",
            &page("[{{ page.title.to_chars().filter(|c| page.title.contains(c)).len() }}]\n"),
        ),
        (
            "content/crew.md",
            "---\ntitle: Crew\ngenerate:\n  from: data.crew\n  address: /crew/:slug/\n---\n[{{ item.tags.map(|t| item.name + t) }}]\n",
        ),
    ]);
    let pages = same_on_any_threads(&tmp);
    for (file, want) in [
        ("a/index.html", "[4]"),
        ("crew/ada/index.html", "[Adax]"),
        ("crew/lin/index.html", "[Liny]"),
    ] {
        let html = html_of(&pages, file);
        assert!(html.contains(want), "{file}: {html}");
    }
}
