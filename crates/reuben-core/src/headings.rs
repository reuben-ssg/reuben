//! Heading ids and the table of contents, computed on the final tree.

use std::collections::{HashMap, HashSet};

use crate::blocks::strip_placeholders;
use crate::doc::{Document, Node, NodeKind};
use crate::script::{Html, IncludedHeading};
use crate::splice::{Markup, Output};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TocEntry {
    pub level: u8,
    pub id: String,
    pub text: String,
}

/// GitHub's slug rule, without de-duplication.
pub fn slug(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            '-' | '_' => Some(c),
            c if c.is_alphanumeric() => Some(c),
            _ => None,
        })
        .collect()
}

/// The `page.toc` value: an array of `#{ level, id, text }`.
pub fn toc_array(toc: &[TocEntry]) -> rhai::Array {
    toc.iter()
        .map(|e| {
            let mut m = rhai::Map::new();
            m.insert("level".into(), i64::from(e.level).into());
            m.insert("id".into(), e.id.clone().into());
            m.insert("text".into(), e.text.clone().into());
            m.into()
        })
        .collect()
}

#[derive(Default)]
struct Ids {
    used: HashSet<String>,
    next: HashMap<String, usize>,
}

impl Ids {
    /// A page's own duplicate headings are numbered from `-1`.
    fn claim(&mut self, base: &str) -> String {
        self.claim_from(base, 1)
    }

    /// A `-n` suffix can collide with a heading literally named that way, so candidates are probed until one is free.
    fn claim_from(&mut self, base: &str, first: usize) -> String {
        let mut candidate = base.to_string();
        while self.used.contains(&candidate) {
            let n = self.next.entry(base.to_string()).or_insert(first);
            candidate = format!("{base}-{n}");
            *n += 1;
        }
        self.used.insert(candidate.clone());
        candidate
    }
}

/// The ids headings from includes take on a page, around the ids the page's own headings took first.
/// A taken id gets `-1`, then `-2`, as a page's own duplicates do.
pub(crate) struct IdClaims(Ids);

impl IdClaims {
    /// Claims around `taken`, the ids already on the page.
    pub(crate) fn around<'a>(taken: impl IntoIterator<Item = &'a str>) -> Self {
        Self(Ids {
            used: taken.into_iter().map(str::to_string).collect(),
            next: HashMap::new(),
        })
    }

    pub(crate) fn claim(&mut self, base: &str) -> String {
        self.0.claim(base)
    }
}

/// Renames the headings includes wrote into `outputs`, in order, to ids not in `taken`, leaving the toc as it is.
/// A layout's includes use this, as the layout already has the page's final toc.
pub(crate) fn rename_include_headings<'a>(
    taken: impl IntoIterator<Item = &'a str>,
    outputs: &mut [Output],
) {
    let mut claims = IdClaims::around(taken);
    for output in outputs {
        if let Output::Html(markup) = output
            && !markup.headings.is_empty()
        {
            markup.rename_headings(|heading| {
                let id = claims.claim(&heading.id);
                (id.clone(), id)
            });
        }
    }
}

/// Gives every heading a unique id, in document order, and returns the table of contents.
pub fn assign_ids(doc: &mut Document) -> Vec<TocEntry> {
    let mut ids = Ids::default();
    let mut toc = Vec::new();
    walk(doc, &mut ids, &mut toc, false);
    toc
}

/// Like [`assign_ids`], then renames every heading an include wrote into the tree (as `Generated` or
/// `FilledHtmlBlock` output) to an id the page hasn't taken, in `outputs` too. The page's own headings keep the ids
/// [`assign_ids`] gives them. Returns the table of contents with every heading in document order.
///
/// With `mark`, each heading's id in the tree is a marker for its place in the returned toc instead, for
/// [`unmark`] to swap for the real id once the tree is rendered; an include uses it to find its headings' ids in its
/// markup.
pub(crate) fn assign_ids_with_includes(
    doc: &mut Document,
    outputs: &mut [Output],
    mark: bool,
) -> Vec<TocEntry> {
    let mut ids = Ids::default();
    let mut own = Vec::new();
    walk(doc, &mut ids, &mut own, false);
    let included = |o: &Output| matches!(o, Output::Html(m) if !m.headings.is_empty());
    if !mark && !outputs.iter().any(included) {
        return own;
    }
    let mut join = Join {
        claims: IdClaims(ids),
        own: own.into_iter(),
        toc: Vec::new(),
        outputs,
        mark,
    };
    join.visit(doc);
    join.toc
}

const MARK_OPEN: char = '\u{E002}';
const MARK_CLOSE: char = '\u{E003}';

fn marker(n: usize) -> String {
    format!("{MARK_OPEN}{n}{MARK_CLOSE}")
}

/// `html` rendered from a tree [`assign_ids_with_includes`] marked, with each marker swapped for its heading's id
/// from `toc`, as an include's output. Its ids are unique within it, so the whole of it is each heading's scope.
pub(crate) fn unmark(html: &str, toc: &[TocEntry]) -> Html {
    let mut markup = String::with_capacity(html.len());
    let mut headings = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find(MARK_OPEN) {
        markup.push_str(&rest[..start]);
        let after = &rest[start + MARK_OPEN.len_utf8()..];
        let found = after.split_once(MARK_CLOSE).and_then(|(n, tail)| {
            let entry = toc.get(n.parse::<usize>().ok()?)?;
            Some((entry, tail))
        });
        let Some((entry, tail)) = found else {
            markup.push(MARK_OPEN);
            rest = after;
            continue;
        };
        let at = markup.len()..markup.len() + entry.id.len();
        markup.push_str(&entry.id);
        headings.push(IncludedHeading {
            level: entry.level,
            text: entry.text.clone(),
            id: entry.id.clone(),
            at,
            scope: 0..0,
        });
        rest = tail;
    }
    markup.push_str(rest);
    for heading in &mut headings {
        heading.scope = 0..markup.len();
    }
    Html {
        markup,
        origins: Vec::new(),
        headings,
    }
}

/// The second walk of [`assign_ids_with_includes`], which meets every heading in document order.
struct Join<'a> {
    claims: IdClaims,
    /// The page's own toc entries, which come in the order this walk meets their headings.
    own: std::vec::IntoIter<TocEntry>,
    toc: Vec<TocEntry>,
    outputs: &'a mut [Output],
    mark: bool,
}

impl Join<'_> {
    fn visit(&mut self, node: &mut Node) {
        match &mut node.kind {
            NodeKind::Heading { id, .. } => {
                if let Some(entry) = self.own.next() {
                    if self.mark {
                        *id = marker(self.toc.len());
                    }
                    self.toc.push(entry);
                }
            }
            NodeKind::Generated { html, block, .. } => {
                if let Some(markup) = self.rename(*block) {
                    html.clone_from(&markup.html);
                }
            }
            NodeKind::FilledHtmlBlock { html, fills } => {
                let mut filled = String::with_capacity(html.len());
                let mut last = 0;
                for fill in fills.iter_mut() {
                    filled.push_str(&html[last..fill.range.start]);
                    let start = filled.len();
                    match self.rename(fill.block) {
                        Some(markup) => filled.push_str(&markup.html),
                        None => filled.push_str(&html[fill.range.clone()]),
                    }
                    last = fill.range.end;
                    fill.range = start..filled.len();
                }
                filled.push_str(&html[last..]);
                *html = filled;
            }
            _ => {}
        }
        for child in &mut node.children {
            self.visit(child);
        }
    }

    /// Block `block`'s output with the headings in it renamed and added to the toc, or `None` if it has none.
    fn rename(&mut self, block: usize) -> Option<&Markup> {
        let Some(Output::Html(markup)) = self.outputs.get_mut(block) else {
            return None;
        };
        if markup.headings.is_empty() {
            return None;
        }
        let (claims, toc, mark) = (&mut self.claims, &mut self.toc, self.mark);
        markup.rename_headings(|heading| {
            let id = claims.claim(&heading.id);
            let n = toc.len();
            toc.push(TocEntry {
                level: heading.level,
                id: id.clone(),
                text: heading.text.clone(),
            });
            // Links carry the real id even when marking, as only a heading's id is a place in the toc.
            let at_heading = if mark { marker(n) } else { id.clone() };
            (at_heading, id)
        });
        Some(markup)
    }
}

/// Like [`assign_ids`] for a tree whose blocks haven't run. A heading holding a block placeholder
/// has unknown text, so it is left out of the toc and doesn't take a place in the id sequence.
pub fn assign_ids_before_blocks(doc: &mut Document) -> Vec<TocEntry> {
    let mut ids = Ids::default();
    let mut toc = Vec::new();
    walk(doc, &mut ids, &mut toc, true);
    toc
}

/// The table of contents [`assign_ids_before_blocks`] returns, leaving the tree as it is.
pub fn toc_before_blocks(doc: &Document) -> Vec<TocEntry> {
    fn visit(node: &Node, ids: &mut Ids, toc: &mut Vec<TocEntry>) {
        if let NodeKind::Heading { level, .. } = node.kind {
            toc.extend(entry(node, level, ids, true));
            return;
        }
        for child in &node.children {
            visit(child, ids, toc);
        }
    }
    let mut ids = Ids::default();
    let mut toc = Vec::new();
    visit(doc, &mut ids, &mut toc);
    toc
}

fn walk(node: &mut Node, ids: &mut Ids, toc: &mut Vec<TocEntry>, skip_placeholders: bool) {
    if let NodeKind::Heading { level, .. } = node.kind {
        if let Some(e) = entry(node, level, ids, skip_placeholders) {
            if let NodeKind::Heading { id, .. } = &mut node.kind {
                id.clone_from(&e.id);
            }
            toc.push(e);
        }
        return;
    }
    for child in &mut node.children {
        walk(child, ids, toc, skip_placeholders);
    }
}

/// The toc entry for a heading, claiming its id. `None` for a heading left out because it holds a placeholder.
fn entry(heading: &Node, level: u8, ids: &mut Ids, skip_placeholders: bool) -> Option<TocEntry> {
    let mut raw = String::new();
    heading.children.iter().for_each(|c| collect(c, &mut raw));
    if skip_placeholders && raw.contains('\u{E000}') {
        return None;
    }
    let text = strip_placeholders(&raw).trim().to_string();
    let base = match slug(&text) {
        s if s.is_empty() => "section".to_string(),
        s => s,
    };
    Some(TocEntry {
        level,
        id: ids.claim(&base),
        text,
    })
}

/// Unlike `html::plain_text`, this reads spliced `{{ }}` output: tags are dropped and basic entities decoded.
fn collect(node: &Node, s: &mut String) {
    match &node.kind {
        NodeKind::Text(t) | NodeKind::Code(t) => s.push_str(t),
        NodeKind::Math { latex, .. } => s.push_str(latex),
        NodeKind::SoftBreak | NodeKind::LineBreak => s.push(' '),
        NodeKind::HtmlInline(h)
        | NodeKind::Generated {
            html: h,
            inline: true,
            ..
        }
        | NodeKind::Raw(h) => s.push_str(&decode(&strip_tags(h))),
        _ => node.children.iter().for_each(|c| collect(c, s)),
    }
}

fn strip_tags(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn decode(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toc_before_blocks_matches_assign_and_leaves_the_tree() {
        let body = "# A\n\n## \u{E000}0\u{E001}\n\n## A\n\n### \n";
        let doc = crate::markdown::parse(body, 1);
        let mut assigned = doc.clone();
        assert_eq!(
            toc_before_blocks(&doc),
            assign_ids_before_blocks(&mut assigned)
        );
        assert_eq!(doc, crate::markdown::parse(body, 1));
    }

    #[test]
    fn github_slugs() {
        assert_eq!(slug("Hello, World!"), "hello-world");
        assert_eq!(slug("Café & Crème"), "café--crème");
        assert_eq!(slug("snake_case and-dash"), "snake_case-and-dash");
        assert_eq!(slug("Version 2.0"), "version-20");
    }

    #[test]
    fn duplicates_and_empty_headings() {
        let mut d = crate::markdown::parse("# Intro\n\n## Intro\n\n##\n\n## Intro\n", 1);
        let toc = assign_ids(&mut d);
        let ids: Vec<_> = toc.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["intro", "intro-1", "section", "intro-2"]);
    }

    #[test]
    fn explicit_suffix_does_not_collide() {
        let mut d = crate::markdown::parse("# A\n\n# A\n\n# A 1\n\n# A-1\n", 1);
        let ids: Vec<_> = assign_ids(&mut d).into_iter().map(|e| e.id).collect();
        assert_eq!(ids, ["a", "a-1", "a-1-1", "a-1-2"]);
    }

    #[test]
    fn spliced_output_counts_as_text() {
        let mut d = crate::markdown::parse("# Rye\n", 1);
        d.children[0].children.push(Node {
            kind: NodeKind::HtmlInline(" &amp; <em>Co</em>".into()),
            span: Default::default(),
            children: Vec::new(),
        });
        let toc = assign_ids(&mut d);
        assert_eq!(toc[0].text, "Rye & Co");
        assert_eq!(toc[0].id, "rye--co");
    }
}
