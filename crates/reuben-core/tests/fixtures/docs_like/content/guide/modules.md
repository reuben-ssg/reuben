---
title: Modules
weight: 3
description: Write Rhai functions once in a module and call them from the pages that bind it.
---

A module is a Rhai file in `modules/` that defines functions.
A page calls a module's functions by its namespace, such as `price::format(450)`, once the page's folder binds the module.

Use a module for logic or markup you repeat, such as formatting a price, a card, or a button.
To pull a piece of Markdown into a page instead, use an [include](@/guide/includes.md).

## Write a module

Put a `.rhai` file in `modules/`.
The file's name, without `.rhai`, is the module's name, so `modules/price.rhai` is the `price` module.
A module in a subfolder, such as `modules/shop/price.rhai`, is named with a `/`, as in `shop/price`.

This module, `modules/price.rhai`, defines a constant and two functions, and the second calls the first:

```rhai
// Prices in whole dollars and cents.
const CURRENCY = "$";

fn format(cents) {
    let dollars = cents / 100;
    let rest = cents % 100;
    let pad = if rest < 10 { "0" } else { "" };
    `${global::CURRENCY}${dollars}.${pad}${rest}`
}

fn total(items) {
    let sum = 0;
    for item in items {
        sum += item.cents;
    }
    format(sum)
}
```

As in any [Rhai](https://rhai.rs/book/) function, the value of the last expression is the return value.
A function can call the other functions in its own module by name, as `total` calls `format`.
A function can't see the module's top-level variables, but it can read the module's constants through `global::`, as `format` reads `global::CURRENCY`.

This second module, `modules/card.rhai`, returns HTML:

```rhai
// A link styled as a card.
fn card(title, url) {
    raw(`<a class="card" href="${escape(url)}">${escape(title)}</a>`)
}

fn row(cards) {
    let html = "";
    for c in cards {
        html += card(c.title, c.url).to_string();
    }
    raw(`<div class="row">${html}</div>`)
}
```

`raw(...)` marks the text as HTML, so Reuben doesn't escape it when the page outputs it.
Each function escapes its own inputs with `escape()` first, so a stray `&` or `<` in a title can't break the page.

## Bind a module to a folder

A page can call a module only when the module is bound to it.
List the modules a folder's pages use in the folder's `_dir.toml`:

```toml
# content/shop/_dir.toml
modules = ["price", { path = "card", as = "cards" }]
```

Each entry is a module's name, and the page calls it by that name, so `price` becomes `price::`.
An entry written as a table, `{ path = "card", as = "cards" }`, binds the module under another name, here `cards::`.

A page in `content/shop/` can now call both modules:

```markdown
---
title: Cart
---

{% let items = [#{ name: "Rye", cents: 450 }, #{ name: "Pickle", cents: 105 }]; %}

Rye costs {{ price::format(450) }}, and the cart totals {{ price::total(items) }}.

{{ cards::row([#{ title: "Home & away", url: "/" }, #{ title: "Cart", url: "/shop/cart/" }]) }}
```

Reuben builds that into this HTML:

```html
<p>Rye costs $4.50, and the cart totals $5.55.</p>
<div class="row"><a class="card" href="/">Home &amp; away</a><a class="card" href="/shop/cart/">Cart</a></div>
```

### Nested folders and front matter

Lists add up from the outermost `_dir.toml` in, so a module bound in `content/_dir.toml` is available to every page on the site.
When two folders bind the same name to different modules, the nearer folder wins.

A page can add modules of its own with a `modules` list in its front matter:

```markdown
---
title: Home
modules: [logo, sandwich]
---

{{ logo::logo() }}
```

`modules` is one of Reuben's own fields in `_dir.toml` and in front matter, and [Configuration](@/configuration.md#front-matter) lists the others.

### Modules next to the pages

An entry that starts with `./` or `../` names a `.rhai` file relative to the `_dir.toml` that lists it, so a module can live next to the pages that use it:

```toml
# content/shop/_dir.toml
modules = ["price", "./discounts.rhai"]
```

That binds `content/shop/discounts.rhai` as `discounts::`.
A path can't leave the site's folder.
A theme outside the site's folder can't name its own modules with `./` or `../`, because they would leave the site; give them bare names in the theme's `modules/` instead.

## Use one module from another

A module imports another with Rhai's `import`, at the top of the file, and calls it by the name after `as`:

```rhai
// modules/receipt.rhai
import "price" as price;

fn line(item) {
    `${item.name}: ${price::format(item.cents)}`
}
```

The imported module doesn't need to be bound to the page.
Its top-level code runs once, when Reuben first loads it, however many pages use it.

## Import a module in a page

A page can import a module for itself, without a `_dir.toml` entry.
An `import` at the top level of a block serves that block and every later block of the same page, so a setup block at the top can import what the page uses:

```markdown
{% import "price" as price; %}

Rye costs {{ price::format(450) }}.

A pickle costs {{ price::format(105) }}.
```

An `import` inside a function, a loop or an `if` serves only that part of the block.
An [include](@/guide/includes.md#use-a-module-in-an-include) works the same way, and its imports stay inside the include.

## Sidecars and layouts

A page's [sidecar script](@/guide/sidecars.md) can call every module its page binds, and its top-level imports serve the page's blocks too.
A function the sidecar defines can be called from the page's blocks and from its layout, so a sidecar can give a module function a short name:

```rhai
// content/shop/cart.rhai
fn format_price(cents) { price::format(cents) }
```

```markdown
Rye costs {{ format_price(450) }}.
```

Called from a block or a layout, a sidecar function can't read the sidecar's constants through `global::`.
If a block defines a function with the same name, the block's function replaces the sidecar's in calls from other sidecar functions.

A [layout](@/guide/layouts.md) renders with the module set of the page it's rendering, and with the imports of the page's sidecar, but never the imports of the page's blocks.
A layout's own top-level imports serve every later block of the layout.
A theme's layout can't count on the site binding the theme's modules, so it imports them once, at the top:

```html
{% import "page_chrome" as chrome; import "header" as header; %}<!doctype html>
<html lang="en">
<body>
{{ header::skip_link() }}
<main>{{ content }}</main>
{{ chrome::footer(site) }}
</body>
</html>
```

The setup block outputs nothing, and it shares a line with `<!doctype html>` so the built page doesn't start with a blank line.

## Override a module from a theme

A [theme](@/theming.md) can have its own `modules/` folder.
A module in the site's `modules/` replaces the theme's module at the same path, so `modules/price.rhai` in the site replaces `modules/price.rhai` in the theme.
[Theming](@/theming.md#override-the-theme-from-your-site) shows an example.

## Errors

A call to a module the page doesn't bind names the module that has the function, and the `_dir.toml` to list it in:

```text
error: `price::format` isn't available here: `modules/price.rhai` has it, but there's no `_dir.toml` above `content/about.md`: create `content/_dir.toml` and list `price` in its `modules`
  --> content/about.md:7:14
  |
7 | Rye costs {{ price::format(450) }}.
  |              ^
```

When a `_dir.toml` exists, the error names the nearest one:

```text
error: `price::format` isn't available here: `modules/price.rhai` has it, but no `_dir.toml` above `content/shop/about.md` lists `price`; add it to the `modules` in `content/shop/_dir.toml`
```

A runtime error names the call in the page and each module function it passed through.
When a function reads one of its module's constants without `global::`, the error says how to fix it:

```text
error: Variable not found: CURRENCY (line 8, position 8); a module function can't see the module's top-level variables, so read the constant as `global::CURRENCY`
  --> content/shop/cart.md:7:67
  |
7 | Rye costs {{ price::format(450) }}, and the cart totals {{ price::total(items) }}.
  |                                                                   ^
  = in function `total` (modules/price.rhai:16:5)
  = in function `format` (modules/price.rhai:8:8)
```

A module that doesn't compile skips only the pages that use it, and every other page still builds, so the build reports their errors in the same run.

Before 0.4.0, these files lived in `includes/` and every function was global.
A `.rhai` file left directly in `includes/` is an error that says where to move it:

```text
error: includes/note.rhai: `includes/note.rhai` is a module now: move it to `modules/note.rhai`; a script include goes in a subfolder, like `includes/scripts/table.rhai`
```

To upgrade, move each `includes/x.rhai` to `modules/x.rhai`, list `x` in `content/_dir.toml`, and change each call `f()` to `x::f()`.

## Explain a page

[`reuben explain`](@/guide/explain.md) lists the module functions a page can call, each under the namespace the page calls it by, with its parameters and the line that defines it.
It lists the sidecar's functions first, without a namespace.
For the cart page above, with the `format_price` sidecar, it prints:

```text
format_price/1    (cents)                                                                 content/shop/cart.rhai:1
cards::card/2     (title, url)                                                            modules/card.rhai:2
cards::row/1      (cards)                                                                 modules/card.rhai:6
price::format/1   (cents)                                                                 modules/price.rhai:4
price::total/1    (items)                                                                 modules/price.rhai:11
```

`card` is bound as `cards`, so its functions show as `cards::`.
