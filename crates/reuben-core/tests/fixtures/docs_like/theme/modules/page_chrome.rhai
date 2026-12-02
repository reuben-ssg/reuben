// The document head, page title, site sidebar, breadcrumb, "on this page" list and footer.

import "nav_data" as nav_data;

fn head(page, site) {
    // `head_title` in front matter replaces the whole <title>, for pages such as a home page.
    let title = escape(site.title);
    if type_of(page.head_title) == "string" && page.head_title != "" {
        title = escape(page.head_title);
    } else if page.title != "" && page.title != site.title {
        title = escape(page.title) + " · " + title;
    }
    let base = site.base_url;
    while base.ends_with("/") {
        base.pop();
    }
    let url = escape(base + page.url);
    let kind = if page.url == "/" { "website" } else { "article" };
    let meta = `<link rel="canonical" href="${url}">
<meta property="og:site_name" content="${escape(site.title)}">
<meta property="og:title" content="${title}">
<meta property="og:url" content="${url}">
<meta property="og:type" content="${kind}">
<meta property="og:locale" content="en_US">
<meta name="twitter:card" content="summary_large_image">
`;
    if type_of(page.description) == "string" && page.description != "" {
        let d = escape(page.description);
        meta += `<meta name="description" content="${d}">
<meta property="og:description" content="${d}">
`;
    }
    // A site-wide share image: `og_image` (a root-relative path) and its `og_image_alt` text in [params].
    if "og_image" in site.params {
        // `asset()` gives a root-relative URL that already starts with the path of `base_url`,
        // so it goes after the origin alone, which keeps the share image a full URL.
        let origin = base;
        let scheme_end = origin.index_of("://");
        if scheme_end >= 0 {
            let path_start = origin.index_of("/", scheme_end + 3);
            if path_start >= 0 {
                origin = origin.sub_string(0, path_start);
            }
        }
        let image = escape(origin + asset(site.params.og_image));
        meta += `<meta property="og:image" content="${image}">
<meta property="og:image:width" content="1200">
<meta property="og:image:height" content="630">
<meta name="twitter:image" content="${image}">
`;
        if "og_image_alt" in site.params {
            let alt = escape(site.params.og_image_alt);
            meta += `<meta property="og:image:alt" content="${alt}">
<meta name="twitter:image:alt" content="${alt}">
`;
        }
    }
    raw(`<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${title}</title>
${meta}<meta name="theme-color" content="#ffd21f">
<link rel="icon" href="${asset("img/favicon.svg")}" type="image/svg+xml" sizes="any">
<link rel="icon" href="${asset("img/favicon-32.png")}" type="image/png" sizes="32x32">
<link rel="apple-touch-icon" href="${asset("img/apple-touch-icon.png")}">
<link rel="preload" href="${asset("fonts/nunito-latin.woff2")}" as="font" type="font/woff2" crossorigin>
<link rel="stylesheet" href="${asset("css/tokens.css")}">
<link rel="stylesheet" href="${asset("css/components.css")}">
<link rel="stylesheet" href="${asset("css/syntax.css")}">`)
}

// The page title as the one h1, unless the body already has its own.
fn title_heading(page, content) {
    if content.to_string().contains("<h1") {
        return ();
    }
    raw(`<h1>${escape(page.title)}</h1>`)
}

fn tree_list(children, current) {
    if children.len() == 0 {
        return "";
    }
    let html = "<ul>";
    for node in children {
        let label = escape(node.title);
        let item = label;
        if node.url != "" {
            let attr = "";
            if node.url == current {
                attr = ` aria-current="page"`;
            }
            item = `<a href="${escape(node.url)}"${attr}>${label}</a>`;
        } else {
            item = `<span>${label}</span>`;
        }
        html += `<li>${item}${tree_list(node.children, current)}</li>`;
    }
    html + "</ul>"
}

// The whole site in `nav_order` order: root-level pages as links, collections as a heading with their tree below.
// One `<details>` serves both widths: collapsed above the content on narrow screens, and on wide screens the CSS
// hides the summary and shows the contents as a sticky sidebar.
fn site_nav(page, site, collections) {
    let items = nav_data::nav_items(site, collections);
    if items.len() == 0 {
        return ();
    }
    let html = `<nav class="site-nav" aria-label="Site">
<details class="site-nav-menu">
<summary>Pages</summary>
<ul class="site-nav-list">`;
    for item in items {
        let label = escape(item.title);
        if !item.section {
            let attr = "";
            if item.url == page.url {
                attr = ` aria-current="page"`;
            }
            html += `<li><a href="${escape(item.url)}"${attr}>${label}</a></li>`;
            continue;
        }
        let tree = collections[item.slug].tree;
        let inside = page.collection == item.slug;
        let heading = `<span class="site-nav-heading">${label}</span>`;
        if tree.url != "" {
            let attr = "";
            if tree.url == page.url {
                attr = ` aria-current="page"`;
            } else if inside {
                attr = ` aria-current="true"`;
            }
            heading = `<a class="site-nav-heading" href="${escape(tree.url)}"${attr}>${label}</a>`;
        }
        let classes = "site-nav-section";
        if inside {
            classes += " is-current";
        }
        html += `<li class="${classes}">${heading}${tree_list(tree.children, page.url)}</li>`;
    }
    raw(html + `</ul>
</details>
</nav>`)
}

// Home, then each folder above the page that has an index page, then the page. Only pages inside a collection get
// one: a root-level page's trail would be just "Home".
fn breadcrumb(page, collections) {
    let name = page.collection;
    if name == "" || !(name in collections) {
        return ();
    }
    let crumbs = [#{ title: "Home", url: "/" }];
    let node = collections[name].tree;
    loop {
        if node.url != "" && node.url != page.url {
            crumbs.push(#{ title: node.title, url: node.url });
        }
        let next = ();
        for child in node.children {
            if child.is_dir && page.path.starts_with(nav_data::tree_dir(child) + "/") {
                next = child;
                break;
            }
        }
        if type_of(next) != "map" {
            break;
        }
        node = next;
    }
    let html = `<nav class="breadcrumb" aria-label="Breadcrumb"><ol>`;
    for c in crumbs {
        html += `<li><a href="${escape(c.url)}">${escape(c.title)}</a></li>`;
    }
    html += `<li><span aria-current="page">${escape(page.title)}</span></li>`;
    raw(html + `</ol></nav>`)
}

// Left out when the page has fewer than three h2s.
fn on_this_page(page) {
    let entries = page.toc.filter(|e| e.level == 2 || e.level == 3);
    let h2s = entries.filter(|e| e.level == 2);
    if h2s.len() < 3 {
        return ();
    }
    let html = `<nav class="toc" aria-label="On this page">
<p class="toc-title">On this page</p>
<ul>`;
    for e in entries {
        html += `<li class="toc-l${e.level}"><a href="#${escape(e.id)}">${escape(e.text)}</a></li>`;
    }
    raw(html + `</ul>
</nav>`)
}

fn footer(site) {
    let parts = [];
    if "repo_url" in site.params {
        parts.push(`<a href="${escape(site.params.repo_url)}">Source code</a>`);
    }
    if "license" in site.params {
        parts.push(`<span>Licensed under ${escape(site.params.license)}.</span>`);
    }
    parts.push(`<span>Built with Reuben.</span>`);
    let html = `<footer class="site-footer"><p>`;
    let first = true;
    for part in parts {
        if !first {
            html += ` <span aria-hidden="true">·</span> `;
        }
        html += part;
        first = false;
    }
    raw(html + `</p></footer>`)
}

// A link to edit the page's source, when `params.edit_url` is set: that URL plus the page's path under `content/`.
fn edit_link(page, site) {
    if !("edit_url" in site.params) || page.path == "" {
        return ();
    }
    raw(`<p class="edit-page"><a href="${escape(site.params.edit_url + page.path)}">Edit this page on GitHub</a></p>`)
}
