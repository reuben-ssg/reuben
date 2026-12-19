# reuben

The tastiest static site generator available.
Chips and pickle included.

Reuben is a static site generator written in Rust.
It's built on rye: [Rhai](https://rhai.rs) scripting runs inside your Markdown at build time, with access to collections and page data.
Shared functions live in Rhai modules that a folder's `_dir.toml` binds by name, and in folder scripts that a `_dir.toml` names.
An include sees only the values passed to it, plus `site` and `data`, so every variable a page uses can be traced back to where it was passed in.

Reuben is in early development: `reuben new`, `build`, `serve`, `check`, `explain` and `mv` work today, but anything may still change.

## Install

In a site project, add Reuben as a dev dependency from npm:

```sh
npm install --save-dev @reuben-ssg/reuben
```

The npm package installs the prebuilt `reuben` command, so run it with `npx reuben build`.

To install the `reuben` command from source with Cargo:

```sh
cargo install reuben
```

To install a prebuilt binary on macOS or Linux with the shell installer from the latest GitHub Release:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/reuben-ssg/reuben/releases/latest/download/reuben-installer.sh | sh
```

On Windows, use the PowerShell installer from the same release:

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/reuben-ssg/reuben/releases/latest/download/reuben-installer.ps1 | iex"
```

## Checks

Every build checks each page for accessibility problems, on both the Markdown tree and the final HTML.
`reuben check` also checks the site's scripts, with `missing-field` and `shadowed-function`, the script checks.
Findings print as warnings with the file and line that caused them.
They never fail a build, and they fail `reuben check` only with `--fail-on-warning`.

| Rule                | What it checks                                                                                       |
| ------------------- | ---------------------------------------------------------------------------------------------------- |
| `heading-order`     | Headings don't skip a level on the way down.                                                         |
| `link-text`         | Links have text that says where they go.                                                             |
| `img-alt`           | Images have an alt attribute, which may be empty for decoration.                                     |
| `heading-id-unique` | No two headings on a page share an id.                                                               |
| `table-header`      | Tables have a header row or column.                                                                  |
| `html-lang`         | The html element declares a language.                                                                |
| `page-title`        | The page has a non-empty title.                                                                      |
| `single-h1`         | The page has exactly one h1.                                                                         |
| `main-landmark`     | The page has a main landmark.                                                                        |
| `id-unique`         | No two elements on a page share an id.                                                               |
| `form-label`        | Form controls have a label.                                                                          |
| `link-target`       | Internal links point at a page or file that is built.                                                |
| `region-name`       | Focusable regions, such as code blocks and tables, have a name.                                      |
| `missing-field`     | A script reads a field that no page or data file has.                                                |
| `shadowed-function` | A script function replaces a Reuben helper, a Rhai built-in or a function an earlier script defines. |

`missing-field` doesn't warn about a read the script guards, as in `if "x" in page { page.x }`, `page.x ?? default` or `page.x?.y`.

The script checks read every script on the site a second time, so `reuben check` runs them, while `build` and `serve` run them only when `reuben.toml` turns them on:

```toml
[a11y]
enable = ["missing-field", "shadowed-function"]
```

`region-name` runs only when one of the rules from `html-lang` to `link-target` is on too, because those rules decide whether Reuben reads the finished HTML of each page a second time.

A finding looks like this:

```text
warning[link-target]: links to `/about/`, which isn't built
  --> content/index.md (built as index.html, line 12)
```

### Switching rules off

List rule ids under `a11y.disable` to switch them off.
For the whole site, put them in `reuben.toml`:

```toml
[a11y]
disable = ["main-landmark", "html-lang"]
```

For every page in a directory and the directories below it, put the same table in that directory's `_dir.toml`.
For one page, put it in the page's front matter:

```yaml
---
title: Gallery
a11y:
  disable: [img-alt]
---
```

Each level adds to the ones above it, so a page skips every rule switched off in `reuben.toml`, in any `_dir.toml` on its path, and in its own front matter.
A rule switched off at one level can't be switched back on below it.
The script rules, `missing-field` and `shadowed-function`, work on code rather than on pages, so a `_dir.toml` or front matter `a11y.disable` covers only that page's own blocks and sidecar.
Folder scripts, like layouts, includes and modules, follow `reuben.toml` only.
A rule in `a11y.disable` in `reuben.toml` stays off even when `a11y.enable` lists it, and in `reuben check` too.
An id that isn't a rule is an error, reported against the file it's in.

### `reuben build`

`reuben build` writes the site to `dist/`, or to the folder `--out` names.
Add `--drafts` to include draft pages and `--env <name>` to merge `reuben.<name>.toml`, repeating it to merge several in order.
A plain `build` renders everything and neither reads nor writes `.reuben-cache/`.
Add `--cached` to build from that folder and update it, which renders only what changed and keeps the unchanged files in `dist/`.
Add `--clean` to delete `.reuben-cache/` and the output folder first.
`--cached` can't be combined with `--clean`.

A build skips editor temp files, and the paths that `ignore` in `reuben.toml` lists as globs, such as `ignore = ["content/**/.*", "content/drafts"]`.
Setting `ignore` replaces its default, `["content/**/.*"]`, which skips dot files and folders under `content/`.

### `reuben serve`

`reuben serve` builds the site in memory, serves it on `127.0.0.1`, rebuilds when a file changes and reloads the browser.
Add `--drafts` to include draft pages, `--env <name>` (repeatable) to merge `reuben.<name>.toml`, and `--no-reload` to skip the reload script.
Add `--clean` to delete `.reuben-cache/` before starting, and `--no-cache` to neither read nor write it.

The first build prints every warning, as `build` does.
After a rebuild, `serve` prints only the warnings that weren't in the last successful build, then a line such as `55000 warnings in 2 files (3 new, 1 fixed)`.
A rebuild that fails prints its errors in full, and only the warnings that weren't in the last successful build.
A warning whose line moved counts as one fixed and one new.

`.reuben-cache/` is a folder at the site root where `serve` and `build --cached` save what they rendered, so the next start renders only what changed in between.
`serve` starts from it by default, and `build` only with `--cached`, since a plain `build` renders everything and doesn't read or write it.
The cache is kept for the site root as you give it, so running from another spelling of the same root, such as an absolute path instead of `.`, starts cold, which is only slower.
To tell which files changed, `--cached` trusts each file's size and modification time, as Git and Cargo do.
Deleting the folder is always safe: the next start renders everything and writes it again.
If the folder can't be written, `serve` and `build --cached` print a warning and carry on.
`reuben new` adds it to the site's `.gitignore`, and a site made some other way should ignore it too.

### `reuben check` in CI

`reuben check` loads and renders the site like `reuben build` but writes nothing.
It prints every error and every warning, then a summary line.
It exits 1 on any error, and on warnings only with `--fail-on-warning`, so it can gate a CI job:

```bash
reuben check --fail-on-warning
```

Add `--drafts` to check draft pages too, and `--env <name>` (repeatable) to check with `reuben.<name>.toml` merged in.

### `reuben explain`

`reuben explain <page>` lists every name in scope for one page, such as `page.title`, `site.base_url`, collections, folder scripts and helpers, with its value and the file and line that set it.
The page can be a source path like `content/blog/x.md` or `blog/x.md`, or a URL like `/blog/x/`.

```bash
reuben explain /blog/x/
```

Explaining a folder script itself names the `_dir.toml` files that name it, after any error in the script, since a folder script is explained through a page beneath it.
It exits 1 if loading the site found errors, after printing them.

### `reuben mv`

`reuben mv <from> <to>` moves a page, a folder or a static file and rewrites every link to it, and the collection folders and folder scripts that name what moved; a moved page keeps its previous address in its `aliases`.

```bash
reuben mv content/notes/hello.md content/blog/hello.md
reuben mv content/docs content/guide --dry-run
```

It lists every problem that would break the site, such as a script naming the page by its path, and then changes nothing; `--dry-run` prints the plan without making it.
It reads `reuben.toml` without any environment, so an `ignore` set only in a `reuben.<name>.toml` doesn't apply to it.

## Collections

Every top-level folder of `content/` is a collection, so the pages under `content/blog/` are `collections.blog` in scripts.
An entry in `[collections]` can span several folders, leave some out and filter what's left:

```toml
[collections.writing]
folders = ["blog", "essays"]
exclude = ["blog/archived"]
where = "page.featured == true"
sort = "-date"
```

That gives `collections.writing` beside `collections.blog` and `collections.essays`, and its tree has one child per folder.
`where` is a Rhai expression that sees `page`, without `toc` and `collections`, and only Rhai's own functions.
For now it can't see `site` or `data`; a later release may widen what it sees.
A `where` or `exclude` in a folder's own entry, such as `[collections.blog]`, filters that folder's collection too.
`page.collection` names the collection of the page's top-level folder, the one its layout comes from, even when a `where` or `exclude` leaves the page out of it.
`page.collections` lists every collection the page is in.

## Folder scripts

A `_dir.toml` can name Rhai scripts that run for every page in its folder and below it, before the page's own sidecar:

```toml
# content/blog/_dir.toml
scripts = ["blog-helpers.rhai", "../shared/cards.rhai"]
```

Each path is relative to the `_dir.toml` and must be a `.rhai` file inside `content/`, which is never published.
The outermost folder's scripts run first, then each inner folder's in list order, then the sidecar, and each sees the variables, functions and imports of the ones before it.
Their functions reach the page's blocks and its layout, as a sidecar's do.
A later function with the same name and number of parameters replaces an earlier one, and `shadowed-function` says where.
A function keeps calling the versions defined before it, and a `private` function stays in its own script.

## Linking to pages

Link to a page by naming its source file, and Reuben writes the page's real URL into the built site.
Links then keep working when a page moves or its URL changes.

```markdown
See the [scope guide](@/writing-guide/style/scope.md#assumptions).
```

builds to `<a href="/writing-guide/style/scope/#assumptions">`.

There are two forms:

- `@/path.md` starts at `content/`, so `@/writing-guide/style/scope.md` always means that file.
- A relative path such as `scope.md`, `./scope.md` or `../style/scope.md` starts at the folder of the page that contains the link.

A destination is a source link when it starts with `@/`, or when it has no scheme, doesn't start with `/` or `#`, and its path ends in `.md`.
A fragment (`#assumptions`) or query (`?x=1`) is kept as written.
Any other link builds exactly as before, and a link that starts with `/` is a plain URL even if it ends in `.md`.
Raw HTML links aren't rewritten.

Every source link that can't be resolved is a build error at the link's file and line, reported with all the other errors in the run:

```text
error: no page `_index.md`; did you mean `index.md`?
  --> content/a.md:4:1
```

| Message                                                 | Cause                                                              |
| ------------------------------------------------------- | ------------------------------------------------------------------ |
| ``no page `x.md` ``                                     | No such file under `content/`, with a suggestion when one is near. |
| ``links to `x.md`, a draft that isn't built ...``       | The target is a draft and the build isn't using `--drafts`.        |
| ``link `../../x.md` points outside content/``           | The path climbs above `content/`.                                  |
| ``link `@/x.txt` must name a .md file``                 | An `@/` link to something that isn't Markdown.                     |
| ``links to `#id` on `x.md`, which has no such id``      | The target page's built HTML has no element with that id.          |

There is no `_index.md` alias: link to `index.md`.
These are errors, not accessibility findings, so `a11y.disable` doesn't switch them off.

Layouts and includes can use the same forms with `url_for`, which is how to link from outside Markdown, such as a navigation bar:

```html
<a href="{{ url_for("@/portfolio/index.md") }}">Portfolio</a>
```

`url_for` joins the full `base_url`, so the result also works in feeds, while a Markdown source link gets only the base path, such as `/sub/writing-guide/`, so the output stays portable between hosts.
Relative paths resolve against the page being built, including in a layout it uses, so use `@/` in layouts shared across folders.
A relative path in `markdown()` output resolves the same way.
An include is rendered once and shared by every page that uses it, so it has no page to resolve against.
A relative link in an include, whether in its Markdown, in `url_for` or in `markdown()`, is an error: use `@/`, a root-relative URL or a `#fragment` there.
The fragment check covers only the Markdown of a page, not `url_for` results or links inside `markdown()` output, because that text may land anywhere on the page.
A `markdown()` link is still resolved, and a missing file there is an error, but its `#fragment` isn't checked.
Outside a page being built, such as in a `data/` file, `url_for` and `markdown()` can't resolve a source link, so it is an error there.

Made with love by [@nickvigilante](https://github.com/nickvigilante).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
