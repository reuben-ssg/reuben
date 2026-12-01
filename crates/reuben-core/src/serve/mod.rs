//! In-memory dev server: serves an `Output` over HTTP and tells browsers to reload when it is replaced.

use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tiny_http::{Header, Method, Request, Response, Server};

use crate::output::{Output, OutputFile};

mod diff;
mod http;
pub mod watch;

pub use diff::{Changes, Fingerprints, changes, url_of};

use http::{LIVE_EVENTS_PATH, LIVE_SCRIPT, LIVE_SCRIPT_PATH, Route};

const HEARTBEAT: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(100);

/// Whether the server tells browsers to reload: `Off` injects no script and serves no event stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveReload {
    On,
    Off,
}

struct Shared {
    live: LiveReload,
    output: RwLock<Arc<Output>>,
    clients: Mutex<Vec<Sender<Arc<[u8]>>>>,
    prints: Mutex<Fingerprints>,
    stopping: AtomicBool,
}

/// A running dev server. Dropping it stops the listener and ends every live-reload stream.
pub struct DevServer {
    shared: Arc<Shared>,
    server: Arc<Server>,
    addr: SocketAddr,
    threads: Vec<JoinHandle<()>>,
}

/// Request handlers, so one slow client can't stall the rest.
const WORKERS: usize = 4;

impl DevServer {
    /// Binds `addr` (port `0` picks a free one) and serves `output` on background threads.
    pub fn start(addr: &str, output: Output, live: LiveReload) -> io::Result<DevServer> {
        let server = Server::http(addr).map_err(io::Error::other)?;
        let addr = server.server_addr().to_ip().ok_or_else(|| {
            io::Error::new(io::ErrorKind::Unsupported, "server is not on an IP socket")
        })?;
        let server = Arc::new(server);
        let prints = match live {
            LiveReload::On => Fingerprints::new(&output),
            LiveReload::Off => Fingerprints::default(),
        };
        let shared = Arc::new(Shared {
            live,
            output: RwLock::new(Arc::new(output)),
            clients: Mutex::new(Vec::new()),
            prints: Mutex::new(prints),
            stopping: AtomicBool::new(false),
        });
        let threads = (0..WORKERS)
            .map(|_| {
                let (server, shared) = (Arc::clone(&server), Arc::clone(&shared));
                thread::spawn(move || accept_loop(&server, &shared))
            })
            .collect();
        Ok(DevServer {
            shared,
            server,
            addr,
            threads,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Swaps the served output and tells every connected browser what changed, unless nothing did.
    /// Call it from one thread at a time, because the fingerprints assume rebuilds apply in order.
    pub fn replace(&self, output: Output) {
        let new = Arc::new(output);
        let old = std::mem::replace(
            &mut *self
                .shared
                .output
                .write()
                .unwrap_or_else(|e| e.into_inner()),
            Arc::clone(&new),
        );
        if self.shared.live == LiveReload::Off {
            return;
        }
        let changed = {
            let mut prints = self.shared.prints.lock().unwrap_or_else(|e| e.into_inner());
            changes(&old, &new, &mut prints)
        };
        if changed.is_empty() {
            return;
        }
        let data = serde_json::to_string(&changed).expect("changes serialize");
        let event: Arc<[u8]> = format!("event: change\ndata: {data}\n\n")
            .into_bytes()
            .into();
        let mut clients = self
            .shared
            .clients
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        clients.retain(|c| c.send(Arc::clone(&event)).is_ok());
    }

    /// Keeps the current output and sends no reload.
    pub fn notify_error(&self) {}
}

impl Drop for DevServer {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        self.server.unblock();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        // Dropping the senders ends each stream. A stream that registers after this sees `stopping` itself.
        self.shared
            .clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

const PING: &[u8] = b": ping\n\n";

fn accept_loop(server: &Server, shared: &Arc<Shared>) {
    while !shared.stopping.load(Ordering::SeqCst) {
        match server.recv_timeout(POLL) {
            Ok(Some(request)) => handle(request, shared),
            Ok(None) => {}
            Err(_) => break,
        }
    }
}

fn handle(request: Request, shared: &Arc<Shared>) {
    let method = request.method().clone();
    if method != Method::Get && method != Method::Head {
        let _ = request
            .respond(text(405, "method not allowed").with_header(header("Allow", "GET, HEAD")));
        return;
    }
    let url = request.url().to_string();
    let path = url.split(['?', '#']).next().unwrap_or("");
    let query = url.find('?').map_or("", |i| &url[i..]);

    let live = shared.live == LiveReload::On;
    if live && path == LIVE_EVENTS_PATH {
        if method == Method::Get {
            let shared = Arc::clone(shared);
            thread::spawn(move || stream_events(request, &shared));
        } else {
            let _ = request.respond(
                Response::from_data(Vec::new())
                    .with_header(header("Content-Type", "text/event-stream")),
            );
        }
        return;
    }
    if live && path == LIVE_SCRIPT_PATH {
        let response = Response::from_string(LIVE_SCRIPT)
            .with_header(header("Content-Type", "text/javascript; charset=utf-8"))
            .with_header(header("Cache-Control", "no-store"));
        let _ = request.respond(response);
        return;
    }

    let output = Arc::clone(&shared.output.read().unwrap_or_else(|e| e.into_inner()));
    let mut page = None;
    let (status, key, body) = match http::route(path, &output.files) {
        Route::Redirect(to) => {
            let response = Response::from_data(Vec::new())
                .with_status_code(301)
                .with_header(header("Location", &format!("{to}{query}")));
            let _ = request.respond(response);
            return;
        }
        Route::File(key) => match read(&output, &key) {
            Ok(body) => (200, key, body),
            Err(e) => {
                let _ = request.respond(text(500, &format!("cannot read {}: {e}", key.display())));
                return;
            }
        },
        Route::NotFound | Route::Rejected => {
            let key = std::path::PathBuf::from("404.html");
            match read(&output, &key) {
                Ok(body) => {
                    page = Some("/404.html");
                    (404, key, body)
                }
                Err(_) => {
                    let _ = request.respond(text(404, "404 not found"));
                    return;
                }
            }
        }
    };
    let ct = http::content_type(&key);
    let is_html = ct.starts_with("text/html");
    let body = if is_html && live {
        http::inject_live_script(&body, page)
    } else {
        body
    };
    let mut response = Response::from_data(body)
        .with_status_code(status)
        .with_header(header("Content-Type", ct));
    if is_html {
        response = response.with_header(header("Cache-Control", "no-store"));
    }
    let _ = request.respond(response);
}

fn read(output: &Output, key: &std::path::Path) -> io::Result<Vec<u8>> {
    match output.files.get(key) {
        Some(OutputFile::Bytes(b)) => Ok(b.clone()),
        Some(OutputFile::Copy(src)) => std::fs::read(src),
        Some(OutputFile::Staged) | None => Err(io::ErrorKind::NotFound.into()),
    }
}

/// Holds one browser's event stream open until it disconnects or the server stops.
fn stream_events(request: Request, shared: &Shared) {
    let (tx, rx) = mpsc::channel();
    {
        let mut clients = shared.clients.lock().unwrap_or_else(|e| e.into_inner());
        // Checked under the lock so `Drop` can't clear the list between this check and the push.
        if shared.stopping.load(Ordering::SeqCst) {
            return;
        }
        clients.push(tx);
    }
    let mut w = request.into_writer();
    // The socket outlives this writer (tiny_http keeps it for the next keep-alive request), so the stream is ended
    // in-band with the chunked terminator rather than by closing.
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n";
    if w.write_all_flush(head.as_bytes()).is_err()
        || send_chunk(&mut w, b": connected\n\n").is_err()
    {
        return;
    }
    loop {
        let msg = match rx.recv_timeout(HEARTBEAT) {
            Ok(m) => m,
            Err(RecvTimeoutError::Timeout) => Arc::from(PING),
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if send_chunk(&mut w, &msg).is_err() {
            return;
        }
    }
    let _ = w.write_all_flush(b"0\r\n\r\n");
}

fn send_chunk(w: &mut dyn io::Write, data: &[u8]) -> io::Result<()> {
    let mut chunk = format!("{:x}\r\n", data.len()).into_bytes();
    chunk.extend_from_slice(data);
    chunk.extend_from_slice(b"\r\n");
    w.write_all_flush(&chunk)
}

trait WriteFlush {
    fn write_all_flush(&mut self, bytes: &[u8]) -> io::Result<()>;
}

impl<W: io::Write + ?Sized> WriteFlush for W {
    fn write_all_flush(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.write_all(bytes)?;
        self.flush()
    }
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("static header is valid ASCII")
}

fn text(status: u16, body: &str) -> Response<io::Cursor<Vec<u8>>> {
    Response::from_string(body)
        .with_status_code(status)
        .with_header(header("Content-Type", "text/plain; charset=utf-8"))
}
