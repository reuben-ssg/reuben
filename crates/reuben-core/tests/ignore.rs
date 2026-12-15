//! `ignore`: globs of site paths that no build reads.

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use assert_fs::prelude::*;
use reuben_core::config::load;
use reuben_core::site::{BuildOptions, Site};

fn site(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        tmp.child(path).write_str(text).unwrap();
    }
    tmp
}

fn build(root: &Path) -> Result<(), String> {
    let site = Site::load(root).map_err(|e| format!("{e:?}"))?;
    if !site.load_errors.is_empty() {
        return Err(format!("{:?}", site.load_errors));
    }
    site.build(&BuildOptions {
        drafts: false,
        out: root.join("dist"),
        jobs: None,
    })
    .map(|_| ())
    .map_err(|e| format!("{e:?}"))
}

fn page(body: &str) -> String {
    format!("---\ntitle: T\n---\n{body}\n")
}

#[test]
fn the_default_ignores_dot_paths_under_content() {
    let tmp = site(&[("reuben.toml", "")]);
    let config = load(tmp.path(), &[]).unwrap();
    assert_eq!(config.ignore.globs().collect::<Vec<_>>(), ["content/**/.*"]);
}

#[test]
fn a_config_file_replaces_the_default() {
    let tmp = site(&[
        ("reuben.toml", "ignore = [\"content/a\"]\n"),
        ("reuben.x.toml", "ignore = [\"content/b\", \"static/c\"]\n"),
    ]);
    let base = load(tmp.path(), &[]).unwrap();
    assert_eq!(base.ignore.globs().collect::<Vec<_>>(), ["content/a"]);
    let x = load(tmp.path(), &["x".into()]).unwrap();
    assert_eq!(
        x.ignore.globs().collect::<Vec<_>>(),
        ["content/b", "static/c"]
    );
}

#[test]
fn ignore_can_come_from_an_included_file() {
    let tmp = site(&[
        ("reuben.toml", "include = [\"conf/*.toml\"]\n"),
        ("conf/i.toml", "ignore = [\"content/wip\"]\n"),
    ]);
    let config = load(tmp.path(), &[]).unwrap();
    assert_eq!(config.ignore.globs().collect::<Vec<_>>(), ["content/wip"]);
}

#[test]
fn every_bad_glob_is_reported_on_the_file_that_set_it() {
    let tmp = site(&[
        ("reuben.toml", "include = [\"conf/*.toml\"]\ntitel = 1\n"),
        (
            "conf/i.toml",
            "ignore = [\"[\", \"/x\", \"../x\", \"ok/*\"]\n",
        ),
    ]);
    let errors = load(tmp.path(), &[]).unwrap_err();
    let on_file = errors
        .iter()
        .filter(|e| e.path.ends_with("conf/i.toml"))
        .count();
    assert_eq!(on_file, 3, "{errors:?}");
    assert_eq!(errors.len(), 4, "{errors:?}");
}

#[test]
fn ignored_inputs_are_left_out_of_the_build() {
    let tmp = site(&[
        (
            "reuben.toml",
            "ignore = [\"content/wip\", \"static/secret.txt\", \"data/skip.toml\", \"includes/skip.md\", \"modules/skip.rhai\", \"layouts/skip.html\"]\n",
        ),
        ("content/index.md", &page("home")),
        ("content/wip/draft.md", &page("{{ nope( }}")),
        ("content/wip/_dir.toml", "this is not toml"),
        ("static/secret.txt", "s"),
        ("static/kept.txt", "k"),
        ("data/skip.toml", "this is not toml"),
        ("includes/skip.md", "{{ nope( }}"),
        ("modules/skip.rhai", "fn ("),
        ("layouts/skip.html", "{{ nope( }}"),
    ]);
    build(tmp.path()).unwrap();
    let dist = tmp.path().join("dist");
    assert!(dist.join("index.html").is_file());
    assert!(dist.join("kept.txt").is_file());
    assert!(!dist.join("secret.txt").exists());
    assert!(!dist.join("wip").exists());
}

#[test]
fn a_link_to_an_ignored_page_is_broken() {
    for target in ["@/wip/draft.md", "wip/draft.md"] {
        let tmp = site(&[
            (
                "reuben.toml",
                "ignore = [\"content/wip\", \"static/secret.txt\"]\n",
            ),
            ("content/index.md", &page(&format!("[x]({target})"))),
            ("content/wip/draft.md", &page("d")),
            ("static/secret.txt", "s"),
        ]);
        assert!(build(tmp.path()).is_err(), "{target}");
    }
}

#[test]
fn a_dir_toml_in_a_dot_folder_is_not_read() {
    let tmp = site(&[
        ("content/index.md", &page("home")),
        ("content/.prev/_dir.toml", "this is not toml"),
    ]);
    build(tmp.path()).unwrap();
}

#[test]
fn well_known_static_files_still_copy() {
    let tmp = site(&[
        ("content/index.md", &page("home")),
        ("static/.well-known/security.txt", "x"),
        ("static/.htaccess", "x"),
    ]);
    build(tmp.path()).unwrap();
    assert!(tmp.path().join("dist/.well-known/security.txt").is_file());
    assert!(tmp.path().join("dist/.htaccess").is_file());
}

#[test]
fn an_ignored_layout_include_or_module_falls_through_to_the_theme() {
    // The theme is a sibling folder, outside the site, so `ignore` never matches it.
    let outer = site(&[
        (
            "site/reuben.toml",
            "theme = \"../theme\"\nignore = [\"layouts/default.html\", \"includes/n.md\", \"modules/m.rhai\"]\n",
        ),
        (
            "site/content/index.md",
            &page("{{ include(\"n.md\") }} {{ import \"m\" as m; m::f() }}"),
        ),
        ("site/layouts/default.html", "SITE {{ content }}"),
        ("site/includes/n.md", "site-include"),
        ("site/modules/m.rhai", "fn f() { \"site-module\" }"),
        ("theme/layouts/default.html", "THEME {{ content }}"),
        ("theme/includes/n.md", "theme-include"),
        ("theme/modules/m.rhai", "fn f() { \"theme-module\" }"),
    ]);
    let root = outer.path().join("site");
    build(&root).unwrap();
    let html = fs::read_to_string(root.join("dist/index.html")).unwrap();
    assert!(html.contains("THEME"), "{html}");
    assert!(html.contains("theme-include"), "{html}");
    assert!(html.contains("theme-module"), "{html}");
}

#[test]
fn an_ignored_include_with_no_theme_is_not_found() {
    let tmp = site(&[
        ("reuben.toml", "ignore = [\"includes/n.md\"]\n"),
        ("content/index.md", &page("{{ include(\"n.md\") }}")),
        ("includes/n.md", "site-include"),
    ]);
    let err = build(tmp.path()).unwrap_err();
    assert!(err.contains("n.md"), "{err}");
}

#[test]
fn a_theme_inside_the_site_is_matched() {
    let tmp = site(&[
        (
            "reuben.toml",
            "theme = \"theme\"\nignore = [\"theme/static/x.txt\"]\n",
        ),
        ("content/index.md", &page("home")),
        ("theme/static/x.txt", "x"),
        ("theme/static/y.txt", "y"),
    ]);
    build(tmp.path()).unwrap();
    assert!(!tmp.path().join("dist/x.txt").exists());
    assert!(tmp.path().join("dist/y.txt").is_file());
}

#[cfg(unix)]
#[test]
fn a_theme_inside_the_site_named_by_another_path_is_matched() {
    let outer = TempDir::new().unwrap();
    let real = outer.path().join("site");
    fs::create_dir_all(real.join("content")).unwrap();
    fs::create_dir_all(real.join("theme/static")).unwrap();
    // The theme by its full path, and the site through a link, so neither path starts with the other.
    let theme = real.join("theme").canonicalize().unwrap();
    fs::write(
        real.join("reuben.toml"),
        format!(
            "theme = {:?}\nignore = [\"theme/static/x.txt\"]\n",
            theme.to_str().unwrap()
        ),
    )
    .unwrap();
    fs::write(real.join("content/index.md"), page("home")).unwrap();
    fs::write(real.join("theme/static/x.txt"), "x").unwrap();
    let root = outer.path().join("link");
    std::os::unix::fs::symlink(&real, &root).unwrap();
    build(&root).unwrap();
    assert!(!root.join("dist/x.txt").exists());
}

#[test]
fn a_theme_named_through_the_parent_folder_is_matched() {
    let outer = TempDir::new().unwrap();
    let root = outer.path().join("site");
    fs::create_dir_all(root.join("content")).unwrap();
    fs::create_dir_all(root.join("theme/static")).unwrap();
    fs::write(
        root.join("reuben.toml"),
        "theme = \"../site/theme\"\nignore = [\"theme/static/x.txt\"]\n",
    )
    .unwrap();
    fs::write(root.join("content/index.md"), page("home")).unwrap();
    fs::write(root.join("theme/static/x.txt"), "x").unwrap();
    build(&root).unwrap();
    assert!(!root.join("dist/x.txt").exists());
}

#[cfg(unix)]
#[test]
fn a_linked_theme_folder_is_matched_by_its_own_name() {
    let tmp = site(&[
        (
            "reuben.toml",
            "theme = \"theme\"\nignore = [\"theme/static/x.txt\"]\n",
        ),
        ("content/index.md", &page("home")),
        ("vendor/t/static/x.txt", "x"),
    ]);
    std::os::unix::fs::symlink(tmp.path().join("vendor/t"), tmp.path().join("theme")).unwrap();
    build(tmp.path()).unwrap();
    assert!(!tmp.path().join("dist/x.txt").exists());
}

#[test]
fn an_ignored_css_import_is_an_error() {
    let tmp = site(&[
        ("reuben.toml", "ignore = [\"static/_hidden.css\"]\n"),
        ("content/index.md", &page("home")),
        ("static/main.css", "@import \"_hidden.css\";\na{color:red}"),
        ("static/_hidden.css", "b{color:blue}"),
    ]);
    let err = build(tmp.path()).unwrap_err();
    assert!(err.contains("ignore"), "{err}");
}

#[test]
fn an_ignored_sidecar_is_not_found_in_a_folder_the_walk_cant_vouch_for() {
    // A non-ASCII name makes the walk ask the filesystem about the folder's sidecars.
    let tmp = site(&[
        ("reuben.toml", "ignore = [\"content/a.rhai\"]\n"),
        ("content/index.md", &page("home")),
        ("content/a.md", &page("{{ f() }}")),
        ("content/a.rhai", "fn f() { \"SIDECAR\" }"),
        ("content/\u{e9}.txt", "e"),
    ]);
    let err = build(tmp.path()).unwrap_err();
    assert!(err.contains("f"), "{err}");
}

#[test]
fn a_build_skips_editor_temp_files() {
    let tmp = site(&[
        ("content/index.md", &page("home")),
        ("static/report.tmp", "t"),
        ("static/.#a.css", "lock"),
        ("static/a.css.kate-swp", "swap"),
        ("static/.goutputstream-X1", "g"),
        ("static/kept.txt", "k"),
    ]);
    build(tmp.path()).unwrap();
    let dist = tmp.path().join("dist");
    assert!(dist.join("kept.txt").is_file());
    for skipped in [
        "report.tmp",
        ".#a.css",
        "a.css.kate-swp",
        ".goutputstream-X1",
    ] {
        assert!(!dist.join(skipped).exists(), "{skipped}");
    }
}

#[test]
fn load_data_of_an_ignored_or_temp_file_is_an_error_naming_why() {
    let tmp = site(&[
        ("reuben.toml", ""),
        (
            "content/a.md",
            &page("{{ load_data(\"content/.notes/x.json\").v }}"),
        ),
        ("content/b.md", &page("{{ load_data(\"./data/x.tmp\").v }}")),
        ("content/.notes/x.json", "{\"v\":\"SECRET\"}"),
        ("data/x.tmp", "{\"v\":\"TEMP\"}"),
    ]);
    let err = build(tmp.path()).unwrap_err();
    assert!(
        err.contains("content/.notes/x.json") && err.contains("content/**/.*"),
        "{err}"
    );
    assert!(err.contains("x.tmp") && err.contains("temp file"), "{err}");
}

#[test]
fn load_data_of_a_kept_file_still_reads_it() {
    let tmp = site(&[
        ("reuben.toml", "ignore = [\"content/drafts\"]\n"),
        ("content/index.md", &page("hi")),
        ("content/.notes/x.json", "{\"v\":\"KEPT\"}"),
        (
            "layouts/default.html",
            "{{ content }} {{ load_data(\"content/.notes/x.json\").v }}\n",
        ),
    ]);
    build(tmp.path()).unwrap();
    let out = fs::read_to_string(tmp.path().join("dist/index.html")).unwrap();
    assert!(out.contains("KEPT"), "{out}");
}

#[test]
fn load_data_of_a_missing_ignored_file_names_the_glob() {
    let tmp = site(&[
        ("reuben.toml", ""),
        (
            "content/a.md",
            &page("{{ load_data(\"content/.notes/gone.json\").v }}"),
        ),
    ]);
    let err = build(tmp.path()).unwrap_err();
    assert!(err.contains("content/**/.*"), "{err}");
}

#[cfg(unix)]
#[test]
fn load_data_through_a_link_into_an_ignored_folder_is_an_error() {
    let tmp = site(&[
        ("reuben.toml", ""),
        (
            "content/a.md",
            &page("{{ load_data(\"data/link/x.json\").v }}"),
        ),
        ("content/.notes/x.json", "{\"v\":\"SECRET\"}"),
    ]);
    fs::create_dir_all(tmp.path().join("data")).unwrap();
    std::os::unix::fs::symlink(
        tmp.path().join("content/.notes"),
        tmp.path().join("data/link"),
    )
    .unwrap();
    let err = build(tmp.path()).unwrap_err();
    assert!(err.contains("content/**/.*"), "{err}");
}
