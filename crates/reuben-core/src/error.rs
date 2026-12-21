//! Build errors. Every error names the file it came from.

use std::path::PathBuf;

use crate::blocks::BlockError;
use crate::doc::Span;
use crate::frontmatter::FrontMatterError;
use crate::links::LinkProblem;
use crate::script::ScriptError;

#[derive(Debug, Clone, thiserror::Error)]
#[error("{}: {kind}", path.display())]
pub struct Error {
    pub path: PathBuf,
    pub kind: ErrorKind,
}

#[derive(Debug, thiserror::Error)]
pub enum ErrorKind {
    #[error("front matter: {0}")]
    FrontMatter(#[from] FrontMatterError),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Script(ScriptError),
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
    #[error("builds to {}, which {} also {}", file.display(), list_paths(others), if others.len() == 1 { "builds to" } else { "build to" })]
    OutputCollision { others: Vec<PathBuf>, file: PathBuf },
    #[error("builds to the file {}, but {} inside a folder of that name", file.display(), inside_phrase(inside))]
    OutputFolderCollision { file: PathBuf, inside: Vec<PathBuf> },
    #[error("redirects from `{from}`, which {} also redirect{} from", list_paths(others), if others.len() == 1 { "s" } else { "" })]
    RedirectConflict { from: String, others: Vec<PathBuf> },
    #[error(
        "redirects from `{from}`, but {} from inside a folder of that name",
        redirect_inside_phrase(inside)
    )]
    RedirectFolderConflict { from: String, inside: Vec<PathBuf> },
    #[error("redirects from `{from}`, but {} builds to that file or to a folder clashing with it", page.display())]
    RedirectOverPage { from: String, page: PathBuf },
    #[error("redirects from `{from}`, but {} is at its other form, and hosts send it there", page.display())]
    RedirectOverOtherForm { from: String, page: PathBuf },
    #[error("builds to {}, but `__reuben/` is reserved for the dev server", .0.display())]
    ReservedOutputPath(PathBuf),
    #[error(
        "output directory isn't empty and wasn't created by Reuben (no matching `.<name>.reuben-output` file beside it), so it won't be cleared: delete the folder, or pass a different `--out`"
    )]
    UnsafeOutputDir,
}

fn inside_phrase(sources: &[PathBuf]) -> String {
    let names: Vec<String> = sources.iter().map(|p| p.display().to_string()).collect();
    match names.as_slice() {
        [one] => format!("{one} writes"),
        [rest @ .., last] => format!("{} and {last} write", rest.join(", ")),
        [] => String::new(),
    }
}

fn redirect_inside_phrase(sources: &[PathBuf]) -> String {
    let names: Vec<String> = sources.iter().map(|p| p.display().to_string()).collect();
    match names.as_slice() {
        [one] => format!("{one} redirects"),
        [rest @ .., last] => format!("{} and {last} redirect", rest.join(", ")),
        [] => String::new(),
    }
}

fn list_paths(paths: &[PathBuf]) -> String {
    let names: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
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

    /// Orders errors by path, then line and column, with position-less errors first within a path, and drops repeats.
    /// A problem in a file that several others import is found once per importer but is one problem.
    /// The message is the last key so repeats at one position end up adjacent however the errors arrived.
    pub fn sort(errors: &mut Vec<Error>) {
        errors.sort_by_cached_key(|e| {
            (
                e.path.clone(),
                e.location().map(|s| (s.line, s.column)),
                e.kind.to_string(),
            )
        });
        errors.dedup_by(|a, b| {
            let same = a.path == b.path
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
            kind: kind.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sort_drops_repeats_that_arrived_interleaved() {
        let e = |m: &str| Error::new("a.md", ErrorKind::Config(m.into()));
        let mut errors = vec![e("A"), e("B"), e("A")];
        Error::sort(&mut errors);
        let messages: Vec<_> = errors.iter().map(ToString::to_string).collect();
        assert_eq!(messages, ["a.md: config: A", "a.md: config: B"]);
    }

    #[test]
    fn sort_merges_the_pages_of_collapsed_script_errors() {
        let e = |pages: &[&str]| {
            Error::new(
                "layout.html",
                ErrorKind::Script(crate::script::ScriptError {
                    message: "boom".into(),
                    location: Some(crate::doc::Span { line: 1, column: 1 }),
                    stack: vec![],
                    pages: pages.iter().map(std::path::PathBuf::from).collect(),
                }),
            )
        };
        let mut errors = vec![e(&["c"]), e(&["a"]), e(&["c", "b"])];
        Error::sort(&mut errors);
        assert_eq!(errors.len(), 1);
        let ErrorKind::Script(script) = &errors[0].kind else {
            panic!("expected a script error");
        };
        let expected: Vec<std::path::PathBuf> = ["a", "b", "c"].iter().map(Into::into).collect();
        assert_eq!(script.pages, expected);
    }
}
