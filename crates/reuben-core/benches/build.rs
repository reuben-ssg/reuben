//! Build benchmarks: load and render a generated site in memory at three sizes, plus a site that uses no modules or
//! includes, a large site where some pages share one include, one whose pages all come from one data file, and
//! one with a paginated index.

use std::num::NonZeroU32;

use assert_fs::TempDir;
use criterion::{BenchmarkGroup, Criterion, Throughput, criterion_group, criterion_main};
use reuben_core::site::{RenderOptions, Site};
use reuben_core::testsite::{self, Features};

fn case(
    group: &mut BenchmarkGroup<'_, criterion::measurement::WallTime>,
    name: &str,
    pages: usize,
    features: Features,
) {
    // The paginated index lists the guides, every fourth page, and is counted with its numbered pages.
    let listed = features.paginate.map_or(0, |size| {
        pages.div_ceil(4).div_ceil(size.get() as usize).max(1)
    });
    let total = pages + features.generated + listed;
    let tmp = TempDir::new().unwrap();
    testsite::generate_with(tmp.path(), pages, features).unwrap();
    let render = || {
        let site = Site::load_with(tmp.path(), &Default::default()).unwrap();
        let (_, report) = site
            .render(&RenderOptions {
                drafts: false,
                jobs: None,
            })
            .unwrap();
        assert_eq!(report.pages_written, total);
        report
    };
    eprintln!("{name}: {} accessibility findings", render().findings.len());
    group.throughput(Throughput::Elements(total as u64));
    group.bench_function(name, |b| b.iter(render));
}

fn build(c: &mut Criterion) {
    let mut group = c.benchmark_group("build");
    group.sample_size(10);
    for pages in [100usize, 1_000, 5_000] {
        case(
            &mut group,
            &format!("{pages}_pages"),
            pages,
            Features::default(),
        );
    }
    let plain = Features {
        modules: false,
        include_pages: 0,
        generated: 0,
        paginate: None,
    };
    case(&mut group, "5000_pages_plain", 5_000, plain);
    let include = Features {
        modules: true,
        include_pages: 500,
        generated: 0,
        paginate: None,
    };
    case(&mut group, "10000_pages_500_include", 10_000, include);
    let generated = Features {
        generated: 10_000,
        ..Features::default()
    };
    case(&mut group, "10000_pages_generated", 0, generated);
    let paginated = Features {
        paginate: NonZeroU32::new(10),
        ..Features::default()
    };
    case(&mut group, "10000_pages_paginated", 10_000, paginated);
    group.finish();
}

criterion_group!(benches, build);
criterion_main!(benches);
