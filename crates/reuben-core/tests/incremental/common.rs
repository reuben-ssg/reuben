//! Helpers shared by the incremental and cache tests.

use std::fs;
use std::path::Path;

use reuben_core::output::OutputFile;
use reuben_core::site::{RenderOptions, RenderResult};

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
        Err(failure) => {
            for e in &failure.errors {
                out.push_str(&format!("error {e:?}\n"));
            }
            for f in &failure.findings {
                out.push_str(&format!("finding {f:?}\n"));
            }
        }
    }
    out
}
