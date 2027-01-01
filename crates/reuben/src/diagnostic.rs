//! Rust-style rendering of build errors with source snippets.

use std::path::Path;

use reuben_core::check::Finding;
use reuben_core::doc::Span;
use reuben_core::error::Item;
use reuben_core::explain::{Entry, Explanation, Made, MadeKind, Source};
use reuben_core::script::Frame;
use reuben_core::site::PageKey;
use reuben_core::{Error, ErrorKind};

/// `path` as it is printed in a diagnostic: relative to the site `root`, or in full when it is outside it. The root
/// itself is `.`.
fn shown(path: &Path, root: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(rel) if rel.as_os_str().is_empty() => ".".to_string(),
        Ok(rel) => rel.display().to_string(),
        Err(_) => path.display().to_string(),
    }
}

/// Formats `error`; `source` is the text of `error.path`, when it could be read. Files are named relative to the
/// site `root`.
pub fn render(error: &Error, source: Option<&str>, root: &Path) -> String {
    let (message, span, stack, pages): (&str, Span, &[Frame], &[PageKey]) = match &error.kind {
        ErrorKind::Script(e) => match e.location {
            Some(span) => (&e.message, span, &e.stack, &e.pages),
            None => {
                let mut out = plain(error, root);
                if !e.pages.is_empty() {
                    out += &format!("  = while rendering {}\n", page_list(&e.pages, root));
                }
                return out;
            }
        },
        ErrorKind::Block(e) => (&e.message, e.span, &[], &[]),
        ErrorKind::Math { message, location } => (message, *location, &[], &[]),
        ErrorKind::Link { problem, location } => {
            let message = problem.to_string();
            return located(
                "error",
                &message,
                &error.path,
                Item::from(&error.instance),
                *location,
                source,
                root,
            )
            .0;
        }
        ErrorKind::Css {
            message,
            location: Some(location),
        } => (message, *location, &[], &[]),
        ErrorKind::Asset {
            location: Some(location),
            ..
        } => {
            let message = error.kind.to_string();
            return located(
                "error",
                &message,
                &error.path,
                Item::from(&error.instance),
                *location,
                source,
                root,
            )
            .0;
        }
        _ => return plain(error, root),
    };
    let (mut out, pad) = located(
        "error",
        message,
        &error.path,
        Item::from(&error.instance),
        span,
        source,
        root,
    );
    for f in stack {
        out += &format!(
            "{pad}= in function `{}` ({}:{}:{})\n",
            f.function,
            shown(&f.file, root),
            f.line,
            f.column
        );
    }
    if !pages.is_empty() {
        out += &format!("{pad}= while rendering {}\n", page_list(pages, root));
    }
    out
}

/// `a`, `a and b`, `a, b and c`, or the first three and a count of the rest.
fn page_list(pages: &[PageKey], root: &Path) -> String {
    let name = |p: &PageKey| format!("{}{}", shown(&p.source, root), Item::from(&p.instance));
    match pages {
        [] => String::new(),
        [a] => name(a),
        [a, b] => format!("{} and {}", name(a), name(b)),
        [a, b, c] => format!("{}, {} and {}", name(a), name(b), name(c)),
        [a, b, c, rest @ ..] => format!(
            "{}, {}, {} and {} more page{}",
            name(a),
            name(b),
            name(c),
            rest.len(),
            if rest.len() == 1 { "" } else { "s" }
        ),
    }
}

/// The heading, `-->` line and source snippet shared by errors and findings, plus the gutter padding for lines
/// that follow. `instance` names the page the problem is on, by item or number, after the position.
#[allow(clippy::too_many_arguments)]
fn located(
    kind: &str,
    message: &str,
    path: &Path,
    instance: Item<'_>,
    span: Span,
    source: Option<&str>,
    root: &Path,
) -> (String, String) {
    let width = span.line.to_string().len();
    let pad = " ".repeat(width + 1);
    let mut out = format!(
        "{kind}: {message}\n{pad}--> {}:{}:{}{}\n",
        shown(path, root),
        span.line,
        span.column,
        instance
    );
    let text = source.and_then(|s| s.lines().nth(span.line.saturating_sub(1)));
    if let Some(text) = text {
        out += &format!("{pad}|\n{} | {text}\n", span.line);
        out += &format!("{pad}| {}^\n", " ".repeat(span.column.saturating_sub(1)));
    }
    (out, pad)
}

/// Formats an accessibility finding as a warning; `source` is the text of `finding.path`, when it could be read.
/// Files are named relative to the site `root`.
pub fn render_finding(finding: &Finding, source: Option<&str>, root: &Path) -> String {
    let kind = format!("warning[{}]", finding.rule.id());
    let (mut out, pad) = match finding.location {
        Some(span) => located(
            &kind,
            &finding.message,
            &finding.path,
            Item(finding.item()),
            span,
            source,
            root,
        ),
        None => {
            let mut out = format!(
                "{kind}: {}\n  --> {}{}",
                finding.message,
                shown(&finding.path, root),
                Item(finding.item())
            );
            if let Some((built, line)) = &finding.built {
                out += &format!(" (built as {}, line {line})", shown(built, root));
            }
            (out + "\n", "  ".to_string())
        }
    };
    if let Some(origin) = &finding.include {
        out += &format!(
            "{pad}= note: from {}:{}\n",
            shown(&origin.file, root),
            origin.line
        );
    }
    out
}

/// For a `generate` or `paginate` file, the pages it makes; then the page, a blank line, and one row per name: name,
/// value and where it was set, in aligned columns. Files are named relative to the site `root`.
pub fn render_explanation(explanation: &Explanation, root: &Path) -> String {
    let relative = |file: &Path| shown(file, root);
    let origin = |source: &Source| match source {
        Source::FrontMatter { file, line }
        | Source::DirDefaults { file, line }
        | Source::Config { file, line }
        | Source::Data { file, line }
        | Source::Sidecar { file, line }
        | Source::Module { file, line } => match line {
            Some(line) => format!("{}:{line}", relative(file)),
            None => relative(file),
        },
        Source::FolderScript {
            file,
            line,
            named_by,
        } => match line {
            Some(line) => format!(
                "folder script {}:{line} ({})",
                relative(file),
                relative(named_by)
            ),
            None => format!("folder script {} ({})", relative(file), relative(named_by)),
        },
        Source::Computed => "computed".to_string(),
        Source::Collection { name } => format!("collection {name}"),
        Source::Helper => "built-in".to_string(),
        Source::Item { from, file } => format!("{from} ({})", relative(file)),
        Source::Pager { from } => format!("paginate over {from}"),
    };
    let width = |column: fn(&Entry) -> &str| {
        explanation
            .entries
            .iter()
            .map(|e| column(e).chars().count())
            .max()
            .unwrap_or(0)
    };
    let (names, values) = (width(|e| &e.name), width(|e| &e.value));
    let file = relative(&explanation.page);
    let mut out = explanation
        .made
        .as_ref()
        .map_or_else(String::new, |made| render_made(made, &file));
    // A `generate` file that makes no pages is explained itself, and has no address.
    if explanation.url.is_empty() {
        out += &format!("{file}\n\n");
    } else {
        out += &format!("{file} ({})\n\n", explanation.url);
    }
    for e in &explanation.entries {
        out += &format!(
            "{:<names$}  {:<values$}  {}\n",
            e.name,
            e.value,
            origin(&e.source)
        );
    }
    out
}

/// The pages a `generate` or `paginate` file makes, one per line with its address, then a blank line. A page only
/// `--drafts` builds is marked, and counted apart.
fn render_made(made: &Made, file: &str) -> String {
    let count = made.pages.len();
    let of = match made.items {
        Some(items) if items != count => {
            format!(
                "{items} {} in {}",
                if items == 1 { "item" } else { "items" },
                made.from
            )
        }
        _ => made.from.clone(),
    };
    if count == 0 {
        return format!("{file} makes no pages from {of}\n\n");
    }
    let labels: Vec<String> = made
        .pages
        .iter()
        .map(|p| match made.kind {
            MadeKind::Generate => p.label.clone(),
            MadeKind::Paginate => format!("page {}", p.label),
        })
        .collect();
    let width = labels.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    let drafts = made.pages.iter().filter(|p| p.draft).count();
    let built = count - drafts;
    let noun = |n: usize| if n == 1 { "page" } else { "pages" };
    let pages = match drafts {
        0 => format!("{count} {}", noun(count)),
        _ => format!("{built} {} ({drafts} more with --drafts)", noun(built)),
    };
    let mut out = format!("{file} makes {pages} from {of}:\n");
    for (label, page) in labels.iter().zip(&made.pages) {
        let mark = if page.draft { "  (draft)" } else { "" };
        out += &format!("  {label:<width$}  {}{mark}\n", page.url);
    }
    out + "\n"
}

fn plain(error: &Error, root: &Path) -> String {
    format!(
        "error: {}{}: {}\n",
        shown(&error.path, root),
        Item::from(&error.instance),
        error.kind
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use reuben_core::doc::Span;
    use reuben_core::explain::MadePage;
    use reuben_core::script::{Frame, ScriptError};
    use reuben_core::site::InstanceId;

    #[test]
    fn renders_snippet_with_caret() {
        let err = Error::new(
            "site/content/broken.md",
            ErrorKind::Script(Box::new(ScriptError {
                message: "unexpected end of input".into(),
                location: Some(Span { line: 3, column: 4 }),
                stack: vec![],
                pages: vec![],
            })),
        );
        assert_eq!(
            render(&err, Some("a\nb\n{{ nope( }}\n"), Path::new("site")),
            "error: unexpected end of input\n  --> content/broken.md:3:4\n  |\n3 | {{ nope( }}\n  |    ^\n"
        );
    }

    #[test]
    fn renders_math_errors_with_snippet() {
        let err = Error::new(
            "content/m.md",
            ErrorKind::Math {
                message: "bad".into(),
                location: Span { line: 2, column: 1 },
            },
        );
        assert_eq!(
            render(&err, Some("a\n$\\frac{1}{$\n"), Path::new("")),
            "error: bad\n  --> content/m.md:2:1\n  |\n2 | $\\frac{1}{$\n  | ^\n"
        );
    }

    #[test]
    fn renders_css_errors_with_snippet() {
        let err = Error::new(
            "static/a.css",
            ErrorKind::Css {
                message: "bad".into(),
                location: Some(Span { line: 2, column: 3 }),
            },
        );
        assert_eq!(
            render(&err, Some("a {\n  color: ;\n"), Path::new("")),
            "error: bad\n  --> static/a.css:2:3\n  |\n2 |   color: ;\n  |   ^\n"
        );
        let unlocated = Error::new(
            "static/a.css",
            ErrorKind::Css {
                message: "bad".into(),
                location: None,
            },
        );
        assert_eq!(
            render(&unlocated, None, Path::new("")),
            "error: static/a.css: css: bad\n"
        );
    }

    #[test]
    fn renders_module_frames() {
        let err = Error::new(
            "content/p.md",
            ErrorKind::Script(Box::new(ScriptError {
                message: "boom".into(),
                location: Some(Span { line: 1, column: 1 }),
                stack: vec![Frame {
                    function: "fail".into(),
                    file: "/site/modules/fail.rhai".into(),
                    line: 3,
                    column: 5,
                }],
                pages: vec![],
            })),
        );
        assert!(
            render(&err, Some("x\n"), Path::new("/site"))
                .ends_with("  = in function `fail` (modules/fail.rhai:3:5)\n")
        );
    }

    #[test]
    fn renders_findings_with_snippet_note_and_built_location() {
        use reuben_a11y::Rule;
        use reuben_core::doc::Origin;

        let tree = Finding {
            path: "content/p.md".into(),
            instance: None,
            location: Some(Span { line: 2, column: 1 }),
            rule: Rule::LinkText,
            message: "bad link".into(),
            include: Some(Box::new(Origin {
                file: "/site/modules/card.rhai".into(),
                line: 2,
            })),
            built: None,
        };
        assert_eq!(
            render_finding(&tree, Some("x\n{{ card() }}\n"), Path::new("/site")),
            "warning[link-text]: bad link\n  --> content/p.md:2:1\n  |\n2 | {{ card() }}\n  | ^\n  = note: from modules/card.rhai:2\n"
        );
        let html = Finding {
            location: None,
            include: None,
            built: Some(("a/index.html".into(), 14)),
            ..tree
        };
        assert_eq!(
            render_finding(&html, None, Path::new("/site")),
            "warning[link-text]: bad link\n  --> content/p.md (built as a/index.html, line 14)\n"
        );
    }

    #[test]
    fn renders_explanation_rows_with_root_relative_origins() {
        let entry = |name: &str, value: &str, source| Entry {
            name: name.into(),
            value: value.into(),
            source,
        };
        let explanation = Explanation {
            page: "/site/content/a.md".into(),
            url: "/a/".into(),
            made: None,
            entries: vec![
                entry(
                    "page.x",
                    "1",
                    Source::DirDefaults {
                        file: "/site/content/_dir.toml".into(),
                        line: Some(3),
                    },
                ),
                entry("page.url", "\"/a/\"", Source::Computed),
                entry(
                    "collections.blog",
                    "2 pages",
                    Source::Collection {
                        name: "blog".into(),
                    },
                ),
                entry("helpers", "raw", Source::Helper),
                entry(
                    "data.d",
                    "#{}",
                    Source::Data {
                        file: "/elsewhere/d.json".into(),
                        line: None,
                    },
                ),
            ],
            errors: Vec::new(),
        };
        assert_eq!(
            render_explanation(&explanation, Path::new("/site")),
            "content/a.md (/a/)\n\
             \n\
             page.x            1        content/_dir.toml:3\n\
             page.url          \"/a/\"    computed\n\
             collections.blog  2 pages  collection blog\n\
             helpers           raw      built-in\n\
             data.d            #{}      /elsewhere/d.json\n"
        );
    }

    #[test]
    fn renders_item_and_pager_origins() {
        let entry = |name: &str, source| Entry {
            name: name.into(),
            value: "1".into(),
            source,
        };
        let explanation = Explanation {
            page: "/site/content/team/member.md".into(),
            url: "/team/al/".into(),
            made: None,
            entries: vec![
                entry(
                    "page.title",
                    Source::Item {
                        from: "item.name".into(),
                        file: "/site/data/team.toml".into(),
                    },
                ),
                entry(
                    "item",
                    Source::Item {
                        from: "collections.blog".into(),
                        file: "/site/content/blog/post.md".into(),
                    },
                ),
                entry(
                    "pager",
                    Source::Pager {
                        from: "collections.blog".into(),
                    },
                ),
            ],
            errors: Vec::new(),
        };
        assert_eq!(
            render_explanation(&explanation, Path::new("/site")),
            "content/team/member.md (/team/al/)\n\
             \n\
             page.title  1  item.name (data/team.toml)\n\
             item        1  collections.blog (content/blog/post.md)\n\
             pager       1  paginate over collections.blog\n"
        );
    }

    #[test]
    fn renders_the_pages_a_file_makes_before_its_header() {
        let explained = |made: Made, url: &str| Explanation {
            page: "/site/content/team/member.md".into(),
            url: url.into(),
            made: Some(made),
            entries: vec![Entry {
                name: "page.title".into(),
                value: "\"T\"".into(),
                source: Source::Computed,
            }],
            errors: Vec::new(),
        };
        let page = |label: &str, url: &str| MadePage {
            label: label.into(),
            url: url.into(),
            draft: false,
        };
        let generate = Made {
            kind: MadeKind::Generate,
            from: "data.team".into(),
            items: None,
            pages: vec![page("al", "/team/al/"), page("bobby", "/team/bobby/")],
        };
        assert_eq!(
            render_explanation(&explained(generate, "/team/al/"), Path::new("/site")),
            "content/team/member.md makes 2 pages from data.team:\n\
             \x20 al     /team/al/\n\
             \x20 bobby  /team/bobby/\n\
             \n\
             content/team/member.md (/team/al/)\n\
             \n\
             page.title  \"T\"  computed\n"
        );
        let one = Made {
            kind: MadeKind::Generate,
            from: "data.team".into(),
            items: None,
            pages: vec![page("al", "/team/al/")],
        };
        assert!(
            render_explanation(&explained(one, "/team/al/"), Path::new("/site"))
                .starts_with("content/team/member.md makes 1 page from data.team:\n")
        );
        let none = Made {
            kind: MadeKind::Generate,
            from: "data.team".into(),
            items: None,
            pages: Vec::new(),
        };
        assert_eq!(
            render_explanation(&explained(none, ""), Path::new("/site")),
            "content/team/member.md makes no pages from data.team\n\
             \n\
             content/team/member.md\n\
             \n\
             page.title  \"T\"  computed\n"
        );
        let paginate = Made {
            kind: MadeKind::Paginate,
            from: "collections.blog".into(),
            items: None,
            pages: (1..=10)
                .map(|n| page(&n.to_string(), &format!("/blog/{n}/")))
                .collect(),
        };
        let rendered = render_explanation(&explained(paginate, "/blog/1/"), Path::new("/site"));
        assert!(
            rendered.starts_with(
                "content/team/member.md makes 10 pages from collections.blog:\n\
                 \x20 page 1   /blog/1/\n"
            ),
            "{rendered}"
        );
        assert!(
            rendered.contains("\n  page 10  /blog/10/\n\n"),
            "{rendered}"
        );

        // Items that make no page, and pages only `--drafts` builds, are counted apart.
        let drafts = Made {
            kind: MadeKind::Generate,
            from: "data.team".into(),
            items: Some(4),
            pages: vec![
                MadePage {
                    draft: true,
                    ..page("al", "/team/al/")
                },
                page("bobby", "/team/bobby/"),
                page("cy", "/team/cy/"),
            ],
        };
        assert!(
            render_explanation(&explained(drafts, "/team/bobby/"), Path::new("/site")).starts_with(
                "content/team/member.md makes 2 pages (1 more with --drafts) from 4 items in data.team:\n\
                 \x20 al     /team/al/  (draft)\n\
                 \x20 bobby  /team/bobby/\n\
                 \x20 cy     /team/cy/\n\
                 \n"
            )
        );
        let none = Made {
            kind: MadeKind::Generate,
            from: "data.team".into(),
            items: Some(1),
            pages: Vec::new(),
        };
        assert!(
            render_explanation(&explained(none, ""), Path::new("/site"))
                .starts_with("content/team/member.md makes no pages from 1 item in data.team\n")
        );
    }

    #[test]
    fn no_location_keeps_m1_format() {
        let err = Error::new(
            "content/x.md",
            ErrorKind::Io(std::io::Error::other("disk gone")),
        );
        assert_eq!(
            render(&err, None, Path::new("")),
            "error: content/x.md: disk gone\n"
        );
    }

    #[test]
    fn caret_counts_characters_not_bytes() {
        let err = Error::new(
            "p.md",
            ErrorKind::Script(Box::new(ScriptError {
                message: "m".into(),
                location: Some(Span { line: 1, column: 3 }),
                stack: vec![],
                pages: vec![],
            })),
        );
        assert!(render(&err, Some("éé{{\n"), Path::new("")).contains("1 | éé{{\n  |   ^\n"));
    }

    fn rendered_pages(pages: &[String]) -> String {
        let err = Error::new(
            "/site/layouts/default.html",
            ErrorKind::Script(Box::new(ScriptError {
                message: "boom".into(),
                location: Some(Span { line: 1, column: 1 }),
                stack: vec![],
                pages: pages
                    .iter()
                    .map(|p| PageKey::new(Path::new("/site").join(p)))
                    .collect(),
            })),
        );
        let out = render(&err, Some("x\n"), Path::new("/site"));
        out.lines().last().unwrap().to_string()
    }

    fn names(n: usize) -> Vec<String> {
        let mut names: Vec<String> = (0..n).map(|i| format!("content/p{i}.md")).collect();
        names.sort();
        names
    }

    #[test]
    fn one_page_is_named_after_the_error() {
        assert_eq!(
            rendered_pages(&["content/a.md".into()]),
            "  = while rendering content/a.md"
        );
    }

    #[test]
    fn two_pages_are_joined_with_and() {
        assert_eq!(
            rendered_pages(&names(2)[..]),
            "  = while rendering content/p0.md and content/p1.md"
        );
    }

    #[test]
    fn three_pages_are_listed_with_a_final_and() {
        assert_eq!(
            rendered_pages(&names(3)[..]),
            "  = while rendering content/p0.md, content/p1.md and content/p2.md"
        );
    }

    #[test]
    fn four_pages_say_one_more_page() {
        assert_eq!(
            rendered_pages(&names(4)[..]),
            "  = while rendering content/p0.md, content/p1.md, content/p2.md and 1 more page"
        );
    }

    #[test]
    fn pages_are_kept_when_the_error_has_no_location() {
        let err = Error::new(
            "/site/layouts/default.html",
            ErrorKind::Script(Box::new(ScriptError {
                message: "boom".into(),
                location: None,
                stack: vec![],
                pages: vec![
                    PageKey::new("/site/content/a.md"),
                    PageKey::new("/site/content/b.md"),
                ],
            })),
        );
        let out = render(&err, None, Path::new("/site"));
        assert_eq!(
            out.lines().last().unwrap(),
            "  = while rendering content/a.md and content/b.md"
        );
    }

    #[test]
    fn a_page_built_from_an_item_is_named_with_it() {
        let item = |slug: &str| PageKey {
            source: "/site/content/team/member.md".into(),
            instance: Some(InstanceId::Item(slug.into())),
        };
        let err = Error::new(
            "/site/layouts/default.html",
            ErrorKind::Script(Box::new(ScriptError {
                message: "boom".into(),
                location: None,
                stack: vec![],
                pages: vec![item("alice"), item("bob")],
            })),
        );
        assert_eq!(
            render(&err, None, Path::new("/site"))
                .lines()
                .last()
                .unwrap(),
            "  = while rendering content/team/member.md (item \"alice\") and content/team/member.md (item \"bob\")"
        );
        let own = Error {
            instance: Some(Box::new(InstanceId::Item("alice".into()))),
            ..Error::new(
                "/site/content/team/member.md",
                ErrorKind::Config("x".into()),
            )
        };
        assert_eq!(
            render(&own, None, Path::new("/site")),
            "error: content/team/member.md (item \"alice\"): config: x\n"
        );
    }

    #[test]
    fn a_numbered_page_of_an_item_is_named_with_its_item_and_number() {
        let page = |slug: &str, n: u32| PageKey {
            source: "/site/content/tags/term.md".into(),
            instance: Some(InstanceId::ItemPage(
                slug.into(),
                std::num::NonZeroU32::new(n).unwrap(),
            )),
        };
        let err = Error::new(
            "/site/layouts/tag.html",
            ErrorKind::Script(Box::new(ScriptError {
                message: "boom".into(),
                location: None,
                stack: vec![],
                pages: vec![page("rust", 2)],
            })),
        );
        assert_eq!(
            render(&err, None, Path::new("/site"))
                .lines()
                .last()
                .unwrap(),
            "  = while rendering content/tags/term.md (item \"rust\", page 2)"
        );
        let own = Error {
            instance: Some(Box::new(page("rust", 2).instance.unwrap())),
            ..Error::new("/site/content/tags/term.md", ErrorKind::Config("x".into()))
        };
        assert_eq!(
            render(&own, None, Path::new("/site")),
            "error: content/tags/term.md (item \"rust\", page 2): config: x\n"
        );
    }

    #[test]
    fn many_pages_are_counted_after_the_first_three() {
        assert_eq!(
            rendered_pages(&names(1000)[..]),
            "  = while rendering content/p0.md, content/p1.md, content/p10.md and 997 more pages"
        );
    }

    #[test]
    fn no_pages_adds_no_line() {
        let err = Error::new(
            "p.md",
            ErrorKind::Script(Box::new(ScriptError {
                message: "m".into(),
                location: Some(Span { line: 1, column: 1 }),
                stack: vec![],
                pages: vec![],
            })),
        );
        assert!(!render(&err, Some("x\n"), Path::new("")).contains("while rendering"));
    }
}
