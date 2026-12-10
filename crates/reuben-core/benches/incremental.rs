//! Serve benchmark: the time one `serve` rebuild takes after a one-page body edit on a 10,000-page site.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use assert_fs::TempDir;
use criterion::{Criterion, criterion_group, criterion_main};
use reuben_core::incremental::{Incremental, Rebuilt};
use reuben_core::site::{LoadOptions, RenderOptions};
use reuben_core::testsite::{self, Features};

/// Dates `path` a second back, so the session's 20 ms window for a file saved mid-render doesn't count it as
/// possibly changed again. A time on a whole second reads as one from a file system that keeps whole seconds, whose
/// window is 2 s, and a fine-grained clock or file system ticks in microseconds, so about one file in a million would
/// land on one; a microsecond more keeps it off.
fn settle(path: &Path) {
    let mut time = SystemTime::now() - Duration::from_secs(1);
    if time
        .duration_since(UNIX_EPOCH)
        .is_ok_and(|d| d.subsec_nanos() == 0)
    {
        time += Duration::from_micros(1);
    }
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(time).unwrap();
}

/// Rebuilds, then hands the findings back as `serve` does inside the time it prints; without that, each rebuild
/// works out every page's findings again.
fn rebuild_and_recycle(session: &mut Incremental, reported: &BTreeSet<PathBuf>) -> Rebuilt {
    let mut rebuilt = session.rebuild(reported);
    let generation = rebuilt.generation();
    if let Ok((_, report)) = &mut rebuilt.result {
        session.recycle(generation, std::mem::take(&mut report.findings));
    }
    rebuilt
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
    let first = rebuild_and_recycle(&mut session, &BTreeSet::new());
    assert_eq!(first.stats.rendered, pages);

    let edited = tmp.path().join("content/guides/p00000.md");
    let original = fs::read_to_string(&edited).unwrap();
    let mut group = c.benchmark_group("serve_edit");
    group.sample_size(20);
    // Outside the closure, which criterion calls once per warm-up step and sample: reset there, a call could write
    // the text the file already holds, and nothing would render.
    let mut flip = false;
    group.bench_function("10000_pages", |b| {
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
                let rebuilt = rebuild_and_recycle(&mut session, &reported);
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
