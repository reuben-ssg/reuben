//! A deterministic, realistic site generator for benchmarks and scale tests.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::num::NonZeroU32;
use std::path::Path;

const COLLECTIONS: [&str; 4] = ["guides", "notes", "posts", "refs"];

/// What a generated site uses beyond plain pages.
#[derive(Debug, Clone, Copy)]
pub struct Features {
    /// Whether every page calls a module function for its card; without, each page makes the card in its own block.
    pub modules: bool,
    /// How many pages, from the first, call one shared include with the same arguments.
    pub include_pages: usize,
    /// How many items `data/people.toml` lists, each made into a page by the one `generate` file, on top of the plain
    /// pages; without any, neither file is written.
    pub generated: usize,
    /// How many pages each page of `content/guides/index.md` lists, a `paginate` file over its own folder's
    /// collection; `None` writes no such file.
    pub paginate: Option<NonZeroU32>,
}

impl Default for Features {
    fn default() -> Self {
        Self {
            modules: true,
            include_pages: 0,
            generated: 0,
            paginate: None,
        }
    }
}

/// Writes a site with `pages` Markdown pages spread over four collections, plus config, a layout, a module every
/// page binds, a data file and a stylesheet that imports a partial. Identical input always yields identical files.
pub fn generate(dir: &Path, pages: usize) -> io::Result<()> {
    generate_with(dir, pages, Features::default())
}

/// Like [`generate`], using what `features` says.
pub fn generate_with(dir: &Path, pages: usize, features: Features) -> io::Result<()> {
    let write = |rel: &str, text: &str| -> io::Result<()> {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, text)
    };
    write(
        "reuben.toml",
        "title = \"Generated\"\n\n[markdown]\nhighlight = true\nmath = true\n",
    )?;
    write(
        "layouts/default.html",
        "<!doctype html>\n<html><body><main>{{ content }}</main></body></html>\n",
    )?;
    if features.modules {
        write(
            "modules/card.rhai",
            "fn card(title, url) { raw(\"<a class=\\\"card\\\" href=\\\"\" + escape(url) + \"\\\">\" + escape(title) + \"</a>\") }\n",
        )?;
    }
    if features.include_pages > 0 {
        write(
            "includes/note.md",
            "> **{{ include.kind }}:** every page in this group shares this note.\n\nSee [the guides](/guides/).\n",
        )?;
    }
    write("data/info.toml", "name = \"Rye\"\n")?;
    write("static/_vars.css", ":root {\n  --accent: #336699;\n}\n")?;
    write(
        "static/site.css",
        "@import \"_vars.css\";\nbody {\n  color: var(--accent);\n  margin: 0 auto;\n}\n.card {\n  padding: 4px 8px;\n}\n",
    )?;
    let modules = if features.modules {
        "modules = [\"card\"]\n"
    } else {
        ""
    };
    for name in COLLECTIONS {
        write(
            &format!("content/{name}/_dir.toml"),
            &format!("layout = \"default.html\"\n{modules}\n[params]\nsection = \"{name}\"\n"),
        )?;
    }
    for i in 0..pages {
        let name = COLLECTIONS[i % COLLECTIONS.len()];
        let extra = 3 + i % 3;
        let mut body = format!("---\ntitle: Page {i}\nweight: {i}\n---\n");
        for h in 0..extra {
            write!(
                body,
                "## Section {h}\n\nProse for page {i}, section {h}, with *emphasis* and a [link](/{name}/).\n\n"
            )
            .unwrap();
        }
        if i < features.include_pages {
            body.push_str("{{ include(\"note.md\", #{ kind: \"Tip\" }) }}\n\n");
        }
        let url = format!("/{name}/p{i:05}/");
        let card = if features.modules {
            format!("card::card(page.title, \"{url}\")")
        } else {
            format!(
                "raw(\"<a class=\\\"card\\\" href=\\\"\" + escape(\"{url}\") + \"\\\">\" + escape(page.title) + \"</a>\")"
            )
        };
        write!(
            body,
            "Inline math $x^{{{i}}} + y$ and a note.[^1]\n\n\
             {{{{ {card} }}}}\n\n\
             {{{{ data.info.name }}}}\n\n\
             Section: {{{{ page.params.section }}}}\n\n\
             ```rust\nfn main() {{\n    let n = {i};\n    println!(\"{{}}\", n);\n}}\n```\n\n\
             | Key | Value |\n| --- | --- |\n| id | {i} |\n| group | {name} |\n\n\
             [^1]: Footnote text for page {i}.\n"
        )
        .unwrap();
        write(&format!("content/{name}/p{i:05}.md"), &body)?;
    }
    if features.generated > 0 {
        let mut people = String::new();
        for i in 0..features.generated {
            write!(
                people,
                "[p{i:05}]\nname = \"Person {i}\"\nrole = \"Desk {i}\"\n\n"
            )
            .unwrap();
        }
        write("data/people.toml", &people)?;
        write(
            "layouts/person.html",
            "<!doctype html>\n<html><body><main><h1>{{ item.name }}</h1><p>{{ item.role }}</p>{{ content }}</main></body></html>\n",
        )?;
        write(
            "content/people.md",
            "---\ntitle: People\nlayout: person.html\ngenerate:\n  from: data.people\n  address: /people/:slug/\n  title: name\n---\nOne of the *team*.\n",
        )?;
    }
    if let Some(size) = features.paginate {
        write(
            "layouts/list.html",
            "<!doctype html>\n<html><body><main>{{ content }}\n\
             <ul>{{ raw(pager.items.reduce(|s, p| s + \"<li>\" + escape(p.title) + \"</li>\", \"\")) }}</ul>\n\
             {{ if pager.prev != \"\" { raw(\"<a href=\\\"\" + escape(pager.prev) + \"\\\">Previous</a>\") } }}\n\
             {{ if pager.next != \"\" { raw(\"<a href=\\\"\" + escape(pager.next) + \"\\\">Next</a>\") } }}\n\
             </main></body></html>\n",
        )?;
        write(
            "content/guides/index.md",
            &format!(
                "---\ntitle: Guides\nlayout: list.html\npaginate:\n  from: collections.guides\n  size: {size}\n---\nEvery *guide*.\n"
            ),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::time::{Duration, SystemTime};

    use super::*;
    use crate::incremental::Incremental;
    use crate::output::OutputFile;
    use crate::site::{RenderOptions, Site};
    use assert_fs::TempDir;

    fn text(output: &crate::output::Output, rel: &str) -> String {
        match output
            .files
            .get(Path::new(rel))
            .unwrap_or_else(|| panic!("{rel} missing"))
        {
            OutputFile::Bytes(b) => String::from_utf8(b.to_vec()).unwrap(),
            OutputFile::Copy(_) => panic!("{rel} is a copy"),
            OutputFile::Staged => panic!("{rel} was staged"),
        }
    }

    #[test]
    fn generated_site_builds() {
        let tmp = TempDir::new().unwrap();
        generate(tmp.path(), 50).unwrap();
        let site = Site::load(tmp.path()).unwrap();
        let (output, report) = site
            .render(&RenderOptions {
                drafts: false,
                jobs: None,
            })
            .unwrap();
        assert_eq!(report.pages_written, 50);
        for (i, name) in COLLECTIONS.iter().enumerate() {
            let page = text(&output, &format!("{name}/p{i:05}/index.html"));
            assert!(page.contains("<main>"), "layout missing: {page}");
            assert!(
                page.contains(&format!("Section: {name}")),
                "_dir.toml params not rendered: {page}"
            );
            let h2 = page.matches("<h2").count();
            assert!((3..=5).contains(&h2), "{h2} headings: {page}");
        }
        let page = text(&output, "guides/p00000/index.html");
        assert!(page.contains("hl-"), "{page}");
        assert!(page.contains("<math"), "{page}");
        assert!(page.contains("Footnote text for page 0."), "{page}");
        assert!(
            page.contains("<a class=\"card\" href=\"/guides/p00000/\">Page 0</a>"),
            "{page}"
        );
        assert!(page.contains("<table"), "{page}");
        assert!(page.contains("Rye"), "{page}");
        let css = text(&output, "site.css");
        assert!(
            css.contains("var(--accent)") && !css.contains("@import"),
            "{css}"
        );
        assert!(!output.files.contains_key(Path::new("_vars.css")));
    }

    #[test]
    fn features_switch_modules_off_and_includes_on() {
        let tmp = TempDir::new().unwrap();
        let features = Features {
            modules: false,
            include_pages: 3,
            generated: 0,
            paginate: None,
        };
        generate_with(tmp.path(), 8, features).unwrap();
        assert!(!tmp.path().join("modules").exists());
        let site = Site::load(tmp.path()).unwrap();
        let (output, _) = site
            .render(&RenderOptions {
                drafts: false,
                jobs: None,
            })
            .unwrap();
        let card = "<a class=\"card\" href=\"/notes/p00001/\">Page 1</a>";
        let with = text(&output, "notes/p00001/index.html");
        assert!(with.contains(card), "{with}");
        assert!(with.contains("<strong>Tip:</strong>"), "{with}");
        let without = text(&output, "refs/p00003/index.html");
        assert!(!without.contains("Tip:"), "{without}");
        assert_eq!(site.engine.include_stats().renders, 1);
    }

    #[test]
    fn generated_items_add_a_page_each() {
        let tmp = TempDir::new().unwrap();
        let features = Features {
            generated: 3,
            ..Features::default()
        };
        generate_with(tmp.path(), 4, features).unwrap();
        let site = Site::load(tmp.path()).unwrap();
        let (output, report) = site
            .render(&RenderOptions {
                drafts: false,
                jobs: None,
            })
            .unwrap();
        assert_eq!(report.pages_written, 4 + 3);
        for i in 0..3 {
            let page = text(&output, &format!("people/p{i:05}/index.html"));
            assert!(page.contains(&format!("<h1>Person {i}</h1>")), "{page}");
            assert!(page.contains(&format!("Desk {i}")), "{page}");
        }
    }

    #[test]
    fn no_generated_items_writes_no_generator() {
        let tmp = TempDir::new().unwrap();
        generate(tmp.path(), 4).unwrap();
        for rel in [
            "data/people.toml",
            "content/people.md",
            "layouts/person.html",
        ] {
            assert!(!tmp.path().join(rel).exists(), "{rel}");
        }
    }

    #[test]
    fn a_paginated_index_adds_its_list_pages() {
        let tmp = TempDir::new().unwrap();
        let features = Features {
            paginate: NonZeroU32::new(10),
            ..Features::default()
        };
        // Every fourth page is a guide, so 100 pages list 25 of them: three list pages.
        generate_with(tmp.path(), 100, features).unwrap();
        let site = Site::load(tmp.path()).unwrap();
        let (output, report) = site
            .render(&RenderOptions {
                drafts: false,
                jobs: None,
            })
            .unwrap();
        assert_eq!(report.pages_written, 100 + 3);
        let second = text(&output, "guides/page/2/index.html");
        assert_eq!(second.matches("<li>Page ").count(), 10, "{second}");
        assert!(
            second.contains("<a href=\"/guides/\">Previous</a>"),
            "{second}"
        );
        assert!(
            second.contains("<a href=\"/guides/page/3/\">Next</a>"),
            "{second}"
        );
        let first = text(&output, "guides/index.html");
        assert!(!first.contains(">Previous</a>"), "{first}");
        let last = text(&output, "guides/page/3/index.html");
        assert_eq!(last.matches("<li>Page ").count(), 5, "{last}");
        assert!(!last.contains(">Next</a>"), "{last}");
    }

    #[test]
    fn a_page_body_edit_beside_a_paginated_index_renders_that_page_alone() {
        let tmp = TempDir::new().unwrap();
        let features = Features {
            paginate: NonZeroU32::new(2),
            ..Features::default()
        };
        generate_with(tmp.path(), 12, features).unwrap();
        settle_all(tmp.path());
        let options = RenderOptions {
            drafts: false,
            jobs: None,
        };
        let mut session = Incremental::new(tmp.path(), Default::default(), options);
        assert_eq!(session.rebuild(&BTreeSet::new()).stats.rendered, 12 + 2);
        let page = tmp.path().join("content/guides/p00000.md");
        let text = fs::read_to_string(&page).unwrap();
        fs::write(&page, format!("{text}x")).unwrap();
        settle(&page);
        let rebuilt = session.rebuild(&BTreeSet::from([page]));
        assert_eq!((rebuilt.stats.rendered, rebuilt.stats.reused), (1, 13));
    }

    #[test]
    fn a_guide_title_edit_renders_that_guide_and_the_list_page_showing_it() {
        let tmp = TempDir::new().unwrap();
        let features = Features {
            paginate: NonZeroU32::new(2),
            ..Features::default()
        };
        // Pages 0, 4 and 8 are the guides: two on the index's first page, one on its second.
        generate_with(tmp.path(), 12, features).unwrap();
        settle_all(tmp.path());
        let options = RenderOptions {
            drafts: false,
            jobs: None,
        };
        let mut session = Incremental::new(tmp.path(), Default::default(), options);
        assert_eq!(session.rebuild(&BTreeSet::new()).stats.rendered, 12 + 2);
        for (guide, list) in [
            ("p00000", "guides/index.html"),
            ("p00008", "guides/page/2/index.html"),
        ] {
            let page = tmp.path().join(format!("content/guides/{guide}.md"));
            let source = fs::read_to_string(&page).unwrap();
            let title = format!(
                "title: Page {}",
                guide[1..].trim_start_matches('0').max("0")
            );
            assert!(source.contains(&title), "{source}");
            fs::write(
                &page,
                source.replacen(&title, &format!("{title} edited"), 1),
            )
            .unwrap();
            settle(&page);
            let rebuilt = session.rebuild(&BTreeSet::from([page]));
            assert_eq!(
                (rebuilt.stats.rendered, rebuilt.stats.reused),
                (2, 12),
                "{guide}"
            );
            let (output, _) = rebuilt.result.as_ref().unwrap();
            assert!(text(output, list).contains("edited</li>"), "{guide}");
        }
    }

    /// Dates `path` back, so it doesn't count as possibly saved again while the first rebuild read it.
    fn settle(path: &Path) {
        let file = fs::File::options().write(true).open(path).unwrap();
        let time = SystemTime::now() - Duration::from_secs(10);
        file.set_modified(time).unwrap();
    }

    fn settle_all(dir: &Path) {
        for entry in walkdir::WalkDir::new(dir) {
            let entry = entry.unwrap();
            if entry.file_type().is_file() {
                settle(entry.path());
            }
        }
    }

    #[test]
    fn a_generated_item_edit_renders_its_page_alone() {
        let tmp = TempDir::new().unwrap();
        let features = Features {
            generated: 3,
            ..Features::default()
        };
        generate_with(tmp.path(), 0, features).unwrap();
        settle_all(tmp.path());
        let options = RenderOptions {
            drafts: false,
            jobs: None,
        };
        let mut session = Incremental::new(tmp.path(), Default::default(), options);
        assert_eq!(session.rebuild(&BTreeSet::new()).stats.rendered, 3);
        let data = tmp.path().join("data/people.toml");
        let text = fs::read_to_string(&data).unwrap();
        fs::write(&data, text.replace("Desk 1", "Desk one")).unwrap();
        settle(&data);
        let rebuilt = session.rebuild(&BTreeSet::from([data]));
        assert_eq!((rebuilt.stats.rendered, rebuilt.stats.reused), (1, 2));
    }
}
