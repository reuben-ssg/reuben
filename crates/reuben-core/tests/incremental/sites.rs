//! Small sites for the incremental tests, written out as (path, text) pairs.

/// A blog: a home page, an about page using an include, a blog collection sorted by date with an index that lists
/// it, a feed template, data files, and a layout reading `data.menu`.
pub fn blog() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "reuben.toml",
            "title = \"Blog\"\nbase_url = \"https://x.dev/\"\n\n[collections.blog]\nsort = \"-date\"\n",
        ),
        (
            "data/menu.toml",
            "[[items]]\nlabel = \"Home\"\nurl = \"/\"\n",
        ),
        ("data/other.toml", "n = 1\n"),
        (
            "layouts/default.html",
            "<!doctype html>\n<html lang=\"en\">\n<head><title>{{ page.title }} | {{ site.title }}</title></head>\n<body>\n<nav>{{ data.menu.items.map(|i| `<a href=\"${i.url}\">${i.label}</a>`) }}</nav>\n<main>\n{{ content }}\n</main>\n</body>\n</html>\n",
        ),
        ("includes/note.md", "Note: {{ include.text }}\n"),
        (
            "content/index.md",
            "---\ntitle: Home\n---\n# Welcome\n\nSee the [blog](@/blog/index.md) and [about](@/about.md).\n",
        ),
        (
            "content/about.md",
            "---\ntitle: About\n---\n# About\n\nAbout us.\n\n{{ include(\"note.md\", #{ text: \"hello\" }) }}\n",
        ),
        (
            "content/blog/index.md",
            "---\ntitle: Blog\n---\n# Blog\n\n{{ collections.blog.pages.filter(|p| p.url != page.url).map(|p| `<p><a href=\"${p.url}\">${p.title}</a>: ${p.summary}</p>`) }}\n",
        ),
        (
            "content/blog/one.md",
            "---\ntitle: One\ndescription: First\ndate: 2026-01-01\n---\n# One\n\nFirst paragraph.\n\nLater text.\n",
        ),
        (
            "content/blog/two.md",
            "---\ntitle: Two\ndate: 2026-02-01\n---\n# Two\n\nSecond paragraph.\n\n{{ include(\"note.md\", #{ text: \"two\" }) }}\n",
        ),
        (
            "static/feed.xml",
            "---\ntitle: Feed\n---\n<feed>{{ collections.blog.pages.map(|p| `<entry>${p.title} ${p.date}</entry>`) }}</feed>\n",
        ),
    ]
}

/// A site whose layout, include and module come from a theme, ready for the site to override each.
pub fn themed() -> Vec<(&'static str, &'static str)> {
    vec![
        ("reuben.toml", "title = \"Themed\"\ntheme = \"theme\"\n"),
        (
            "theme/layouts/default.html",
            "<!doctype html>\n<html lang=\"en\"><head><title>{{ page.title }}</title></head><body><main class=\"theme\">{{ content }}</main></body></html>\n",
        ),
        ("theme/includes/badge.md", "Theme badge\n"),
        ("theme/modules/fmt.rhai", "fn shout(s) { s.to_upper() }\n"),
        (
            "content/index.md",
            "---\ntitle: Home\n---\n# Home\n\n{{ include(\"badge.md\") }}\n\n{{ import \"fmt\" as fmt; fmt::shout(\"hi\") }}\n",
        ),
        (
            "content/plain.md",
            "---\ntitle: Plain\n---\n# Plain\n\nNo code.\n",
        ),
    ]
}

/// The blog with every other kind of input too: a sidecar, `_dir.toml`, a data script, a module, a stylesheet with
/// a partial and an image, a CSS template, and `[assets] hash` when `hash` is set.
pub fn rich(hash: bool) -> Vec<(&'static str, String)> {
    let mut files: Vec<(&'static str, String)> = blog()
        .into_iter()
        .filter(|(p, _)| *p != "reuben.toml" && *p != "layouts/default.html")
        .map(|(p, t)| (p, t.to_string()))
        .collect();
    files.extend([
        (
            "reuben.toml",
            format!(
                "title = \"Blog\"\nbase_url = \"https://x.dev/\"\n\n[collections.blog]\nsort = \"-date\"\n\n[assets]\nhash = {hash}\nheaders = {hash}\n"
            ),
        ),
        (
            "layouts/default.html",
            "<!doctype html>\n<html lang=\"en\">\n<head><title>{{ page.title }} | {{ site.title }}</title><link rel=\"stylesheet\" href=\"{{ asset(\"css/site.css\") }}\"></head>\n<body>\n<nav>{{ data.menu.items.map(|i| `<a href=\"${i.url}\">${i.label}</a>`) }}</nav>\n<main>\n{{ content }}\n</main>\n<footer>{{ data.count }}</footer>\n</body>\n</html>\n".into(),
        ),
        ("content/blog/_dir.toml", "tags = [\"news\"]\n".into()),
        ("content/blog/three.rhai", "let greeting = \"hi\";\n".into()),
        (
            "content/blog/three.md",
            "---\ntitle: Three\ndate: 2026-03-01\n---\n# Three\n\n{{ greeting }} {{ page.tags.len() }}\n\n![logo](/img/a.png)\n".into(),
        ),
        ("data/count.rhai", "40 + 2\n".into()),
        ("modules/fmt.rhai", "fn up(s) { s.to_upper() }\n".into()),
        (
            "content/shop/index.md",
            "---\ntitle: Shop\nmodules: [fmt]\n---\n# Shop\n\n{{ fmt::up(\"open\") }}\n".into(),
        ),
        ("static/css/site.css", "@import \"_parts.css\";\nbody { background: url(../img/a.png) }\n".into()),
        ("static/css/_parts.css", "p { margin: 0 }\n".into()),
        ("static/img/a.png", "png-1".into()),
        (
            "static/css/theme.css",
            "---\ntitle: theme\n---\nh1 { color: {{ \"red\" }} }\n".into(),
        ),
    ]);
    files
}
