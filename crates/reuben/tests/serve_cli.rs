//! End-to-end tests for `reuben serve`: spawn the binary, talk HTTP to it, change files under it.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use assert_fs::TempDir;
use assert_fs::prelude::*;

/// A running `reuben serve` that is killed and reaped when dropped.
struct Serve {
    child: Child,
    port: u16,
    stderr: Arc<Mutex<String>>,
    stdout: Receiver<String>,
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn drain<R: Read + Send + 'static>(r: R, on_line: impl Fn(String) + Send + 'static) {
    thread::spawn(move || {
        for line in BufReader::new(r).lines().map_while(Result::ok) {
            on_line(line);
        }
    });
}

fn spawn(root: &Path, extra: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_reuben"))
        .args(["serve", "--port", "0", "--root"])
        .arg(root)
        .args(extra)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn start(root: &Path) -> Serve {
    start_with(root, &[])
}

fn start_with(root: &Path, extra: &[&str]) -> Serve {
    let mut child = spawn(root, extra);
    let stderr = Arc::new(Mutex::new(String::new()));
    let sink = Arc::clone(&stderr);
    drain(child.stderr.take().unwrap(), move |l| {
        let mut s = sink.lock().unwrap();
        s.push_str(&l);
        s.push('\n');
    });
    let (tx, stdout) = mpsc::channel();
    drain(child.stdout.take().unwrap(), move |l| {
        let _ = tx.send(l);
    });
    let mut serve = Serve {
        child,
        port: 0,
        stderr,
        stdout,
    };
    let line = serve
        .stdout
        .recv_timeout(Duration::from_secs(60))
        .expect("serve printed nothing");
    let port = line
        .strip_prefix("Serving at http://127.0.0.1:")
        .unwrap_or_else(|| panic!("unexpected first line: {line}"));
    serve.port = port.parse().unwrap();
    serve
}

fn get(port: u16, path: &str) -> Option<(u16, String)> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut raw = String::new();
    s.read_to_string(&mut raw).ok()?;
    let status = raw.split(' ').nth(1)?.parse().ok()?;
    let body = raw.split_once("\r\n\r\n")?.1.to_string();
    Some((status, body))
}

fn wait_until(timeout: Duration, mut ok: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        if ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
    ok()
}

fn page(body: &str) -> String {
    format!("---\ntitle: T\n---\n{body}\n")
}

const BROKEN: &str = "{{ nope( }}";

fn site(body: &str) -> TempDir {
    let tmp = TempDir::new().unwrap();
    tmp.child("content/index.md")
        .write_str(&page(body))
        .unwrap();
    tmp
}

fn body_contains(port: u16, needle: &str) -> bool {
    get(port, "/").is_some_and(|(_, b)| b.contains(needle))
}

#[test]
fn serve_rebuilds_on_change() {
    let tmp = site("Hello\n");
    let serve = start(tmp.path());
    assert!(body_contains(serve.port, "Hello"));
    // Editors save by writing a temp file and renaming it over the original.
    tmp.child("content/.index.md.tmp")
        .write_str(&page("Goodbye"))
        .unwrap();
    std::fs::rename(
        tmp.path().join("content/.index.md.tmp"),
        tmp.path().join("content/index.md"),
    )
    .unwrap();
    assert!(
        wait_until(Duration::from_secs(20), || body_contains(
            serve.port, "Goodbye"
        )),
        "stderr: {}",
        serve.stderr.lock().unwrap()
    );
    let line = serve
        .stdout
        .recv_timeout(Duration::from_secs(5))
        .expect("rebuild line");
    assert!(
        line.starts_with("Rebuilt ") && line.contains(" page"),
        "{line}"
    );
}

#[test]
fn serve_rebuild_renders_only_the_edited_page() {
    let tmp = site("Home\n");
    tmp.child("content/other.md")
        .write_str(&page("Other"))
        .unwrap();
    // A site saved moments before `serve` starts may change while the first render reads it, so the first edit
    // would render every page again. Dated back, it's a site that was already there.
    settle(tmp.path());
    let serve = start(tmp.path());
    tmp.child("content/other.md")
        .write_str(&page("Other, edited"))
        .unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    let line = loop {
        let left = end
            .checked_duration_since(Instant::now())
            .expect("a rebuild line");
        match serve.stdout.recv_timeout(left) {
            Ok(line) if line.starts_with("Rebuilt ") => break line,
            Ok(_) => {}
            Err(_) => panic!("no rebuild line; stderr: {}", serve_stderr(&serve)),
        }
    };
    assert!(line.starts_with("Rebuilt 1 of 2 pages in "), "{line}");
    assert!(wait_until(Duration::from_secs(5), || get(
        serve.port, "/other/"
    )
    .is_some_and(|(_, b)| b.contains("Other, edited"))));
}

fn serve_stderr(serve: &Serve) -> String {
    serve.stderr.lock().unwrap().clone()
}

/// Waits for the next `Rebuilt` line, so the rebuild that saw the last write, and its watch update, are done.
fn wait_rebuilt(serve: &Serve) {
    let end = Instant::now() + Duration::from_secs(20);
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        match serve.stdout.recv_timeout(left) {
            Ok(line) if line.starts_with("Rebuilt ") => return,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    panic!("no rebuild line; stderr: {}", serve_stderr(serve));
}

#[test]
fn serve_accepts_jobs() {
    let tmp = site("Hello\n");
    let serve = start_with(tmp.path(), &["--jobs", "2"]);
    assert!(body_contains(serve.port, "Hello"));
}

fn stderr_contains(serve: &Serve, needle: &str) -> bool {
    serve.stderr.lock().unwrap().contains(needle)
}

#[test]
fn serve_watches_a_new_data_dir() {
    let tmp =
        site("T={{ site.title }} D={{ if data.contains(\"x\") { data.x.v } else { \"none\" } }}");
    let serve = start(tmp.path());
    assert!(
        body_contains(serve.port, "D=none"),
        "{}",
        serve_stderr(&serve)
    );
    // `data/` did not exist at startup. Nothing but the data file changes.
    tmp.child("data/x.json")
        .write_str("{\"v\": \"alpha\"}")
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(20), || body_contains(
            serve.port, "D=alpha"
        )),
        "{}",
        serve_stderr(&serve)
    );
    wait_rebuilt(&serve);
    tmp.child("data/x.json")
        .write_str("{\"v\": \"beta\"}")
        .unwrap();
    assert!(wait_until(Duration::from_secs(20), || body_contains(
        serve.port, "D=beta"
    )));
}

#[test]
fn serve_watches_reuben_toml() {
    let tmp = site("T={{ site.title }}");
    let serve = start(tmp.path());
    tmp.child("reuben.toml")
        .write_str("title = \"Configured\"\n")
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(20), || body_contains(
            serve.port,
            "T=Configured"
        )),
        "{}",
        serve_stderr(&serve)
    );
}

#[test]
fn serve_recovers_from_a_broken_include() {
    let tmp = site("T={{ site.title }}");
    tmp.child("reuben.toml")
        .write_str("include = [\"conf2/*.toml\"]\n")
        .unwrap();
    tmp.child("conf2").create_dir_all().unwrap();
    let serve = start(tmp.path());
    tmp.child("conf2/a.toml").write_str("title = \n").unwrap();
    assert!(
        wait_until(Duration::from_secs(20), || stderr_contains(
            &serve, "error:"
        )),
        "broken include was not noticed"
    );
    tmp.child("conf2/a.toml")
        .write_str("title = \"Included\"\n")
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(20), || body_contains(
            serve.port,
            "T=Included"
        )),
        "{}",
        serve_stderr(&serve)
    );
}

#[test]
fn serve_notices_an_include_dir_created_later() {
    let tmp = site("T={{ site.title }}");
    tmp.child("reuben.toml")
        .write_str("include = [\"conf3/*.toml\"]\n")
        .unwrap();
    let serve = start(tmp.path());
    tmp.child("conf3/a.toml")
        .write_str("title = \"Three\"\n")
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(20), || body_contains(
            serve.port, "T=Three"
        )),
        "{}",
        serve_stderr(&serve)
    );
    wait_rebuilt(&serve);
    tmp.child("conf3/a.toml")
        .write_str("title = \"Four\"\n")
        .unwrap();
    assert!(wait_until(Duration::from_secs(20), || body_contains(
        serve.port, "T=Four"
    )));
}

#[test]
fn serve_rebuilds_when_an_included_file_changes() {
    let tmp = site("M={{ site.params.menu.name }}");
    tmp.child("reuben.toml")
        .write_str("[params]\nmenu = { include = \"menus/main.toml\" }\n")
        .unwrap();
    tmp.child("menus/main.toml")
        .write_str("name = \"First\"\n")
        .unwrap();
    let serve = start(tmp.path());
    assert!(body_contains(serve.port, "M=First"));
    tmp.child("menus/main.toml")
        .write_str("name = \"Second\"\n")
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(20), || body_contains(
            serve.port, "M=Second"
        )),
        "{}",
        serve_stderr(&serve)
    );
}

#[test]
fn serve_rebuilds_when_a_folder_script_changes() {
    let tmp = site("S={{ who }}");
    tmp.child("content/_dir.toml")
        .write_str("scripts = [\"site.rhai\"]\n")
        .unwrap();
    tmp.child("content/site.rhai")
        .write_str("let who = \"first\";\n")
        .unwrap();
    let serve = start(tmp.path());
    assert!(
        body_contains(serve.port, "S=first"),
        "{}",
        serve_stderr(&serve)
    );
    tmp.child("content/site.rhai")
        .write_str("let who = \"second\";\n")
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(20), || body_contains(
            serve.port, "S=second"
        )),
        "{}",
        serve_stderr(&serve)
    );
}

#[test]
fn serve_rebuilds_when_a_dir_toml_names_another_script() {
    let tmp = site("S={{ who }}");
    tmp.child("content/_dir.toml")
        .write_str("scripts = [\"one.rhai\"]\n")
        .unwrap();
    tmp.child("content/one.rhai")
        .write_str("let who = \"one\";\n")
        .unwrap();
    tmp.child("content/two.rhai")
        .write_str("let who = \"two\";\n")
        .unwrap();
    let serve = start(tmp.path());
    assert!(
        body_contains(serve.port, "S=one"),
        "{}",
        serve_stderr(&serve)
    );
    tmp.child("content/_dir.toml")
        .write_str("scripts = [\"two.rhai\"]\n")
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(20), || body_contains(
            serve.port, "S=two"
        )),
        "{}",
        serve_stderr(&serve)
    );
}

#[test]
fn serve_rebuilds_when_a_collection_changes() {
    let tmp = site("N={{ collections.writing.len() }}.");
    let config = |extra: &str| format!("[collections.writing]\n{extra}\n");
    tmp.child("reuben.toml")
        .write_str(&config("folders = [\"blog\"]"))
        .unwrap();
    for (path, title) in [
        ("content/blog/a.md", "A"),
        ("content/blog/b.md", "B"),
        ("content/blog/drafts/c.md", "C"),
        ("content/essays/e.md", "E"),
    ] {
        tmp.child(path)
            .write_str(&format!("---\ntitle: {title}\n---\nx\n"))
            .unwrap();
    }
    let serve = start(tmp.path());
    assert!(
        body_contains(serve.port, "N=3."),
        "{}",
        serve_stderr(&serve)
    );
    for (extra, shown) in [
        ("folders = [\"blog\", \"essays\"]", "N=4."),
        ("folders = [\"blog\"]\nexclude = [\"blog/drafts\"]", "N=2."),
        (
            "folders = [\"blog\"]\nwhere = \"page.title == `A`\"",
            "N=1.",
        ),
    ] {
        tmp.child("reuben.toml").write_str(&config(extra)).unwrap();
        assert!(
            wait_until(Duration::from_secs(20), || body_contains(serve.port, shown)),
            "{extra}: {}",
            serve_stderr(&serve)
        );
    }
}

#[test]
fn serve_rebuilds_when_a_missing_include_target_appears() {
    let tmp = site("M={{ site.params.menu.name }}");
    tmp.child("reuben.toml")
        .write_str("[params]\nmenu = { include = \"menus/main.toml\" }\n")
        .unwrap();
    tmp.child("menus/main.toml")
        .write_str("name = \"First\"\n")
        .unwrap();
    let serve = start(tmp.path());
    // Point the include at a file in a folder that doesn't exist yet; the load fails.
    tmp.child("reuben.toml")
        .write_str("[params]\nmenu = { include = \"later/next.toml\" }\n")
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(20), || stderr_contains(
            &serve,
            "later/next.toml"
        )),
        "the missing include was not reported: {}",
        serve_stderr(&serve)
    );
    // The watches follow the trace before the error prints, so the folder created next is seen.
    tmp.child("later/next.toml")
        .write_str("name = \"Later\"\n")
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(20), || body_contains(
            serve.port, "M=Later"
        )),
        "{}",
        serve_stderr(&serve)
    );
}

#[test]
fn serve_watches_the_globs_of_every_environment() {
    let tmp = site("T={{ site.title }}");
    tmp.child("reuben.a.toml")
        .write_str("include = [\"a/*.toml\"]\n")
        .unwrap();
    tmp.child("reuben.b.toml")
        .write_str("include = [\"b/*.toml\"]\n")
        .unwrap();
    let serve = start_with(tmp.path(), &["--env", "a", "--env", "b"]);
    tmp.child("b/x.toml")
        .write_str("title = \"From B\"\n")
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(20), || body_contains(
            serve.port, "T=From B"
        )),
        "{}",
        serve_stderr(&serve)
    );
}

#[test]
fn serve_ignores_editor_swap_files() {
    let tmp = site("Hello");
    let serve = start(tmp.path());
    tmp.child("content/.index.md.swp")
        .write_str("junk")
        .unwrap();
    tmp.child("content/index.md~").write_str("junk").unwrap();
    thread::sleep(Duration::from_millis(1500));
    assert!(
        serve.stdout.try_recv().is_err(),
        "swap files caused a rebuild"
    );
    // A real edit still goes through afterwards.
    tmp.child("content/index.md")
        .write_str(&page("Real"))
        .unwrap();
    assert!(wait_until(Duration::from_secs(20), || body_contains(
        serve.port, "Real"
    )));
}

#[test]
fn serve_ignores_edits_under_an_ignored_folder_and_temp_files_in_static() {
    let tmp = site("Hello");
    tmp.child("reuben.toml")
        .write_str("ignore = [\"content/wip\"]\n")
        .unwrap();
    tmp.child("content/wip").create_dir_all().unwrap();
    tmp.child("static").create_dir_all().unwrap();
    let serve = start(tmp.path());
    tmp.child("content/wip/a.md").write_str(&page("W")).unwrap();
    tmp.child("static/.#a.css").write_str("lock").unwrap();
    tmp.child("static/a.css.kate-swp")
        .write_str("swap")
        .unwrap();
    thread::sleep(Duration::from_millis(1500));
    assert!(
        serve.stdout.try_recv().is_err(),
        "an ignored or temp file caused a rebuild"
    );
}

#[test]
fn serve_rebuilds_on_a_static_dot_file_edit() {
    let tmp = site("Hello");
    tmp.child("static").create_dir_all().unwrap();
    let serve = start(tmp.path());
    tmp.child("static/.htaccess")
        .write_str("Options -Indexes\n")
        .unwrap();
    wait_rebuilt(&serve);
    assert_eq!(
        get(serve.port, "/.htaccess").map(|(_, b)| b),
        Some("Options -Indexes\n".to_string())
    );
}

#[test]
fn serve_keeps_last_good_output_on_error() {
    let tmp = site("Hello\n");
    let serve = start(tmp.path());
    tmp.child("content/index.md")
        .write_str(&page(BROKEN))
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(20), || serve
            .stderr
            .lock()
            .unwrap()
            .contains("error:")),
        "no error shown"
    );
    assert!(body_contains(serve.port, "Hello"));
    assert!(serve.stderr.lock().unwrap().contains("Found 1 error"));
    // Fixing the page recovers.
    tmp.child("content/index.md")
        .write_str(&page("Fixed"))
        .unwrap();
    assert!(wait_until(Duration::from_secs(20), || body_contains(
        serve.port, "Fixed"
    )));
}

#[test]
fn serve_exits_1_when_first_build_fails() {
    let tmp = site(BROKEN);
    let out = Command::new(env!("CARGO_BIN_EXE_reuben"))
        .args(["serve", "--port", "0", "--root"])
        .arg(tmp.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("error:"));
}

#[test]
fn serve_exits_1_when_port_is_taken() {
    let tmp = site("Hello\n");
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().port();
    let out = Command::new(env!("CARGO_BIN_EXE_reuben"))
        .args(["serve", "--port", &port.to_string(), "--root"])
        .arg(tmp.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains(&port.to_string()) && err.contains("error:"),
        "{err}"
    );
}

#[test]
fn serve_writes_nothing_to_the_site() {
    let tmp = site("Hello\n");
    let serve = start(tmp.path());
    assert!(body_contains(serve.port, "Hello"));
    tmp.child("content/index.md")
        .write_str(&page("Again"))
        .unwrap();
    assert!(wait_until(Duration::from_secs(20), || body_contains(
        serve.port, "Again"
    )));
    wait_rebuilt(&serve);
    tmp.child("content/index.md")
        .write_str(&page(BROKEN))
        .unwrap();
    assert!(wait_until(Duration::from_secs(20), || stderr_contains(
        &serve, "error:"
    )));
    assert!(!tmp.path().join("dist").exists());
    // Only the cache, which `--no-cache` turns off.
    let mut names: Vec<_> = std::fs::read_dir(tmp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(names, [".reuben-cache", "content"]);
}

#[test]
fn serve_rebuild_reports_findings() {
    let tmp = site("# T\n\nHello\n");
    let serve = start(tmp.path());
    tmp.child("content/.index.md.tmp")
        .write_str(&page("# T\n\n[click here](/) Goodbye"))
        .unwrap();
    std::fs::rename(
        tmp.path().join("content/.index.md.tmp"),
        tmp.path().join("content/index.md"),
    )
    .unwrap();
    assert!(
        wait_until(Duration::from_secs(20), || body_contains(
            serve.port, "Goodbye"
        )),
        "stderr: {}",
        serve_stderr(&serve)
    );
    wait_rebuilt(&serve);
    assert!(
        wait_until(Duration::from_secs(5), || stderr_contains(
            &serve,
            "warning[link-text]"
        )),
        "stderr: {}",
        serve_stderr(&serve)
    );
}

/// Dates every file under `root` a second back.
fn settle(root: &Path) {
    let at = std::time::SystemTime::now() - Duration::from_secs(1);
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                let file = std::fs::File::options().write(true).open(&path).unwrap();
                file.set_modified(at).unwrap();
            }
        }
    }
}

#[test]
fn serve_writes_the_cache_and_restarts_warm() {
    let tmp = site("Hello\n");
    let first = {
        let serve = start(tmp.path());
        assert!(tmp.path().join(".reuben-cache/state").is_file());
        get(serve.port, "/").unwrap()
    };
    let serve = start(tmp.path());
    assert_eq!(get(serve.port, "/").unwrap(), first);
}

#[test]
fn serve_no_cache_writes_nothing() {
    let tmp = site("Hello\n");
    let serve = start_with(tmp.path(), &["--no-cache"]);
    assert!(body_contains(serve.port, "Hello"));
    assert!(!tmp.path().join(".reuben-cache").exists());
}

#[test]
fn serve_clean_deletes_the_cache_first() {
    let tmp = site("Hello\n");
    tmp.child(".reuben-cache/marker").write_str("x").unwrap();
    let _serve = start_with(tmp.path(), &["--clean"]);
    assert!(!tmp.path().join(".reuben-cache/marker").exists());
    assert!(tmp.path().join(".reuben-cache/state").is_file());
}

fn state_modified(root: &Path) -> std::time::SystemTime {
    std::fs::metadata(root.join(".reuben-cache/state"))
        .and_then(|m| m.modified())
        .unwrap()
}

#[test]
fn serve_saves_the_cache_after_an_idle_second() {
    let tmp = site("Hello\n");
    let serve = start(tmp.path());
    let before = state_modified(tmp.path());
    tmp.child("content/index.md")
        .write_str(&page("Edited"))
        .unwrap();
    wait_rebuilt(&serve);
    let rebuilt = Instant::now();
    while rebuilt.elapsed() < Duration::from_millis(300) {
        assert_eq!(
            state_modified(tmp.path()),
            before,
            "saved {:?} after the rebuild",
            rebuilt.elapsed()
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        wait_until(Duration::from_secs(3), || state_modified(tmp.path())
            != before),
        "no save within 3 s of the rebuild; stderr: {}",
        serve_stderr(&serve)
    );
}

#[test]
fn serve_stopped_before_its_idle_save_starts_correctly_next_time() {
    let tmp = site("Hello\n");
    {
        let serve = start(tmp.path());
        tmp.child("content/index.md")
            .write_str(&page("Edited"))
            .unwrap();
        wait_rebuilt(&serve);
        // Dropping `serve` kills it at once, before its idle save.
    }
    let serve = start(tmp.path());
    assert!(
        body_contains(serve.port, "Edited"),
        "stderr: {}",
        serve_stderr(&serve)
    );
}

/// Copies the folder `from` to `to`, skipping entries whose name starts with a dot (a checkout's `.git` and
/// `.worktrees` are large) and symlinks.
fn copy_site(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let target = to.join(entry.file_name());
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            copy_site(&entry.path(), &target);
        } else if kind.is_file() {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Measures the time from saving a page to the live-reload stream announcing it, 20 times.
/// Run by hand: `cargo test -p reuben --test serve_cli save_to_reload_latency -- --ignored --nocapture`.
/// `REUBEN_LATENCY_SITE` names the site to copy and `REUBEN_LATENCY_PAGE` the page in it to edit, relative to
/// the site; they default to the core crate's `docs_like` fixture and its `content/cli.md`.
#[test]
#[ignore = "measures time; run by hand"]
fn save_to_reload_latency() {
    let site_dir = std::env::var_os("REUBEN_LATENCY_SITE").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../reuben-core/tests/fixtures/docs_like"),
        Into::into,
    );
    let page_rel = std::env::var("REUBEN_LATENCY_PAGE").unwrap_or_else(|_| "content/cli.md".into());
    let tmp = TempDir::new().unwrap();
    copy_site(&site_dir, tmp.path());
    settle(tmp.path());
    let page = tmp.path().join(&page_rel);
    let serve = start(tmp.path());

    let mut live = TcpStream::connect(("127.0.0.1", serve.port)).unwrap();
    write!(
        live,
        "GET /__reuben/live HTTP/1.1\r\nHost: localhost\r\nAccept: text/event-stream\r\n\r\n"
    )
    .unwrap();
    live.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut events = BufReader::new(live);
    // The response head, so what follows is the event stream.
    let mut line = String::new();
    loop {
        line.clear();
        events.read_line(&mut line).expect("live response head");
        if line == "\r\n" {
            break;
        }
    }

    let mut text = std::fs::read_to_string(&page).unwrap();
    let mut times = Vec::new();
    let mut saved = state_modified(tmp.path());
    for round in 0..20 {
        if round > 0 {
            // The serve loop saves its cache after an idle second, on the loop thread, which would delay a
            // rebuild that started meanwhile. So wait for that save (the state file's modified time changes),
            // then a further 50 ms. The save comes over a second after the last rebuild, so this write's
            // modified time also differs from the last write's, and the session sees a change, not a racy file.
            let deadline = Instant::now() + Duration::from_secs(5);
            while state_modified(tmp.path()) == saved {
                assert!(
                    Instant::now() < deadline,
                    "no cache save within 5 s of reload {}; stderr: {}",
                    round - 1,
                    serve_stderr(&serve)
                );
                thread::sleep(Duration::from_millis(20));
            }
            thread::sleep(Duration::from_millis(50));
        }
        saved = state_modified(tmp.path());
        // Drop anything still pending on the stream, so a stale `event: change` can't match this round.
        events
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        while events.read_line(&mut line).is_ok_and(|n| n > 0) {}
        events
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        text.push('x');
        let start = Instant::now();
        std::fs::write(&page, &text).unwrap();
        loop {
            line.clear();
            let n = events.read_line(&mut line).unwrap_or_else(|e| {
                panic!(
                    "no reload within 5 s of save {round}: {e}; stderr: {}",
                    serve_stderr(&serve)
                )
            });
            assert!(n > 0, "live stream closed");
            if line.starts_with("event: change") {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "no reload within 5 s of save {round}"
            );
        }
        let took = start.elapsed();
        assert!(took < Duration::from_secs(5), "save {round} took {took:?}");
        times.push(took);
    }
    times.sort();
    println!(
        "save to reload over {} saves: min {} ms, median {} ms, max {} ms",
        times.len(),
        times[0].as_millis(),
        times[times.len() / 2].as_millis(),
        times[times.len() - 1].as_millis()
    );
}

const TWO_WARNINGS: &str = "# T\n\n[click here](/)\n\n[read more](/)\n";

/// Replaces the page in one step and returns what `serve` printed to stderr about the rebuild that followed.
fn edit_and_read(serve: &Serve, tmp: &TempDir, body: &str) -> String {
    let before = serve_stderr(serve).len();
    tmp.child("content/.index.md.tmp")
        .write_str(&page(body))
        .unwrap();
    std::fs::rename(
        tmp.path().join("content/.index.md.tmp"),
        tmp.path().join("content/index.md"),
    )
    .unwrap();
    wait_rebuilt(serve);
    let summary = |tail: &str| {
        tail.lines()
            .any(|l| l.starts_with(|c: char| c.is_ascii_digit()) && l.contains(" warning"))
    };
    assert!(
        wait_until(Duration::from_secs(5), || summary(
            &serve_stderr(serve)[before..]
        )),
        "stderr: {}",
        serve_stderr(serve)
    );
    serve_stderr(serve)[before..].to_string()
}

fn warning_lines(text: &str) -> usize {
    text.lines().filter(|l| l.starts_with("warning[")).count()
}

#[test]
fn serve_prints_only_new_warnings_after_a_rebuild() {
    let tmp = site(TWO_WARNINGS);
    let serve = start(tmp.path());
    let first = serve_stderr(&serve);
    assert_eq!(warning_lines(&first), 2, "stderr: {first}");
    assert!(first.contains("2 warnings in 1 file"), "stderr: {first}");

    let added = edit_and_read(&serve, &tmp, &format!("{TWO_WARNINGS}\n[learn more](/)\n"));
    assert_eq!(warning_lines(&added), 1, "stderr: {added}");
    assert!(added.contains("[learn more](/)"), "stderr: {added}");
    assert!(
        added.lines().any(|l| l == "3 warnings in 1 file (1 new)"),
        "stderr: {added}"
    );

    let removed = edit_and_read(&serve, &tmp, "# T\n\n[click here](/)\n\n[read more](/)\n");
    assert_eq!(warning_lines(&removed), 0, "stderr: {removed}");
    assert!(
        removed
            .lines()
            .any(|l| l == "2 warnings in 1 file (1 fixed)"),
        "stderr: {removed}"
    );

    let same = edit_and_read(
        &serve,
        &tmp,
        "# Other title\n\n[click here](/)\n\n[read more](/)\n",
    );
    assert_eq!(warning_lines(&same), 0, "stderr: {same}");
    assert!(
        same.lines().any(|l| l == "2 warnings in 1 file"),
        "stderr: {same}"
    );
}

#[test]
fn serve_does_not_repeat_warnings_after_a_failed_rebuild() {
    let tmp = site(TWO_WARNINGS);
    tmp.child("content/other.md")
        .write_str(&page("Fine"))
        .unwrap();
    let serve = start(tmp.path());
    assert_eq!(warning_lines(&serve_stderr(&serve)), 2);

    // The other page fails, while the first page still renders with its two warnings.
    let before = serve_stderr(&serve).len();
    tmp.child("content/.other.md.tmp")
        .write_str(&page(BROKEN))
        .unwrap();
    std::fs::rename(
        tmp.path().join("content/.other.md.tmp"),
        tmp.path().join("content/other.md"),
    )
    .unwrap();
    assert!(
        wait_until(Duration::from_secs(20), || serve_stderr(&serve)[before..]
            .contains("Found 1 error")),
        "stderr: {}",
        serve_stderr(&serve)
    );
    let failure = serve_stderr(&serve)[before..].to_string();
    assert_eq!(warning_lines(&failure), 0, "stderr: {failure}");
    assert!(failure.contains("error"), "stderr: {failure}");

    let before = serve_stderr(&serve).len();
    tmp.child("content/.other.md.tmp")
        .write_str(&page("Fine"))
        .unwrap();
    std::fs::rename(
        tmp.path().join("content/.other.md.tmp"),
        tmp.path().join("content/other.md"),
    )
    .unwrap();
    wait_rebuilt(&serve);
    assert!(
        wait_until(Duration::from_secs(5), || serve_stderr(&serve)[before..]
            .lines()
            .any(|l| l == "2 warnings in 1 file")),
        "stderr: {}",
        serve_stderr(&serve)
    );
    let fixed = serve_stderr(&serve)[before..].to_string();
    assert_eq!(warning_lines(&fixed), 0, "stderr: {fixed}");
}
