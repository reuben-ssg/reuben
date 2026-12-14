//! End-to-end tests for the in-memory dev server, over raw TCP.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use assert_fs::prelude::*;
use reuben_core::ErrorKind;
use reuben_core::output::{Output, OutputFile};
use reuben_core::serve::{DevServer, LiveReload};
use reuben_core::site::{RenderOptions, Site};

fn output(files: &[(&str, &str)]) -> Output {
    let mut out = Output::default();
    for (k, v) in files {
        out.files
            .insert((*k).into(), OutputFile::Bytes(v.as_bytes().into()));
    }
    out
}

fn get(addr: SocketAddr, method: &str, path: &str) -> (u16, String, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, head.to_ascii_lowercase(), body.to_string())
}

fn site() -> Output {
    output(&[
        ("index.html", "<html><body>home</body></html>"),
        ("a/index.html", "<p>a</p>"),
        ("style.css", "p{color:red}"),
        ("404.html", "<body>gone</body>"),
    ])
}

#[test]
fn serves_pages_assets_and_404() {
    let server = DevServer::start("127.0.0.1:0", site(), LiveReload::On).unwrap();
    let addr = server.local_addr();

    let (status, head, body) = get(addr, "GET", "/");
    assert_eq!(status, 200);
    assert!(head.contains("content-type: text/html; charset=utf-8"));
    assert!(body.contains("home<script src=\"/__reuben/live.js\"></script></body>"));

    let (status, head, body) = get(addr, "GET", "/style.css?v=1");
    assert_eq!(status, 200);
    assert!(head.contains("content-type: text/css"));
    assert_eq!(body, "p{color:red}");

    let (status, _, body) = get(addr, "GET", "/missing");
    assert_eq!(status, 404);
    assert!(body.contains("gone"));

    let (status, head, _) = get(addr, "GET", "/a?x=1");
    assert_eq!(status, 301);
    assert!(head.contains("location: /a/?x=1"));

    let (status, head, _) = get(addr, "GET", "//a");
    assert_eq!(status, 301);
    assert!(head.contains("location: /a/\r\n"), "{head}");

    let (status, _, body) = get(addr, "HEAD", "/");
    assert_eq!(status, 200);
    assert!(body.is_empty());

    let (status, _, body) = get(addr, "GET", "/__reuben/live.js");
    assert_eq!(status, 200);
    assert!(body.contains("EventSource"));

    let (status, _, _) = get(addr, "POST", "/");
    assert_eq!(status, 405);
}

#[test]
fn copy_entries_are_read_at_request_time() {
    let tmp = assert_fs::TempDir::new().unwrap();
    let src = tmp.path().join("f.css");
    std::fs::write(&src, "one").unwrap();
    let mut out = Output::default();
    out.files
        .insert("f.css".into(), OutputFile::Copy(src.clone()));
    let server = DevServer::start("127.0.0.1:0", out, LiveReload::On).unwrap();
    assert_eq!(get(server.local_addr(), "GET", "/f.css").2, "one");
    std::fs::write(&src, "two").unwrap();
    assert_eq!(get(server.local_addr(), "GET", "/f.css").2, "two");
}

#[test]
fn traversal_is_404() {
    let server = DevServer::start("127.0.0.1:0", Output::default(), LiveReload::On).unwrap();
    let (status, _, body) = get(server.local_addr(), "GET", "/../Cargo.toml");
    assert_eq!(status, 404);
    assert!(!body.contains("[package]"));
}

fn read_until(s: &mut TcpStream, needle: &str, within: Duration) -> String {
    s.set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let deadline = Instant::now() + within;
    let mut acc = String::new();
    let mut buf = [0u8; 1024];
    while Instant::now() < deadline && !acc.contains(needle) {
        if let Ok(n) = s.read(&mut buf) {
            if n == 0 {
                break;
            }
            acc.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
    }
    acc
}

#[test]
fn no_reload_injects_nothing_and_serves_no_stream() {
    let server = DevServer::start(
        "127.0.0.1:0",
        output(&[("index.html", "<body>x</body>")]),
        LiveReload::Off,
    )
    .unwrap();
    let addr = server.local_addr();
    assert_eq!(get(addr, "GET", "/").2, "<body>x</body>");
    assert_eq!(get(addr, "GET", "/__reuben/live.js").0, 404);
    assert_eq!(get(addr, "GET", "/__reuben/live").0, 404);

    server.replace(output(&[("index.html", "<body>y</body>")]));
    assert_eq!(get(addr, "GET", "/").2, "<body>y</body>");
}

#[test]
fn replace_sends_the_changes() {
    let server = DevServer::start(
        "127.0.0.1:0",
        output(&[
            ("index.html", "old"),
            ("a/index.html", "same"),
            ("s.css", "x"),
        ]),
        LiveReload::On,
    )
    .unwrap();
    let addr = server.local_addr();
    let mut sse = TcpStream::connect(addr).unwrap();
    write!(sse, "GET /__reuben/live HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    let head = read_until(&mut sse, "\r\n\r\n", Duration::from_secs(2));
    assert!(head.contains("text/event-stream"), "{head}");

    server.replace(output(&[
        ("index.html", "new"),
        ("a/index.html", "same"),
        ("s.css", "y"),
    ]));
    let want = "event: change\ndata: {\"pages\":[\"/\"],\"removed\":[],\"styles\":[\"/s.css\"],\"assets\":[]}\n\n";
    let got = read_until(&mut sse, "\"assets\":[]}", Duration::from_secs(2));
    assert!(got.contains(want), "{got}");
    assert!(get(addr, "GET", "/").2.starts_with("new"));
}

#[test]
fn an_unchanged_rebuild_sends_nothing() {
    let files = [("index.html", "same"), ("s.css", "x")];
    let server = DevServer::start("127.0.0.1:0", output(&files), LiveReload::On).unwrap();
    let mut sse = TcpStream::connect(server.local_addr()).unwrap();
    write!(sse, "GET /__reuben/live HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    read_until(&mut sse, "\r\n\r\n", Duration::from_secs(2));
    server.replace(output(&files));
    let got = read_until(&mut sse, "event:", Duration::from_millis(500));
    assert!(!got.contains("event:"), "{got}");
}

#[test]
fn the_404_fallback_names_itself() {
    let server = DevServer::start("127.0.0.1:0", site(), LiveReload::On).unwrap();
    let (status, _, body) = get(server.local_addr(), "GET", "/missing");
    assert_eq!(status, 404);
    assert!(body.contains("data-page=\"/404.html\""), "{body}");
}

#[test]
fn notify_error_keeps_output_and_does_not_reload() {
    let server = DevServer::start(
        "127.0.0.1:0",
        output(&[("index.html", "kept")]),
        LiveReload::On,
    )
    .unwrap();
    let addr = server.local_addr();
    let mut sse = TcpStream::connect(addr).unwrap();
    write!(sse, "GET /__reuben/live HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    read_until(&mut sse, "\r\n\r\n", Duration::from_secs(2));
    server.notify_error();
    let got = read_until(&mut sse, "event:", Duration::from_millis(500));
    assert!(!got.contains("event:"));
    assert!(get(addr, "GET", "/").2.starts_with("kept"));
}

#[test]
fn drop_closes_streams_and_port() {
    let server = DevServer::start("127.0.0.1:0", Output::default(), LiveReload::On).unwrap();
    let addr = server.local_addr();
    let mut sse = TcpStream::connect(addr).unwrap();
    write!(sse, "GET /__reuben/live HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    read_until(&mut sse, "\r\n\r\n", Duration::from_secs(2));
    let started = Instant::now();
    drop(server);
    // The client keeps its keep-alive connection open, so the only way to see the end is the chunked terminator.
    // With no chunk sent yet, the terminator follows the header's blank line, which the first read consumed.
    let tail = read_until(&mut sse, "0\r\n\r\n", Duration::from_secs(2));
    assert!(
        tail == "0\r\n\r\n" || tail.ends_with("\r\n0\r\n\r\n"),
        "stream not terminated: {tail:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    // The listener closes on the server's own thread, a moment after `drop` returns.
    let deadline = Instant::now() + Duration::from_secs(2);
    while TcpStream::connect(addr).is_ok() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        TcpStream::connect(addr).is_err(),
        "port still open after 2 s"
    );
}

#[test]
fn reserved_prefix_is_a_render_error() {
    let tmp = assert_fs::TempDir::new().unwrap();
    tmp.child("content/index.md").write_str("hi\n").unwrap();
    tmp.child("static/__reuben/x.txt").write_str("x").unwrap();
    let site = Site::load(tmp.path()).unwrap();
    let errs = site
        .render(&RenderOptions {
            drafts: false,
            jobs: None,
        })
        .unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.path.ends_with("static/__reuben/x.txt")
                && matches!(e.kind, ErrorKind::ReservedOutputPath(_))),
        "{errs:?}"
    );
}

#[test]
fn reserved_prefix_is_an_error_in_any_case() {
    // On macOS and Windows `__Reuben/` is the dev server's `__reuben/` folder.
    let tmp = assert_fs::TempDir::new().unwrap();
    tmp.child("content/index.md")
        .write_str("---\ntitle: Home\n---\nhi\n")
        .unwrap();
    tmp.child("content/a.md")
        .write_str("---\ntitle: A\naddress: /__Reuben/x/\n---\na\n")
        .unwrap();
    tmp.child("static/__REUBEN/y.txt").write_str("y").unwrap();
    let site = Site::load(tmp.path()).unwrap();
    let errs = site
        .render(&RenderOptions {
            drafts: false,
            jobs: None,
        })
        .unwrap_err();
    for source in ["content/a.md", "static/__REUBEN/y.txt"] {
        assert!(
            errs.iter()
                .any(|e| e.path.ends_with(source)
                    && matches!(e.kind, ErrorKind::ReservedOutputPath(_))),
            "{source}: {errs:?}"
        );
    }
}

#[test]
fn serve_rebuild_sees_an_edited_include() {
    let tmp = assert_fs::TempDir::new().unwrap();
    tmp.child("includes/note.md").write_str("first\n").unwrap();
    tmp.child("content/index.md")
        .write_str("---\ntitle: Home\n---\n{{ include(\"note.md\") }}\n")
        .unwrap();
    let home = || {
        let site = Site::load(tmp.path()).unwrap();
        let (out, _) = site
            .render(&RenderOptions {
                drafts: false,
                jobs: None,
            })
            .unwrap();
        match out.files.get(std::path::Path::new("index.html")) {
            Some(OutputFile::Bytes(b)) => String::from_utf8(b.to_vec()).unwrap(),
            other => panic!("{other:?}"),
        }
    };
    assert!(home().contains("first"));
    tmp.child("includes/note.md").write_str("second\n").unwrap();
    let html = home();
    assert!(html.contains("second") && !html.contains("first"), "{html}");
}

#[test]
fn no_slash_page_redirects_the_slash_form_keeping_the_query() {
    let server = DevServer::start(
        "127.0.0.1:0",
        output(&[("blog/hello.html", "<p>hi</p>"), ("evil.html", "x")]),
        LiveReload::On,
    )
    .unwrap();
    let addr = server.local_addr();
    let (status, head, _) = get(addr, "GET", "/blog/hello/?q=1");
    assert_eq!(status, 301);
    assert!(head.contains("location: /blog/hello?q=1\r\n"), "{head}");
    assert_eq!(get(addr, "GET", "/blog/hello").0, 200);

    let (_, head, _) = get(addr, "GET", "//evil.html/");
    assert!(!head.contains("location: //"), "{head}");
    let (status, head, _) = get(addr, "GET", "//blog/hello/");
    assert_eq!(status, 301);
    assert!(head.contains("location: /blog/hello\r\n"), "{head}");
}
