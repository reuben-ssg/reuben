// Only `jobs::performance_cores` and `memory::give_back` allow unsafe code, for one `sysctlbyname` read and one
// `malloc_trim` call.
#![deny(unsafe_code)]

mod diagnostic;
mod jobs;
mod memory;
mod new;

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hash, Hasher};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use reuben_core::Error;
use reuben_core::check::Finding;
use reuben_core::config::Config;
use reuben_core::highlight;
use reuben_core::incremental::{Incremental, Rebuilt, cache_dir, remove_cache};
use reuben_core::output::{Output, remove_output};
use reuben_core::serve::watch::{Wake, Watcher, debounce};
use reuben_core::serve::{DevServer, LiveReload};
use reuben_core::site::{BuildOptions, BuildReport, Failure, LoadOptions, RenderOptions, Site};

/// How long `serve` waits after a rebuild with no further change before writing the cache, so the write never
/// delays the next rebuild of a burst of edits.
const IDLE_SAVE: Duration = Duration::from_secs(1);

/// How long `serve` waits with no new file event before it rebuilds.
/// The rule: twice the longest gap measured between the events of one editor save (`measure_save_event_gaps` in
/// `serve/watch.rs`), at least 40 ms, rounded up to 10 ms, at most 150 ms.
/// Measured on macOS 2026-12-04: the longest gap in 120 saves of four styles was 0.057 ms, so the 40 ms floor applies.
const QUIET: Duration = Duration::from_millis(40);

/// The longest `serve` lets a steady stream of events delay a rebuild.
const MAX_WAIT: Duration = Duration::from_secs(1);

/// The tastiest SSG.
#[derive(Parser)]
#[command(name = "reuben", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a minimal site in a new or empty folder.
    New {
        /// The folder to create the site in.
        path: PathBuf,
        /// Also write a `package.json` that pins this version of Reuben, for `npm install`.
        #[arg(long)]
        npm: bool,
    },
    /// Build the site into the output directory.
    Build {
        /// Site root, containing `content/` and optionally `static/`.
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Output directory. Defaults to `<root>/dist`.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Include pages marked `draft: true`.
        #[arg(long)]
        drafts: bool,
        /// Merge `reuben.<name>.toml` over `reuben.toml`; repeat it to merge several, in order.
        #[arg(long = "env", value_name = "NAME", action = clap::ArgAction::Append)]
        env: Vec<String>,
        /// Read, render and write with this many threads. Defaults to the performance cores on Apple silicon,
        /// and one per core elsewhere. Deleting the previous output after a build isn't limited by it.
        #[arg(long, value_name = "N")]
        jobs: Option<usize>,
        /// Build from .reuben-cache/ and update it: render only what changed and keep unchanged files.
        #[arg(long, conflicts_with = "clean")]
        cached: bool,
        /// Delete .reuben-cache/ and the output folder before building.
        #[arg(long)]
        clean: bool,
    },
    /// Serve the site from memory, rebuild on change and reload the browser.
    Serve {
        /// Site root, containing `content/` and optionally `static/`.
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Port to listen on, on 127.0.0.1 only. `0` picks a free one.
        #[arg(long, default_value_t = 1111)]
        port: u16,
        /// Include pages marked `draft: true`.
        #[arg(long)]
        drafts: bool,
        /// Merge `reuben.<name>.toml` over `reuben.toml`; repeat it to merge several, in order.
        #[arg(long = "env", value_name = "NAME", action = clap::ArgAction::Append)]
        env: Vec<String>,
        /// Read and render with this many threads. Defaults to the performance cores on Apple silicon, and one
        /// per core elsewhere.
        #[arg(long, value_name = "N")]
        jobs: Option<usize>,
        /// Rebuild on change, but don't inject the reload script or open the event stream.
        #[arg(long)]
        no_reload: bool,
        /// Delete .reuben-cache/ before starting.
        #[arg(long)]
        clean: bool,
        /// Don't read or write .reuben-cache/.
        #[arg(long)]
        no_cache: bool,
    },
    /// Check the site for errors and warnings without writing anything.
    Check {
        /// Site root, containing `content/` and optionally `static/`.
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Include pages marked `draft: true`.
        #[arg(long)]
        drafts: bool,
        /// Merge `reuben.<name>.toml` over `reuben.toml`; repeat it to merge several, in order.
        #[arg(long = "env", value_name = "NAME", action = clap::ArgAction::Append)]
        env: Vec<String>,
        /// Read and render with this many threads. Defaults to the performance cores on Apple silicon, and one
        /// per core elsewhere.
        #[arg(long, value_name = "N")]
        jobs: Option<usize>,
        /// Fail when there are warnings, not only errors.
        #[arg(long)]
        fail_on_warning: bool,
    },
    /// List every name in scope for a page, with the file and line that set it.
    Explain {
        /// The page: a path like `content/blog/x.md` or `blog/x.md`, or a URL like `/blog/x/`.
        page: String,
        /// Site root, containing `content/` and optionally `static/`.
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Merge `reuben.<name>.toml` over `reuben.toml`; repeat it to merge several, in order.
        #[arg(long = "env", value_name = "NAME", action = clap::ArgAction::Append)]
        env: Vec<String>,
    },
    /// Move a page, a folder or a static file, rewriting every link to it and keeping its previous address.
    #[command(visible_alias = "move")]
    Mv {
        /// What to move, under `content/` or `static/`: relative to the site root, or to the current folder when
        /// that's inside the site.
        from: PathBuf,
        /// Where it goes: a new path, or an existing folder to move it into.
        to: PathBuf,
        /// Site root, containing `content/` and optionally `static/`.
        #[arg(long, default_value = ".")]
        root: PathBuf,
        /// Print what would change, and change nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Print stylesheets that go with build output.
    #[command(subcommand)]
    Css(CssCommand),
}

#[derive(Subcommand)]
enum CssCommand {
    /// Print CSS for the `hl-` classes used by highlighted code blocks.
    Highlight {
        /// Built-in theme name or path to a `.tmTheme` file.
        #[arg(long, default_value = "base16-ocean.dark")]
        theme: String,
    },
}

fn main() -> ExitCode {
    // For the tests of a page rendering again after a data race, which code that can race no longer reaches.
    if std::env::var_os("REUBEN_RACE_HOOK").is_some() {
        reuben_core::script::set_race_hook(true);
    }
    let resolve = |n: Option<usize>| Some(n.unwrap_or_else(jobs::default_jobs));
    match Cli::parse().command {
        Command::Build {
            root,
            out,
            drafts,
            env,
            jobs,
            cached,
            clean,
        } => build(
            root,
            out,
            drafts,
            env,
            resolve(jobs),
            BuildCache { cached, clean },
        ),
        Command::Serve {
            root,
            port,
            drafts,
            env,
            jobs,
            no_reload,
            clean,
            no_cache,
        } => serve(
            &root,
            port,
            drafts,
            env,
            resolve(jobs),
            no_reload,
            CacheMode { clean, no_cache },
        ),
        Command::Check {
            root,
            drafts,
            env,
            jobs,
            fail_on_warning,
        } => check(&root, drafts, env, resolve(jobs), fail_on_warning),
        Command::Explain { page, root, env } => explain(&page, &root, env),
        Command::New { path, npm } => new_site(&path, npm),
        Command::Mv {
            from,
            to,
            root,
            dry_run,
        } => move_files(&from, &to, &root, dry_run),
        Command::Css(CssCommand::Highlight { theme }) => match highlight::theme_css(&theme) {
            Ok(css) => {
                print!("{css}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
    }
}

#[derive(Clone, Copy)]
struct BuildCache {
    cached: bool,
    clean: bool,
}

fn build(
    root: PathBuf,
    out: Option<PathBuf>,
    drafts: bool,
    env: Vec<String>,
    jobs: Option<usize>,
    cache: BuildCache,
) -> ExitCode {
    let started = Instant::now();
    let opts = BuildOptions {
        drafts,
        out: out.unwrap_or_else(|| root.join("dist")),
        jobs,
    };
    let cache_path = cache_dir(&root);
    if cache.clean {
        if let Err(e) = remove_cache(&cache_path) {
            eprintln!("warning: can't delete {}: {e}", cache_path.display());
        }
        if let Err(e) = remove_output(&opts.out) {
            print_failure(&Failure::from(vec![e]), &root);
            return ExitCode::FAILURE;
        }
    }
    let load = LoadOptions {
        envs: env,
        lint: false,
    };
    let result = if !cache.cached {
        Site::load_and_build_for_exit(&root, &load, &opts)
    } else {
        let render = RenderOptions { drafts, jobs };
        let mut session = Incremental::warm(&root, load, render, &cache_path).for_exit();
        // The cache's output index records the path, so it must mean the same folder from any working directory.
        let abs_out = std::path::absolute(&opts.out).unwrap_or_else(|_| opts.out.clone());
        let result = session.build(&abs_out);
        CacheSaver {
            dir: Some(cache_path),
            last_error: None,
            pending: false,
        }
        .save(&session);
        // The process exits next, so the session is left for the operating system to reclaim.
        std::mem::forget(session);
        result
    };
    match result {
        Ok(report) => {
            println!(
                "{} in {}ms",
                summary(&report),
                started.elapsed().as_millis()
            );
            print_warnings(&report, &root);
            ExitCode::SUCCESS
        }
        Err(failure) => {
            print_failure(&failure, &root);
            ExitCode::FAILURE
        }
    }
}

/// Loads and renders like `build` but writes nothing. Exits 1 on any error, and on any warning only with `fail_on_warning`.
fn check(
    root: &Path,
    drafts: bool,
    env: Vec<String>,
    jobs: Option<usize>,
    fail_on_warning: bool,
) -> ExitCode {
    let (_, rendered) = check_render(root, &env, drafts, jobs);
    match rendered {
        Ok((_, report)) => {
            for w in &report.warnings {
                eprintln!("warning: {w}");
            }
            print_findings(&report.findings, root);
            if report.findings.is_empty() && report.warnings.is_empty() {
                eprintln!(
                    "No problems found in {}",
                    plural(report.pages_written, "page", "pages")
                );
                return ExitCode::SUCCESS;
            }
            eprintln!(
                "{}",
                check_summary(&[], &report.findings, report.warnings.len())
            );
            if fail_on_warning {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(failure) => {
            for w in &failure.warnings {
                eprintln!("warning: {w}");
            }
            print_findings(&failure.findings, root);
            print_errors(&failure.errors, root);
            eprintln!(
                "{}",
                check_summary(&failure.errors, &failure.findings, failure.warnings.len())
            );
            ExitCode::FAILURE
        }
    }
}

/// Prints the names in scope for one page, then any errors found along the way. Exits 1 if there were any.
fn explain(page: &str, root: &Path, env: Vec<String>) -> ExitCode {
    let load = LoadOptions {
        envs: env,
        lint: false,
    };
    let explained = Site::load_with(root, &load).and_then(|site| site.explain(page));
    match explained {
        Ok(explanation) => {
            print!("{}", diagnostic::render_explanation(&explanation, root));
            print_errors(&explanation.errors, root);
            if explanation.errors.is_empty() {
                ExitCode::SUCCESS
            } else {
                eprintln!("{}", error_summary(&explanation.errors));
                ExitCode::FAILURE
            }
        }
        Err(errors) => {
            print_errors(&errors, root);
            ExitCode::FAILURE
        }
    }
}

/// `path` with `/` between its parts on every platform.
fn slashed(path: &Path) -> String {
    #[cfg(windows)]
    return path.to_string_lossy().replace('\\', "/");
    #[cfg(not(windows))]
    path.to_string_lossy().into_owned()
}

/// `from` and `to` relative to the site root: as given, or from the current folder when it's inside the site and
/// `from` names something there.
fn site_paths(root: &Path, from: &Path, to: &Path) -> (PathBuf, PathBuf) {
    // Absolute paths inside the site are read from its root.
    if from.is_absolute() || to.is_absolute() {
        let roots: Vec<PathBuf> = [std::path::absolute(root).ok(), root.canonicalize().ok()]
            .into_iter()
            .flatten()
            .collect();
        let inside = |p: &Path| {
            if !p.is_absolute() {
                return Some(p.to_path_buf());
            }
            let p = lexical(p);
            roots
                .iter()
                .find_map(|r| p.strip_prefix(r).ok().map(Path::to_path_buf))
        };
        // Each on its own, so only one outside the site is reported.
        return (
            inside(from).unwrap_or_else(|| from.to_path_buf()),
            inside(to).unwrap_or_else(|| to.to_path_buf()),
        );
    }
    let as_given = (from.to_path_buf(), to.to_path_buf());
    let (Ok(root), Ok(cwd)) = (root.canonicalize(), std::env::current_dir()) else {
        return as_given;
    };
    let Ok(cwd) = cwd.canonicalize() else {
        return as_given;
    };
    let Ok(under) = cwd.strip_prefix(&root) else {
        return as_given;
    };
    if under.as_os_str().is_empty() || !cwd.join(from).exists() {
        return as_given;
    }
    // Lexically, so `..` stays inside what the user typed.
    let join = |p: &Path| {
        let mut out = under.to_path_buf();
        for c in p.components() {
            match c {
                std::path::Component::ParentDir => {
                    out.pop();
                }
                std::path::Component::CurDir => {}
                c => out.push(c),
            }
        }
        out
    };
    (join(from), join(to))
}

/// `p` with `.` and `..` worked out from its text alone.
fn lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

/// A problem's text with the site root left off its paths.
fn without_root(text: &str, root: &Path) -> String {
    let mut out = text.to_string();
    let roots = [Some(root.to_path_buf()), root.canonicalize().ok()];
    for r in roots.into_iter().flatten() {
        let prefix = format!("{}{}", r.display(), std::path::MAIN_SEPARATOR);
        for lead in ["`", " ", "("] {
            out = out.replace(&format!("{lead}{prefix}"), lead);
        }
        if let Some(rest) = out.strip_prefix(&prefix) {
            out = rest.to_string();
        }
    }
    out
}

/// `reuben mv`: plans the move, prints it, and makes it unless it's a dry run or has problems.
fn move_files(from: &Path, to: &Path, root: &Path, dry_run: bool) -> ExitCode {
    use reuben_core::mv::{MoveRequest, plan};
    let site = match Site::load_with(root, &LoadOptions::default()) {
        Ok(site) => site,
        Err(errors) => {
            print_errors(&errors, root);
            eprintln!("{}", error_summary(&errors));
            return ExitCode::FAILURE;
        }
    };
    let (from, to) = site_paths(root, from, to);
    let plan = plan(&site, &MoveRequest { from, to });
    if !plan.problems.is_empty() {
        for p in &plan.problems {
            eprintln!("error: {}", without_root(&p.to_string(), root));
        }
        eprintln!(
            "{}; nothing was moved",
            plural(plan.problems.len(), "error", "errors")
        );
        return ExitCode::FAILURE;
    }
    let mut out = String::new();
    for (from, to) in &plan.renames {
        out.push_str(&format!("moved {} -> {}\n", slashed(from), slashed(to)));
    }
    // Link edits, by file and line; an alias is an insertion, listed with the aliases.
    let mut texts: HashMap<&Path, String> = HashMap::new();
    let mut edits: Vec<_> = plan.edits.iter().filter(|e| !e.range.is_empty()).collect();
    edits.sort_by(|a, b| (&a.source, a.range.start).cmp(&(&b.source, b.range.start)));
    for e in edits {
        let text = texts
            .entry(e.source.as_path())
            .or_insert_with(|| std::fs::read_to_string(root.join(&e.source)).unwrap_or_default());
        let line = text
            .get(..e.range.start)
            .map_or(0, |t| t.matches('\n').count() + 1);
        let prev = text.get(e.range.clone()).unwrap_or("");
        if e.text.is_empty() {
            // A list item that goes, with its `,` and the line it was on.
            let prev = prev.trim().trim_matches(',').trim();
            out.push_str(&format!("{}:{line}: {prev} removed\n", slashed(&e.source)));
        } else {
            out.push_str(&format!(
                "{}:{line}: {prev} -> {}\n",
                slashed(&e.source),
                e.text
            ));
        }
    }
    for (page, aliases) in &plan.aliases {
        for alias in aliases {
            out.push_str(&format!("alias {alias} added to {}\n", slashed(page)));
        }
    }
    for (file, patterns) in &plan.prev_patterns {
        for p in patterns {
            out.push_str(&format!(
                "previous address pattern {p} added to {}\n",
                slashed(file)
            ));
        }
    }
    for (file, patterns) in &plan.replaced_patterns {
        for (prev, new) in patterns {
            out.push_str(&format!(
                "previous address pattern {prev} replaced by {new} in {}\n",
                slashed(file)
            ));
        }
    }
    for n in &plan.notes {
        out.push_str(&format!(
            "note: {}:{}: {}\n",
            slashed(&n.file),
            n.line,
            n.text
        ));
    }
    if dry_run {
        out.push_str("dry run: nothing was changed\n");
        print!("{out}");
        return ExitCode::SUCCESS;
    }
    match plan.apply(root) {
        Ok(()) => {
            print!("{out}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Writes a minimal site, then makes it a Git repository when `git` is installed.
fn new_site(path: &Path, npm: bool) -> ExitCode {
    let created = match new::scaffold(path, &new::NewOptions { npm }) {
        Ok(created) => created,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("Created a site in {}", path.display());
    for file in &created.files {
        println!("  {}", file.display());
    }
    match find_on_path("git") {
        None => println!(
            "git isn't installed, so the site isn't a Git repository yet; run `git init` in it later."
        ),
        Some(git) => {
            // Only `git init`, so the user's Git configuration can't run anything else.
            let status = std::process::Command::new(git)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_TEMPLATE_DIR")
                .env_remove("GIT_OBJECT_DIRECTORY")
                .env_remove("GIT_INDEX_FILE")
                .args(["init", "--quiet"])
                .arg(&created.root)
                .status();
            match status {
                Ok(s) if s.success() => println!("Initialised a Git repository."),
                Ok(s) => println!(
                    "`git init` failed ({s}), so the site isn't a Git repository yet; run `git init` in it later."
                ),
                Err(e) => println!(
                    "`git init` couldn't run ({e}), so the site isn't a Git repository yet; run `git init` in it later."
                ),
            }
        }
    }
    println!();
    println!("Next steps:");
    if path != Path::new(".") {
        println!("  cd {}", shell_quote(&path.to_string_lossy()));
    }
    if npm {
        println!("  npm install");
        println!("  npm run dev");
    } else {
        println!("  reuben serve");
    }
    ExitCode::SUCCESS
}

/// The first executable called `name` (`name.exe` on Windows) in a `PATH` entry.
fn find_on_path(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        // Empty and relative entries mean the current folder, which may hold a hostile `git`.
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(&file))
        .find(|candidate| is_executable(candidate))
}

/// A path as one shell word: bare when it is plain, otherwise in single quotes.
fn shell_quote(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars().all(|c| {
            c.is_alphanumeric()
                || matches!(c, '/' | '.' | '_' | '-' | '+' | ':' | '@' | '%' | ',' | '=')
        });
    if plain {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// The text of the file last read, so consecutive items on one file (reports are sorted by path) read it once.
#[derive(Default)]
struct LastSource {
    path: Option<PathBuf>,
    text: Option<String>,
}

impl LastSource {
    fn get(&mut self, path: &Path) -> Option<&str> {
        if self.path.as_deref() != Some(path) {
            self.text = std::fs::read_to_string(path).ok();
            self.path = Some(path.to_path_buf());
        }
        self.text.as_deref()
    }
}

fn write_findings<'a>(
    out: &mut impl std::io::Write,
    findings: impl IntoIterator<Item = &'a Finding>,
    root: &Path,
) -> std::io::Result<()> {
    let mut last = LastSource::default();
    for f in findings {
        write!(
            out,
            "{}",
            diagnostic::render_finding(f, last.get(&f.path), root)
        )?;
    }
    Ok(())
}

fn write_errors<'a>(
    out: &mut impl std::io::Write,
    errors: impl IntoIterator<Item = &'a Error>,
    root: &Path,
) -> std::io::Result<()> {
    let mut last = LastSource::default();
    for e in errors {
        write!(out, "{}", diagnostic::render(e, last.get(&e.path), root))?;
    }
    Ok(())
}

/// Streams to stderr through a buffer, so a site with many warnings never holds them all at once.
/// Stops quietly on the first write error.
fn print_findings<'a>(findings: impl IntoIterator<Item = &'a Finding>, root: &Path) {
    let mut out = std::io::BufWriter::new(std::io::stderr().lock());
    let _ = write_findings(&mut out, findings, root).and_then(|()| std::io::Write::flush(&mut out));
}

fn print_errors<'a>(errors: impl IntoIterator<Item = &'a Error>, root: &Path) {
    let mut out = std::io::BufWriter::new(std::io::stderr().lock());
    let _ = write_errors(&mut out, errors, root).and_then(|()| std::io::Write::flush(&mut out));
}

/// A failed build: the findings, then the errors, then the warning line, and the error count last.
fn print_failure(failure: &Failure, root: &Path) {
    for w in &failure.warnings {
        eprintln!("warning: {w}");
    }
    print_findings(&failure.findings, root);
    print_errors(&failure.errors, root);
    if let Some(line) = warning_summary(&failure.findings, failure.warnings.len()) {
        eprintln!("{line}");
    }
    eprintln!("{}", error_summary(&failure.errors));
}

/// A failed rebuild in `serve`: the findings that weren't in the last successful report, then the errors in full,
/// then the line with the new warnings and the error count. The last successful report stays the baseline, so the
/// rebuild that fixes the error doesn't count them as new again.
fn print_failure_since(failure: &Failure, reported: &Option<Reported>, root: &Path) {
    let Some(reported) = reported else {
        print_failure(failure, root);
        return;
    };
    let new = reported.new_findings(&failure.findings);
    let new_plain = reported.new_plain(&failure.warnings);
    for &i in &new_plain {
        eprintln!("warning: {}", failure.warnings[i]);
    }
    print_findings(new.iter().map(|&i| &failure.findings[i]), root);
    print_errors(&failure.errors, root);
    let files = finding_files(&failure.findings).len();
    let total = failure.findings.len() + failure.warnings.len();
    if let Some(line) = changes_summary(total, files, new.len() + new_plain.len(), 0) {
        eprintln!("{line}");
    }
    eprintln!("{}", error_summary(&failure.errors));
}

type Rendered = Result<(Output, BuildReport), Failure>;

/// One full load and render for `check`, with the script rules on unless the site disables them. The config comes back
/// even when the render fails.
fn check_render(
    root: &Path,
    env: &[String],
    drafts: bool,
    jobs: Option<usize>,
) -> (Option<Config>, Rendered) {
    let load = LoadOptions {
        envs: env.to_vec(),
        lint: true,
    };
    match Site::load_and_render(root, &load, &RenderOptions { drafts, jobs }) {
        Ok((site, rendered)) => (Some(site.config), rendered),
        Err(errors) => (None, Err(errors.into())),
    }
}

#[derive(Clone, Copy)]
struct CacheMode {
    clean: bool,
    no_cache: bool,
}

/// Writes the session to `.reuben-cache/`, or does nothing with `--no-cache`.
struct CacheSaver {
    dir: Option<PathBuf>,
    /// The last error printed, so a read-only folder warns once rather than after every save.
    last_error: Option<String>,
    /// A rebuild changed the session since the last save.
    pending: bool,
}

impl CacheSaver {
    /// Writes the session if a rebuild changed it since the last save.
    /// This may write the state left by a failed rebuild that followed a successful one, which is a valid cache:
    /// a failed warm rebuild keeps its results, and after a panic `save` writes nothing.
    fn save_pending(&mut self, session: &Incremental) {
        if std::mem::take(&mut self.pending) {
            self.save(session);
        }
    }

    fn save(&mut self, session: &Incremental) {
        let Some(dir) = &self.dir else { return };
        match session.save(dir) {
            Ok(_) => self.last_error = None,
            Err(e) => {
                let message = e.to_string();
                if self.last_error.as_deref() != Some(message.as_str()) {
                    eprintln!(
                        "warning: can't write the cache in {}: {message}",
                        dir.display()
                    );
                }
                self.last_error = Some(message);
            }
        }
    }
}

/// What the serve loop carries between rebuilds.
struct LoopState {
    watcher: Watcher,
    saver: CacheSaver,
    /// The warnings of the last successful rebuild, to print only what is new.
    reported: Option<Reported>,
}

fn serve(
    root: &Path,
    port: u16,
    drafts: bool,
    env: Vec<String>,
    jobs: Option<usize>,
    no_reload: bool,
    cache: CacheMode,
) -> ExitCode {
    let cache_path = cache_dir(root);
    if cache.clean
        && let Err(e) = remove_cache(&cache_path)
    {
        eprintln!("warning: can't delete {}: {e}", cache_path.display());
    }
    let load = LoadOptions {
        envs: env.to_vec(),
        lint: false,
    };
    let render = RenderOptions { drafts, jobs };
    // The session keeps every page's render between rebuilds and renders again only what a change can affect.
    let mut session = if cache.no_cache {
        Incremental::new(root, load, render)
    } else {
        Incremental::warm(root, load, render, &cache_path)
    };
    let mut saver = CacheSaver {
        dir: (!cache.no_cache).then_some(cache_path),
        last_error: None,
        pending: false,
    };
    let rebuilt = session.rebuild(&BTreeSet::new());
    let generation = rebuilt.generation();
    let Rebuilt {
        config,
        result: first,
        ..
    } = rebuilt;
    let mut reported = None;
    let output = match first {
        Ok((output, report)) => {
            print_new_warnings(&mut reported, &report, root);
            // Done with the findings, which the next rebuild splices its changes into.
            session.recycle(generation, report.findings);
            output
        }
        Err(failure) => {
            print_failure(&failure, root);
            return ExitCode::FAILURE;
        }
    };
    let live = if no_reload {
        LiveReload::Off
    } else {
        LiveReload::On
    };
    let server = match DevServer::start(&format!("127.0.0.1:{port}"), output, live) {
        Ok(server) => server,
        Err(e) => {
            eprintln!("error: cannot listen on 127.0.0.1:{port}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let (mut watcher, events) = match Watcher::new(&canonical) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("error: cannot watch {}: {e}", root.display());
            return ExitCode::FAILURE;
        }
    };
    for problem in watcher.sync(config.as_ref(), &env).problems {
        eprintln!("warning: {problem}");
    }
    // The output is already live, so writing the cache delays nothing.
    saver.save(&session);
    memory::give_back();
    println!("Serving at http://{}", server.local_addr());
    let mut state = LoopState {
        watcher,
        saver,
        reported,
    };

    let wakes = debounce(events, QUIET, MAX_WAIT, Some(IDLE_SAVE));
    for wake in wakes {
        let batch = match wake {
            Wake::Batch(batch) => batch,
            Wake::Idle => {
                state.saver.save_pending(&session);
                memory::give_back();
                continue;
            }
        };
        // Adding a watch can drop events for a moment (macOS restarts its event stream), so when the watches
        // change, one more rebuild picks up anything saved meanwhile: the session compares every file it depends
        // on, reported or not, so a missed event (`batch.rescan`) needs nothing more.
        let mut again = true;
        loop {
            let watches_changed =
                rebuild_and_serve(&mut session, &batch.paths, &env, root, &server, &mut state);
            if !(watches_changed && again) {
                break;
            }
            again = false;
        }
    }
    ExitCode::SUCCESS
}

/// One rebuild in the serve loop: the watches follow the new config before its output goes live, so an edit
/// made right after a page appears is never missed. Returns whether the watches changed.
fn rebuild_and_serve(
    session: &mut Incremental,
    changed: &BTreeSet<PathBuf>,
    env: &[String],
    root: &Path,
    server: &DevServer,
    state: &mut LoopState,
) -> bool {
    let LoopState {
        watcher,
        saver,
        reported,
    } = state;
    let started = Instant::now();
    // A panic in a rebuild is a failed rebuild, not the end of the server. The session may be half updated, so it
    // starts over and the next rebuild renders everything.
    let rebuilt = std::panic::catch_unwind(AssertUnwindSafe(|| session.rebuild(changed)));
    let (config, result, stats, generation) = match rebuilt {
        Ok(rebuilt) => {
            let generation = rebuilt.generation();
            (rebuilt.config, rebuilt.result, rebuilt.stats, generation)
        }
        Err(panic) => {
            session.reset();
            let message = panic
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".into());
            eprintln!("error: rebuild panicked: {message}");
            // A failure, so no generation is ever recycled.
            (None, Err(Vec::new().into()), Default::default(), 0)
        }
    };
    let synced = watcher.sync(config.as_ref(), env);
    for problem in &synced.problems {
        eprintln!("warning: {problem}");
    }
    match result {
        Ok((output, report)) => {
            server.replace(output);
            print_new_warnings(reported, &report, root);
            session.recycle(generation, report.findings);
            println!(
                "Rebuilt {} of {} in {} ms",
                stats.rendered,
                plural(stats.rendered + stats.reused, "page", "pages"),
                started.elapsed().as_millis()
            );
            // Written once edits pause, so a burst of them never waits on the cache.
            if stats.rendered > 0 {
                saver.pending = true;
            }
        }
        Err(failure) => {
            // Empty only after a panic, which has already been reported.
            if !failure.errors.is_empty() {
                print_failure_since(&failure, reported, root);
            }
            server.notify_error();
        }
    }
    // After the time it prints, since the output is already live.
    memory::give_back();
    synced.changed
}

fn print_warnings(report: &BuildReport, root: &Path) {
    for w in &report.warnings {
        eprintln!("warning: {w}");
    }
    print_findings(&report.findings, root);
    if let Some(line) = warning_summary(&report.findings, report.warnings.len()) {
        eprintln!("{line}");
    }
}

/// Passes a hash that is already a hash through, so the maps below don't hash twice.
#[derive(Default)]
struct Passthrough(u64);

impl std::hash::Hasher for Passthrough {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(b);
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = n;
    }
}

type Counts = HashMap<u64, usize, BuildHasherDefault<Passthrough>>;

/// A plain warning's identity: its text.
fn plain_identity(warning: &str) -> u64 {
    let mut h = DefaultHasher::new();
    0u8.hash(&mut h);
    warning.hash(&mut h);
    h.finish()
}

/// What a finding shows the user, so two findings with the same identity are the same warning: rule, message, file,
/// location, built-as target and include note. The snippet's text isn't included, so no file is read, and nothing
/// is copied: the fields are hashed where they are. A 64-bit hash can in theory take two warnings for one, which
/// would hide a new warning from the rebuild summary and nothing worse.
fn finding_identity(f: &Finding) -> u64 {
    let mut h = DefaultHasher::new();
    1u8.hash(&mut h);
    f.rule.id().hash(&mut h);
    f.message.hash(&mut h);
    f.path.as_os_str().hash(&mut h);
    f.location.hash(&mut h);
    f.built.hash(&mut h);
    f.include
        .as_ref()
        .map(|o| (o.file.as_os_str(), o.line))
        .hash(&mut h);
    h.finish()
}

/// How many times each warning appeared in the last successful report, to tell which of the next report's are new.
/// Repeats count: a warning is new for every occurrence beyond the previous count.
#[derive(Debug, Default)]
struct Reported {
    counts: Counts,
    /// The next report's counts; swapped in after a comparison, so the allocation is reused.
    scratch: Counts,
}

/// What changed between two reports: the positions of the new warnings, and how many are fixed.
#[derive(Debug, PartialEq, Eq)]
struct Changes {
    new_plain: Vec<usize>,
    new_findings: Vec<usize>,
    fixed: usize,
}

impl Reported {
    /// The positions of the `findings` that go beyond the last successful report's count of their identity, as
    /// `compare` would find them, but leaving the baseline as it is.
    fn new_findings(&self, findings: &[Finding]) -> Vec<usize> {
        let mut seen: Counts = Counts::default();
        let mut new = Vec::new();
        for (i, f) in findings.iter().enumerate() {
            let id = finding_identity(f);
            let n = seen.entry(id).or_insert(0);
            *n += 1;
            if *n > self.counts.get(&id).copied().unwrap_or(0) {
                new.push(i);
            }
        }
        new
    }

    /// The positions of the plain `warnings` that go beyond the last successful report's count of their identity,
    /// leaving the baseline as it is.
    fn new_plain(&self, warnings: &[String]) -> Vec<usize> {
        let mut seen: Counts = Counts::default();
        let mut new = Vec::new();
        for (i, w) in warnings.iter().enumerate() {
            let id = plain_identity(w);
            let n = seen.entry(id).or_insert(0);
            *n += 1;
            if *n > self.counts.get(&id).copied().unwrap_or(0) {
                new.push(i);
            }
        }
        new
    }

    /// Compares `report` with the last successful one and remembers it instead. The warnings it adds are the
    /// occurrences beyond the previous count of their identity, in the report's order; the fixed ones are the
    /// previous occurrences beyond the current count.
    fn compare(&mut self, report: &BuildReport) -> Changes {
        let (mut new_plain, mut new_findings) = (Vec::new(), Vec::new());
        let current = &mut self.scratch;
        current.clear();
        let mut seen = |id: u64| {
            let n = current.entry(id).or_insert(0);
            *n += 1;
            *n > self.counts.get(&id).copied().unwrap_or(0)
        };
        for (i, w) in report.warnings.iter().enumerate() {
            if seen(plain_identity(w)) {
                new_plain.push(i);
            }
        }
        for (i, f) in report.findings.iter().enumerate() {
            if seen(finding_identity(f)) {
                new_findings.push(i);
            }
        }
        let fixed = self
            .counts
            .iter()
            .map(|(id, &n)| n.saturating_sub(current.get(id).copied().unwrap_or(0)))
            .sum();
        std::mem::swap(&mut self.counts, &mut self.scratch);
        Changes {
            new_plain,
            new_findings,
            fixed,
        }
    }
}

/// The line after a rebuild: the total, and what is new or fixed since the last one. Nothing at all when there are
/// no warnings and none were fixed. The file count covers findings only: plain path-less warnings count in the total
/// but not in "in N files", and the clause is left out when there are no findings.
fn changes_summary(total: usize, files: usize, new: usize, fixed: usize) -> Option<String> {
    if total == 0 && fixed == 0 {
        return None;
    }
    let mut counts = plural(total, "warning", "warnings");
    if files > 0 {
        counts += &format!(" in {}", plural(files, "file", "files"));
    }
    Some(match (new, fixed) {
        (0, 0) => counts,
        (n, 0) => format!("{counts} ({n} new)"),
        (0, f) => format!("{counts} ({f} fixed)"),
        (n, f) => format!("{counts} ({n} new, {f} fixed)"),
    })
}

/// What `serve` prints after a successful rebuild: only the warnings that weren't in the last successful report,
/// then the summary. The first build prints everything. Remembers `report` as the one to compare with next.
fn print_new_warnings(reported: &mut Option<Reported>, report: &BuildReport, root: &Path) {
    let Some(previous) = reported.as_mut() else {
        print_warnings(report, root);
        let mut first = Reported::default();
        first.compare(report);
        *reported = Some(first);
        return;
    };
    let changes = previous.compare(report);
    for &i in &changes.new_plain {
        eprintln!("warning: {}", report.warnings[i]);
    }
    print_findings(
        changes.new_findings.iter().map(|&i| &report.findings[i]),
        root,
    );
    let total = report.findings.len() + report.warnings.len();
    let new = changes.new_plain.len() + changes.new_findings.len();
    let files = finding_files(&report.findings).len();
    if let Some(line) = changes_summary(total, files, new, changes.fixed) {
        eprintln!("{line}");
    }
}

fn summary(r: &BuildReport) -> String {
    let mut s = format!(
        "Built {}, copied {}",
        plural(r.pages_written, "page", "pages"),
        plural(r.static_copied, "static file", "static files"),
    );
    if r.drafts_skipped > 0 {
        s += &format!(" ({} skipped)", plural(r.drafts_skipped, "draft", "drafts"));
    }
    s
}

fn error_summary(errors: &[Error]) -> String {
    let files: HashSet<&Path> = errors.iter().map(|e| e.path.as_path()).collect();
    format!(
        "Found {} in {}",
        plural(errors.len(), "error", "errors"),
        plural(files.len(), "file", "files"),
    )
}

fn finding_files(findings: &[Finding]) -> HashSet<&Path> {
    findings.iter().map(|f| f.path.as_path()).collect()
}

/// The warning line of `build` and `serve`. Warnings are the findings plus `plain_warnings`, as in `check`; files
/// are the distinct paths of findings, since a plain warning has none.
fn warning_summary(findings: &[Finding], plain_warnings: usize) -> Option<String> {
    let warnings = findings.len() + plain_warnings;
    if warnings == 0 {
        return None;
    }
    let counts = plural(warnings, "warning", "warnings");
    Some(match finding_files(findings).len() {
        0 => counts,
        files => format!("{counts} in {}", plural(files, "file", "files")),
    })
}

/// The last line of `check`. Warnings are the findings plus `plain_warnings`; files are the distinct paths of
/// findings and errors.
fn check_summary(errors: &[Error], findings: &[Finding], plain_warnings: usize) -> String {
    let mut files = finding_files(findings);
    files.extend(errors.iter().map(|e| e.path.as_path()));
    let warnings = findings.len() + plain_warnings;
    let counts = match (errors.is_empty(), warnings) {
        (_, 0) => plural(errors.len(), "error", "errors"),
        (true, _) => plural(warnings, "warning", "warnings"),
        (false, _) => format!(
            "{} and {}",
            plural(errors.len(), "error", "errors"),
            plural(warnings, "warning", "warnings")
        ),
    };
    if files.is_empty() {
        format!("Found {counts}")
    } else {
        format!("Found {counts} in {}", plural(files.len(), "file", "files"))
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

#[cfg(test)]
mod tests {
    use super::*;
    use reuben_a11y::Rule;
    use reuben_core::doc::Span;

    fn finding(dir: &Path, line: usize, message: &str) -> Finding {
        Finding {
            path: dir.join("p.md"),
            instance: None,
            location: Some(Span { line, column: 1 }),
            rule: Rule::LinkText,
            message: message.into(),
            include: None,
            built: None,
        }
    }

    fn report(warnings: &[&str], findings: Vec<Finding>) -> BuildReport {
        BuildReport {
            warnings: warnings.iter().map(|w| w.to_string()).collect(),
            findings,
            pages_written: 0,
            static_copied: 0,
            drafts_skipped: 0,
        }
    }

    fn compare(before: &BuildReport, after: &BuildReport) -> Changes {
        let mut previous = Reported::default();
        previous.compare(before);
        previous.compare(after)
    }

    #[test]
    fn findings_render_as_if_each_file_were_read_per_finding() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("p.md"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(dir.join("q.md"), "alpha\nbeta\n").unwrap();
        let on = |name: &str, line: usize| Finding {
            path: dir.join(name),
            ..finding(dir, line, "m")
        };
        let findings = vec![
            on("p.md", 1),
            on("p.md", 3),
            on("q.md", 2),
            on("p.md", 2),
            on("missing.md", 1),
        ];
        let expected: String = findings
            .iter()
            .map(|f| {
                let source = std::fs::read_to_string(&f.path).ok();
                diagnostic::render_finding(f, source.as_deref(), dir)
            })
            .collect();
        let mut out = Vec::new();
        write_findings(&mut out, &findings, dir).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), expected);
    }

    #[test]
    fn errors_render_as_if_each_file_were_read_per_error() {
        use reuben_core::error::ErrorKind;
        use reuben_core::script::ScriptError;
        let tmp = assert_fs::TempDir::new().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("p.md"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(dir.join("q.md"), "alpha\nbeta\n").unwrap();
        let on = |name: &str, line: usize| {
            Error::new(
                dir.join(name),
                ErrorKind::Script(Box::new(ScriptError {
                    message: "bad".into(),
                    location: Some(Span { line, column: 1 }),
                    stack: vec![],
                    pages: vec![],
                })),
            )
        };
        let errors = vec![
            on("p.md", 1),
            on("p.md", 3),
            on("q.md", 2),
            on("p.md", 2),
            on("missing.md", 1),
        ];
        let expected: String = errors
            .iter()
            .map(|e| {
                let source = std::fs::read_to_string(&e.path).ok();
                diagnostic::render(e, source.as_deref(), dir)
            })
            .collect();
        let mut out = Vec::new();
        write_errors(&mut out, &errors, dir).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), expected);
    }

    #[test]
    fn same_warnings_are_unchanged() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let r = report(&["x"], vec![finding(tmp.path(), 1, "m")]);
        let c = compare(&r, &r);
        assert_eq!((c.new_plain, c.new_findings, c.fixed), (vec![], vec![], 0));
    }

    #[test]
    fn counts_new_and_fixed_by_position_in_the_report() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let before = report(
            &["x"],
            vec![finding(tmp.path(), 1, "m"), finding(tmp.path(), 2, "m")],
        );
        let after = report(
            &["y"],
            vec![finding(tmp.path(), 2, "m"), finding(tmp.path(), 3, "m")],
        );
        let c = compare(&before, &after);
        assert_eq!(
            (c.new_plain, c.new_findings, c.fixed),
            (vec![0], vec![1], 2)
        );
    }

    #[test]
    fn a_moved_line_is_one_fixed_and_one_new() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let before = report(&[], vec![finding(tmp.path(), 1, "m")]);
        let after = report(&[], vec![finding(tmp.path(), 2, "m")]);
        let c = compare(&before, &after);
        assert_eq!((c.new_findings, c.fixed), (vec![0], 1));
    }

    #[test]
    fn the_source_text_is_not_compared_and_no_file_is_read() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let r = report(&[], vec![finding(tmp.path(), 1, "m")]);
        std::fs::write(tmp.path().join("p.md"), "one\n").unwrap();
        let mut previous = Reported::default();
        previous.compare(&r);
        std::fs::write(tmp.path().join("p.md"), "two\n").unwrap();
        let c = previous.compare(&r);
        assert_eq!((c.new_findings, c.fixed), (vec![], 0));
        let missing = report(&[], vec![finding(&tmp.path().join("gone"), 1, "m")]);
        assert_eq!(compare(&missing, &missing).fixed, 0);
    }

    #[test]
    fn built_target_and_include_tell_findings_apart() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let base = Finding {
            location: None,
            ..finding(tmp.path(), 1, "m")
        };
        let built = |name: &str, line| Finding {
            built: Some((name.into(), line)),
            ..base.clone()
        };
        let before = report(&[], vec![built("a/index.html", 3)]);
        let after = report(
            &[],
            vec![built("a/index.html", 3), built("b/index.html", 3)],
        );
        let c = compare(&before, &after);
        assert_eq!((c.new_findings, c.fixed), (vec![1], 0));
    }

    #[test]
    fn repeated_warnings_are_counted() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let x = || finding(tmp.path(), 1, "x");
        let y = || finding(tmp.path(), 2, "y");
        let c = compare(
            &report(&["p"], vec![x()]),
            &report(&["p", "p"], vec![x(), x()]),
        );
        assert_eq!(
            (c.new_plain, c.new_findings, c.fixed),
            (vec![1], vec![1], 0)
        );
        let c = compare(
            &report(&["p", "p"], vec![x(), x()]),
            &report(&["p"], vec![x()]),
        );
        assert_eq!((c.new_plain, c.new_findings, c.fixed), (vec![], vec![], 2));
        let c = compare(&report(&[], vec![x(), x(), y()]), &report(&[], vec![y()]));
        assert_eq!((c.new_findings, c.fixed), (vec![], 2));
    }

    #[test]
    fn comparing_again_uses_the_last_report() {
        let tmp = assert_fs::TempDir::new().unwrap();
        let x = finding(tmp.path(), 1, "x");
        let mut reported = Reported::default();
        assert_eq!(
            reported.compare(&report(&[], vec![x.clone()])).new_findings,
            vec![0]
        );
        let c = reported.compare(&report(&[], vec![x.clone()]));
        assert_eq!((c.new_findings, c.fixed), (vec![], 0));
        let c = reported.compare(&report(&[], vec![]));
        assert_eq!(c.fixed, 1);
    }

    #[test]
    fn summary_wording() {
        assert_eq!(changes_summary(0, 0, 0, 0), None);
        assert_eq!(changes_summary(2, 0, 0, 0).as_deref(), Some("2 warnings"));
        assert_eq!(
            changes_summary(2, 0, 1, 0).as_deref(),
            Some("2 warnings (1 new)")
        );
        assert_eq!(
            changes_summary(1, 1, 0, 0).as_deref(),
            Some("1 warning in 1 file")
        );
        assert_eq!(
            changes_summary(3, 2, 1, 2).as_deref(),
            Some("3 warnings in 2 files (1 new, 2 fixed)")
        );
        assert_eq!(
            changes_summary(2, 1, 0, 1).as_deref(),
            Some("2 warnings in 1 file (1 fixed)")
        );
        assert_eq!(
            changes_summary(55000, 0, 3, 1).as_deref(),
            Some("55000 warnings (3 new, 1 fixed)")
        );
        assert_eq!(
            changes_summary(0, 0, 0, 2).as_deref(),
            Some("0 warnings (2 fixed)")
        );
    }
}
