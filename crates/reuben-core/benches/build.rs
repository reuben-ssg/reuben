//! Build benchmarks: load and render a generated site in memory at three sizes, plus a site that uses no modules or
//! includes and a large site where some pages share one include.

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
        assert_eq!(report.pages_written, pages);
        report
    };
    eprintln!("{name}: {} accessibility findings", render().findings.len());
    group.throughput(Throughput::Elements(pages as u64));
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
    };
    case(&mut group, "5000_pages_plain", 5_000, plain);
    let include = Features {
        modules: true,
        include_pages: 500,
    };
    case(&mut group, "10000_pages_500_include", 10_000, include);
    group.finish();
}

criterion_group!(benches, build);
criterion_main!(benches);
