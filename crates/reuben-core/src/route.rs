//! Where each page is written and the URL it's served at.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// Site-relative URL, always starting with `/`.
    pub url: String,
    /// Output file, relative to the output directory.
    pub file: PathBuf,
}

/// Routes a page from its path relative to `content/`. With `trailing_slash`, pages get `/a/b/` served from
/// `a/b/index.html`; without, `/a/b` served from `a/b.html`. The home page is always `/` and `404.md` always `/404.html`.
pub fn route_for_page(rel: &Path, trailing_slash: bool) -> Route {
    let mut parts: Vec<String> = rel
        .with_extension("")
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();

    if parts == ["404"] {
        return Route {
            url: "/404.html".into(),
            file: "404.html".into(),
        };
    }
    if parts.last().is_some_and(|p| p == "index") {
        parts.pop();
    }
    if parts.is_empty() {
        return Route {
            url: "/".into(),
            file: "index.html".into(),
        };
    }

    if trailing_slash {
        let mut file: PathBuf = parts.iter().collect();
        file.push("index.html");
        Route {
            url: format!("/{}/", parts.join("/")),
            file,
        }
    } else {
        let mut file: PathBuf = parts.iter().collect();
        file.set_file_name(format!("{}.html", parts[parts.len() - 1]));
        Route {
            url: format!("/{}", parts.join("/")),
            file,
        }
    }
}

/// Routes a page from an `address`, which starts with `/`. An address ending in `/` is a directory's `index.html`,
/// one ending in `.html` is that file, and any other is served as written from `<address>.html`.
pub fn route_for_address(address: &str) -> Route {
    // Built one segment at a time, so the file has the platform's separators like every other route's.
    let mut file: PathBuf = address.split('/').filter(|s| !s.is_empty()).collect();
    if address.ends_with('/') || file.as_os_str().is_empty() {
        file.push("index.html");
    } else if !address.ends_with(".html") {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        file.set_file_name(format!("{name}.html"));
    }
    Route {
        url: address.to_string(),
        file,
    }
}

/// Routes a template from its path relative to `content/` or `static/`. `.html` follows the page rules and every
/// other extension keeps its path.
pub fn route_for_template(rel: &Path, trailing_slash: bool) -> Route {
    if rel.extension().is_some_and(|e| e == "html") {
        return route_for_page(rel, trailing_slash);
    }
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    Route {
        url: format!("/{}", parts.join("/")),
        file: rel.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn an_address_route_is_built_segment_by_segment() {
        assert_eq!(
            route_for_address("/a/b/").file,
            Path::new("a").join("b").join("index.html")
        );
        assert_eq!(
            route_for_address("/a/b").file,
            Path::new("a").join("b.html")
        );
        assert_eq!(
            route_for_address("/a/b.html").file,
            Path::new("a").join("b.html")
        );
    }

    #[test]
    fn template_routes() {
        let route = |p: &str| route_for_template(Path::new(p), true);
        let bare = |p: &str| route_for_template(Path::new(p), false);
        let r = |url: &str, file: &str| Route {
            url: url.into(),
            file: file.into(),
        };
        assert_eq!(route("about.html"), r("/about/", "about/index.html"));
        assert_eq!(route("index.html"), r("/", "index.html"));
        assert_eq!(route("a/index.html"), r("/a/", "a/index.html"));
        assert_eq!(route("feed.xml"), r("/feed.xml", "feed.xml"));
        assert_eq!(route("a/b/s.json"), r("/a/b/s.json", "a/b/s.json"));
        assert_eq!(bare("about.html"), r("/about", "about.html"));
        assert_eq!(bare("feed.xml"), r("/feed.xml", "feed.xml"));
    }

    #[test]
    fn no_slash_routes() {
        let route = |p: &str| route_for_page(Path::new(p), false);
        let r = |url: &str, file: &str| Route {
            url: url.into(),
            file: file.into(),
        };
        assert_eq!(route("blog/hello.md"), r("/blog/hello", "blog/hello.html"));
        assert_eq!(route("blog/index.md"), r("/blog", "blog.html"));
        assert_eq!(route("index.md"), r("/", "index.html"));
        assert_eq!(route("404.md"), r("/404.html", "404.html"));
        assert_eq!(route("About Us.md"), r("/About Us", "About Us.html"));
    }

    #[test]
    fn address_forms() {
        let r = |url: &str, file: &str| Route {
            url: url.into(),
            file: file.into(),
        };
        assert_eq!(route_for_address("/a/b/"), r("/a/b/", "a/b/index.html"));
        assert_eq!(
            route_for_address("/2019/hello.html"),
            r("/2019/hello.html", "2019/hello.html")
        );
        assert_eq!(route_for_address("/a/b"), r("/a/b", "a/b.html"));
        assert_eq!(route_for_address("/"), r("/", "index.html"));
    }

    #[test]
    fn routes() {
        assert_eq!(
            route_for_page(Path::new("index.md"), true),
            Route {
                url: "/".into(),
                file: "index.html".into()
            }
        );
        assert_eq!(
            route_for_page(Path::new("a/b.md"), true),
            Route {
                url: "/a/b/".into(),
                file: "a/b/index.html".into()
            }
        );
        assert_eq!(
            route_for_page(Path::new("a/index.md"), true),
            Route {
                url: "/a/".into(),
                file: "a/index.html".into()
            }
        );
        assert_eq!(
            route_for_page(Path::new("404.md"), true),
            Route {
                url: "/404.html".into(),
                file: "404.html".into()
            }
        );
    }
}
