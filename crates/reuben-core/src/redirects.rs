//! Redirects: the previous addresses a page is reached from, by `aliases` and `prev_address`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;

use crate::address::Pattern;
use crate::error::{Error, ErrorKind};
use crate::route::route_for_address;
use crate::site::check_file_names;
use crate::site::{Page, output_key, same_file};

/// An alias is one exact site-relative address, in the address syntax, whose file has plain names.
pub(crate) fn check_alias(alias: &str) -> Result<(), String> {
    if !alias.starts_with('/') || alias.starts_with("//") || alias.contains("://") {
        return Err(format!(
            "alias `{alias}` must be a site-relative address starting with one `/`, not a full URL"
        ));
    }
    let in_aliases = |e: String| format!("in `aliases`, {e}");
    let pattern = Pattern::parse(alias).map_err(in_aliases)?;
    if !pattern.is_exact() {
        return Err(format!(
            "alias `{alias}` has a `:token`, but an alias is one exact address; use `prev_address` for a pattern"
        ));
    }
    check_file_names(&route_for_address(alias).file).map_err(in_aliases)
}

/// One address that redirects to a page, and the output file that holds the redirect.
#[derive(Debug)]
pub(crate) struct Redirect<'a> {
    pub from: &'a str,
    /// The file `from` is served from, with the platform's separators like a page's own file.
    pub file: PathBuf,
    pub page: &'a Page,
}

/// Every page's aliases then its `prev`, except those whose file is the page's own, merged per lower-cased file and
/// target and sorted by `from`; and an error for each file that two pages redirect from.
pub(crate) fn collect<'a>(pages: &[&'a Page]) -> (Vec<Redirect<'a>>, Vec<Error>) {
    let mut redirects: Vec<Redirect<'a>> = Vec::new();
    for &page in pages {
        let Some(r) = page.redirects.as_deref() else {
            continue;
        };
        let first = redirects.len();
        let froms = r.aliases.iter().chain(r.prev.as_ref()).map(|a| &**a);
        for from in froms {
            // Built segment by segment, so its separators are the ones a page's own file has.
            let file: PathBuf = route_for_address(from).file.components().collect();
            if same_file(&file, &page.route.file) {
                continue;
            }
            let key = output_key(&file);
            let repeat = redirects[first..]
                .iter()
                .any(|p| output_key(&p.file) == key);
            if !repeat {
                redirects.push(Redirect { from, file, page });
            }
        }
    }
    redirects.sort_by(|a, b| a.from.cmp(b.from));
    let errors = conflicts(&redirects);
    (redirects, errors)
}

/// One error per output file that pages other than one redirect from, on the first page in path order.
fn conflicts(redirects: &[Redirect]) -> Vec<Error> {
    let mut by_file: HashMap<Cow<'_, str>, Vec<&Redirect>> = HashMap::new();
    for r in redirects {
        by_file.entry(output_key(&r.file)).or_default().push(r);
    }
    let mut errors: Vec<Error> = by_file
        .into_values()
        .filter(|group| group.iter().any(|r| !std::ptr::eq(r.page, group[0].page)))
        .map(|mut group| {
            group.sort_by_key(|r| &r.page.source);
            let first = group[0];
            let others = group[1..].iter().map(|r| r.page.source.clone()).collect();
            Error::new(
                &first.page.source,
                ErrorKind::RedirectConflict {
                    from: first.from.to_string(),
                    others,
                },
            )
        })
        .collect();
    errors.sort_by(|a, b| a.path.cmp(&b.path));
    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::prelude::*;

    fn site_of(files: &[(&str, &str)]) -> assert_fs::TempDir {
        let tmp = assert_fs::TempDir::new().unwrap();
        for (path, text) in files {
            tmp.child(path).write_str(text).unwrap();
        }
        tmp
    }

    fn froms(redirects: &[Redirect]) -> Vec<String> {
        redirects.iter().map(|r| r.from.to_string()).collect()
    }

    #[test]
    fn one_address_twice_to_one_page_collects_once() {
        let tmp = site_of(&[
            (
                "content/blog/_dir.toml",
                "prev_address = \"/:year/:month/:day/:slug.html\"\n",
            ),
            (
                "content/blog/2024-05-01-x.md",
                "---\ntitle: T\naliases: [\"/2024/05/01/x.html\"]\n---\nx\n",
            ),
        ]);
        let site = crate::site::Site::load(tmp.path()).unwrap();
        let pages: Vec<&Page> = site.pages.iter().collect();
        let (redirects, errors) = collect(&pages);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(froms(&redirects), ["/2024/05/01/x.html"]);
    }

    #[test]
    fn prev_address_collects_one_redirect_per_page_sorted() {
        let tmp = site_of(&[
            ("content/blog/_dir.toml", "prev_address = \"/:slug/\"\n"),
            ("content/blog/about.md", "---\ntitle: T\n---\na\n"),
            ("content/blog/x.md", "---\ntitle: T\n---\nx\n"),
            ("content/blog/y.md", "---\ntitle: T\n---\ny\n"),
            ("content/about.md", "---\ntitle: T\n---\nt\n"),
        ]);
        let site = crate::site::Site::load(tmp.path()).unwrap();
        let pages: Vec<&Page> = site.pages.iter().collect();
        let (redirects, errors) = collect(&pages);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(froms(&redirects), ["/about/", "/x/", "/y/"]);
    }

    #[test]
    fn a_page_with_no_redirects_gives_an_empty_set() {
        let tmp = site_of(&[("content/a.md", "---\ntitle: T\n---\na\n")]);
        let site = crate::site::Site::load(tmp.path()).unwrap();
        let pages: Vec<&Page> = site.pages.iter().collect();
        let (redirects, errors) = collect(&pages);
        assert!(redirects.is_empty() && errors.is_empty());
        assert_eq!(redirects.capacity(), 0);
    }

    /// A redirect's file is keyed like a page's: built segment by segment, so on Windows both use `\`.
    #[test]
    fn a_redirect_file_has_the_same_key_as_a_page_file_on_every_platform() {
        let tmp = site_of(&[(
            "content/a.md",
            "---\ntitle: T\naliases: [\"/Notes/Deep/x/\"]\n---\na\n",
        )]);
        let site = crate::site::Site::load(tmp.path()).unwrap();
        let pages: Vec<&Page> = site.pages.iter().collect();
        let (redirects, _) = collect(&pages);
        let by_segments: PathBuf = ["Notes", "Deep", "x", "index.html"].iter().collect();
        assert_eq!(redirects[0].file, by_segments);
        assert_eq!(
            redirects[0].file.to_string_lossy(),
            by_segments.to_string_lossy()
        );
    }

    #[test]
    fn aliases_must_be_exact_site_relative_addresses() {
        for good in ["/2019/hello.html", "/posts/hello/", "/a b/"] {
            assert_eq!(check_alias(good), Ok(()), "{good}");
        }
        for remote in ["https://x.com/a", "//x.com/a", "a/b"] {
            let e = check_alias(remote).unwrap_err();
            assert!(e.contains("site-relative"), "{remote}: {e}");
        }
        let e = check_alias("/:year/hello/").unwrap_err();
        assert!(e.contains("prev_address"), "{e}");
        for bad in ["/a?b", "/a#b", "/a/../b/"] {
            assert!(check_alias(bad).is_err(), "{bad}");
        }
    }
}
