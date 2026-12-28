//! Serve benchmark: the time one `serve` rebuild takes on a 10,000-page site after a one-page body edit, with and
//! without a paginated index, after an edit to the title of a page the index lists, and after an edit to one item on a
//! site whose pages all come from one data file.

use std::collections::BTreeSet;
use std::fs;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use assert_fs::TempDir;
use criterion::measurement::WallTime;
use criterion::{BenchmarkGroup, Criterion, criterion_group, criterion_main};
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

/// Times the rebuild after an edit to `edited`, a file whose change `renders` pages depend on: `edit` gives its text
/// from the original and a suffix that alternates, so each write differs from the last.
fn case(
    group: &mut BenchmarkGroup<'_, WallTime>,
    name: &str,
    pages: usize,
    features: Features,
    edited: &str,
    renders: usize,
    edit: impl Fn(&str, char) -> String,
) {
    // The paginated index lists the guides, every fourth page, and is counted with its numbered pages.
    let listed = features.paginate.map_or(0, |size| {
        pages.div_ceil(4).div_ceil(size.get() as usize).max(1)
    });
    let total_pages = pages + features.generated + listed;
    let tmp = TempDir::new().unwrap();
    testsite::generate_with(tmp.path(), pages, features).unwrap();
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
    assert_eq!(first.stats.rendered, total_pages);

    let edited = tmp.path().join(edited);
    let original = fs::read_to_string(&edited).unwrap();
    // Outside the closure, which criterion calls once per warm-up step and sample: reset there, a call could write
    // the text the file already holds, and nothing would render.
    let mut flip = false;
    group.bench_function(name, |b| {
        b.iter_custom(|iters| {
            let mut total = Duration::ZERO;
            for _ in 0..iters {
                flip = !flip;
                let text = edit(&original, if flip { 'x' } else { 'y' });
                fs::write(&edited, text).unwrap();
                settle(&edited);
                let reported = BTreeSet::from([edited.clone()]);
                let start = Instant::now();
                let rebuilt = rebuild_and_recycle(&mut session, &reported);
                total += start.elapsed();
                assert_eq!(rebuilt.stats.rendered, renders);
                assert_eq!(rebuilt.stats.reused, total_pages - renders);
            }
            total
        });
    });
}

fn serve_edit(c: &mut Criterion) {
    let mut group = c.benchmark_group("serve_edit");
    group.sample_size(20);
    case(
        &mut group,
        "10000_pages",
        10_000,
        Features::default(),
        "content/guides/p00000.md",
        1,
        |original, suffix| format!("{original}{suffix}"),
    );
    let generated = Features {
        generated: 10_000,
        ..Features::default()
    };
    case(
        &mut group,
        "10000_pages_generated",
        0,
        generated,
        "data/people.toml",
        1,
        |original, suffix| original.replacen("\"Desk 0\"", &format!("\"Desk 0{suffix}\""), 1),
    );
    let paginated = Features {
        paginate: NonZeroU32::new(10),
        ..Features::default()
    };
    case(
        &mut group,
        "10000_pages_paginated",
        10_000,
        paginated,
        "content/guides/p00000.md",
        1,
        |original, suffix| format!("{original}{suffix}"),
    );
    // The guide's item changes, so the index page listing it waits for the built collection and renders too.
    case(
        &mut group,
        "10000_pages_paginated_title",
        10_000,
        paginated,
        "content/guides/p00000.md",
        2,
        |original, suffix| {
            original.replacen("title: Page 0\n", &format!("title: Page 0{suffix}\n"), 1)
        },
    );
    group.finish();
}

criterion_group!(benches, serve_edit);
criterion_main!(benches);
