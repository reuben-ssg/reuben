//! How often a render runs again after a data race, which the counters for the whole process show, so these tests run
//! one at a time and compare the counts before and after.

use std::sync::Mutex;

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::output::OutputFile;
use reuben_core::script::{RaceCounts, race_counts};
use reuben_core::site::{RenderOptions, Site};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn page(body: &str) -> String {
    format!("---\ntitle: Page\n---\n{body}")
}

/// A site with what the races read in `data`, and `files`.
fn site(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    let base = [
        ("reuben.toml", "title = \"Deli\"\n"),
        (
            "data/team.toml",
            "lead = \"Grace\"\ntags = [\"a\", \"b\"]\n",
        ),
        ("data/crew.toml", "[ada]\nname = \"Ada\"\n"),
    ];
    for (path, text) in base.iter().chain(files) {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

/// Each page's output by path, and what loading the site and rendering it on `jobs` threads added to the counts.
fn render(tmp: &TempDir, jobs: Option<usize>) -> (Vec<(String, String)>, RaceCounts) {
    let before = race_counts();
    let site = Site::load(tmp.path()).unwrap();
    assert!(site.load_errors.is_empty(), "{:?}", site.load_errors);
    let (output, _) = site
        .render(&RenderOptions {
            drafts: false,
            jobs,
        })
        .unwrap_or_else(|f| panic!("{:?}", f.errors));
    let after = race_counts();
    let mut pages: Vec<_> = output
        .files
        .iter()
        .filter_map(|(path, file)| match file {
            OutputFile::Bytes(b) => Some((
                path.to_string_lossy().into_owned(),
                String::from_utf8(b.to_vec()).unwrap(),
            )),
            _ => None,
        })
        .collect();
    pages.sort();
    let added = RaceCounts {
        retries: after.retries - before.retries,
        copied: after.copied - before.copied,
    };
    (pages, added)
}

fn html_of<'a>(pages: &'a [(String, String)], file: &str) -> &'a str {
    &pages.iter().find(|(path, _)| path == file).unwrap().1
}

const RACE: &str = "data.team.tags.map(|t| data.team.lead + t)";

/// Code that reads a value again inside a method called on part of it renders with copies from the start, never
/// running into the race, from each place code runs: a block, a sidecar, a folder script, a layout, an include, a
/// generated page, a data script and a collection's `where`, and so does a block reading a sidecar's constant.
#[test]
fn code_that_can_race_renders_with_copies_without_running_again() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let lets = format!("let r = {RACE};\n");
    let reads = page("{{ r }}\n");
    let tmp = site(&[
        ("content/block.md", &page(&format!("{{{{ {RACE} }}}}\n"))),
        ("content/sidecar.md", &reads),
        ("content/sidecar.rhai", &lets),
        ("content/folder/_dir.toml", "scripts = [\"f.rhai\"]\n"),
        ("content/folder/f.rhai", &lets),
        ("content/folder/index.md", &reads),
        (
            "layouts/race.html",
            &format!("<p>{{{{ {RACE} }}}}</p>{{{{ content }}}}"),
        ),
        (
            "content/layout.md",
            "---\ntitle: L\nlayout: race\n---\nBody\n",
        ),
        ("includes/race.md", &format!("{{{{ {RACE} }}}}\n")),
        ("content/include.md", &page("{{ include(\"race.md\") }}\n")),
        (
            "content/crew.md",
            &format!(
                "---\ntitle: Crew\ngenerate:\n  from: data.crew\n  address: /crew/:slug/\n---\n{{{{ item.name }}}} {{{{ {RACE} }}}}\n"
            ),
        ),
        (
            "content/exported.md",
            &page("{{ team.tags.map(|t| team.lead + t) }}\n"),
        ),
        ("content/exported.rhai", "const team = data.team;\n"),
        ("data/derived.rhai", RACE),
        ("content/derived.md", &page("{{ data.derived }}\n")),
        (
            "reuben.toml",
            "title = \"Deli\"\n\n[collections.tagged]\nfolders = [\"blog\"]\nwhere = \"page.tags.filter(|t| t != page.title).len() > 0\"\n",
        ),
        ("content/blog/a.md", "---\ntitle: A\ntags: [x]\n---\nA\n"),
        (
            "content/count.md",
            &page("{{ collections.tagged.len() }}\n"),
        ),
    ]);
    for jobs in [Some(1), Some(3), None] {
        let (pages, added) = render(&tmp, jobs);
        for (file, want) in [
            ("block/index.html", "<p>GraceaGraceb</p>"),
            ("sidecar/index.html", "<p>GraceaGraceb</p>"),
            ("folder/index.html", "<p>GraceaGraceb</p>"),
            ("layout/index.html", "<p>GraceaGraceb</p><p>Body</p>"),
            ("include/index.html", "<p>GraceaGraceb</p>"),
            ("crew/ada/index.html", "<p>Ada GraceaGraceb</p>"),
            ("exported/index.html", "<p>GraceaGraceb</p>"),
            ("derived/index.html", "<p>GraceaGraceb</p>"),
            ("count/index.html", "<p>1</p>"),
        ] {
            let html = html_of(&pages, file);
            assert!(html.contains(want), "{jobs:?} {file}: {want} in {html}");
        }
        assert_eq!(added.retries, 0, "{jobs:?}");
        assert_eq!(added.copied, 9, "{jobs:?}: {added:?}");
    }
}

/// A chain that starts at an index of a variable, as in `data["team"].tags.map(..)`, can race as one starting at a
/// property can, so it renders with copies without running again, from a block, a data script and a `where` alike.
#[test]
fn a_chain_starting_at_an_index_renders_with_copies_without_running_again() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let race = "data[\"team\"].tags.map(|t| data.team.lead + t)";
    let tmp = site(&[
        ("content/data.md", &page(&format!("{{{{ {race} }}}}\n"))),
        (
            "content/tags.md",
            "---\ntitle: x\ntags: [x, y]\n---\n{{ page[\"tags\"].filter(|t| t != page.title) }}\n",
        ),
        (
            "content/listed.md",
            &page(
                "{{ collections[\"blog\"].pages.filter(|p| p.title != collections.blog.pages[0].title).len() }}\n",
            ),
        ),
        ("data/indexed.rhai", race),
        ("content/indexed.md", &page("{{ data.indexed }}\n")),
        (
            "reuben.toml",
            "title = \"Deli\"\n\n[collections.tagged]\nfolders = [\"blog\"]\nwhere = 'page[\"tags\"].filter(|t| t != page.title).len() > 0'\n",
        ),
        ("content/blog/a.md", "---\ntitle: A\ntags: [x]\n---\nA\n"),
        ("content/blog/b.md", "---\ntitle: B\ntags: [B]\n---\nB\n"),
        (
            "content/count.md",
            &page("{{ collections.tagged.len() }}\n"),
        ),
    ]);
    for jobs in [Some(1), None] {
        let (pages, added) = render(&tmp, jobs);
        for (file, want) in [
            ("data/index.html", "<p>GraceaGraceb</p>"),
            ("tags/index.html", "<p>y</p>"),
            ("listed/index.html", "<p>1</p>"),
            ("indexed/index.html", "<p>GraceaGraceb</p>"),
            ("count/index.html", "<p>1</p>"),
        ] {
            let html = html_of(&pages, file);
            assert!(html.contains(want), "{jobs:?} {file}: {want} in {html}");
        }
        assert_eq!(added.retries, 0, "{jobs:?}");
    }
}

/// A site whose code never reads a value again inside a method called on it renders without copies.
#[test]
fn a_plain_site_renders_without_copies() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = TempDir::new().unwrap();
    reuben_core::testsite::generate(tmp.path(), 40).unwrap();
    tmp.child("content/extra.md")
        .write_str(&page(
            "{{ [1, 2].map(|n| n + 1) }} {{ data.info.name.len() }} {% let x = 1; %}{{ [3].map(|n| n + x) }}\n",
        ))
        .unwrap();
    for jobs in [Some(1), None] {
        let (_, added) = render(&tmp, jobs);
        assert_eq!(added, RaceCounts::default(), "{jobs:?}");
    }
}

/// A closure that captures only a local the method call isn't made on, as in
/// `collections.blog.pages.filter(|p| p.date > cutoff)`, can't race, so its page renders without copies.
#[test]
fn a_closure_capturing_another_variable_renders_without_copies() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = site(&[
        (
            "content/index.md",
            &page(
                "{% let cutoff = \"2024-01-01\"; %}\n\n{{ collections.blog.pages.filter(|p| p.date > cutoff).len() }}\n",
            ),
        ),
        (
            "content/blog/a.md",
            "---\ntitle: A\ndate: 2024-05-01\n---\nA\n",
        ),
        (
            "content/blog/b.md",
            "---\ntitle: B\ndate: 2023-05-01\n---\nB\n",
        ),
    ]);
    for jobs in [Some(1), None] {
        let (pages, added) = render(&tmp, jobs);
        let html = html_of(&pages, "index.html");
        assert!(html.contains("<p>1</p>"), "{jobs:?}: {html}");
        assert_eq!(added, RaceCounts::default(), "{jobs:?}");
    }
}

/// A closure made in one piece of a page and passed to a method in a later one, a block, the sidecar, a folder script
/// or the layout, renders with copies from the piece that calls the method, never running again, and so does one
/// made in one block of an include and passed in another.
#[test]
fn a_race_across_pieces_of_a_page_renders_with_copies_without_running_again() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let lets = "let f = |t| data.team.lead + t;\n";
    let calls = "{{ data.team.tags.map(f) }}\n";
    let tmp = site(&[
        (
            "content/index.md",
            &page(&format!("{{% {lets} %}}\n\n{calls}")),
        ),
        ("content/sidecar.md", &page(calls)),
        ("content/sidecar.rhai", lets),
        ("content/folder/_dir.toml", "scripts = [\"f.rhai\"]\n"),
        ("content/folder/f.rhai", lets),
        ("content/folder/index.md", &page(calls)),
        ("content/folder/sidecar.md", &page("{{ r }}\n")),
        (
            "content/folder/sidecar.rhai",
            "let r = data.team.tags.map(f);\n",
        ),
        ("includes/two.md", &format!("{{% {lets} %}}\n\n{calls}")),
        ("content/include.md", &page("{{ include(\"two.md\") }}\n")),
        (
            "layouts/calls.html",
            &format!("<p>{calls}</p>{{{{ content }}}}"),
        ),
        (
            "content/layout.md",
            &format!("---\ntitle: L\nlayout: calls\n---\n{{% {lets} %}}\n\nBody\n"),
        ),
    ]);
    for jobs in [Some(1), None] {
        let (pages, added) = render(&tmp, jobs);
        for file in [
            "index.html",
            "sidecar/index.html",
            "folder/index.html",
            "folder/sidecar/index.html",
            "layout/index.html",
            "include/index.html",
        ] {
            let html = html_of(&pages, file);
            assert!(html.contains("GraceaGraceb"), "{jobs:?} {file}: {html}");
        }
        assert_eq!(added.retries, 0, "{jobs:?}");
        assert_eq!(added.copied, 6, "{jobs:?}: {added:?}");
    }
}

/// A page that switches to copies after an include it rendered first reached a failed module still reports the
/// module's error.
#[test]
fn a_failed_module_an_include_reached_before_a_race_is_reported() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = site(&[
        ("includes/m.rhai", "fn f() { 1 }\nnope();\n"),
        ("includes/x.md", "{{ import \"./m\" as m; m::f() }}\n"),
        (
            "content/index.md",
            &page(
                "{{ include(\"x.md\") }}\n\n{% let f = |t| data.team.lead + t; %}\n\n{{ data.team.tags.map(f) }}\n",
            ),
        ),
    ]);
    for jobs in [Some(1), Some(3), None] {
        let site = Site::load(tmp.path()).unwrap();
        let errors = site
            .render(&RenderOptions {
                drafts: false,
                jobs,
            })
            .map(|_| ())
            .unwrap_err()
            .errors;
        let found: Vec<_> = errors
            .iter()
            .map(|e| format!("{}: {}", e.path.display(), e.kind))
            .collect();
        assert_eq!(found.len(), 1, "{jobs:?}: {found:#?}");
        assert!(
            found[0].contains("m.rhai") && found[0].contains("nope"),
            "{jobs:?}: {found:#?}"
        );
    }
}

/// A race the copies can't avoid, a closure reading a local the method call is made on, fails at once, without
/// rendering again, with a hint to copy what the closure reads first, from a page and from an include alike.
#[test]
fn a_race_copies_cannot_avoid_says_to_copy_what_the_closure_reads() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let code = "{{ let d = data; d.team.tags.map(|t| d.team.lead + t) }}\n";
    for files in [
        vec![("content/index.md", page(code))],
        vec![
            ("content/index.md", page("{{ include(\"own.md\") }}\n")),
            ("includes/own.md", code.to_string()),
        ],
    ] {
        let files: Vec<_> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        let tmp = site(&files);
        for jobs in [Some(1), None] {
            let before = race_counts();
            let site = Site::load(tmp.path()).unwrap();
            let errors = site
                .render(&RenderOptions {
                    drafts: false,
                    jobs,
                })
                .map(|_| ())
                .unwrap_err()
                .errors;
            assert_eq!(race_counts().retries, before.retries, "{jobs:?}");
            assert_eq!(errors.len(), 1, "{jobs:?}: {errors:#?}");
            let message = errors[0].kind.to_string();
            assert!(
                message.starts_with("Data race detected")
                    && message.contains("; the closure reads a value the method call is using, so copy what it reads into its own variable first, as in `let owner = data.site.owner; data.posts.filter(|p| p.author == owner)`"),
                "{jobs:?}: {message}"
            );
        }
    }
}

/// A constant a piece of a page declares after the page switched to copies is a copy too, so a closure reading it
/// inside a method called on it in a later piece renders without running again: after a racing block, after a racing
/// folder script, with the layout as the later piece, and in an include whose first block declares it.
#[test]
fn a_constant_declared_after_the_switch_to_copies_renders_without_running_again() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let declares = "{% const team = data.team; %}\n";
    let reads = "{{ team.tags.map(|t| team.lead + t) }}\n";
    let tmp = site(&[
        (
            "content/block.md",
            &page(&format!("{{{{ {RACE} }}}}\n\n{declares}\n{reads}")),
        ),
        ("content/folder/_dir.toml", "scripts = [\"f.rhai\"]\n"),
        ("content/folder/f.rhai", &format!("let r = {RACE};\n")),
        (
            "content/folder/index.md",
            &page(&format!("{{{{ r }}}}\n\n{declares}\n{reads}")),
        ),
        (
            "layouts/reads.html",
            &format!("<p>{}</p>{{{{ content }}}}", reads.trim_end()),
        ),
        (
            "content/layout.md",
            &format!("---\ntitle: L\nlayout: reads\n---\n{{{{ {RACE} }}}}\n\n{declares}"),
        ),
        ("includes/two.md", &format!("{declares}\n{reads}")),
        ("content/include.md", &page("{{ include(\"two.md\") }}\n")),
    ]);
    for jobs in [Some(1), None] {
        let (pages, added) = render(&tmp, jobs);
        for (file, want) in [
            (
                "block/index.html",
                "<p>GraceaGraceb</p>\n<p>GraceaGraceb</p>",
            ),
            (
                "folder/index.html",
                "<p>GraceaGraceb</p>\n<p>GraceaGraceb</p>",
            ),
            (
                "layout/index.html",
                "<p>GraceaGraceb</p><p>GraceaGraceb</p>",
            ),
            ("include/index.html", "<p>GraceaGraceb</p>"),
        ] {
            let html = html_of(&pages, file);
            assert!(html.contains(want), "{jobs:?} {file}: {want} in {html}");
        }
        assert_eq!(added.retries, 0, "{jobs:?}");
        assert_eq!(added.copied, 4, "{jobs:?}: {added:?}");
    }
}
