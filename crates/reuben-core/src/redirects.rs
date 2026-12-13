//! Redirects: the previous addresses a page is reached from, by `aliases` and `prev_address`.

use crate::address::Pattern;
use crate::route::route_for_address;
use crate::site::check_file_names;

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

#[cfg(test)]
mod tests {
    use super::*;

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
