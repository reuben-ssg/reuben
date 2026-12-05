//! Serve benchmark: the time one `serve` rebuild takes after a one-page body edit on a 10,000-page site.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use assert_fs::TempDir;
use criterion::{Criterion, criterion_group, criterion_main};
use reuben_core::incremental::Incremental;
use reuben_core::site::{LoadOptions, RenderOptions};
use reuben_core::testsite::{self, Features};

/// Dates `path` a second back, so the session's 20 ms window for a file saved mid-render doesn't count it as
/// possibly changed again.
fn settle(path: &Path) {
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(1))
        .unwrap();
}

fn serve_edit(c: &mut Criterion) {
    let pages = 10_000;
    let tmp = TempDir::new().unwrap();
    testsite::generate_with(tmp.path(), pages, Features::default()).unwrap();
    for entry in walkdir::WalkDir::new(tmp.path()) {
        let entry = entry.unwrap();
        if entry.file_type().is_file() {
            settle(entry.path());
        }
    }
    let mut session = Incremental::new(
        tmp.path(),
        LoadOptions::default(),
        RenderOptions {
            drafts: false,
            jobs: None,
        },
    );
    let first = session.rebuild(&BTreeSet::new());
    assert_eq!(first.stats.rendered, pages);

    let edited = tmp.path().join("content/guides/p00000.md");
    let original = fs::read_to_string(&edited).unwrap();
    let mut group = c.benchmark_group("serve_edit");
    group.sample_size(20);
    group.bench_function("10000_pages", |b| {
        let mut flip = false;
        b.iter_custom(|iters| {
            let mut total = Duration::ZERO;
            for _ in 0..iters {
                flip = !flip;
                let text = if flip {
                    format!("{original}x")
                } else {
                    format!("{original}y")
                };
                fs::write(&edited, text).unwrap();
                settle(&edited);
                let reported = BTreeSet::from([edited.clone()]);
                let start = Instant::now();
                let rebuilt = session.rebuild(&reported);
                total += start.elapsed();
                assert_eq!(rebuilt.stats.rendered, 1);
                assert_eq!(rebuilt.stats.reused, pages - 1);
            }
            total
        });
    });
    group.finish();
}

criterion_group!(benches, serve_edit);
criterion_main!(benches);
