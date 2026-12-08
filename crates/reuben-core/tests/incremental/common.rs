//! Helpers shared by the incremental and cache tests.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use reuben_core::output::{Output, OutputFile};
use reuben_core::site::{BuildReport, Failure, RenderOptions, RenderResult};

pub fn options(drafts: bool) -> RenderOptions {
    RenderOptions { drafts, jobs: None }
}

pub fn write_file(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
    settle(path);
}

/// Dates a file just written a second back, as `serve`'s quiet period would leave it by the time a rebuild starts.
/// A file saved moments before a render may have been read either side of the save, so the session renders its
/// pages again next time; without this, every rebuild in these tests would.
pub fn settle(path: &Path) {
    let file = fs::File::options().write(true).open(path).unwrap();
    let at = std::time::SystemTime::now() - std::time::Duration::from_secs(1);
    file.set_modified(at).unwrap();
}

/// A render's result as text two renders can be compared by, line by line: each output file and its bytes (a copied
/// file by its source and content), then every error, finding and warning in order, then the counts.
pub fn comparable(result: &RenderResult, root: &Path) -> String {
    let mut out = String::new();
    match result {
        Ok((output, report)) => {
            for (path, file) in &output.files {
                let bytes = match file {
                    OutputFile::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
                    OutputFile::Copy(src) => format!(
                        "copy of {} = {}",
                        src.strip_prefix(root).unwrap_or(src).display(),
                        String::from_utf8_lossy(&fs::read(src).unwrap_or_default())
                    ),
                    OutputFile::Staged => "staged".into(),
                };
                out.push_str(&format!("file {}: {:?}\n", path.display(), bytes));
            }
            for f in &report.findings {
                out.push_str(&format!("finding {f:?}\n"));
            }
            for w in &report.warnings {
                out.push_str(&format!("warning {w}\n"));
            }
            out.push_str(&format!(
                "pages {} static {} drafts {}\n",
                report.pages_written, report.static_copied, report.drafts_skipped
            ));
        }
        Err(failure) => out.push_str(&failure_text(failure)),
    }
    out
}

fn failure_text(failure: &Failure) -> String {
    let mut out = String::new();
    for e in &failure.errors {
        out.push_str(&format!("error {e:?}\n"));
    }
    for f in &failure.findings {
        out.push_str(&format!("finding {f:?}\n"));
    }
    out
}

/// A build's report, or its failure, in the form of [`comparable`] without the files.
#[allow(dead_code)]
pub fn build_text(result: &Result<BuildReport, Failure>) -> String {
    let mut out = String::new();
    match result {
        Ok(report) => {
            for f in &report.findings {
                out.push_str(&format!("finding {f:?}\n"));
            }
            for w in &report.warnings {
                out.push_str(&format!("warning {w}\n"));
            }
            out.push_str(&format!(
                "pages {} static {} drafts {}\n",
                report.pages_written, report.static_copied, report.drafts_skipped
            ));
        }
        Err(failure) => out.push_str(&failure_text(failure)),
    }
    out
}

/// Every file under `out` and its bytes, keyed by path relative to `out`.
#[allow(dead_code)]
pub fn dist_bytes(out: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    for entry in walkdir::WalkDir::new(out) {
        let entry = entry.unwrap();
        if !entry.file_type().is_dir() {
            let rel = entry.path().strip_prefix(out).unwrap().to_path_buf();
            files.insert(rel, fs::read(entry.path()).unwrap());
        }
    }
    files
}

/// An in-memory output as [`dist_bytes`] would read it once written, copied files read from their sources.
#[allow(dead_code)]
pub fn output_bytes(output: &Output) -> BTreeMap<PathBuf, Vec<u8>> {
    output
        .files
        .iter()
        .map(|(rel, file)| {
            let bytes = match file {
                OutputFile::Bytes(b) => b.to_vec(),
                OutputFile::Copy(src) => fs::read(src).unwrap(),
                OutputFile::Staged => panic!("{} is staged in memory", rel.display()),
            };
            (rel.clone(), bytes)
        })
        .collect()
}

/// Panics with the first lines where `got` and `want` differ.
#[allow(dead_code)]
#[track_caller]
pub fn assert_same(what: &str, got: &str, want: &str) {
    if got != want {
        let diff: Vec<String> = got
            .lines()
            .chain(std::iter::repeat("<none>"))
            .zip(want.lines().chain(std::iter::repeat("<none>")))
            .take(got.lines().count().max(want.lines().count()))
            .filter(|(x, y)| x != y)
            .take(4)
            .map(|(x, y)| format!("got:  {x}\nwant: {y}"))
            .collect();
        panic!("{what} differs:\n{}", diff.join("\n"));
    }
}

/// Panics naming the files where two output folders differ.
#[allow(dead_code)]
#[track_caller]
pub fn assert_same_files(
    what: &str,
    got: &BTreeMap<PathBuf, Vec<u8>>,
    want: &BTreeMap<PathBuf, Vec<u8>>,
) {
    if got != want {
        let paths: BTreeSet<&PathBuf> = got.keys().chain(want.keys()).collect();
        let differ: Vec<String> = paths
            .into_iter()
            .filter(|p| got.get(*p) != want.get(*p))
            .take(4)
            .map(|p| {
                let show = |m: &BTreeMap<PathBuf, Vec<u8>>| {
                    m.get(p).map_or("<missing>".into(), |b| {
                        String::from_utf8_lossy(b).into_owned()
                    })
                };
                format!(
                    "{}:\n  got:  {:?}\n  want: {:?}",
                    p.display(),
                    show(got),
                    show(want)
                )
            })
            .collect();
        panic!("{what}: files differ:\n{}", differ.join("\n"));
    }
}
