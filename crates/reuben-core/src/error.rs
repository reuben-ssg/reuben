//! Build errors. Every error names the file it came from.

use std::path::PathBuf;

use crate::blocks::BlockError;
use crate::doc::Span;
use crate::frontmatter::FrontMatterError;
use crate::links::LinkProblem;
use crate::script::ScriptError;
use crate::site::{InstanceId, InstanceRef, PageKey, PageKeyRef};

#[derive(Debug, Clone, thiserror::Error)]
#[error("{}{}: {kind}", path.display(), Item::from(instance))]
pub struct Error {
    pub path: PathBuf,
    /// The item or number of the page the error is on, when `path` is a source several pages are built from and the
    /// error is one page's own; `None` otherwise. Boxed, so an error stays small enough to return by value.
    pub instance: Option<Box<InstanceId>>,
    pub kind: ErrorKind,
}

/// What tells a page apart from the others built from its source, as it follows the source's path in a message:
/// ` (item "alice")` for a page built from one item of data, ` (page 2)` for a numbered page, ` (item "rust", page 2)`
/// for a numbered page of an item, or nothing for a file's own page.
#[derive(Debug, Clone, Copy)]
pub struct Item<'a>(pub Option<InstanceRef<'a>>);

impl<'a> From<&'a Option<InstanceId>> for Item<'a> {
    fn from(instance: &'a Option<InstanceId>) -> Self {
        Self(instance.as_ref().map(InstanceId::borrowed))
    }
}

impl<'a> From<&'a Option<Box<InstanceId>>> for Item<'a> {
    fn from(instance: &'a Option<Box<InstanceId>>) -> Self {
        Self(instance.as_deref().map(InstanceId::borrowed))
    }
}

impl std::fmt::Display for Item<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            // Quoted as written, not escaped, so the slug reads as the item names it.
            Some(InstanceRef::Item(slug)) => write!(f, " (item \"{slug}\")"),
            Some(InstanceRef::Page(n)) => write!(f, " (page {n})"),
            Some(InstanceRef::ItemPage(slug, n)) => write!(f, " (item \"{slug}\", page {n})"),
            None => Ok(()),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ErrorKind {
    #[error("front matter: {0}")]
    FrontMatter(#[from] FrontMatterError),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// Boxed, as it is the largest kind and an error is returned by value everywhere.
    #[error("{0}")]
    Script(Box<ScriptError>),
    #[error("{0}")]
    Block(BlockError),
    #[error("math: {message}")]
    Math { message: String, location: Span },
    #[error("{problem}")]
    Link {
        problem: LinkProblem,
        location: Span,
    },
    #[error("css: {message}")]
    Css {
        message: String,
        location: Option<Span>,
    },
    /// `stylesheet` is set when `spec` names a stylesheet that exists but can't be named from another stylesheet.
    #[error(
        "asset `{spec}` {}",
        if *stylesheet { crate::assets::STYLESHEET_MISS } else { "isn't a static file" }
    )]
    Asset {
        spec: String,
        location: Option<Span>,
        stylesheet: bool,
    },
    #[error("config: {0}")]
    Config(String),
    #[error("data: {0}")]
    Data(String),
    #[error("unknown accessibility rule `{0}`")]
    UnknownRule(String),
    /// A bad `address` or `slug`, reported on the file that set it or on the page.
    #[error("{0}")]
    Address(String),
    /// A bad `generate` table, or one where it can't be set, reported on the file that holds it.
    #[error("{0}")]
    Generate(String),
    /// A bad `paginate` table, or one where it can't be set, reported on the file that holds it.
    #[error("{0}")]
    Paginate(String),
    /// A page or `_dir.toml` that sets `terms`, which Reuben gives each page from its taxonomies, or a taxonomy field
    /// that lists no terms or a bad entry, reported on the file that sets it.
    #[error("{0}")]
    Taxonomy(String),
    #[error("layout `{0}` not found in the site or its theme")]
    LayoutNotFound(String),
    #[error("invalid layout name `{0}`: a layout is a plain file name in `layouts/`")]
    InvalidLayoutName(String),
    #[error(
        "no page matches `{0}`: give a path like content/blog/x.md, a path under content/ like blog/x.md, or a URL like /blog/x/"
    )]
    PageNotFound(String),
    #[error("`{path}` is ignored by `ignore` (`{glob}`), so the build never reads it")]
    Ignored { path: String, glob: String },
    #[error(
        "`{path}` is a folder script, not a page: {} {} it, so explain a page beneath it to see what it sets",
        named_by.iter().map(|f| format!("`{f}`")).collect::<Vec<_>>().join(" and "),
        if named_by.len() == 1 { "names" } else { "name" }
    )]
    FolderScript { path: String, named_by: Vec<String> },
    #[error("internal error: a block placeholder was left in the rendered page")]
    UnsplicedPlaceholder,
    #[error("file is not valid UTF-8")]
    NotUtf8,
    /// Each page is named by its source and, for one of several pages built from it, its item.
    #[error("builds to {}, which {} also {}", file.display(), list_pages(others), if others.len() == 1 { "builds to" } else { "build to" })]
    OutputCollision { others: Vec<PageKey>, file: PathBuf },
    #[error("builds to the file {}, but {} inside a folder of that name", file.display(), inside_phrase(inside))]
    OutputFolderCollision { file: PathBuf, inside: Vec<PageKey> },
    #[error("redirects from `{from}`, which {} also redirect{} from", list_pages(others), if others.len() == 1 { "s" } else { "" })]
    RedirectConflict { from: String, others: Vec<PageKey> },
    #[error(
        "redirects from `{from}`, but {} from inside a folder of that name",
        redirect_inside_phrase(inside)
    )]
    RedirectFolderConflict { from: String, inside: Vec<PageKey> },
    #[error("redirects from `{from}`, but {} builds to that file or to a folder clashing with it", page.borrowed())]
    RedirectOverPage { from: String, page: PageKey },
    #[error("redirects from `{from}`, but {} is at its other form, and hosts send it there", page.borrowed())]
    RedirectOverOtherForm { from: String, page: PageKey },
    #[error("builds to {}, but `__reuben/` is reserved for the dev server", .0.display())]
    ReservedOutputPath(PathBuf),
    #[error(
        "output directory isn't empty and wasn't created by Reuben (no matching `.<name>.reuben-output` file beside it), so it won't be cleared: delete the folder, or pass a different `--out`"
    )]
    UnsafeOutputDir,
}

fn inside_phrase(pages: &[PageKey]) -> String {
    let names: Vec<String> = pages.iter().map(|p| p.borrowed().to_string()).collect();
    match names.as_slice() {
        [one] => format!("{one} writes"),
        [rest @ .., last] => format!("{} and {last} write", rest.join(", ")),
        [] => String::new(),
    }
}

fn redirect_inside_phrase(pages: &[PageKey]) -> String {
    let names: Vec<String> = pages.iter().map(|p| p.borrowed().to_string()).collect();
    match names.as_slice() {
        [one] => format!("{one} redirects"),
        [rest @ .., last] => format!("{} and {last} redirect", rest.join(", ")),
        [] => String::new(),
    }
}

fn list_pages(pages: &[PageKey]) -> String {
    let names: Vec<String> = pages.iter().map(|p| p.borrowed().to_string()).collect();
    names.join(", ")
}

/// `std::io::Error` isn't `Clone`, so an I/O error is rebuilt from its kind and message.
impl Clone for ErrorKind {
    fn clone(&self) -> Self {
        match self {
            Self::FrontMatter(e) => Self::FrontMatter(e.clone()),
            Self::Io(e) => Self::Io(std::io::Error::new(e.kind(), e.to_string())),
            Self::Script(e) => Self::Script(e.clone()),
            Self::Block(e) => Self::Block(e.clone()),
            Self::Math { message, location } => Self::Math {
                message: message.clone(),
                location: *location,
            },
            Self::Link { problem, location } => Self::Link {
                problem: problem.clone(),
                location: *location,
            },
            Self::Css { message, location } => Self::Css {
                message: message.clone(),
                location: *location,
            },
            Self::Asset {
                spec,
                location,
                stylesheet,
            } => Self::Asset {
                spec: spec.clone(),
                location: *location,
                stylesheet: *stylesheet,
            },
            Self::Config(s) => Self::Config(s.clone()),
            Self::Data(s) => Self::Data(s.clone()),
            Self::UnknownRule(s) => Self::UnknownRule(s.clone()),
            Self::Address(s) => Self::Address(s.clone()),
            Self::Generate(s) => Self::Generate(s.clone()),
            Self::Paginate(s) => Self::Paginate(s.clone()),
            Self::Taxonomy(s) => Self::Taxonomy(s.clone()),
            Self::LayoutNotFound(s) => Self::LayoutNotFound(s.clone()),
            Self::InvalidLayoutName(s) => Self::InvalidLayoutName(s.clone()),
            Self::PageNotFound(s) => Self::PageNotFound(s.clone()),
            Self::Ignored { path, glob } => Self::Ignored {
                path: path.clone(),
                glob: glob.clone(),
            },
            Self::FolderScript { path, named_by } => Self::FolderScript {
                path: path.clone(),
                named_by: named_by.clone(),
            },
            Self::UnsplicedPlaceholder => Self::UnsplicedPlaceholder,
            Self::NotUtf8 => Self::NotUtf8,
            Self::OutputCollision { others, file } => Self::OutputCollision {
                others: others.clone(),
                file: file.clone(),
            },
            Self::OutputFolderCollision { file, inside } => Self::OutputFolderCollision {
                file: file.clone(),
                inside: inside.clone(),
            },
            Self::RedirectConflict { from, others } => Self::RedirectConflict {
                from: from.clone(),
                others: others.clone(),
            },
            Self::RedirectFolderConflict { from, inside } => Self::RedirectFolderConflict {
                from: from.clone(),
                inside: inside.clone(),
            },
            Self::RedirectOverPage { from, page } => Self::RedirectOverPage {
                from: from.clone(),
                page: page.clone(),
            },
            Self::RedirectOverOtherForm { from, page } => Self::RedirectOverOtherForm {
                from: from.clone(),
                page: page.clone(),
            },
            Self::ReservedOutputPath(p) => Self::ReservedOutputPath(p.clone()),
            Self::UnsafeOutputDir => Self::UnsafeOutputDir,
        }
    }
}

impl Error {
    /// Where in `path` the error points, for kinds that carry a position.
    pub fn location(&self) -> Option<Span> {
        match &self.kind {
            ErrorKind::Script(e) => e.location,
            ErrorKind::Block(e) => Some(e.span),
            ErrorKind::Math { location, .. } | ErrorKind::Link { location, .. } => Some(*location),
            ErrorKind::Css { location, .. } | ErrorKind::Asset { location, .. } => *location,
            _ => None,
        }
    }

    /// Orders errors by path and item, then line and column, with position-less errors first within a page, and
    /// drops repeats. A problem in a file that several others import is found once per importer but is one problem;
    /// one in a page's own text that every page built from its source hits is one problem on each page.
    /// The message is the last key so repeats at one position end up adjacent however the errors arrived.
    pub fn sort(errors: &mut Vec<Error>) {
        errors.sort_by_cached_key(|e| {
            (
                e.path.clone(),
                e.instance.clone(),
                e.location().map(|s| (s.line, s.column)),
                e.kind.to_string(),
            )
        });
        errors.dedup_by(|a, b| {
            let same = a.path == b.path
                && a.instance == b.instance
                && a.location() == b.location()
                && a.kind.to_string() == b.kind.to_string();
            if same
                && let (ErrorKind::Script(dropped), ErrorKind::Script(kept)) =
                    (&mut a.kind, &mut b.kind)
            {
                kept.pages.append(&mut dropped.pages);
                kept.pages.sort();
                kept.pages.dedup();
            }
            same
        });
    }

    pub fn new(path: impl Into<PathBuf>, kind: impl Into<ErrorKind>) -> Self {
        Self {
            path: path.into(),
            instance: None,
            kind: kind.into(),
        }
    }

    /// An error on the built page `page`: its source, and its item or number when it is one of several pages built
    /// from it.
    pub fn on_page(page: PageKeyRef<'_>, kind: impl Into<ErrorKind>) -> Self {
        Self {
            path: page.source.to_path_buf(),
            instance: page.instance.map(|i| Box::new(i.owned())),
            kind: kind.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::site::{InstanceRef, PageKey};

    #[test]
    fn sort_drops_repeats_that_arrived_interleaved() {
        let e = |m: &str| Error::new("a.md", ErrorKind::Config(m.into()));
        let mut errors = vec![e("A"), e("B"), e("A")];
        Error::sort(&mut errors);
        let messages: Vec<_> = errors.iter().map(ToString::to_string).collect();
        assert_eq!(messages, ["a.md: config: A", "a.md: config: B"]);
    }

    fn on(instance: Option<&str>, kind: ErrorKind) -> Error {
        Error {
            instance: instance.map(|slug| Box::new(InstanceId::Item(slug.into()))),
            ..Error::new("m.md", kind)
        }
    }

    fn on_page(n: u32, kind: ErrorKind) -> Error {
        Error {
            instance: Some(Box::new(InstanceId::Page(
                std::num::NonZeroU32::new(n).unwrap(),
            ))),
            ..Error::new("m.md", kind)
        }
    }

    #[test]
    fn sort_keeps_errors_that_differ_only_by_instance() {
        let e = |instance| on(instance, ErrorKind::Config("A".into()));
        let mut errors = vec![e(Some("b")), e(None), e(Some("a")), e(Some("b"))];
        Error::sort(&mut errors);
        let messages: Vec<_> = errors.iter().map(ToString::to_string).collect();
        assert_eq!(
            messages,
            [
                "m.md: config: A",
                "m.md (item \"a\"): config: A",
                "m.md (item \"b\"): config: A"
            ]
        );
    }

    #[test]
    fn sort_keeps_errors_that_differ_only_by_page_number() {
        let e = |n| on_page(n, ErrorKind::Config("A".into()));
        let mut errors = vec![e(10), e(2), on(None, ErrorKind::Config("A".into())), e(2)];
        Error::sort(&mut errors);
        let messages: Vec<_> = errors.iter().map(ToString::to_string).collect();
        assert_eq!(
            messages,
            [
                "m.md: config: A",
                "m.md (page 2): config: A",
                "m.md (page 10): config: A"
            ]
        );
    }

    fn on_item_page(slug: &str, n: u32, kind: ErrorKind) -> Error {
        Error {
            instance: Some(Box::new(InstanceId::ItemPage(
                slug.into(),
                std::num::NonZeroU32::new(n).unwrap(),
            ))),
            ..Error::new("content/tags/term.md", kind)
        }
    }

    #[test]
    fn a_numbered_page_of_an_item_is_shown_with_its_item_and_number() {
        let e = on_item_page("rust", 2, ErrorKind::Config("A".into()));
        assert_eq!(
            e.to_string(),
            "content/tags/term.md (item \"rust\", page 2): config: A"
        );
    }

    /// Each item's pages sort together, after the item's own and in number order.
    #[test]
    fn sort_keeps_an_items_numbered_pages_beside_it() {
        let kind = || ErrorKind::Config("A".into());
        let item = |slug: &str| Error {
            instance: Some(Box::new(InstanceId::Item(slug.into()))),
            ..Error::new("content/tags/term.md", kind())
        };
        let mut errors = vec![
            on_item_page("rust", 10, kind()),
            item("rusty"),
            on_item_page("go", 2, kind()),
            item("rust"),
            on_item_page("rust", 2, kind()),
            item("go"),
            on_item_page("rust", 2, kind()),
        ];
        Error::sort(&mut errors);
        let messages: Vec<_> = errors.iter().map(ToString::to_string).collect();
        assert_eq!(
            messages,
            [
                "content/tags/term.md (item \"go\"): config: A",
                "content/tags/term.md (item \"go\", page 2): config: A",
                "content/tags/term.md (item \"rust\"): config: A",
                "content/tags/term.md (item \"rust\", page 2): config: A",
                "content/tags/term.md (item \"rust\", page 10): config: A",
                "content/tags/term.md (item \"rusty\"): config: A",
            ]
        );
    }

    #[test]
    fn an_item_is_shown_as_its_slug_is_written() {
        let e = on(Some("say \"hi\" \\ é"), ErrorKind::Config("A".into()));
        assert_eq!(e.to_string(), "m.md (item \"say \"hi\" \\ é\"): config: A");
    }

    #[test]
    fn sort_merges_script_errors_across_the_instances_that_hit_them() {
        let e = |slug: &str| {
            Error::new(
                "member.rhai",
                ErrorKind::Script(Box::new(crate::script::ScriptError {
                    message: "boom".into(),
                    location: Some(crate::doc::Span { line: 1, column: 1 }),
                    stack: vec![],
                    pages: vec![PageKey {
                        source: "m.md".into(),
                        instance: Some(InstanceId::Item(slug.into())),
                    }],
                })),
            )
        };
        let mut errors = vec![e("bob"), e("alice"), e("bob")];
        Error::sort(&mut errors);
        assert_eq!(errors.len(), 1, "{errors:?}");
        let ErrorKind::Script(script) = &errors[0].kind else {
            panic!("expected a script error");
        };
        let slugs: Vec<_> = script.pages.iter().map(|p| p.borrowed().instance).collect();
        assert_eq!(
            slugs,
            [
                Some(InstanceRef::Item("alice")),
                Some(InstanceRef::Item("bob"))
            ]
        );
    }

    #[test]
    fn sort_merges_the_pages_of_collapsed_script_errors() {
        let e = |pages: &[&str]| {
            Error::new(
                "layout.html",
                ErrorKind::Script(Box::new(crate::script::ScriptError {
                    message: "boom".into(),
                    location: Some(crate::doc::Span { line: 1, column: 1 }),
                    stack: vec![],
                    pages: pages.iter().map(|p| PageKey::new(*p)).collect(),
                })),
            )
        };
        let mut errors = vec![e(&["c"]), e(&["a"]), e(&["c", "b"])];
        Error::sort(&mut errors);
        assert_eq!(errors.len(), 1);
        let ErrorKind::Script(script) = &errors[0].kind else {
            panic!("expected a script error");
        };
        let expected: Vec<PageKey> = ["a", "b", "c"].iter().map(|p| PageKey::new(*p)).collect();
        assert_eq!(script.pages, expected);
    }
}
