---
title: Feature guide
nav_title: Guide
description: How Reuben's features work, with a short example you can build for each one.
---

This guide explains what Reuben does beyond turning Markdown into HTML.
Each page covers one feature, with an example you can build yourself.
The examples use [Rhai](https://rhai.rs) (usually pronounced like *rye*), a small scripting language, which the [Rhai book](https://rhai.rs/book/) documents in full.
Every example on these pages was built with Reuben {{ data.release.version }}, and the output shown is what Reuben printed.

If you haven't built a site yet, start with the [Quickstart](@/quickstart.md).
For the full list of settings and commands, refer to [Configuration](@/configuration.md).

## The pages

The pages build on each other, so read them in this order the first time:

1. [Rhai blocks](@/guide/rhai-blocks.md) put computed values into a page with `{{ }}` and `{% %}`.
2. [Sidecar scripts](@/guide/sidecars.md) run a script before a page and hand it variables.
3. [Modules](@/guide/modules.md) define functions once for the pages and layouts that bind them.
4. [Includes](@/guide/includes.md) pull a piece of Markdown into any page, with parameters.
5. [Data](@/guide/data.md) loads JSON, TOML, YAML, and Rhai files into the `data` value.
6. [Collections](@/guide/collections.md) turn a folder of pages into a sorted list and a tree.
7. [Layouts](@/guide/layouts.md) wrap each page in HTML and decide which layout a page gets.
8. [Page links](@/guide/linking.md) names a page by its source file, so links survive a move.
9. [Accessibility checks](@/guide/checks.md) warn about common accessibility problems on every build.
10. [Explain a page](@/guide/explain.md) shows every name a page can use and the file that set it.
