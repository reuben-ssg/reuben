---
title: Theming
description: How Reuben themes work, what a theme folder holds, and how a site overrides its theme.
---

A theme is a folder of layouts, modules, includes, and static files that gives a site its look.
This page explains what goes in a theme folder, how Reuben combines a theme with your site, and how your site overrides it.
It covers Reuben {{ data.release.version }}.
You need a site that builds, so start with the [Quickstart](@/quickstart.md) if you don't have one.

## What a theme holds

A theme folder has the same four folders that a site can have:

| Folder      | What it holds                                                        |
| ----------- | -------------------------------------------------------------------- |
| `layouts/`  | HTML layouts that wrap pages.                                        |
| `modules/`  | Rhai files (`.rhai`) of functions that layouts and pages can call.   |
| `includes/` | Pieces of Markdown that layouts and pages can pull in.               |
| `static/`   | Files that Reuben copies to the root of the output, such as CSS.     |

All four are optional.
Reuben reads nothing else from a theme folder.

For example, a theme in a folder named `theme` looks like this:

```text
my-site/
├── content/
├── reuben.toml
└── theme/
    ├── layouts/
    │   └── default.html
    ├── modules/
    │   └── footer.rhai
    └── static/
        └── style.css
```

## Use a theme

Set `theme` in `reuben.toml` to the path of the theme folder, relative to the site root:

```toml
title = "Theme demo"
theme = "theme"
```

The folder can live outside the site, such as `theme = "../shared/theme"`.
If the path isn't a folder, Reuben stops the build and names it:

```text
error: reuben.toml: config: theme `./nope` is not a directory
```

A site without a `theme` setting can still have its own `layouts/`, `modules/`, `includes/`, and `static/` folders.
They work the same way.
A theme only adds a second place for Reuben to look.

## Write a layout

A [layout](@/guide/layouts.md) is an HTML file in `layouts/` that wraps a page.
Reuben picks the layout from the page's front matter `layout` field, then from its collection's `layout` setting, and then falls back to a layout named `default`.
[Configuration](@/configuration.md#layouts) describes that order and the errors you get when a layout is missing.

Write the layout as HTML with Rhai blocks in it.
This is `theme/layouts/default.html` for the theme above:

```html
<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{{ page.title }} · {{ site.title }}</title>
<link rel="stylesheet" href="/style.css">
</head>
<body>
<main>
{{ content }}
</main>
{{ import "footer" as footer; footer::footer() }}
</body>
</html>
```

The last block imports the theme's `footer` module and calls its `footer()` function.
The next section explains why the layout imports the module.

A layout can read these names:

| Name          | What it holds                                                                      |
| ------------- | ---------------------------------------------------------------------------------- |
| `content`     | The page's body, already built into HTML.                                          |
| `page`        | The page's front matter, plus `url`, `path`, `slug`, `collection`, and `toc`.       |
| `site`        | The site's `title`, `base_url`, and `params`.                                       |
| `data`        | The files in `data/`.                                                              |
| `collections` | Every collection, by name.                                                         |

A layout can also call the modules the page binds and any built-in helper, and it sees the variables a page's sidecar script sets.
A [sidecar script](@/guide/sidecars.md) is a `.rhai` file next to a page, with the same name, that runs before the page's blocks and whose top-level variables the page can use.

The output of a `{{ }}` block is escaped as HTML, so `{{ page.title }}` is safe to use in text and attributes.
`content` is already HTML, so Reuben doesn't escape it.
To output HTML you built yourself, wrap it in the `raw()` helper.

The layout is also where you add the `<main>` landmark, the `lang` attribute, and a `<title>`.
Reuben's accessibility checks look for them in the built page, as the rules `main-landmark`, `html-lang`, and `page-title`.

## Write a module

A [module](@/guide/modules.md) is a Rhai file in `modules/` that defines functions.
This is `theme/modules/footer.rhai`, which defines the `footer()` function that the layout above calls:

```rhai
fn footer() {
    raw("<footer>Theme footer</footer>")
}
```

A page calls a module once its folder's `_dir.toml` binds it, and a layout can call the modules of the page it renders.
A theme can't count on every site binding the theme's modules, so the theme's layouts import them instead.
An `import` at the top level of a layout's block serves every later block of the layout, so a layout that calls several modules can import them all once, in a setup block at the top:

```html
{% import "footer" as footer; import "header" as header; %}<!doctype html>
```

The setup block outputs nothing, and it shares a line with `<!doctype html>` so the built page doesn't start with a blank line.

The theme can also have an `includes/` folder of [includes](@/guide/includes.md), which its layouts and the site's pages pull in with `include()`.

## Add static files

Put files that belong in the output as they are in `static/`.
`theme/static/style.css` becomes `/style.css` in the built site, and the layout above links to it.
Reuben keeps the folder structure, so `theme/static/img/logo.svg` becomes `/img/logo.svg`.

Reuben runs every CSS file through the `[css]` settings in `reuben.toml`, so a theme stylesheet is minified by default:

```css
body{font-family:sans-serif}
```

[Configuration](@/configuration.md#css) lists the settings.

For highlighted code, set `highlight = true` in the `[markdown]` table of `reuben.toml`.
Then fenced code blocks in a known language build with `hl-` classes on their tokens.
Run `reuben css highlight` and save the output in your theme's `static/` folder to style those classes.
[Configuration](@/configuration.md#markdown) describes the setting, and [`reuben css highlight`](@/cli.md#reuben-css-highlight) lists the built-in color themes.

## Link to static files

A theme should link to its CSS, fonts, and images with the `asset()` helper, not with a literal path.
`asset()` takes a path inside `static/` and gives back the file's URL.
This is how the layout above would link `theme/static/css/site.css`:

```html
<link rel="stylesheet" href="{{ asset("css/site.css") }}">
```

Without hashing, which is the default, the helper gives the plain path:

```html
<link rel="stylesheet" href="/css/site.css">
```

With `hash = true` in the [`[assets]` table](@/configuration.md#assets), it gives the hashed name:

```html
<link rel="stylesheet" href="/css/site.d3c65ad5.css">
```

The theme's layout doesn't change when a site turns hashing on, so a theme that uses `asset()` works for both kinds of site.
`asset("css/site.css")` and `asset("/css/site.css")` name the same file.
The URL is root-relative and starts with the path part of `base_url`, so a site served from `/docs/` gets `/docs/css/site.css`.
Root-level static files and `.well-known/` files keep their names even when hashing is on, and `asset()` gives their plain paths.

`asset()` also checks the path.
A path that matches no static file is a build error that names the layout, line, and column, and the build reports every such error at once:

```text
error: asset `css/missing.css` isn't a static file
  --> layouts/default.html:6:33
  |
6 | <link rel="stylesheet" href="{{ asset("css/missing.css") }}">
  |                                 ^
Found 1 error in 1 file
```

With hashing on, Reuben also rewrites each `url()` in your CSS, so a stylesheet finds the hashed fonts and images it uses.
That includes the `url()` values inside `image-set()`.
For a stylesheet like this:

```css
body{background:url(../img/bg.png)}
.hero{background-image:image-set(url(../img/bg.png) 1x,url(../img/bg2.png) 2x)}
```

The built stylesheet points at the hashed names:

```css
body{background:url(/img/bg.c87eb228.png)}.hero{background-image:-webkit-image-set(url(/img/bg.c87eb228.png) 1x,url(/img/bg2.b0e5639d.png) 2x);background-image:image-set("/img/bg.c87eb228.png" 1x,"/img/bg2.b0e5639d.png" 2x)}
```

A `url()` that points at no static file is an error, and it names the file, line, and column:

```text
error: `url(../img/gone.png)` isn't a static file
  --> static/css/site.css:3:15
  |
3 | .a{background:url(../img/gone.png)}
  |               ^
Found 1 error in 1 file
```

Reuben leaves `url()` values alone when they are remote URLs, `data:` URLs, or fragments such as `url(#id)`.
While hashing is on, a stylesheet can't name another stylesheet with `asset()` or `url()`.
Use `@import` instead, because `[css] bundle` inlines it.

## Build with the theme

Build the site as usual.
Installed with npm? [Run these with `npx` in front](@/quickstart.md#install-reuben), as in `npx reuben build`.

```sh
reuben build
```

For the theme above and a `content/index.md` that has the title `Home` and a heading, the built page is:

```html
<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Home · Theme demo</title>
<link rel="stylesheet" href="/style.css">
</head>
<body>
<main>
<h1 id="hello">Hello</h1>
<p>A page wrapped by the theme.</p>

</main>
<footer>Theme footer</footer>
</body>
</html>
```

While you work on a theme, run `reuben serve`.
It watches the theme folder along with the site, so every change rebuilds the site and reloads the browser.

## Override the theme from your site

Your site's own files win over the theme's.
Each kind of file has its own rule.

| Kind     | Rule                                                                                                                      |
| -------- | ------------------------------------------------------------------------------------------------------------------------- |
| Layouts  | Reuben looks in the site's `layouts/` first and uses the theme's layout only when the site has none of that name.         |
| Modules  | A file in the site's `modules/` replaces the theme's module at the same path.                                             |
| Includes | A file in the site's `includes/` replaces the theme's include at the same path.                                           |
| Static   | A file in the site's `static/` replaces a theme file at the same path.                                                    |

To override a module, put a file at the same path in the site's `modules/` folder.
The site's file replaces the theme's file as a whole, so it must define every function from the theme's file that the site's pages and the theme's layouts still call.
This `modules/footer.rhai` replaces the theme's `footer` module:

```rhai
fn footer() {
    raw("<footer>Site footer</footer>")
}
```

To override a stylesheet, put a file at the same path in the site's `static/` folder.
A theme stylesheet that uses `@import` also looks in your site's `static/` folder first, so you can replace a partial without touching the rest.
A partial is a CSS file whose name starts with `_`, such as `_colors.css`, that other CSS files import and that Reuben never writes to the output.

To use a different layout for one page, add a layout to the site's `layouts/` folder and name it in the page's front matter.
With `layouts/wide.html` in the site, this page uses it instead of the theme's `default.html`:

```markdown
---
title: Wide
layout: wide
---

# Wide
```

Run `reuben explain` on any page to see which file a function comes from.
It lists each module function the page binds as `namespace::name/arity`, then its parameters, then the file and line that declare it:

```text
footer::footer/0  ()                                                                      modules/footer.rhai:1
```

Here `()` means that `footer` takes no parameters, and `modules/footer.rhai` shows that the site's file won.
`reuben explain` lists only the modules the page binds, so to see this row, list `footer` in a `_dir.toml` or in the page's front matter.

## When no layout exists

If neither the site nor the theme has a layout for a page, and the page doesn't name one, Reuben wraps the page in a plain built-in page shell.
The shell is semantic HTML with a `lang` attribute, a viewport tag, the page's `description` as a meta tag when it has one, a line of inline CSS, and a `<main>` landmark.
It has no JavaScript.
It adds the page's title as an `h1` unless the body already has its own.

## What Reuben doesn't read

Reuben {{ data.release.version }} has no theme manifest.
It never reads a `theme.toml` file, so a `theme.toml` in a theme folder has no effect, and a theme can't bind its modules to the site's pages.
A theme's name, version, and license belong in the theme's own README.
