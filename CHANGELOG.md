# Changelog

## Unreleased

### Added

A `[taxonomies.<name>]` table in `reuben.toml` makes the front matter field `<name>` a taxonomy, such as `[taxonomies.tags]` and `[taxonomies.categories]`, with an optional `sort`, the page field that orders each term's pages as a collection's `sort` does, and an optional `slugs` table from a term as written to its slug, such as `"C++" = "cpp"`.
A taxonomy name that isn't letters, digits, `_` and `-`, that is a field Reuben reads, such as `title`, `terms`, `scripts` or `a11y`, an unknown key in the entry, a `slugs` term that is empty or has spaces around it, and a `slugs` value that isn't a valid, already slugified slug of at most 200 bytes, the limit on every term's slug, are each a config error naming the file and the key, all reported in one run.
A page carries the terms its taxonomy fields list when it is a Markdown page or `.html` template in a folder of `content/`, `index.md` files included, and a field may come from a `_dir.toml`.
Pages directly under `content/`, the home page included, are in no collection and carry no terms, and neither do other templates, such as `feed.xml`, files under `static/`, `generate` files, the pages they make or pages 2 onwards of a paginated file.
A page directly under `content/`, a template, a file under `static/` or a `generate` file that sets a taxonomy field itself gets a warning saying it carries no terms.
A draft's terms count only with `--drafts`, so a term that only drafts carry exists only then.
A taxonomy field is a list of text or numbers, a whole number being its integer text and any other the shortest text that reads back as it, so `2.0` is the term `2`, `1e3` is `1000`, and `1.5` is `1.5` with the slug `1-5`; each entry is trimmed, and an entry listed twice on one page, in any spelling of one slug, counts once.
A term's slug is its `slugs` entry when it has one, else the entry slugified as `:title` is, so `Sour Things` is `sour-things` and `C++` is `c`.
Two spellings with one slug, such as `Rust` and `rust`, are one term, named by the spelling the most pages use, drafts included, ties going to the first in code point order, so a term's name and slug are the same with and without `--drafts`.
A build warns once for each term its pages write more than one way, listing each spelling with its pages in that build, drafts marked, so a merge that only drafts cause warns only with `--drafts`; a name only a draft writes is said to come from one.
With `[taxonomies.categories]` declared, `:categories` gives the page's category slugs as the taxonomy makes them, `slugs` included, numbers counted and each slug once, in the page's order, and none for a page with a bad entry, so declaring it can move a page's address; without it, `:categories` is unchanged.
`generate.from` and `paginate.from` take `taxonomies.<name>`, the terms of a declared taxonomy in slug order, so `content/tags/term.md` with `generate: { from: taxonomies.tags, address: /tags/:slug/, title: name }` builds one page per tag, and a page with `paginate: { from: taxonomies.tags, size: 50 }` splits an index of tags, counting the terms in the build.
A term page's slug and `item_key` are its term's slug, and `generate.title: name` gives it the term's name as its title, so its address and title are the same with and without `--drafts`.
`generate.slug` is an error on a taxonomy source, and `generate.title` or `generate.date` naming `count`, `url` or `pages` is an error naming `name` and `slug`, the fields a term has before its page renders.
A term whose pages are all drafts makes a draft page, built only with `--drafts`.
A term's `url` is the address of its page from the `generate` file over its taxonomy, or `""` when there is none or the build leaves that page out, as a build without `--drafts` does when the file or every page carrying the term is a draft; a `paginate` file over a taxonomy gives no `url`.
A term that no page carries any more, as when its only spelling is renamed, has no page and gets no redirect, so a link to its previous address is a broken link.
A second `generate` file over the same taxonomy is an error on each file naming the other.
`from: taxonomies.<name>` for an undeclared taxonomy is an error listing the declared ones.
`reuben mv` checks the terms each page carries at its new place: a move that leaves a term with no page names its term page and says to keep a page that carries the term or to redirect the address, and each page's taxonomy fields are checked at its new place, where an error the site already has isn't repeated as one the move makes.
Every page has `page.terms`, a map from each declared taxonomy's name to the page's terms in it, each `#{ name, slug, url }` with the term's `url` in that build, in the order the page's field lists them, so a layout links to a tag page with `t.url`.
Every declared taxonomy is a key on every page, `[]` where the page carries none of its terms, root pages, generated pages, term pages and pages 2 onwards included, so a layout every page shares can read `page.terms.tags`; on a site with no taxonomies `page.terms` is `#{}`.
Collection items carry `terms` too, so an index lists each post's terms with links.
A collection's `where` doesn't see `terms`: one that reads `page.terms` is an error saying to read the taxonomy field as written, such as `page.tags`.
`page.tags` and every other taxonomy field stay as written.
Blocks, sidecars, folder scripts and layouts see `taxonomies`, a read-only map from each declared taxonomy's name to its terms in slug order, each `#{ name, slug, url, count, pages }`, where `count` is how many pages in the build carry the term and `pages` lists them, each as `collections.<name>.pages` lists a page, `summary` and `terms` included, in the taxonomy's `sort` order, else by path; `pages` is a collection, as `collections.<name>` is, with `len`, indexing, `for`, `map`, `filter`, `sort_by` and `.pages` for an array of the items; `taxonomies` is `#{}` on a site with none.
A term's `count` and `pages` follow the build's drafts mode, and a term that only drafts carry is in `taxonomies` only with `--drafts`.
A page in a collection folder that `exclude` or `where` leaves out of every collection still carries its terms, and is listed in their `pages`.
A term page's `item` and a `paginate` page's `pager.items` over a taxonomy hold these term maps; like `taxonomies`, they are read-only, so a script copies one to change it, as in `let t = taxonomies.tags; t.sort(|a, b| b.count - a.count);`, and copies a term's `pages` into an array with `.pages` to change those, as in `let p = item.pages.pages; p[0].title = "New";`.
Includes and a collection's `where` don't see `taxonomies`; a page passes an include what it needs.
A collection can be passed to an include, as `collections.<name>` or a term's `pages`, inside a map or not, and arrives as its array of pages.
A term's `pages` are built only when some script names `taxonomies` or a `generate` or `paginate` file reads a taxonomy, so a site that reads only `page.terms` parses no page twice.
`serve` renders a page again when its `page.terms` changes without an edit to the page, as when the term file moves or becomes a draft or another page changes a term's name.
`serve` renders a term page again only when its term's name, slug, URL or count, or the item of a page that carries the term, changed, a `paginate` page over a taxonomy only when its `pager` changed, and a page that reads `taxonomies` when any term changed.
So adding a tag to one post renders that post, the term pages that list it, the pages that read `taxonomies`, the pages of a `paginate` list of terms whose items changed, and the collection pages that show the post's terms, and no other post.
`reuben explain` lists `page.terms` as set by Reuben, and the `missing-field` check knows it.
`generate` and `paginate` can be set on one file over a `data.` source: `paginate.from: item.<key>` names a list in each item, and each item builds its page at `generate.address` and pages 2 onwards by `paginate`'s rules read from that page, so an author file with `paginate: { from: item.books, size: 10 }` builds `/authors/ann/`, `/authors/ann/page/2/` and so on.
An item's field must be a list (an array, or a map read as its values); an empty list builds the item's page with no items, and an item without the field, or with another type, is an error naming the item and builds no pages.
A paired `paginate.address` must hold `:number` and one of `:slug`, `:title`, `:year`, `:month` or `:day`, so each item's pages have their own addresses; without one, an item page whose address ends in `.html` is an error.
`item.<key>` anywhere but a `paginate` table beside `generate`, a paired `paginate.from` of another form, and a paired file over `collections.` are each an error naming the file, all reported in one run.
`item`, `item_key` and `page.collection` are the item's on every one of its pages, and a numbered page is named in errors as `content/authors/author.md (item "ann", page 2)`.
On a paired file under the default pagination address, each `generate.prev_address` pattern also redirects the item's numbered pages, so `prev_address: /people/:slug/` redirects `/people/ann/page/2/` to `/authors/ann/page/2/`.
A paired file with `generate.prev_address` and a `paginate.address` of its own redirects only each item's first page, and every build warns once for the file, saying how many items' numbered pages get no redirect.

### Changed scripting

Assigning to a collection's `pages` or `tree` is an error, as it was, that now says how to copy them first.
`terms` is no longer a free-form extra front matter field (breaking): a page or `_dir.toml` that sets `terms` now gets an error naming the field; rename it.
`page` and every collection item now have a `terms` key on every site, `#{}` on a site with no taxonomies, so `page.keys()` and a page or item printed whole include it.
Every page's scope now has the constant `taxonomies`, on every site, so a script that assigns to a variable of that name without declaring it gets the read-only error.

### Changed checks

A taxonomy field that isn't a list is an error, and one that is a lone term, such as `tags: Web`, says to write it as a list, such as `["Web"]`.
A list entry that is a list, a map, `true`, `false` or `null`, an entry empty once trimmed, an entry with no slug and no `slugs` entry, such as `🦀`, and one whose slug is over 200 bytes are each an error naming the page or `_dir.toml`, the field and the entry, all reported in one run.
These are checked on every page, including pages that carry no terms and pages that fail to load for another reason, so each shows in one run; a page with such an error carries none of that taxonomy's terms and otherwise builds as usual.
Every `_dir.toml`'s taxonomy fields are checked on it too, whether it loads or not and even with no page under it, so fixing its other errors never hides one, and a `slugs` entry only a `_dir.toml` with no page under it writes is still one no page uses.
Every build warns about each `slugs` entry that no page uses.

### Fixed

A page's bad `generate` or `paginate` table and a bad `address`, `slug`, `aliases` or `prev_address` are now reported beside a bad `a11y` table or `modules` entry in the same page, where only the `a11y` or `modules` error was reported.
`scripts` in a page's front matter is now reported beside the page's other errors, such as a missing `title`, where it hid them.
A `_dir.toml` now reports every problem in it in one run, as a `slug` beside a bad `address`, `prev_address` and `scripts` reports all four, where only the first was reported, and an error in its `prev_address` pattern names `prev_address`.
`reuben mv` no longer refuses a move for an error the site already has on a file or folder whose name starts with the moved one's, such as `content/notes2` or `content/notes 2` beside a moved `content/notes`, or `content/a.md.md` beside a moved `content/a.md`, which it reported again as an error after the move.
Nor does it refuse one for a `generate` file's error the site already has that names a moved collection member by its path under `content/`, as an item with the same slug as `blog/a.md` does.

### Library API

`config::Config` gains `taxonomies`, a map of `config::TaxonomyConfig` by name, so struct literals no longer compile (breaking).
`error::ErrorKind` gains a `Taxonomy` variant (breaking for exhaustive matches).
`frontmatter::parse`, `parse_all`, `from_value` and `from_value_all` no longer put a `terms` field in `FrontMatter::extra` (breaking).
`frontmatter::Source` gains `Taxonomy`, and `site::InstanceItem` gains `Term`, so exhaustive matches no longer compile (breaking).
`mv::MoveProblem` gains `LostTermPage`, a `generate` file over a taxonomy that would no longer make the pages at `prev` of the `terms`, by name, that no page would carry after the move (breaking for exhaustive matches).
`collections::build` takes `drafts`, the build's drafts mode, which decides the term URLs in each item's `terms` (breaking).
`page::SiteScopes` gains `taxonomies`, a `script::PageTaxonomies`, so struct literals no longer compile (breaking).
`testsite::Features` gains `taxonomies`, how many tags and how many categories the test site's pages carry, so struct literals no longer compile (breaking).
`testsite::term_pages` is new: how many pages the test site adds for terms.
`frontmatter::Source` gains `Item`, for `paginate.from: item.<key>`, so exhaustive matches no longer compile (breaking).
`site::InstanceId` and `site::InstanceRef` gain `ItemPage`, a numbered page of a generated page, by the item's slug and the page's number from 2, and order by slug, then number, so exhaustive matches no longer compile (breaking), and `InstanceId::Page(n)` now sorts before an `Item` with a non-empty slug, which matters only when sorting bare ids from different sources.

## 0.8.1 (2026-12-28)

### Fixed

A page's front matter now reports every field of the wrong type in one run, as `draft: maybe` beside `weight: heavy` reports both, where only the first was reported.
A missing `title` is reported beside them, where a field of the wrong type hid it.
A page's `a11y` front matter table now reports every error in it in one run, as `a11y: { disable: image-alt, unknown: true }` reports both that `disable` must be a list and that `unknown` is an unknown key, where only the first was reported.

### Library API

`frontmatter::from_value_all` and `frontmatter::parse_all` return every problem with the front matter; `from_value` and `parse` still return the first.
With several bad fields, the first is now the first in the order `title`, `draft`, `description`, `date`, `layout`, `weight`, `slug`, `address`, where it was the first in the file.

## 0.8.0 (2026-12-28)

### Added

A `generate` table in a Markdown page's front matter makes the file a pattern for pages built from a list: `from` names the list as `data.<key>[.<key>…]` or `collections.<name>`, `address` is the pattern for each page's address, and `slug`, `title`, `date` and `prev_address` (a pattern or a list of them) are optional.
A file with a `generate` table builds no page of its own, isn't in its folder's collection and isn't counted in "Built N pages".
It builds one page per item instead: an array's items, a map's entries in key order, or a collection's members, each at `generate.address` with its tokens read from the item.
An item's slug is the field `generate.slug` names, else a map entry's key, a member's slug, or a string or number item itself; `generate.title` and `generate.date` name the fields for each page's title and date, which otherwise are the file's.
A generated page is a draft when its file or its collection member is, so `--drafts` decides whether it is built, and it joins no collection.
Its blocks, sidecar, folder scripts and layout see `item`, the item itself (for a collection, the member as `collections.<name>.pages` lists it, `summary` included), and `item_key`, its map key, its array index from 0, or the member's path under `content/`; an include sees them only when they are passed to it.
A script error in one of them names the generated pages that ran into it, as `while rendering content/team/member.md (item "bob")`, and the same error on several of them is reported once, listing each.
Its `page.title`, `page.date`, `page.slug` and `page.url` are its own and `page.path` is its file's; `page.collection` is its folder's collection when that collection exists in the build (the config sets it up, or a page in the build is in it, so a folder of drafts has one only with `--drafts`), else `""`, and `page.collections` is empty.
A `from` that names nothing or no list, an unknown collection, and each item whose slug, title or date is missing, of the wrong type or not a valid slug or date, whose title is empty, or whose address doesn't expand, is an error naming the file and the item, as `content/team/member.md (item "alice")`; a data file that failed to load gives its generators no pages and no second error.
An item whose slug another item already has is an error naming that slug, and builds no page.
An item with no usable slug, or with another item's slug, has its title and date checked too.
Two items that build to one file, or an item and another page, are the usual collision error, naming each by its file and item, and so is a redirect over a generated page.
A `generate` table is an error in a `_dir.toml`, on a template, on any `index.md` and on `404.md`, and so are the file's own `address`, `slug`, `aliases` and `prev_address`; an `address` or `prev_address` from a `_dir.toml` doesn't apply to it.
A `generate.address` that doesn't parse, that has none of `:slug`, `:title`, `:year`, `:month` and `:day`, or that uses `:categories` is an error, and so is a `generate.prev_address` pattern that does any of these, an unknown key in the table, and a `from` of any other form.
Every such error in a site is reported in one run, beside any error in the file's other front matter, such as a missing `title`.
Each `generate.prev_address` pattern gives every generated page a redirect from the address the pattern gives it, read from its item as `generate.address` is, so `prev_address: /crew/:slug/` redirects `/crew/alice/` to `/team/alice/`.
A pattern that gives a page its own address gives it no redirect, and one that can't be read for an item, such as `:year` on a page with no `date`, gives that page no redirect and a warning in every build naming the file, the item, the pattern and why, while the other items still redirect.
Two items whose previous addresses meet, or an item's previous address that is another page's, is the usual redirect error, naming each by its file and item.
A generated page's previous address that is its own file only in another case, such as `/Team/:slug/` beside `/team/:slug/`, gets the usual warning, which names the page's item.
A plain link to a generated page's address, and to an `#anchor` on it, resolves and is checked like a link to any page, against that page's own ids.
A source link to a `generate` file, such as `@/team/member.md`, is an error saying the file has no page of its own, with one of its pages' addresses as an example when it makes any.
Accessibility and link checks run on each generated page, and each finding names its file and item, so a problem every generated page has is reported once for each.
`sitemap.xml` lists every generated page, with its file's date.
`serve` renders a generated page again only when its item, its folder's collection, its file and that file's sidecar, folder scripts and `_dir.toml` files, or what its code reads changed, so an edit to one item of a data list or to one collection member's page renders that item's page alone.
A page that reads `item_key` also renders again when its key changes, as an array item's index does when an item is added or removed before it; an item that can't be compared, such as one holding a function pointer, renders its page on every rebuild.
A `paginate` table in a Markdown page's front matter splits a list across numbered pages: `from` names the list as `generate.from` does, `size` is how many items each page shows, a whole number of at least 1, and `address`, optional, is the pattern for pages 2 onwards and must hold the new `:number` token.
The page still builds as page 1, at its usual address and in its collection, and its list is split into pages of `size` items, with one page for an empty list.
Pages 2 onwards follow page 1's address, so `/blog/` gives `/blog/page/2/`, `/blog` (with `trailing_slash = false`) gives `/blog/page/2`, written as `blog/page/2.html`, and the home page gives `/page/2/` or `/page/2`; `paginate.address`, if set, places them instead, and no page is built at `page/1/`.
A file is never one of its own items, so `content/blog/index.md` over `collections.blog` leaves itself out of its list, and stays in the collection everywhere else.
Pages 2 onwards are in no collection, and a `generate` over the collection makes no page for them; `reuben build` and `reuben check` count them.
A draft member counts only in a build with drafts, so a page that only it fills is built only with `--drafts`; a draft paginated file builds none of its pages without it.
A `from` that names nothing, or a value that is neither an array nor a map, is an error naming the page and the path; a data value that failed to load reports its own error, and the file builds one page.
A `paginate.address` that doesn't expand, such as one using `:year` on a file with no `date`, is one error on the file, which then builds no numbered pages.
A numbered page whose address another page has is the usual collision error, naming the page as `content/blog/index.md (page 2)`.
A plain link to a numbered page's address, and to an `#anchor` on it, resolves and is checked against that page's own ids, and a source link to the file, such as `@/blog/index.md`, is to page 1.
Accessibility and link checks run on each numbered page, and each finding names its page, so a problem every page has is reported once for each.
`sitemap.xml` lists every numbered page, with its file's date.
A paginated file's `aliases` and `prev_address` redirect to page 1; with the default pagination address, each alias and the previous address also redirect their own numbered addresses, such as `/posts/page/2/` for `/posts/`, to the pages there, so a list that moved keeps every page's address.
A numbered page that only `--drafts` builds gets its redirect only then, and an alias ending in `.html` redirects page 1 alone, as such an address has no numbered form.
With a `paginate.address` of its own, a file's aliases and previous address redirect page 1 alone, and `reuben build` and `reuben check` warn that pages 2 onwards get none.
A numbered page's redirect onto another page's address is the usual redirect error, naming the page as `content/blog/index.md (page 2)`.
Every page of a paginated file, page 1 included, sees `pager` in its blocks, sidecar, folder scripts and layout: `items`, the page's items, each as `generate` gives `item` (a collection's in its `sort` order, as `collections.<name>.pages` lists them); `number`, from 1; `count`, how many pages there are; `size`; `total`, how many items there are; `prev` and `next`, the neighbouring pages' URLs, or `""` at either end; `first` and `last`; and `urls`, every page's URL in order.
With `--drafts`, a draft member counts in `pager.total`, `pager.count`, `pager.last` and `pager.urls`.
Between a file's pages only `page.url` and `pager` change: `page.title`, `page.draft`, `page.collection`, `page.collections` and `page.toc` are page 1's, so a page that only a draft member fills still shows its file's own `draft`.
A page that isn't paginated has no `pager`, and naming it is the usual unknown-variable error.
A script error that several pages of a paginated file run into is reported once, listing each page, as `content/blog/index.md (page 2)`.
The `missing-field` check never warns about a field read through `pager`, as it never does through `item`.
`serve` renders a page of a paginated file again only when its `pager` (its items, how many pages there are and their URLs), its file and that file's sidecar, folder scripts and `_dir.toml` files, any file it used, such as its layout, includes and modules, or what its code reads changed, so an edit to one item renders the page that lists it alone, and an item added to the last page renders that page alone.
A change to `pager.total` alone renders only the pages whose code may read it, and an item that can't be compared renders its page on every rebuild.
A `paginate` table is an error in a `_dir.toml`, on a template, on `404.md` and on a file that also sets `generate`, and so is an unknown key in it, a `from` of any other form, a `size` that isn't a whole number of at least 1, a `paginate.address` that doesn't parse, has no `:number` or uses `:categories`, and a missing `paginate.address` when page 1's URL ends in `.html`.
Every such error in a site is reported in one run, beside any error in the file's other front matter.
`:number` anywhere but `paginate.address`, such as in a page's `address`, `prev_address` or `aliases`, a `_dir.toml` `address`, `generate.address` or `generate.prev_address`, is an error saying so.
`reuben mv` moves a paginated file, or a folder holding one, with its numbered pages, which follow page 1 to its new address and keep their previous ones as redirects under the default pagination address.
`reuben mv` moves a `generate` file whose pages' addresses depend on its place, such as `/:path/:slug/`, or a folder holding one, and adds the previous form of the pattern, such as `/team/:slug/`, to its `generate.prev_address`, so every page keeps its previous address as a redirect; a `generate.prev_address` written as one pattern becomes a list, and one that already gives each previous address gets nothing.
The added pattern has `:path`, `:section` and `:filename`, the file's date tokens when `generate.date` is unset, and `:title` when `generate.title` is unset, replaced by their values at the previous place, and a pattern in `generate.prev_address` whose redirects the move would change is replaced by that form.
`reuben mv` writes `generate.prev_address` in YAML front matter (a block or flow `generate` map, plain or quoted keys) and TOML front matter (a `[generate]` table, an inline table or dotted `generate.` keys), keeps the rest of the file as it is, and refuses a form it can't edit safely, naming the patterns to add by hand.
When a pattern must replace one the file has, such as `/:section/x/:slug/` becoming `/team/x/:slug/`, the refusal says to replace it with the new one rather than add it.
`reuben mv` and `reuben mv --dry-run` list each added pattern, as `previous address pattern /team/:slug/ added to content/people/member.md`, and each replaced one, as `previous address pattern /:section/x/:slug/ replaced by /team/x/:slug/ in content/people/member.md`.
`reuben mv` moves a paginated file with its own `paginate.address`, adds page 1's previous address to its `aliases`, and notes each page 2 onwards whose address changes with no redirect, as the build gives such pages none.
`reuben mv` notes text that names the previous address of a generated page or a numbered page 2 onwards whose address the move changes, such as `/team/alice/` or `/blog/page/2/`, as it does for a moved page.
For a numbered page under its file's own `paginate.address`, which gets no redirect, the note says the link breaks, as `` mentions `/blog/p/2/`, which moves to `/x/p/2/` with no redirect, so the link breaks ``.
A numbered page that a move leaves its list too short to fill is no problem, but when it has redirects, such as `/news/page/3/` from an earlier move, `reuben mv` adds a note naming the page and the redirects that go with it.
`reuben mv` refuses a move that would leave a generated page's previous address, or a redirect it has, with no redirect, naming the file and why, also for a `generate` file that doesn't move, such as one whose page a renamed collection member would give a new slug; a move after which a `generate` file would no longer make a page, naming each such page of the file in one problem; and a move after which an item's address no longer expands.
When a site has a `generate` or paginated file, `reuben mv` makes its pages again with each moved page's front matter, slug and date at its new place, so a destination `_dir.toml` that breaks an item or a list can now stop the move.
An error on one item of a `generate` file's source after the move, such as an empty slug, which refuses the move on its own, excuses only the page that item made, so `reuben mv` reports beside it the page of another item that the move loses; only an error on the whole source, such as a `from` that names no list, excuses every page.
`reuben mv` checks the pages of every `generate` and paginated file after the move whenever the site has one, before or after it, so a page moved into an empty collection a `generate` file reads, or a list that grows past one page, can't clash with an existing page or redirect unseen.
A site whose only load errors are a `generate` or `paginate` file's item errors, such as an item with no title, can still be moved, and only such errors the move brings stop it.
`reuben explain` of a `generate` file's path lists each page it makes with its address, under a line naming its list, such as `content/team/member.md makes 2 pages from data.team:`, then explains the first of them a build without drafts writes; a file with no items says it makes no pages and is explained itself, with no address after its name.
`reuben explain` of a `generate` or paginated file's path marks each page only `reuben build --drafts` writes with `(draft)` and counts those apart, as in `makes 2 pages (1 more with --drafts)`, and a `generate` file whose items don't all make a page says how many items its list has, as in `from 3 items in data.team`.
`reuben explain` of a paginated file's path lists each numbered page with its address, such as `page 2  /blog/page/2/`, then explains page 1.
`reuben explain` of a generated or numbered page's address explains that page, and `reuben explain /` is the home page even beside a `generate` file whose folder sorts before it.
`reuben explain` shows an error on one item or numbered page only for that page, and an error on an item that makes no page, such as one with no title, when the file is explained by its path.
`reuben explain` explains a draft as `reuben build --drafts` writes it, with collections that include drafts, and any other page as a build without drafts writes it.
`reuben explain` of a generated page lists `item` and `item_key` with the list they come from and its file, as `data.team (data/team.toml)` or `data.team (data/team.rhai)` for a data script, or as `collections.blog (content/blog/post.md)` with the member's own file; a sidecar or folder script that declares `item` again is listed in its place.
`reuben explain` credits a generated page's `page.title` and `page.date` that `generate.title` and `generate.date` set to the item's field, as `item.name (data/team.toml)`, not to the file's front matter.
`reuben explain` of a paginated file's page lists `pager`, as `paginate over collections.blog`.

### Changed scripting

`generate` is no longer a free-form extra front matter field (breaking): scripts can't read it as `page.generate`, and a site that kept something else under that name, such as `generate: true`, now gets an error naming the field; rename it.
`paginate` is no longer a free-form extra front matter field either (breaking): scripts can't read it as `page.paginate`, and a site that kept something else under that name, such as `paginate: true`, now gets an error naming the field; rename it.
Adding a key to `data`, `page`, `site`, `item`, `collections` or `pager`, or to a map or array element in one, is now an error (breaking), as assigning into them already was, since Rhai 1.28 refuses adding a key to a constant.
That covers `data.extra = 1`, `page.badge = true` and `data.team.extra = 1` in a block, sidecar, folder script, layout, include or data script, and `this.seen = 1` in a function called on part of one, such as a module's `fn map.poke()` or a closure passed to `data.people.map`, one with no parameters included, as in `data.people.map(|| { this.seen = 1; this })`.
It covers writing into a character, slice or bit of one too, as in `page.title[0] = 'X'`.
To keep doing it, copy the value first and change the copy: `let d = data; d.extra = 1;`, or `let team = data.team; team.poke();`.
The error, such as "Cannot modify constant data", now says to copy the part the code changes first and change the copy, as in `let team = data.team; team.extra = 1;`.
One for a value Rhai names no constant for, such as `this` in a function called on part of `data` or a script's own constant, says the value is read-only and to copy it first.
Calling a method that changes the value it's called on, as in `data.tags.push(x)` or `page.toc.sort()`, says to copy the value first too.

### Performance

Each page's scope shares the site's `data` instead of copying it, so a site whose pages are generated from a data file no longer takes time that grows with the square of its page count.
A build that reports many accessibility or link warnings holds less memory at its end, since each warning takes less room and a plain build keeps it once rather than twice.

### Fixed

A closure in a block, sidecar, folder script, layout, include, data script or collection `where` that reads a value inside a method call on that value, as in `data.posts.filter(|p| p.author == data.site.owner)` or `page["tags"].filter(|t| t != page.title)`, no longer fails with "Data race detected", as it did since at least 0.6.0.
Neither does a closure made in one block, script or layout of a page or include and passed to a method in a later one.
An include using one renders with its own copies of the values it reads from its first line, and a page from just before the first block, script or layout whose code, with that of the ones run before it, can race.
A constant such a page or include declares with `const` once it uses copies is a copy too, so a closure in a later block or layout can read it inside a method called on it.
A page or include that runs into a race before it uses copies renders again with them; one that already uses copies isn't rendered again, and the race fails it.
A data script or `where` isn't rendered again, so one runs with copies from its first line when a closure in it captures the variable a method call's chain in it starts at, as `page` in `page["tags"].filter(..)` above, and a race it runs into otherwise still fails.
A closure that reads a local the method call is made on, a `let` variable or a `const` declared in the same block or script, as in `let d = data; d.posts.filter(|p| d.owner == p.author)` or `const d = data; d.posts.filter(|p| d.owner == p.author)`, still fails, and the error now says to copy what the closure reads into its own variable first.
What an include adds to `site` or `data` no longer reaches the includes rendered after it, since adding a key to them is now an error.
An include that a block of another include runs from a method on `data`, as in `data.tags.map(|t| include("tag.md", #{ t: t }))`, no longer fails with "Data race detected", and neither can includes reading `data` on several threads at once.
A `private` function of a module, sidecar or folder script no longer becomes callable, or visible to `is_def_fn`, from a later script or a block that called the public function using it, and a function of one script no longer runs a later script's function of the same name instead of its own.
This happened every time the public function ran twice in one script or block, and in an occasional build when it ran once, so the same site could build differently.
It did since 0.1.0: in `includes/*.rhai` before 0.4.0, in modules since 0.4.0, and in sidecars since 0.6.0.
A script that assigns into its own constant map, as in `const X = #{ a: 1 }; X.b = 2`, no longer crashes Reuben; it gets the error for a read-only value.
`s[1..=1]` on a string gives the character at 1.
`s[-1] = 'Z'` writes the string's last character.
A bit field of a negative integer, as in `x[0..4]`, reads that integer's bits.

### Library API

`site::Page` gains `instance`, the item a page was built from when it is one of several pages built from its source, and `key()`, which names the page by its source and that item as a `site::PageKeyRef`; `site::PageKey` is the owned form.
`Page::body` is an `Arc<str>` and `Page::front_matter_sources` an `Arc<BTreeMap<String, PathBuf>>` (breaking).
`Error` and `check::Finding` gain `instance`, which tells their page apart from others built from the same source and is shown after the path, as ` (item "alice")` or ` (page 2)`, through `error::Item`, so struct literals no longer compile.
`ErrorKind::Script` holds a `Box<ScriptError>`, and `ScriptError::pages` lists `PageKey`s (breaking).
`links::PageIndex::new` takes the `content/` folder before the entries, and `links::AnchorRequest::target` is a `PageKey` (breaking).
`site::Instance` is the item a page was built from, and `site::KeyView` is the trait through which a map keyed by `PageKey` is looked up with a `PageKeyRef`, without building a key.
`site::Instance` holds the item as a `site::InstanceItem`, its `key` and the page's `collection`, which `Instance::collection` gives for a build with or without drafts.
`page::SiteScopes::data` is a `script::PageData`, made with `PageData::new` from the site's `data` map (breaking).
`page::SiteScopes` gains `items`, the render's `collections::Built`, which a page generated from a collection's member takes its item from (`collections::Built::default()` is empty), and `drafts`, whether the render includes drafts, so struct literals no longer compile.
`site::Page` gains `generator`, the file's `generate` table as a `frontmatter::GenerateSpec`, whose `from` is a `frontmatter::Source`; `frontmatter::read_generate` types the table, and `error::ErrorKind` gains a `Generate` variant (breaking for exhaustive matches).
`site::Page`'s new `instance` and `generator` fields mean its struct literals no longer compile.
`site::Site::pages` holds each generated page right after its file, in slug order.
`frontmatter::FrontMatter::extra` is an `Arc<Map<String, Value>>`, shared by the pages made from one file, and by every page with no other fields (breaking).
`ErrorKind::OutputCollision`, `OutputFolderCollision`, `RedirectConflict`, `RedirectFolderConflict`, `RedirectOverPage` and `RedirectOverOtherForm` name the other pages as `PageKey`s, not paths (breaking), `Error::on_page` makes an error on a page by its key, and `PageKeyRef::of_file` is the key of a file's own page.
`data::SiteData` gains `failed`, the keys of each data file that failed to load, so struct literals no longer compile.
`frontmatter::Source` implements `Display` as written.
`check::Finding::page` gives the key of the page a finding is on.
`testsite::Features` gains `generated`, how many pages the test site makes from one data file, so struct literals no longer compile.
`testsite::Features` gains `paginate`, how many guides each page of the test site's paginated guides index lists, so struct literals no longer compile.
`check::tree_pass`, `check::html_pass` and `check::unbuilt_links` take the page as a `PageKeyRef` instead of its source path (breaking), and so does `layout::render_layout`.
`links::LinkProblem` gains `Generator`, a source link to a file that makes pages, and `LinkProblem::NoAnchor` gains `item`, which tells which of its source's pages the target is (breaking for exhaustive matches and patterns).
`links::Generator` is such a file as a link sees it.
`site::InstanceId` tells apart the pages built from one source: `Item`, by the slug of the page's item, or `Page`, by its number from 2 for a file split into numbered pages, where page 1 is the file's own page and numbered pages sort by number.
`PageKey::instance` and `LinkProblem::NoAnchor`'s `item` hold an `InstanceId`, `Error::instance` and `check::Finding::instance` a `Box<InstanceId>`, and `PageKeyRef::instance` the borrowed form, `site::InstanceRef`.
`check::Finding::include` is an `Option<Box<Origin>>` (breaking).
`check::Finding::item` reads a finding's `instance` as an `InstanceRef`, and `check::boxed_instance` makes one from an `InstanceRef`.
`error::Item` wraps an `Option<InstanceRef>` and converts from a reference to either owned form.
`site::Page::is_derived` tells whether a page is built from its file rather than being the file's own page.
`frontmatter::PaginateSpec` is a page's `paginate` table, which `frontmatter::read_paginate` types, and `error::ErrorKind` gains a `Paginate` variant (breaking for exhaustive matches).
`site::Site::pages` holds each paginated file's pages 2 onwards right after its own page, in number order.
`site::Page::redirects` on a numbered page holds the redirects to that page alone, from its file's aliases and previous address.
`site::PageRedirects::prev` and `prev_unknown` are lists, `Box<[Box<str>]>`, empty for none, so a generated page holds one previous address, or one reason it has none, per `generate.prev_address` pattern; a page's own `prev_address` gives at most one (breaking).
`mv::MovePlan` gains `prev_patterns`, the patterns added to each moved `generate` file's `generate.prev_address`, and `replaced_patterns`, each pattern replaced there with its previous and new form.
`mv::MoveProblem` gains `Unredirected`, a file whose pages a move would give new addresses with no redirect from their previous ones, or would take a redirect they have, with the page's previous and new address and the `reason`; `PrevPatterns`, a moved `generate` file whose `generate.prev_address` `mv` can't edit, with the `patterns` to add, the `replaced` patterns as their previous and new form, and the `reason`; and `LostPage`, a `generate` file that would no longer make the pages at each address in `prev` (breaking for exhaustive matches).
`explain::Explanation` gains `made`, the pages a `generate` or `paginate` file makes as an `explain::Made` of `explain::MadePage`s, with an `explain::MadeKind`, a `generate` file's item count and whether each page is a draft, so struct literals no longer compile; `Site::explain` of a `generate` file's path explains the first of its pages a build without drafts writes.
`explain::Source` gains `Item`, a generated page's item or a field of it, with the list or field as written and the file it comes from, and `Pager`, a paginated file's page's `pager`, with the list it splits (breaking for exhaustive matches).
`Site::find_page` by URL no longer finds a `generate` file, whose route is empty, so `/` is the home page (breaking).

## 0.7.1 (2026-12-25)

### Performance

A `serve` rebuild on a site that reads collections rebuilds only the collection entries of the pages that changed, and reuses each collection whose entries, folders and sort are unchanged, so a one-page edit no longer allocates for every page.

### Fixed

A module name without its extension, such as `b` in `modules = ["b"]` or `./b` in an `import`, finds `b.RHAI` or the extension in any other case when there's no `b.rhai`, and still prefers `b.rhai` when both exist.
`serve` notices that file appearing.
`serve` also renders a page again when a module or include whose extension isn't lowercase, such as `menu.MD`, reads something that changed.
A layout name without its extension, such as `layout: post` or the default layout, finds `post.HTML` or the extension in any other case when there's no `post.html`.
A layout name that writes the extension in another case, such as `post.HTML`, names that file instead of looking for `post.HTML.html`.
A file in `data/` counts whatever the case of its extension, so `data/menu.JSON` sets `data.menu` instead of being skipped, and `load_data` reads `.JSON`, `.TOML`, `.YAML` and `.YML` files too.
A heading that an include or `markdown()` writes into a layout gets an id that no other element on the finished page has, including ids in the layout's own markup, in its other blocks' output and in a Markdown page's HTML, so a layout with `<nav id="notes">` no longer repeats `notes` for an included `## Notes`.

## 0.7.0 (2026-12-21)

### Added

`trailing_slash` in `reuben.toml` (default `true`) picks the form of every page address: `false` serves `/blog/hello` from `blog/hello.html` instead of `/blog/hello/` from `blog/hello/index.html`.
The home page stays `/` and `404.md` stays `/404.html` either way.
`address` in front matter or a `_dir.toml` sets a Markdown page's address, either exactly (`/about-us.html`) or as a pattern of tokens (`/blog/:year/:month/:slug/`) that applies to a folder and its subfolders.
The tokens are `:year`, `:month`, `:day`, `:slug`, `:filename`, `:title` (slugified: accents dropped, `ß` to `ss` and similar, runs of other characters to one `-`), `:section`, `:path` and `:categories`; an address ending in `/` is written as `…/index.html`, one ending in `.html` as that file, and any other as `….html`.
An `index.md` takes only an `address` from its own front matter, and templates and `404.md` keep their paths.
A bad pattern in a `_dir.toml` is one error naming that file, and a page that can't fill a token, such as a page without a `date` under `:year`, is an error naming the page.
`slug` in front matter replaces the last segment of a page's address and is what `page.slug` shows; it is front matter only, so `slug` in a `_dir.toml` is an error.
A `slug` or `address` can't hold `\`, `?` or `#`, and no folder or file name in the resulting path can hold `\` or `:`.
A date-prefixed file name such as `2024-05-01-hello.md` sets the page's `date` to `2024-05-01`, unless front matter sets one, and its slug to `hello`, so it is served at `/blog/hello/`; only a real calendar date at the very start counts.
`aliases` in a page's front matter lists the previous addresses that redirect to it, such as `["/2019/hello.html", "/posts/hello/"]`; each is one exact site-relative address with no `:token`, and Markdown pages and `.html` templates can set them, but a `_dir.toml` can't.
`prev_address` sets a pattern, in the same syntax as `address`, for the address each Markdown page had before, in a `_dir.toml` or a page's own front matter.
Set beside `address`, as in `address = "/:year/:month/:slug/"` with `prev_address = "/:year/:month/:day/:slug.html"`, it moves a folder to new addresses in one step, keeping each page reachable from its previous one.
A previous address or an alias that is exactly the page's own, or the other form of it such as `/about` for `/about/`, is skipped silently, since hosts already send that form to the page.
Another page building that form, or redirecting from it, is still an error.
A redirect from another page's other form, such as `/about` while that page is at `/about/`, is an error naming the page, since hosts send that address to it, and so is a redirect from `/docs` beside a static `docs/index.html`.
An alias or previous address that is the page's own file only as macOS or Windows reads it, such as `/ABOUT/` (both) or `/about./` (Windows) for `/about/`, gets no redirect and a warning, since its redirect page would replace the page there.
A page that `prev_address` can't give an address, such as one without a `date` under `:year`, gets no redirect and a warning in every build naming the page, the pattern and why, until it is given an `aliases` entry of its own.
A from-address that is a built page or static file, or that two pages claim, is an error naming both, whether it is an alias or comes from `prev_address`.
Each redirect is written two ways, under a new `[redirects]` table whose `rules` and `pages` are both on by default.
With `rules`, a `<from> <to> 301` rule per redirect, one for each spelling of an address such as `/x` and `/x.html`, goes into `_redirects`, sorted by from-address, after the site's own `static/_redirects`, which is kept byte for byte so its rules win.
A `_redirects` built from a template can't take the rules, so it is an error while there are some; make it a plain static file or set `rules = false`.
More than 2,000 rules, Cloudflare Pages' limit, is a warning, since Netlify reads them all.
With `pages`, each from-address gets a small HTML redirect page with a refresh, a canonical link and `noindex`, using no layout and left out of the sitemap, the checks and the page count.
When `base_url` has a path, such as `https://x.github.io/repo/`, it prefixes both sides of each rule and the redirect page's links, and addresses with spaces or non-ASCII are percent-encoded; redirects don't need a `base_url`.
`reuben mv <from> <to>`, or `reuben move`, moves a page, a folder under `content/`, or a file or folder under `static/`, and rewrites every link to what moved.
It rewrites `@/` and relative `.md` links, links to static files and content assets in Markdown, raw HTML, templates and the site's own layouts, and a moved page's own relative links, changing only the bytes of each link's destination.
A moved page whose address changes gets its previous address added to its `aliases`, and so does a `prev_address` redirect the new place would lose, so every previous address keeps working.
Each edited file is parsed again before anything is written, and an edit that would change anything else is refused.
The moved site is checked as the build checks it, with and without drafts: a new address that collides with another page, file or redirect, or a published page left linking to a draft, stops the move.
So do source paths and relative include and module names in scripts and blocks, which `mv` doesn't rewrite, and a moved static file's address anywhere it can't rewrite it, such as a stylesheet, `_headers` or `data/`.
A moved page's previous address mentioned in such a place is a note instead, since its alias keeps it working, and so is a change of folder defaults such as `layout`.
Every problem is listed in one run, and with any problem nothing changes; `--dry-run` prints the renames, link edits, aliases and notes without making them.
A file that changed, or a destination that appeared, between planning and moving stops the move before anything is written, and a file reached through a symbolic link is never replaced.
If a rename fails, the renames and folders made before it are undone, so the site is as it was; if an edited file can't be put in place, every other one still is, and the error names where each waiting file is.
Paths are relative to the site root, or to the current folder when `--root` names a site that holds it, as in `reuben mv --root ../.. hello.md ../shop/` from `content/blog`, or absolute inside the site, and moving into an existing folder works as `mv` does.
`reuben mv` rewrites `folders` and `exclude` in `[collections]`, in whichever config file sets them, and `scripts` in each `_dir.toml`, and renames the `[collections.<folder>]` entry of a top-level folder it moves; a move that would rename a collection that scripts read by name, or leave it with no page in it, is refused, with the fix, and so is one that would name a folder script twice on one folder path.
An `exclude` entry that the move would put outside every folder of its collection, or a `folders` entry it would put inside another one, is removed, with a note.
A moved page that runs other folder scripts at its new place gets a note, and so does one that leaves or joins a collection set up in `[collections]` or read by name, with where it is read.
A page can't move beside a folder script of its own name, which would become its sidecar.

A table whose only key is `include`, anywhere below a config file's top level, is replaced by the TOML file it names, as in `menu = { include = "menus.toml" }` in `[params]` or `[collections]`.
As a list item, the file's table becomes the item, or a file holding only `items = [...]` supplies several items at that point.
Paths are relative to the file that holds the table and must stay inside the site; included files can include others, and can hold `include` globs of their own, whose matches merge into them.
A cycle of includes is an error naming the whole chain, and an error from an included file, such as an unknown key, names that file.
`reuben explain` shows a key an included file set at its line in that file.
`--env` can be given more than once, on `build`, `serve`, `check` and `explain`, to merge several `reuben.<name>.toml` files over `reuben.toml`, in the order given.
`reuben serve` rebuilds when any config file a load read changes, and when an include target that doesn't exist yet appears, even while the config is broken.
An environment file, and any file a glob includes, can hold `include` globs of its own, whose matches merge right after it.

`ignore` in `reuben.toml` lists globs of site paths that no build, check or `serve` reads, such as `ignore = ["content/drafts", "static/**/*.psd"]`; a folder it matches is skipped whole, and a trailing `/` or leading `./` is allowed.
`*` matches within one name and `**` across folders, and setting `ignore` replaces the default, `["content/**/.*"]`, which skips dot files and folders under `content/` as before.
An ignored layout, include or module counts as missing, so the theme's is used; a link to an ignored page is broken, and a CSS `@import` or `load_data()` of an ignored file is an error.
`reuben mv` refuses a move from or to an ignored path, a folder move that would ignore or stop ignoring a file inside it, and a move of a config file another config file includes, and finds mentions of what moves in every config file the site reads, each environment's included.
`reuben explain` of an ignored file says so and names the glob.
`[collections.<name>]` can set `folders`, a list of folders under `content/` that the collection spans (default: its own name, as before), `exclude`, subfolders of those left out with everything inside them, and `where`, a Rhai expression that a page must make `true` to be in the collection, such as `where = "page.featured == true"`.
An entry whose name isn't a top-level folder defines an extra collection beside the automatic one per folder, so `[collections.writing] folders = ["blog", "essays"]` gives `collections.writing` alongside `collections.blog` and `collections.essays`; its tree has one child per folder.
`where` sees only `page` for now, as scripts do, without `toc` and `collections`, and only Rhai's own functions, less `print`, `debug`, `sleep` and `timestamp`; a syntax error or another variable is a config error, and a page it fails on or that gives something other than `true` or `false` is an error, one for each way it fails, listing every page that fails that way.

`scripts = ["blog-helpers.rhai"]` in a `_dir.toml` names folder scripts, relative to that folder and inside `content/`, for every page in the folder and below it.
Unlike other lists in `_dir.toml`, `scripts` adds to the lists above it: the outermost folder's scripts run first, then each inner folder's, then the page's sidecar, and each sees the variables, functions and imports of the ones before it.
A later function with the same name and number of parameters replaces an earlier one for the scripts after it and the page's blocks and layout, and `shadowed-function` reports it at the later definition; a function keeps calling the versions defined before it, and a `private` one passes to no later script.
Folder scripts otherwise behave as sidecars do, so their functions reach the page's blocks and layout, and one named after a helper is hidden as a sidecar's is.
A missing or unparsable folder script, one named twice on one folder's path, one outside `content/` or ignored, and one that is also a page's sidecar are each one error naming the `_dir.toml`, or the script for one that doesn't parse, and the pages beneath are skipped rather than reported one by one.
A folder script that fails as it runs is one error listing every page it failed on.
`reuben explain` lists each folder script a page runs, in order, with the `_dir.toml` that names it, and credits each variable and function to the script whose definition the page ends up with; explaining a folder script itself names the `_dir.toml` files that name it.

### Changed scripting

`slug` and `address` are no longer free-form extra front matter fields (breaking): a site that used `slug` as a field of its own now gets it used as the page's slug, which moves the page, and `address` sets the page's address.
A site that kept something else in `address`, a street address say, now gets an error on every such page (breaking); rename the field.
Scripts can no longer read it as `page.address`, so read it under its new name.
`aliases` and `prev_address` are no longer free-form extra front matter fields either (breaking): scripts can't read them as `page.aliases` or `page.prev_address`, and a site that kept something else under either name now gets them read as redirects; rename the field.

A `.rhai` file directly in `includes/` is now a script include instead of an error, so `include("table.rhai")` works without a subfolder.
An include's missing parameter is now reported when the read runs instead of before the include runs, so a read guarded by `"x" in include` or on a branch not taken is fine, and a local variable named `include` is no longer checked.
`include["x"]` is checked as `include.x` is, where it gave `()` for a missing parameter before.
`include` in an include is no longer a map but a value of type `IncludeArgs`, so `type_of(include)` gives `"IncludeArgs"`; reading a key, `in`, `keys`, `values`, `len`, `is_empty`, `get` and passing it on with `include(name, include)` or inside a map, as in `include(name, #{ all: include })`, work as before.
Comparing it with `==`, adding to it with `+` or `mixin`, `filter` and `to_json` no longer work on `include`.
A function given `include`, as in `m::f(include)`, keeps the check, so a read of a parameter the call didn't pass is an error naming the function's file where it gave `()` before; test for an optional one with `"x" in p` or `p.get("x")`.

`page.collections` lists the public name of every collection a page is in, sorted; a front matter field named `collections` is now replaced by it (breaking).
A collection set up in `[collections]` now always exists in `collections`, with no pages when nothing matches, where a folder of drafts had none (breaking).

### Changed output

`reuben serve` serves `hello.html` at `/hello` and redirects the other form (`/hello/` to `/hello`, and `/docs` to `/docs/` for `docs/index.html`), and live reload follows pages at either address.
A page whose file name starts with a date, such as `blog/2024-05-01-hello.md`, moves from `/blog/2024-05-01-hello/` to `/blog/hello/` (breaking); set `slug: 2024-05-01-hello` to keep its address.
Each such page gets a build warning naming its 0.6 and new address and both fixes, that `slug` or a redirect from the previous address with `aliases` or `prev_address`; the warning is removed before 1.0.
A redirect from the 0.6 address, by an alias or a `prev_address` such as `/blog/:year-:month-:day-:slug/`, resolves the warning as `slug` does.
`serve` now tries `git` again after it fails, and notices changes to `shallow`, `info/grafts` and `refs/replace`, so sitemap dates follow them.
The `serve` summary line names the files, as in `3 warnings in 2 files (1 new, 2 fixed)`.
Repeated include headings on a page now number from `-1`, as a page's own repeated headings do, so the second copy of `## Usage` is `#usage-1` where it was `#usage-2`; links to those anchors need updating.
Headings from `markdown()` now get ids and join the page's table of contents, as an include's do, so the ids of the page's own repeated headings after them can shift.

### Changed checks

A relative `href` or `src` in raw HTML in an include is now reported as an error, as a relative Markdown link is, so a build that passed before can fail.
An output collision is now one error per output file naming every page or static file that writes it, where it was one error per extra source naming only the first.
A page written to a file while another output is written inside a folder of the same name, such as `/x.html` beside `/x.html/`, is now an error.
A plain link using the other form of a page, such as `/about` for a page served at `/about/`, is now a `link-target` warning; it used to pass silently.
Link checks also resolve pages written as `.html` files under `trailing_slash = false`.
A link to an address that redirects, from a page's `aliases` or `prev_address`, is a `link-target` warning naming the page it redirects to, whether or not `[redirects] pages` writes a page there, so the site's own links skip the hop; a link to the address's other form, such as `/posts/hello` for `/posts/hello/`, is one too.
Two collections with one public name are reported naming both, as in "`[collections.a]` and `[collections.b]`" or "the folder `content/blog` and `[collections.writing]`", and a clash between two `[collections]` entries is reported even beside another error in either.

### Changed config

Dot files and folders in `data/`, `layouts/`, `includes/` and `modules/` are now read (breaking): only the default `ignore` glob, `content/**/.*`, skips dot paths; add `"data/**/.*"` and the like to `ignore` to skip them as before.
Builds now skip editor temp files, `.#*`, `.goutputstream-*`, `*.kate-swp`, `*.swx` and `*.tmp`, as they skipped `*.swp` and `*~` (breaking for a site that publishes a `.tmp` file), and `serve` drops exactly those rather than every dot file.
`load_data()` of an ignored path, which by default is any dot path under `content/`, or of an editor temp file is now an error naming why (breaking), where it read the file but `serve` missed its edits.

A table whose only key is `include`, such as `x = { include = "a" }` in `[params]`, now includes that file (breaking); add a second key, or rename it, to keep it as a plain value.
`include` at the top level of a config file is still a list of globs; a string there, in any config file, is now an error that points to include tables.
Every config error is now reported in one run, where loading stopped at the first: each unknown key, each mistyped value, each bad include and each missing environment.
An `include` glob with a `..` part or an absolute path is now an error (breaking), as is a match that leads out of the site through a link; list the files inside the site instead.
An error about a mistyped value, `theme` or `params` names the file that set it, and the key as that file writes it.
`--env` naming a file that doesn't exist is now an error (breaking), where it was ignored, and an environment name can't be empty, start with `.` or hold `/` or `\`.
A `[collections.<name>]` entry whose name isn't a folder under `content/` is now an error unless it sets `folders` (breaking), where it was silently unused.
`scripts` in a `_dir.toml` now names folder scripts and must be a list of `.rhai` paths (breaking), and `scripts` in a page's front matter is an error (breaking); rename a field of your own that used the name.

### Performance

`serve` now takes drafts, `static/` templates and pages whose front matter binds modules from the last load while their own files are unchanged, instead of reading them again on every rebuild, and a rebuild after a file comes or goes, or the config or a `_dir.toml` changes, looks at each file once instead of twice.
`serve` keeps one copy of the findings between rebuilds instead of two.
`build`, `check` and `serve` read each source file once when printing its warnings and stream them to stderr.
A load sizes its page list up front instead of growing it, which copied the pages already in it each time; on a 10,000-page site the load's page-list step takes about 2.5 ms less on every `serve` rebuild.

Measured on the same 4-core Intel i7-6700 running Linux as 0.6.0, with the CPU governor set to `performance`, alternating 0.6.0 and this release.
`reuben build` on a 5,000-page site, with its warnings sent to a file, takes 0.99 s and 89.0 MB at its peak, against 1.37 s and 85.1 MB for 0.6.0 (medians of five runs).
The `build` benchmark shows no significant change at any size, so the time saved is in printing the warnings.
On the 10,000-page site with about 110,000 warnings, a one-page body edit rebuilds in 143 ms on the `serve_edit` benchmark, against 137 ms for 0.6.0, which criterion reports as no significant change.
`reuben serve` reports a median of 227 ms for that edit, against 200.5 ms for 0.6.0, with spreads of 204 ms to 264 ms and 176 ms to 261 ms across twelve edits each; an earlier run of both gave 217.5 ms and 214.5 ms.
`reuben serve` on that site holds 197 MB after its first build, against 212 MB for 0.6.0, and 198 MB after four edits, against 353 MB (medians of three runs).
On the same site with one page that reads `collections`, it holds 311 MB to 361 MB after eight edits, with a `where` collection or without, against 682 MB to 785 MB for 0.6.0, which grew with every edit.
A 5,000-page site with `trailing_slash = false` builds in the same time as with slashes and peaks 2.4 MB higher, for the warnings its slash-form links now get.
On the 10,000-page site with one page that reads `collections`, adding a collection over two folders with a `where` filter takes the build from 2.31 s and 242.3 MB at its peak to 2.43 s and 255.2 MB (medians of five runs, alternating the two).

An include call shares the site's `site` and `data` instead of copying them, and a block no longer copies its page's path.

### Fixed

`reuben serve` no longer grows by the memory of a rebuild on every edit, which on a site that reads `collections` went on without limit: it keeps its build threads instead of starting new ones for each rebuild, and on Linux it hands the memory a rebuild frees back to the system.
`reuben serve` rebuilds when a dot file under `static/`, such as `.htaccess`, changes, where it waited for another edit.
A `_dir.toml` inside a dot folder under `content/` is no longer read, so a broken one there no longer fails the build.

Raw HTML that ends inside a tag, such as `<a href="x.md` with no closing quote, no longer makes the build panic.
A page, static file or redirect under `__Reuben/` or any other case of the dev server's `__reuben/` folder is now an error too, since on macOS and Windows it is the same folder.
Output names that differ only by trailing dots or spaces, such as `notes./` and `notes/`, now collide as they do on Windows, which drops them, and `__reuben./` is reserved like `__reuben/`.
An address or alias with a folder or file name of only dots or spaces, which Windows can't create, is now an error.
The `shadowed-function` warning now also catches a method-style function that uses `this`, such as `fn len() { this.len() }`, which replaces the built-in `len` for method calls.
A failing include is no longer reported for pages under a broken `_dir.toml`, whose own errors are already hidden, so the `_dir.toml` error stands alone.
A sidecar function is now hidden from blocks only when it has the name and number of parameters of one of Reuben's helpers, so `fn escape(text, quote)` is callable from a block while `fn escape(text)` still is not.
An include whose first line is `---` or `+++` now has front matter only when a matching closing line follows; otherwise that line is part of the include's content, where `---` is a thematic break and `+++` is text.
An include rejected for its front matter now says to write a thematic break at its start as `***`.
Include and module file extensions are now matched without regard to case, so `a.MD` and `b.RHAI` work.
An include called from a data script now sees `site`, and `site` is no longer lost when modules load.
`url_for` with a bad source link in an include now gives the include's relative-link message.
An error in an include called from a data script, or with more than one failing part, no longer names the same line twice.
A failed `build`, `check` or `serve` rebuild now prints plain warnings such as the skipped sitemap and counts them in its summary line, as a successful run does.
Headings from an include in a layout, or in a block inside a heading, now get ids unique on the page instead of repeating the page's.
A `#fragment` link in an include used more than once now points at the heading in its own copy instead of the first copy's.
On a template page built to a `.html` file, headings from `markdown()` and includes, in the page and in its layout, now get ids unique against every other id the page holds, as on a Markdown page; `.xml`, `.svg` and other templates keep their ids.
An unreadable folder under `modules/` no longer hides the other modules' errors, a `./` module or include works when `content/` is a symlink to a folder elsewhere, from a page or from another module or include under it, an error in a `./` module names its path relative to the site, and `serve` notices a `modules/` or `includes/` folder created while it runs even when the config is broken.

### Library API

`route::route_for_page` and `route::route_for_template` take a `trailing_slash` argument, and `route::route_for_address` routes an address.
`ErrorKind::OutputCollision` has `others: Vec<PathBuf>` in place of `other: PathBuf` (breaking), and the new `ErrorKind::OutputFolderCollision { file: PathBuf, inside: Vec<PathBuf> }` reports a file that shares a name with a folder, naming the sources that write inside that folder.
`Config` gained a `trailing_slash` field, so struct literals no longer compile.
`site::Failure` gained a `warnings` field with the plain warnings of the failed run, so struct literals and exhaustive destructures no longer compile; match it with `..`.
`A11yConfig` is `#[non_exhaustive]`, so build it with `Default` and set its fields.
The new `enable` field in 0.6.0 already broke struct literals.
`Incremental::recycle` takes the latest successful rebuild's findings back, with that rebuild's `Rebuilt::generation`, once the caller is done with them, so the next rebuild splices its changes into that list instead of keeping a second copy; a session that never calls it works out every page's findings on each rebuild.
`Rebuilt` gained a private field, so struct literals and exhaustive destructures no longer compile; match it with `..` and read the new `generation()`.
`layout::render_layout` takes the page's final table of contents, so its includes' headings get ids unique against it, and `page::RenderedBody` gained a `toc` field holding it.
`script::IncludedHeading` gained a `scope` field, the byte range of the include copy whose `#fragment` links are renamed with the heading.
`reuben_a11y::LinkKeys::Candidates` is a struct variant with `exact` and `other` key lists in place of a tuple of keys (breaking).
`FrontMatter` gained `slug` and `address` fields and `site::Page` gained `slug` and `dated_url` fields, so struct literals no longer compile; `error::ErrorKind` gained an `Address` variant.
`site::Page` gained a `redirects` field, an `Option<Box<site::PageRedirects>>` holding the page's checked `aliases`, the address `prev_address` gives it as `prev`, and as `prev_unknown` why `prev_address` gave none.
`error::ErrorKind` gained `RedirectConflict`, `RedirectFolderConflict`, `RedirectOverOtherForm` and `RedirectOverPage`.
`check::unbuilt_links` takes a `redirected` function, after `built_exists`, giving the URL of the page an output file redirects to (breaking).
`Config` gained a `redirects` field, a `config::RedirectsConfig` with `rules` and `pages`, so struct literals no longer compile.
The new `mv` module plans a move with `mv::plan`, which returns a `MovePlan` of renames, edits, aliases, notes and problems, and makes it with `MovePlan::apply`.
`config::load`, `config::load_with` and `config::load_traced` take the environments as `&[String]` and `site::LoadOptions` has `envs: Vec<String>` in place of `env` (breaking).
`config::load` and `config::load_with` return every error as a `Vec<Error>` (breaking), and `config::load_traced` also returns a `config::Trace` of the files read and the include targets not found.
`Config` gained `source_paths`, each included key's path inside its file, `files`, every config file read, and `ignore`, an `ignore::Ignore`, so struct literals no longer compile.
`config::CollectionConfig` gained `folders`, `exclude` and `filter` (`where` in TOML), so struct literals no longer compile, and `Site` gained `collections`, the resolved `collections::Defs`.
`site::Page` gained `memberships`, a `collections::Memberships`, and `scripts`, its folder scripts, so struct literals no longer compile, and `collections::build` takes the site's `collections::Defs` (breaking).
`data::load` and `layout::find_layout` take the site's `Ignore`, `Layouts::new` takes it too, and `dirs::load` takes the site root and the `Ignore` in place of the `content/` folder (breaking).
`ErrorKind` gained `Ignored`.
`explain::Source` gained `FolderScript` and `ErrorKind` gained `FolderScript` (breaking for exhaustive matches).

## 0.6.0 (2026-12-07)

### Changed scripting

A block that fails at runtime still carries its top-level imports to the blocks after it, as includes already did, so a later block that calls the module no longer reports a second error.
A page's sidecar functions keep the sidecar's constants, imports and other functions when its blocks or layout call them, so `global::NAME` works and a block function of the same name no longer replaces one in calls from the sidecar.
A `private` sidecar function can now be called only from the sidecar's own functions, as in a module; a block or layout calling it, directly or through `Fn`, gets `Function not found`.

### Changed output

`reuben explain` lists a sidecar's `private` functions too, marked `(private)`, which only the sidecar's own functions can call.
An error in a layout names the pages being rendered when it happened, as `= while rendering content/a.md`, and pages that fail the same way at the same place are listed in one error.
`reuben serve` reloads only the tabs whose page changed, or that use a changed image or script, after a rebuild.
A change to a stylesheet alone swaps it in place, so the page keeps its scroll position and form input.
A rebuild that changes no output reloads nothing.
`reuben serve` renders again only the pages a change can affect, and reuses every other page's output and diagnostics from the last rebuild, so they match a clean build exactly.
Editing a page's body renders that page alone; editing a title renders the pages whose scripts can read titles; editing an include, layout or module renders the pages that use it.
The rebuild line says how many pages rendered, as `Rebuilt 1 of 18 pages in 12 ms`.
After the first build, `reuben serve` prints only the warnings that are new since the last successful rebuild, then a line with the total and what changed, as `55000 warnings (3 new, 1 fixed)`.
A rebuild that fails prints its errors in full, and only the warnings that are new since the last successful rebuild.
`reuben serve` waits 40 ms after the last file event before rebuilding, down from 150 ms.
On macOS the events of one editor save arrive within a tenth of a millisecond, so 40 ms is the floor set by change detection, not by the editor.
A `serve` rebuild no longer re-sorts, re-copies and re-checks the findings and results of every reused page, and with `sitemap = true` it runs `git` again only after a commit, checkout or `git add`.
A page that isn't rendered again doesn't run its scripts, so their `print` and `debug` output appears only when the page renders.

### Changed checks

`reuben check` no longer fails on warnings, accessibility findings included, unless `--fail-on-warning` is passed.
It still fails on any error.
The summary of `build`, `check` and `serve` counts every kind of warning together, so a plain `warning:` line, such as a skipped `sitemap.xml`, counts as one too.

### Added checks

A new `missing-field` rule warns when a script reads a page field, data file or data key that nothing has, such as `page.titel`, and suggests the nearest name, as ``did you mean `title`?``.
It reads every block, sidecar, layout, include and module of the site, and knows every front matter key of every page, drafts included, every field Reuben computes, every field a script assigns, and every key of every data file.
It warns at the read, once, however many pages run it.
A read the script guards doesn't warn: one on the left of `??`, one followed by `?.` or `?[`, or one of a name the same file tests for, as in `if "hero" in page { page.hero }` or `p.contains("hero")`.
Files in the theme never warn.
`[a11y] disable = ["missing-field"]` in `reuben.toml` switches it off.
In a `_dir.toml` or a page's front matter, `a11y.disable` switches it off for those pages' own blocks and sidecars.

A new `shadowed-function` rule warns when a script function in the site's own code has the name and number of parameters of one of Reuben's helpers or a Rhai built-in, such as `fn escape(s)` or `fn len(s)`.
Such a function replaces the native one, so inside it a call meant for the native one calls itself.
Give the function another name, or another number of parameters, to keep both.
A sidecar function named after one of Reuben's helpers gets its own message, because blocks and layouts call the helper instead.
Files in the theme never warn.
`[a11y] disable = ["shadowed-function"]` switches it off, for the site or for some pages, as for `missing-field`.
Neither script rule warns about the blocks or sidecar of a draft that the build leaves out, though its front matter keys still count as known fields.

Both script rules read every script on the site a second time, so `reuben check` runs them, and `build` and `serve` run them only when `reuben.toml` lists them, as in `[a11y] enable = ["missing-field", "shadowed-function"]`.
`a11y.enable` takes rule ids as `a11y.disable` does, and `a11y.disable` beats both `a11y.enable` and `reuben check`.

### Performance

Measured on a 4-core Intel i7-6700 running Linux, with the CPU governor set to `performance` and no other heavy work, alternating 0.5.0 and this release.
The `build` benchmark is 6% to 12% faster than 0.5.0 at every size, and criterion reports the gain as significant at 5,000 and 10,000 pages.
`reuben build` on a 5,000-page site takes 1.76 s and 84.4 MB at its peak, against 1.85 s and 91.4 MB for 0.5.0 (medians of five runs).
On a 10,000-page site with about 110,000 warnings, a one-page body edit rebuilds in 163 ms on the `serve_edit` benchmark, and `reuben serve` reports about 230 ms for it, comparing the warnings included, where 0.5.0 rebuilds every page in about 3.6 s.
`reuben serve` on that site holds 210 MB after its first build, against 184 MB for 0.5.0, because it keeps the last load to reuse unchanged pages; after four edits it holds 379 MB, against 455 MB for 0.5.0.
On the documentation site, a save reaches the browser in a median of 62 ms, of which 40 ms is the quiet period.

### Added

`reuben serve --no-reload` rebuilds on change but injects no reload script and opens no event stream.
`reuben serve` saves what it rendered to `.reuben-cache/` and starts from it when the cache matches the run (the same Reuben version, `--env`, `--drafts` and site root), so only the pages that changed since render again.
`reuben serve --clean` deletes `.reuben-cache/` before starting, and `--no-cache` neither reads nor writes it.
`reuben build --cached` builds from `.reuben-cache/` and updates it, rendering only what changed and keeping the unchanged files in the output folder.
A plain `reuben build` neither reads nor writes the cache.
`reuben build --clean` deletes `.reuben-cache/` and the output folder before building.
`reuben new` adds `.reuben-cache/` to the site's `.gitignore`.

### Library API

`serve::DevServer::start` takes a `serve::LiveReload`.
`serve::watch::debounce` now takes `idle: Option<Duration>` as a fourth argument and yields `serve::watch::Wake`, which is `Batch(Batch)` or `Idle`.
`Idle` is sent at most once after a batch, when `idle` passes with no event.
New module `incremental`: `Incremental` is the session `serve` keeps between rebuilds, with `rebuild`, `reset` and the `Rebuilt` and `RebuildStats` it returns.
`Incremental::warm` starts a session from a saved cache, `save` writes one, and `build` builds into an output folder, linking unchanged files from the last build.
`incremental::cache_dir` names the cache folder for a site root, and `remove_cache` deletes it.
`output::remove_output` deletes an output folder that an earlier build made.
This change to `reuben-a11y` breaks code that matches on `Rule` exhaustively or relies on the length of `Rule::ALL`.
`reuben_a11y::Rule` gains `MissingField` and `ShadowedFunction`, and `Rule::ALL` is now `[Rule; 15]`.
`RuleSet::enable` switches a rule on.
This change to `reuben-core` breaks code that builds `site::LoadOptions` with a literal: it gains `lint`, which turns the script rules on as `reuben check` does, so add `..Default::default()`.
`config::load_with` takes `lint` too, and `config::load` leaves it off; `config::LINT_RULES` names the script rules; `A11yConfig` gains `enable`, and `check::switch_on` joins `switch_off`.
This change to `reuben-core` breaks code that builds or matches `output::OutputFile::Bytes` as a `Vec<u8>`: it now holds an `Arc<[u8]>`, so a `serve` rebuild hands on an unchanged page's bytes without copying them.

## 0.5.0 (2026-11-29)

### Changed scripting

An `import` at the top level of a block, or of a page's sidecar, now serves every later block of the same page or layout, as it already did in includes.
A layout gets the imports of the page's sidecar, whether or not the sidecar defines functions, but never the imports of the page's blocks.

### Changed output

The missing-function hint names the nearest `_dir.toml`, lists a module the site overrides once, and stays out of the way after an explicit `import`.
An error inside a module function now says ``in function `format` `` instead of ``in module `format` ``.
It also suggests `global::NAME` when a function reads one of its module's constants directly.
`reuben explain` lists only the module functions the page can call, each under its namespace, such as `price::format/1`.

### Added

A function defined in a page's sidecar can be called from the page's blocks and its layout, so `fn format_price(c) { price::format(c) }` gives a module function a short name.
Called from a block or layout, a sidecar function can't read the sidecar's constants through `global::`, and a block function of the same name replaces it in calls from other sidecar functions.
`reuben explain` lists the sidecar's functions as `name/arity`, such as `format_price/1`.

### Fixed

An include import that names no module is reported once, at its own line, instead of again for every block after it.
A `./` module that fails to compile while pages render is reported once, not once per page or include that imports it.

### Library API

This change to `reuben-core` breaks code that matches on `Source::Include`.
`explain::Source::Include` is renamed `Source::Module`.

## 0.4.0 (2026-11-28)

### Changed scripting

The `.rhai` files of functions that lived in `includes/` are now modules, and live in `modules/`, in the site and in a theme alike.
A `.rhai` file left directly in `includes/` is an error that names the file and says where to move it, and every such file is reported in one build.
A module is no longer global: a page calls it by namespace, such as `price::format(3)`, once its folder binds it.
List the modules a folder's pages use in its `_dir.toml`:

```toml
# content/shop/_dir.toml
modules = ["price", "./discounts.rhai"]
```

Each entry is named after its file, so `price` becomes `price::` and `./discounts.rhai` becomes `discounts::`.
`{ path = "price", as = "money" }` binds a module under another name.
Lists add up from the outermost `_dir.toml` in, a page's front matter can add a `modules` list of its own, and a nearer folder wins when two bind the same name.
A page's sidecar `.rhai` file can call the modules its page binds.
A call to a module the page doesn't bind names the module that has the function and the `_dir.toml` to list it in.
A module that fails to compile no longer stops every page from rendering.
Only the pages that bind it, or that import it from a block, a sidecar or a layout, are skipped, and every other page's errors are reported in the same run as the module's.
An include that imports it adds no error for each call, and a page that reads data from a data script that imports it is skipped too, while the data script's own error is still reported.
To upgrade, move each `includes/x.rhai` to `modules/x.rhai`, list `x` in `content/_dir.toml`, and change each call `f()` to `x::f()`.

### Changed output

A file in `content/` whose name starts with `_` is no longer published, except a `_name.css` partial, which a stylesheet can still import.
This catches files such as `_hero.png`, a `_headers` file kept in `content/`, and a Hugo-style `_index.md`, which is no longer a page.
Move a file you want published out of its `_` name, and put `_headers` in `static/`.

### Added

`include("name.md")` and `include("name.md", #{ key: value })` pull an include into a page, a layout or another include.
An include is a Markdown file in `includes/` (or the theme's), or a `_name.md` file in `content/` named with a `./` or `../` path.
It's Markdown with blocks, rendered with the site's `[markdown]` settings, and its parameters are the map passed in, which it reads as `include.key`.
Reading a key the call didn't pass is an error naming the include, the key and the calling page; pass `()` to leave one empty on purpose.
A `.rhai` include in a subfolder of `includes/`, such as `includes/scripts/table.rhai`, returns its content as its last expression.
An include sees only its parameters, `site` and `data`, never the calling page or the page's modules, and imports what it needs with Rhai's `import` at the top of a block, which serves the blocks after it too.
Each include is read and parsed once per build and rendered once for each distinct set of parameters, however many pages use it.
An include that includes itself, directly or through others, is an error naming the chain.
A module's top-level code can't call `include()`, which is an error naming the module and the include; a function the module defines can still call it when a page or include calls that function.

A link in an include must be a source link (`@/guide/rules.md`), a root-relative URL, an external URL or a `#fragment`.
A relative link is an error naming the include and the line, because an include is shared by every page that uses it and has no page to be relative to.
This covers links in the include's Markdown and the paths it passes to `url_for` and `markdown()`.

Headings in an include join the page's table of contents.
When the same include appears twice on a page, the second copy's heading ids get `-2`, then `-3`, so every anchor stays unique.

`reuben new <path> [--npm]` creates a minimal site in a new or empty folder.
It writes `reuben.toml`, `content/index.md` and a `.gitignore`, creating any missing parent folders.
It refuses a folder that already has files in it, and a path that is a file, before writing anything.
If it fails partway, it removes only what it created.
It runs `git init` when `git` is on the `PATH`, and otherwise prints a note and still succeeds; it makes no commit.
`--npm` also writes a `package.json` that pins the exact version of Reuben that ran the command, and adds `node_modules/` to `.gitignore`.

### Library API

These changes to `reuben-core` break code that builds the changed structs with literals or calls the changed functions.

- `script::Html` replaces `origin` with `origins`, the byte ranges each module or include line made, and adds `headings`, the headings an include rendered, as `script::IncludedHeading` values.
- `script::ScriptEngine::eval_block` takes the page being rendered after the file, and `run_file` takes the page whose sidecar it runs.
- `script::ScriptEngine::set_site_scope` sets the `site` and `data` that includes see.
- `data::load` takes a `&ScriptEngine` instead of an `Option`, and always runs the data scripts.

### Performance

A site that uses no modules or includes builds in about the same time as on 0.3.1.
Measured with the `build` benchmark, alternating 0.3.1 and this release on one machine, the 1,000-page build was 1.6% slower and the 5,000-page build 0.7% slower.
The 100-page build was 3.6% slower, about 0.2 ms.

## 0.3.1 (2026-11-26)

### Added

`@/page.md` links, with an optional `#anchor`, now work in the `href` and `src` attributes of raw HTML, such as `<a class="button" href="@/quickstart.md">`.
They resolve to the page's URL, with the path of `base_url`, and are checked like Markdown `@/` links.
A link to a missing page or anchor is an error naming the file, line and column of the attribute.
Code blocks and inline code are not rewritten.
Raw HTML that a Rhai block or an include produces is not rewritten.

A `focusable_scroll` key in the `[markdown]` table, on by default.
Set it to `false` to get the 0.3.0 markup for code blocks and tables back:

```toml
[markdown]
focusable_scroll = false
```

Turning it off removes an accessibility feature: Safari users on a keyboard can't scroll a wide code block or table sideways without it.

### Fixed

A plain root-relative link to a page Reuben built, such as `/guide/checks/#anchor`, now has its anchor checked, like an `@/page.md#anchor` link.
This covers `/guide/checks/index.html#anchor` and links that carry the path of `base_url`.
The `link-target` rule does this check, so a missing anchor is a `link-target` finding with the file, line and column of the link, and `disable = ["link-target"]` turns it off.
A missing anchor in an `@/page.md#anchor` link is still an error, whatever the rules.
Links to static files and to other sites are not checked.

Calling `eval` in a script now says why it is blocked, instead of Rhai's `reserved keyword 'eval' is disabled`.
The error still points at the `eval` call.

The output folder no longer contains a `.reuben-output` file, which static hosts served at `/.reuben-output` (#14).

### Changed checks

The `link-target` rule now also reports a plain link to an anchor that doesn't exist, as a finding.
Sites that turn `link-target` off see no change.

A new `region-name` check reports an element with `role="region"` and a `tabindex` of 0 or more that has no `aria-label`, `aria-labelledby` or `title`.
A screen reader announces a focused region by its name, so a region without one tells the user nothing.
The markup Reuben writes for code blocks and tables always has a name, so this only fires on HTML from your own layouts, includes or Markdown.
It runs on the finished HTML, but only when another check of the finished HTML (`html-lang`, `page-title`, `single-h1`, `main-landmark`, `id-unique`, `form-label` or `link-target`) is on, so a site that switches all of those off still skips the second parse of every page.
To check `region-name` on such a site, turn one of them back on.

### Changed output

Every code block and table written in Markdown is now a named region that keyboard users can focus and scroll, in every browser.
Safari doesn't put scroll containers in the tab order the way Chrome and Firefox do, so before this a wide code block or table couldn't be scrolled from the keyboard there.
A code block's `<pre>` gets `tabindex="0"`, `role="region"` and `aria-label="Code"`, or `aria-label="Code: rust"` when the fence names a language:

```html
<pre tabindex="0" role="region" aria-label="Code: rust"><code class="language-rust">fn main() {}
</code></pre>
```

Each table is wrapped in a `<div class="table-wrap">` named after the nearest heading before it, or just `Table` when there is none:

```html
<div class="table-wrap" tabindex="0" role="region" aria-label="Table: Breads">
<table>
...
</table>
</div>
```

The region only scrolls if your theme lets it, so put the sideways scrolling on the wrapper rather than on the table: `.table-wrap { overflow-x: auto; }`, and `pre { overflow-x: auto; }` for code.
HTML tables and `<pre>` elements you write yourself are left as they are.
Each code block costs 45 bytes plus 2 more and the length of the language word when there is one (51 bytes for `rust`).
Each table costs 78 bytes plus 2 more and the length of the heading text when there is one.
On the 10,000-page benchmark site, with one code block and one table per page, the output grew by 1,400,000 bytes, from 18,042,709 to 19,442,709 (7.8%), or 140 bytes a page (55 bytes a page gzipped).

Reuben now marks its output folder with a `.<name>.reuben-output` file beside it (`.dist.reuben-output` for `dist/`), next to the `.<name>.reuben-staging` and `.<name>.reuben-old` folders it already uses.
The marker records which folder it belongs to, so a different folder later made at the same path is refused even if the marker is left over.
Reuben still refuses to clear a non-empty output folder that has no matching marker.
An output folder from 0.3.0 that still has `.reuben-output` inside is recognised and replaced, and the new output doesn't contain that file.

### Performance

A site that never reads `collections` no longer builds the collection items on every build.
Two collections with the same name are still an error.
`_dir.toml` files are found in the same walk of `content/` that finds the pages, instead of a second walk.
`reuben build` no longer frees the site's memory piece by piece just before it exits; the operating system reclaims it at exit.
`reuben serve` and library callers of `Site::load_and_build` still free it.
On a 4-core Linux runner, a bare 10,000-page build takes about 14% less time and a third less peak memory than before these changes, and a 1,000-page build about 10% less time.

### Library API

Added to `reuben-core`: `MarkdownConfig::focusable_scroll` and `HtmlOptions::focusable_scroll`.
Changed behavior in `reuben-core`: `HtmlOptions::default()`, and so `html::render`, writes the focusable markup for code blocks and tables; set `focusable_scroll: false` for the 0.3.0 markup.
Added to `reuben-core`: `Site::load_and_build_for_exit`, which is `Site::load_and_build` for a process that exits right after it returns: it leaves the site and the build's working state allocated instead of freeing them.

## 0.3.0 (2026-11-26)

### Added

An `[assets]` table with `hash`, `headers` and `keep`, and an `asset()` template helper.
Unknown keys in the table are config errors.
`[assets]` is off by default: `hash` and `headers` default to `false` and `keep` to an empty list, so existing sites build as before.

```toml
[assets]
hash = true
headers = true
```

`hash = true` renames each static file to `<stem>.<8-hex>.<ext>`, where the hex is a hash of the file's content, so a changed file gets a new URL.
Root-level static files and everything under `.well-known/` keep their names.
`keep` is a list of globs for other files that should keep their names too.
`hash` needs `[css] bundle = true`, and `headers` needs `hash`; without them the config is an error.
`headers = true` writes a `_headers` file that gives hashed files `Cache-Control: public, max-age=31536000, immutable`.
When every output under a folder is hashed, one `/<dir>/*` rule covers the folder; otherwise each file gets its own rule, up to 100 rules.
The rules go after the ones in your own `_headers`, if you have one.
`asset("css/site.css")` returns the file's root-relative URL, including the path of `base_url`, and the hashed name when hashing is on:

```html
<link rel="stylesheet" href="{{ asset("css/site.css") }}">
```

A path that matches no static file is a build error naming the file and line of the call, and the build reports every such error at once.
With hashing on, each `url()` in your CSS points at the hashed name, including those inside `image-set()`, and a `url()` to a missing file is an error.
A stylesheet can't name another stylesheet, with `asset()` or `url()`, while hashing is on.

### Changed checks

The `link-target` check now also checks `<link href>`, and `src` and `srcset` on `img`, `source`, `script`, `video` and `audio`.
This applies to every site, whether or not it uses `[assets]`.
A site with a broken `src`, `srcset` or `<link href>` will start failing checks after you upgrade.
To fix it, correct the path, or turn the check off with `[a11y] disable = ["link-target"]`.

### Changed requirements

Building Reuben from source, including with `cargo install reuben`, now needs Rust 1.100 or later.
The previous minimum, 1.85, was wrong: a dependency already needed 1.89.
Run `rustup update` if `cargo install` says your Rust is too old.
The npm package and the installers ship prebuilt binaries, so they don't need Rust at all.

### Fixed

Errors and accessibility findings after a `{{ }}` or `{% %}` block that spans several lines now point at the right line and column.
Before, every position after such a block was too early by the number of lines the block spanned.
This covers blocks between paragraphs and blocks inside a paragraph, list item, table cell, heading or HTML block.

A missing `asset()` path now prints the file, line and column of the call, with a source snippet, like other located errors.

### Performance

A page whose accessibility rules for the finished HTML (`html-lang`, `page-title`, `single-h1`, `main-landmark`, `id-unique`, `form-label` and `link-target`) are all off is no longer parsed a second time.
Its ids are collected only when a link such as `@/page.md#anchor` asks for one, so broken anchors are still errors.
A build makes fewer system calls: each layout is found and read once per build instead of once per page, a page's output folder is created once however many pages share it, a sidecar `.rhai` is looked up in the folder listing instead of on disk, and a static template is opened once.
Each page's Markdown is parsed once per build instead of twice, unless the site might read `collections`.
The site might read them when the word `collections` appears anywhere in a Markdown page's body that has a `{{` or `{%` block, in a template page, in a sidecar `.rhai`, in any file in `layouts/`, or in an include `.rhai` file, the site's or the theme's, comments included, or when a sidecar or a file in `layouts/` can't be read.
Then the pages in collections are parsed a second time, while the site loads, for the `summary` and `toc` other pages read from them.
A page with `{{` or `{%` blocks finds the code they must skip once instead of twice.
On a 10,000-page site that doesn't read collections, CPU time falls by about a fifth and peak memory by about a quarter.
On a 6,000-page site that reads collections, maximum resident memory may rise by a few MB, though peak memory footprint stays at or below 0.2.0.
`--jobs` now sets the threads for every step of a build, reading sources and writing files included, so `--jobs 1` really reads, renders and writes on one thread.
Deleting the previous output after the swap isn't build work, so it runs on up to four threads of its own whatever `--jobs` says.
A stale `.dist.reuben-old` left by an interrupted build is deleted before the swap even when it is a file or a symlink, and a symlink is removed without touching its target.
What can't be deleted of the previous output after the swap is now printed as a warning, and the next build deletes it before it swaps.
Without `--jobs`, a Mac with Apple silicon builds on its performance cores (6 on an M3 Pro) instead of on every core, since a build is mostly file creation and the efficiency cores only add CPU time; elsewhere the default is still one thread per core.
On the 10,000-page benchmark on an M3 Pro, a default build uses a third to a half less CPU time and finishes about a tenth sooner over an existing output and up to a fifth sooner from scratch.
`RAYON_NUM_THREADS` no longer changes how many threads a build uses; use `--jobs`.

### Library API

Added to `reuben-a11y`: `page_ids`, `Rule::runs_on_html` and `RuleSet::any_html_rule`.
Added to `reuben-core`: `check::page_ids` and `layout::Layouts`, which finds and reads layouts once for a render.
Changed in `reuben-core`: `layout::render_layout` takes a `&Layouts` after the layout's path, and reads the layout through it.
Added to `reuben-core`: `blocks::SourceMap`, the `map` field of `blocks::Extracted`, and `markdown::parse_extracted`, which gives nodes their positions in the page before its blocks were taken out.
Changed in `reuben-core`: `splice::splice` takes how many line breaks each block spanned, and `doc::Fill` has a `newlines` field and counts its `line` in the page source.
Changed in `reuben-core`: `site::Page` no longer has the `pre_block_toc` and `summary` fields; `Site::pre_block(&page)` returns the page's `page::PreBlock`, with `toc` and `summary`.
`site::Page` has private fields now, so it can't be built with a struct literal outside the crate.
Added to `reuben-core`: `headings::toc_before_blocks`, which gives the table of contents before blocks run without changing the tree.
Added to `reuben-core`: `Site::load_and_render` and `Site::load_and_build`, which load and then render or build on one pool of `jobs` threads, and the `site::RenderResult` type.
Changed in `reuben-core`: `Site::build` writes the output files on its `jobs` pool, and a pool that can't start is reported as "can't start N build threads".

## 0.2.0 (2026-11-21)

### Changed defaults

Every byte Reuben adds beyond the Markdown's own HTML is now opt-in.
The sitemap, code highlighting and math rendering are off unless you turn them on.
To get the old behavior back, add these lines to `reuben.toml`:

```toml
sitemap = true

[markdown]
highlight = true
math = true
```

With math off, a `$…$` span is plain text, so a `{{ … }}` inside it is now a live block: `$x^{{2}}$` prints `$x^2$`, and `{{n}}` fails if `n` is undefined.
A 0.1.1 site that used math needs `math = true` to keep those braces literal.

### Added

A `[markdown]` table with `highlight`, `math` and `footnote_backlinks`.
Unknown keys in it are config errors.
`[markdown] footnote_backlinks = false` removes the links from each footnote back to its reference, which screen-reader and keyboard users rely on; it turns off an accessibility feature.
When the sitemap is on, each URL gets a `<lastmod>` date: the last commit that touched the page's source, or the file's modification time when git has none.
A page edited but not yet committed keeps its last commit date, because Reuben reads only git's index and history, never working files through git, so a repository's own config can't make the build run commands.
Shallow clones in CI give every page the date of the one fetched commit; fetch full history if the dates matter.

### Changed output

Footnotes lose the `data-footnote*` attributes and the per-link classes; the `footnotes` section class and the back-links' `aria-label` stay.
Code blocks without highlighting are written as `<pre><code class="language-x">` with the code escaped.

### Performance

Sources are read in parallel, each page is written to disk as soon as it renders, and the old output is deleted in parallel after the swap.
`dist/` is still replaced all at once, only when the whole build succeeds, and a failed build leaves it untouched.
On the 1,000-page benchmark (bare layout, Apple M3 Pro), a build takes 74 ms and 28 MiB, against 219 ms and 57 MiB for 0.1.1.
The numbers and the scripts are in [reuben-ssg/benchmarks](https://github.com/reuben-ssg/benchmarks).

### Library API

These changes to `reuben-core` break code that builds the changed structs with literals or calls the changed functions.

Added:

- `config::MarkdownConfig`, the `[markdown]` table, with public `highlight`, `math` and `footnote_backlinks` fields.
- `html::HtmlOptions`, with `Default` and `From<&MarkdownConfig>`, and `html::render_opts`, which renders with those options.
- `markdown::parse_with` and `markdown::code_ranges_with`, which take a `math` flag.
- `script::ScriptEngine::set_markdown`, which makes `markdown()` follow the site's `[markdown]` outside a page render, data scripts included.

Changed:

- `Config` has a new public field `markdown: MarkdownConfig`.
- `script::LinkContext` has a new public field `markdown: MarkdownConfig`, which `markdown()` uses during a page render.
- `sitemap::render` takes `&[(String, Option<jiff::civil::Date>)]`, each URL with its last-modified date, instead of `&[String]`.
- `OutputFile` has a new `Staged` variant for pages already written during `Site::build`; `Site::render` never returns it, and `output::write_atomic` skips it.

Changed behavior, with the same signatures:

- `html::render` no longer highlights code; use `render_with` or `render_opts` for highlighting.
- `markdown::parse` and `markdown::code_ranges` no longer read `$…$` as math; use `parse_with(…, true)` or `code_ranges_with(…, true)`.
- `page::render_body` follows `Config::markdown`, so it renders math and highlights code only when those are on.
- `html::render` and its siblings write the smaller footnote markup described under "Changed output".
