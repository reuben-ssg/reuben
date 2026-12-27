//! Redirects: the previous addresses a page is reached from, by `aliases` and `prev_address`.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::path::PathBuf;

use crate::address::Pattern;
use crate::assets::percent_encode;
use crate::error::{Error, ErrorKind};
use crate::html::{escape_attr, escape_text};
use crate::route::route_for_address;
use crate::site::{
    Page, PageKey, PageKeyRef, check_file_names, key_folders, output_key, same_file,
};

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
    /// The other form of the page's own address, which hosts already send to the page: it is checked for clashes
    /// like any redirect, then dropped by `written`, so it gets no rule and no page.
    pub implicit: bool,
}

/// The redirects that are written out, leaving the implicit ones that only took part in the clash checks.
pub(crate) fn written(mut redirects: Vec<Redirect<'_>>) -> Vec<Redirect<'_>> {
    redirects.retain(|r| !r.implicit);
    redirects
}

/// Every page's aliases then its `prev` addresses, except those whose file is the page's own, merged per page and address as
/// written and sorted by `from`; and an error for each file that two pages redirect from. Two spellings of one file,
/// such as `/x` and `/x.html`, are a redirect each, so each gets its rule. The other form of the page's own address
/// is kept as `implicit`, so a clash over it is still an error.
pub(crate) fn collect<'a>(pages: &[&'a Page]) -> (Vec<Redirect<'a>>, Vec<Error>) {
    let mut redirects: Vec<Redirect<'a>> = Vec::new();
    for &page in pages {
        let Some(r) = page.redirects.as_deref() else {
            continue;
        };
        let first = redirects.len();
        let other_form = other_form(&page.route.url);
        let froms = r.aliases.iter().chain(&r.prev).map(|a| &**a);
        for from in froms {
            let file = route_for_address(from).file;
            if same_file(&file, &page.route.file)
                || redirects[first..].iter().any(|p| p.from == from)
            {
                continue;
            }
            // Hosts, and `serve`, already send the other form of a page's address to the page. It is compared as
            // written, since `/a.html` shares a file with `/a` but no host sends it to the page at `/a/`.
            let implicit = other_form.as_deref() == Some(from);
            redirects.push(Redirect {
                from,
                file,
                page,
                implicit,
            });
        }
    }
    redirects.sort_by(|a, b| a.from.cmp(b.from));
    let mut errors = conflicts(&redirects);
    errors.extend(over_other_forms(pages, &redirects));
    (redirects, errors)
}

/// An error for each redirect from another page's other form, such as `/about` for a page at `/about/`, which hosts
/// send to that page. When the page claims the address itself, the clash is already a `RedirectConflict`.
fn over_other_forms(pages: &[&Page], redirects: &[Redirect]) -> Vec<Error> {
    // Only sites with redirects pay for the page lookup.
    if redirects.iter().all(|r| r.implicit) {
        return Vec::new();
    }
    let by_url: HashMap<&str, &Page> = pages.iter().map(|&p| (p.route.url.as_str(), p)).collect();
    let claimed: BTreeSet<&str> = redirects
        .iter()
        .filter(|r| r.implicit)
        .map(|r| r.from)
        .collect();
    redirects
        .iter()
        .filter(|r| !r.implicit && !claimed.contains(r.from))
        .filter_map(|r| {
            let url = other_form(r.from)?;
            let owner = by_url.get(url.as_str())?;
            (!std::ptr::eq(*owner, r.page)).then(|| {
                Error::on_page(
                    r.page.key(),
                    ErrorKind::RedirectOverOtherForm {
                        from: r.from.to_string(),
                        page: owner.key().owned(),
                    },
                )
            })
        })
        .collect()
}

/// The other form of a page's address, `/a/` for `/a` and `/a` for `/a/`; the home page and an address naming its
/// `.html` file have none.
fn other_form(url: &str) -> Option<String> {
    match url.strip_suffix('/') {
        Some("") => None,
        Some(bare) => Some(bare.to_string()),
        None if url.ends_with(".html") => None,
        None => Some(format!("{url}/")),
    }
}

/// One error per output file that more than one page redirects from, on the first page in path order, and one per
/// file that is also a folder another page's redirect builds into.
fn conflicts(redirects: &[Redirect]) -> Vec<Error> {
    let mut by_file: HashMap<Cow<'_, str>, Vec<&Redirect>> = HashMap::new();
    for r in redirects {
        by_file.entry(output_key(&r.file)).or_default().push(r);
    }
    // For each redirect file, the pages whose redirects build inside a folder of that name.
    let mut inside: HashMap<&str, BTreeSet<PageKeyRef<'_>>> = HashMap::new();
    // An implicit redirect writes no file, so it takes no part in folder clashes.
    let written = |group: &Vec<&Redirect>| group.iter().any(|r| !r.implicit);
    for (key, group) in &by_file {
        let names = key_folders(key).filter(|name| by_file.get(*name).is_some_and(written));
        for name in names {
            inside
                .entry(name)
                .or_default()
                .extend(group.iter().filter(|r| !r.implicit).map(|r| r.page.key()));
        }
    }
    inside.retain(|_, pages| !pages.is_empty());
    let mut errors = Vec::new();
    for (key, mut group) in by_file.iter().map(|(k, g)| (k, g.clone())) {
        // Stable, so within a page the written spellings come first, each in `from` order.
        group.sort_by_key(|r| (r.page.key(), r.implicit));
        let first = group[0];
        // Spellings of one file from one page are one redirect page, not a clash.
        let mut others: Vec<PageKey> = group[1..]
            .iter()
            .filter(|r| r.page.key() != first.page.key())
            .map(|r| r.page.key().owned())
            .collect();
        others.dedup();
        if !others.is_empty() {
            errors.push(Error::on_page(
                first.page.key(),
                ErrorKind::RedirectConflict {
                    from: first.from.to_string(),
                    others,
                },
            ));
        }
        if let Some(pages) = inside.get(key.as_ref()) {
            // `inside` has only files that a redirect writes, so there is a written one to name.
            let writer = group.iter().find(|r| !r.implicit).unwrap_or(&first);
            errors.push(Error::on_page(
                writer.page.key(),
                ErrorKind::RedirectFolderConflict {
                    from: writer.from.to_string(),
                    inside: pages.iter().map(|p| p.owned()).collect(),
                },
            ));
        }
    }
    errors.sort_by(|a, b| (&a.path, &a.instance).cmp(&(&b.path, &b.instance)));
    errors
}

/// The most static rules Cloudflare Pages reads from `_redirects`; Netlify reads more, so more is only a warning.
pub(crate) const CLOUDFLARE_RULES: usize = 2000;
// The warning writes it with a thousands comma, as `{},{:03}`.
const _: () = assert!(CLOUDFLARE_RULES >= 1000 && CLOUDFLARE_RULES < 1_000_000);

/// The `_redirects` text and how many rules it holds: `existing` first, byte for byte, with a `\n` added only if it
/// doesn't end with one, then a `<from> <to> 301` rule per redirect in from-address order, each address percent-encoded
/// and prefixed with the base path. The count takes in the site's own rules, the lines starting with `/`.
pub(crate) fn rules_text(
    base_path: &str,
    redirects: &[Redirect],
    existing: Option<&str>,
) -> (String, usize) {
    let base = base_path.trim_end_matches('/');
    let mut sorted: Vec<&Redirect> = redirects.iter().collect();
    sorted.sort_by(|a, b| a.from.cmp(b.from));
    let mut out = String::new();
    let mut count = redirects.len();
    if let Some(text) = existing.filter(|t| !t.is_empty()) {
        out.push_str(text);
        if !text.ends_with('\n') {
            out.push('\n');
        }
        count += text.lines().filter(|l| l.starts_with('/')).count();
    }
    for r in sorted {
        out.push_str(&format!(
            "{base}{} {base}{} 301\n",
            percent_encode(r.from),
            percent_encode(&r.page.route.url)
        ));
    }
    (out, count)
}

/// A redirect page: no layout, a refresh to `href`, the canonical URL, `noindex`, and a link for browsers that ignore
/// the refresh. `href` and `canonical` are encoded already; `title` is the target page's.
pub(crate) fn page_html(title: &str, href: &str, canonical: &str) -> String {
    let title = escape_text(title);
    let href = escape_attr(href);
    let canonical = escape_attr(canonical);
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>{title}</title>\n\
         <meta http-equiv=\"refresh\" content=\"0; url={href}\">\n<link rel=\"canonical\" href=\"{canonical}\">\n\
         <meta name=\"robots\" content=\"noindex\">\n</head>\n<body>\n\
         <p>This page has moved to <a href=\"{href}\">{title}</a>.</p>\n</body>\n</html>\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::prelude::*;
    use std::path::Path;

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

    /// A redirect's file is keyed like the real route of a page with an `address`, whatever the platform's separator.
    #[test]
    fn a_redirect_file_has_the_same_key_as_a_moved_pages_route() {
        let tmp = site_of(&[
            (
                "content/moved.md",
                "---\ntitle: T\naddress: /Notes/Deep/x/\n---\na\n",
            ),
            (
                "content/b.md",
                "---\ntitle: T\naliases: [\"/notes/deep/x/\"]\n---\nb\n",
            ),
        ]);
        let site = crate::site::Site::load(tmp.path()).unwrap();
        let pages: Vec<&Page> = site.pages.iter().collect();
        let (redirects, _) = collect(&pages);
        let moved = pages
            .iter()
            .find(|p| p.rel == Path::new("moved.md"))
            .unwrap();
        assert_eq!(
            output_key(&redirects[0].file),
            output_key(&moved.route.file)
        );
    }

    /// Pages 2 to 11 of one file, each clashing with another page's alias, are named in number order, not as text.
    #[test]
    fn errors_on_numbered_pages_come_in_number_order() {
        let mut files = vec![
            ("data/nums.toml".to_string(), {
                let items: Vec<String> = (1..=11).map(|i| i.to_string()).collect();
                format!("list = [{}]\n", items.join(", "))
            }),
            (
                "content/blog/index.md".to_string(),
                "---\ntitle: T\npaginate:\n  from: data.nums.list\n  size: 1\naliases: [\"/posts/\"]\n---\nl\n"
                    .to_string(),
            ),
        ];
        let others: Vec<String> = (2..=11).map(|n| format!("\"/posts/page/{n}/\"")).collect();
        files.push((
            "content/z.md".to_string(),
            format!("---\ntitle: T\naliases: [{}]\n---\nz\n", others.join(", ")),
        ));
        let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (&**p, &**t)).collect();
        let tmp = site_of(&files);
        let site = crate::site::Site::load(tmp.path()).unwrap();
        let pages: Vec<&Page> = site.pages.iter().collect();
        let (_, errors) = collect(&pages);
        let numbers: Vec<String> = errors
            .iter()
            .map(|e| crate::error::Item::from(&e.instance).to_string())
            .collect();
        let want: Vec<String> = (2..=11).map(|n| format!(" (page {n})")).collect();
        assert_eq!(numbers, want, "{errors:?}");
    }

    #[test]
    fn rule_lines_are_sorted_and_encoded() {
        let tmp = site_of(&[(
            "content/About Us.md",
            "---\ntitle: T\naliases: [\"/caf\u{e9}/\", \"/b/\", \"/a/\"]\n---\na\n",
        )]);
        let site = crate::site::Site::load(tmp.path()).unwrap();
        let pages: Vec<&Page> = site.pages.iter().collect();
        let (mut redirects, errors) = collect(&pages);
        assert!(errors.is_empty(), "{errors:?}");
        redirects.reverse();
        let (text, count) = rules_text("/", &redirects, None);
        assert_eq!(
            text,
            "/a/ /About%20Us/ 301\n/b/ /About%20Us/ 301\n/caf%C3%A9/ /About%20Us/ 301\n"
        );
        assert_eq!(count, 3);
        let (text, count) = rules_text("/repo/", &redirects[..1], Some("/x /y 302\n# note\n/z /w"));
        assert_eq!(
            text,
            "/x /y 302\n# note\n/z /w\n/repo/caf%C3%A9/ /repo/About%20Us/ 301\n"
        );
        assert_eq!(count, 3);
    }

    #[test]
    fn redirect_pages_escape_their_title() {
        let html = page_html("A & <B>", "/a/?x=\"1\"", "/a/");
        assert!(html.contains("<title>A &amp; &lt;B&gt;</title>"), "{html}");
        assert!(html.contains("url=/a/?x=&quot;1&quot;\""), "{html}");
        assert!(
            html.starts_with("<!doctype html>\n<html lang=\"en\">\n"),
            "{html}"
        );
        assert!(html.ends_with("</html>\n"), "{html}");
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
