//! Pure request logic for the dev server: routing onto `Output` keys, MIME types and live-reload injection.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::output::OutputFile;

pub const LIVE_SCRIPT_PATH: &str = "/__reuben/live.js";
pub const LIVE_EVENTS_PATH: &str = "/__reuben/live";
const LIVE_SCRIPT_TAG: &str = "<script src=\"/__reuben/live.js\"></script>";

/// Each tab decides from the `change` event whether it reloads, swaps its stylesheets, or does nothing.
///
/// A changed asset reloads the tab when the document references it through one of these attributes:
/// `src` on any element, each URL of `srcset`, `poster`, `data` on `<object>`, `href` and `xlink:href` on SVG `<use>`
/// and `<image>`, and `href` on a `<link>` whose `rel` renders (`icon`, `apple-touch-icon`, `mask-icon`, `manifest`,
/// `preload`, `modulepreload`).
/// Assets that a stylesheet references through CSS `url()`, and ES-module imports, are not covered.
pub const LIVE_SCRIPT: &str = r#"(function () {
  function norm(p) { try { p = decodeURI(p); } catch (e) {} return p.replace(/\/index\.html$/, '/').replace(/\.html$/, '').replace(/(.)\/$/, '$1'); }
  var tag = document.currentScript, also = tag && tag.getAttribute('data-page');
  also = also && norm(also);
  function local(u) {
    try {
      u = new URL(u, location.href);
      return u.origin === location.origin ? norm(u.pathname) : null;
    } catch (e) { return null; }
  }
  var here = norm(location.pathname);
  var RENDERED = ['icon', 'apple-touch-icon', 'mask-icon', 'manifest', 'preload', 'modulepreload'];
  function renders(link) {
    var rels = (link.getAttribute('rel') || '').toLowerCase().split(/\s+/);
    for (var i = 0; i < rels.length; i++) { if (RENDERED.indexOf(rels[i]) >= 0) { return true; } }
    return false;
  }
  function urls(el) {
    var out = [], name = el.localName, i, parts, bits;
    function add(v) { if (v) { out.push(v); } }
    add(el.getAttribute('src'));
    add(el.getAttribute('poster'));
    if (name === 'object') { add(el.getAttribute('data')); }
    if (name === 'use' || name === 'image') { add(el.getAttribute('href')); add(el.getAttribute('xlink:href')); }
    if (name === 'link' && renders(el)) { add(el.getAttribute('href')); }
    parts = (el.getAttribute('srcset') || '').split(',');
    for (i = 0; i < parts.length; i++) {
      bits = parts[i].replace(/^\s+/, '').split(/\s+/);
      add(bits[0]);
    }
    return out;
  }
  function swap(link) {
    try {
      var u = new URL(link.getAttribute('href'), location.href);
      u.searchParams.set('__reuben', Date.now());
      var copy = link.cloneNode();
      copy.setAttribute('href', u.href);
      var drop = function () { if (link.parentNode) { link.parentNode.removeChild(link); } };
      copy.addEventListener('load', drop);
      copy.addEventListener('error', drop);
      link.parentNode.insertBefore(copy, link.nextSibling);
    } catch (e) {}
  }
  new EventSource('/__reuben/live').addEventListener('change', function (e) {
    var c = JSON.parse(e.data);
    function has(list, p) { return p !== null && list.indexOf(p) >= 0; }
    if (has(c.pages, here) || has(c.removed, here) || has(c.pages, also)) { location.reload(); return; }
    var used = document.querySelectorAll('[src],[srcset],[poster],object[data],link[href],use,image');
    for (var i = 0; i < used.length; i++) {
      var found = urls(used[i]);
      for (var k = 0; k < found.length; k++) {
        if (has(c.assets, local(found[k]))) { location.reload(); return; }
      }
    }
    var links = document.querySelectorAll('link[rel~="stylesheet"][href]');
    for (var j = 0; j < links.length; j++) {
      var p = local(links[j].getAttribute('href'));
      if (has(c.styles, p) || has(c.assets, p)) { swap(links[j]); }
    }
  });
})();
"#;

/// Where a request path lands.
#[derive(Debug, PartialEq, Eq)]
pub enum Route {
    /// Serve the output entry with this key.
    File(PathBuf),
    /// Send a 301 to this path (the other form of a page's URL: with or without its trailing slash).
    Redirect(String),
    NotFound,
    /// The path tried to escape the output or was malformed.
    Rejected,
}

/// Maps a URL path (no query or fragment) onto a key of `files`. Never touches the filesystem.
pub fn route(path: &str, files: &BTreeMap<PathBuf, OutputFile>) -> Route {
    let Some(rest) = path.strip_prefix('/') else {
        return Route::Rejected;
    };
    let Some(decoded) = percent_decode(rest) else {
        return Route::Rejected;
    };
    let mut key = PathBuf::new();
    for seg in decoded.split('/') {
        if seg == ".." || seg.contains(['\0', '\\']) {
            return Route::Rejected;
        }
        if !seg.is_empty() && seg != "." {
            key.push(seg);
        }
    }
    let index = key.join("index.html");
    let mut page = key.clone().into_os_string();
    page.push(".html");
    let page = PathBuf::from(page);
    if key.as_os_str().is_empty() {
        return found(index, files);
    }
    if path.ends_with('/') {
        if files.contains_key(&index) {
            return Route::File(index);
        }
        if files.contains_key(&page) {
            return Route::Redirect(url(&key, false));
        }
        return Route::NotFound;
    }
    if files.contains_key(&key) {
        return Route::File(key);
    }
    if files.contains_key(&page) {
        return Route::File(page);
    }
    if files.contains_key(&index) {
        return Route::Redirect(url(&key, true));
    }
    Route::NotFound
}

/// `/seg/seg`, with a trailing slash when `directory`, built from the routed key so a request like `//docs` can't
/// become the protocol-relative `//docs/`.
fn url(key: &Path, directory: bool) -> String {
    let mut url = String::new();
    for seg in key.components() {
        url.push('/');
        for b in seg.as_os_str().to_string_lossy().bytes() {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                url.push(char::from(b));
            } else {
                url.push_str(&format!("%{b:02X}"));
            }
        }
    }
    if directory {
        url.push('/');
    }
    url
}

fn found(key: PathBuf, files: &BTreeMap<PathBuf, OutputFile>) -> Route {
    if files.contains_key(&key) {
        Route::File(key)
    } else {
        Route::NotFound
    }
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            let hex = std::str::from_utf8(hex).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The `Content-Type` for an output file, from its extension.
pub fn content_type(key: &Path) -> &'static str {
    let ext = key
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("xml") => "application/xml; charset=utf-8",
        Some("svg") => "image/svg+xml; charset=utf-8",
        Some("txt") => "text/plain; charset=utf-8",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// Adds the live-reload script before the last `</body>`, or at the end when there is none.
/// `page` is the URL of the output page this response really is, when that differs from the requested URL.
pub fn inject_live_script(html: &[u8], page: Option<&str>) -> Vec<u8> {
    const CLOSE: &[u8] = b"</body>";
    let at = html
        .windows(CLOSE.len())
        .rposition(|w| w.eq_ignore_ascii_case(CLOSE))
        .unwrap_or(html.len());
    let tag = match page {
        Some(url) => format!("<script src=\"{LIVE_SCRIPT_PATH}\" data-page=\"{url}\"></script>"),
        None => LIVE_SCRIPT_TAG.to_string(),
    };
    let mut out = Vec::with_capacity(html.len() + tag.len());
    out.extend_from_slice(&html[..at]);
    out.extend_from_slice(tag.as_bytes());
    out.extend_from_slice(&html[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(keys: &[&str]) -> BTreeMap<PathBuf, OutputFile> {
        keys.iter()
            .map(|k| {
                (
                    PathBuf::from(k),
                    OutputFile::Bytes(std::sync::Arc::default()),
                )
            })
            .collect()
    }

    #[test]
    fn route_mapping() {
        let f = files(&["index.html", "a/index.html", "x.css", "b.txt"]);
        assert_eq!(route("/", &f), Route::File("index.html".into()));
        assert_eq!(route("/a/", &f), Route::File("a/index.html".into()));
        assert_eq!(route("/a", &f), Route::Redirect("/a/".into()));
        assert_eq!(route("/x.css", &f), Route::File("x.css".into()));
        assert_eq!(route("/b.txt", &f), Route::File("b.txt".into()));
        assert_eq!(route("/nope", &f), Route::NotFound);
        assert_eq!(route("/nope/", &f), Route::NotFound);
    }

    #[test]
    fn route_serves_html_without_the_extension() {
        let f = files(&["blog/hello.html", "docs/index.html"]);
        assert_eq!(
            route("/blog/hello", &f),
            Route::File("blog/hello.html".into())
        );
        assert_eq!(
            route("/blog/hello.html", &f),
            Route::File("blog/hello.html".into())
        );
        assert_eq!(route("/docs", &f), Route::Redirect("/docs/".into()));
        assert_eq!(
            route("/blog/hello/", &f),
            Route::Redirect("/blog/hello".into())
        );
        assert_eq!(
            route("//blog/hello/", &f),
            Route::Redirect("/blog/hello".into())
        );
        assert_eq!(route("/docs/", &f), Route::File("docs/index.html".into()));
        assert_eq!(route("/nope/", &f), Route::NotFound);
    }

    #[test]
    fn live_script_norm_matches_url_of() {
        assert!(LIVE_SCRIPT.contains(
            r"return p.replace(/\/index\.html$/, '/').replace(/\.html$/, '').replace(/(.)\/$/, '$1');"
        ));
    }

    #[test]
    fn redirect_is_built_from_the_key() {
        let f = files(&["a/index.html", "my dir/index.html"]);
        assert_eq!(route("//a", &f), Route::Redirect("/a/".into()));
        assert_eq!(route("/a//", &f), Route::File("a/index.html".into()));
        assert_eq!(route("/./a", &f), Route::Redirect("/a/".into()));
        assert_eq!(route("/my%20dir", &f), Route::Redirect("/my%20dir/".into()));
    }

    #[test]
    fn double_encoded_traversal_just_misses() {
        let f = files(&["index.html", "secret"]);
        assert_eq!(route("/%252e%252e/secret", &f), Route::NotFound);
        assert_eq!(route("/%252e%252e", &f), Route::NotFound);
    }

    #[test]
    fn route_rejects_traversal() {
        let f = files(&["index.html", "a/index.html"]);
        for p in [
            "/../etc/passwd",
            "/%2e%2e/secret",
            "/a/%2E%2E/b",
            "/a%00b",
            "/a%5Cb",
            "/a%5cb",
            "/%2e%2E/x",
            "/a/%2e%2e",
            "/%zz",
            "/%ff",
        ] {
            assert_eq!(route(p, &f), Route::Rejected, "{p}");
        }
    }

    #[test]
    fn inject_live_script() {
        let out = super::inject_live_script(b"<html><body>x</body></html>", None);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("<html><body>x{LIVE_SCRIPT_TAG}</body></html>")
        );
        let out = super::inject_live_script(b"<p>x</p>", None);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("<p>x</p>{LIVE_SCRIPT_TAG}")
        );
        let out = super::inject_live_script(b"<p>x</p>", Some("/404.html"));
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "<p>x</p><script src=\"/__reuben/live.js\" data-page=\"/404.html\"></script>"
        );
    }

    #[test]
    fn content_types() {
        assert_eq!(content_type(Path::new("a.css")), "text/css; charset=utf-8");
        assert_eq!(content_type(Path::new("a.woff2")), "font/woff2");
        assert_eq!(content_type(Path::new("a.bin")), "application/octet-stream");
    }
}
