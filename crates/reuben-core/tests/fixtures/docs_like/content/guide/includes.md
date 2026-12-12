---
title: Includes
weight: 4
description: Write a piece of Markdown once and pull it into any page, with parameters.
---

An include is a piece of content that pages pull in, such as a warning box, a shipping note, or a price list.
It's usually a Markdown file in `includes/`, and a page passes it parameters that change what it shows.

To share functions instead of content, use a [module](@/guide/modules.md).

## Write an include

Put a `.md` file in `includes/`.
An include is Markdown with [Rhai blocks](@/guide/rhai-blocks.md), with no front matter, and it reads its parameters from `include`.

This include, `includes/callout.md`, wraps a message in a box:

```markdown
<div class="callout callout-{{ include.type }}">

{{ markdown(include.text) }}

</div>
```

A block's output isn't Markdown, so the include passes `include.text` through `markdown()` to render the bold in it.

## Call an include

Call `include()` from any block, with the include's name and a map of parameters:

```markdown
{{ include("callout.md", #{ type: "warning", text: "Prices include **tax**." }) }}
```

Reuben builds that into this HTML:

```html
<div class="callout callout-warning">
<p>Prices include <strong>tax</strong>.</p>
</div>
```

`include("name.md")` without a map calls an include that takes no parameters.
A page, a layout, and another include can all call `include()`.

## Pass the page's details

An include doesn't see the page that calls it, so pass what it needs:

```markdown
{{ include("callout.md", #{ type: "tip", text: "Page: **" + page.title + "**" }) }}
```

Because an include sees only its parameters, `site` and `data`, Reuben renders it once for each different set of parameters, however many pages call it.
An include called from a data script sees `site` but not `data`, which that script is still building.

## Leave a parameter empty

Reading a parameter the call didn't pass is an error, so a typo can't print nothing silently.
To leave one empty on purpose, pass Rhai's empty value, `()`:

```markdown
{{ include("scripts/table.rhai", #{ rows: rows, caption: () }) }}
```

The include supplies a fallback with Rhai's `??` operator, as in `include.caption ?? "Prices"`, or tests the value with `if include.caption != () { … }`.
An include can also take a parameter the call may leave out: test for it with `"caption" in include` before reading it.

## Use a module in an include

An include doesn't get the page's modules.
It imports the modules it needs with Rhai's `import`, and an import in a setup block serves every block after it:

```markdown
{% import "price" as price; %}

## Price list

{{
    let md = "";
    for item in include.items {
        md += "- " + item.name + ": " + price::format(item.cents) + "\n";
    }
    markdown(md)
}}
```

A page calls it like this:

```markdown
{{ include("price-list.md", #{ items: [#{ name: "Rye", cents: 450 }, #{ name: "Pickle", cents: 105 }] }) }}
```

That builds into this HTML:

```html
<h2 id="price-list">Price list</h2>
<ul>
<li>Rye: $4.50</li>
<li>Pickle: $1.05</li>
</ul>
```

The strings in that block use double quotes, because Rhai's backtick strings don't turn `\n` into a line break.

## Headings

The headings in an include join the page's table of contents, so `page.toc` and the "on this page" list show them.
When a page uses the same include twice, the second copy's heading ids get `-1`, then `-2`, as a page's own repeated headings do, so every anchor stays unique: the second price list above gets `id="price-list-1"`.
A `#fragment` link in an include points at the heading in its own copy.
Headings from `markdown()` get ids and join the table of contents the same way.
Headings from an include in a layout get ids that don't clash with the page's, but they don't join `page.toc`.

Blocks, sidecars and collection items see the table of contents from before blocks run, so it doesn't list the headings that includes add.
Layouts see the full table of contents.

## Script includes

A `.rhai` include in `includes/`, such as `includes/table.rhai` or `includes/scripts/table.rhai`, builds its content in Rhai.
Its last expression is the content, as Markdown:

```rhai
// A Markdown table of the rows passed in, with an optional caption.
let md = "| Item | Price |\n|---|---|\n";
for row in include.rows {
    md += "| " + row.name + " | " + row.price + " |\n";
}
let caption = include.caption ?? "Prices";
"**" + caption + "**\n\n" + md
```

A value made with `raw()` passes through as HTML instead.
A `.rhai` file directly in `includes/` is a [module](@/guide/modules.md) from before 0.4.0, and Reuben asks you to move it to `modules/`.

## Includes next to the pages

A Markdown file in `content/` whose name starts with `_` isn't published, so it can be an include for the pages near it.
Name it with a `./` or `../` path, relative to the file that calls it:

```markdown
{{ include("./_note.md", #{ cutoff: "noon" }) }}
```

A name without `./` or `../`, such as `"callout.md"`, is looked up in the site's `includes/`, then the theme's.

## Links in an include

A link or image in an include can't be relative, because an include has no page of its own for it to be relative to.
Use a [page link](@/guide/linking.md) (`@/guide/rules.md`), a root-relative URL (`/guide/rules/`), an external URL, or a `#fragment`.

## Override an include from a theme

A [theme](@/theming.md) can have its own `includes/` folder.
An include in the site's `includes/` replaces the theme's include at the same path.

## Errors

Reuben reports every include error in one build, each once, with the page that called it.

A missing parameter is reported when the include reads it, so a read on a branch that doesn't run is fine.
The error names the include, the key, and the calling page:

```text
error: `includes/callout.md` line 3 reads `include.text`, but the call passes no `text`; to leave it empty on purpose, pass `text: ()` (called from `content/about.md`)
  --> includes/callout.md:3:20
  |
3 | {{ markdown(include.text) }}
  |                    ^
```

A relative link names the link and the forms to use instead:

```text
error: link `rules.md` is relative, but an include has no page of its own for it to be relative to; use a source link (`@/guide/rules.md`), a root-relative URL (`/guide/rules/`), an external URL or a `#fragment` (called from `content/about.md`)
  --> includes/links.md:1:10
  |
1 | Read the [rules](rules.md) first.
  |          ^
```

An include that includes itself, directly or through others, names the loop:

```text
error: includes/loop-a.md: includes include each other in a loop: loop-a.md → loop-b.md → loop-a.md (called from `content/about.md`)
```
