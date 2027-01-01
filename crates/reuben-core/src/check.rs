//! Accessibility checks on a page, in two passes: the tree pass over the final document, and the HTML pass over the
//! finished page. This module converts between Reuben's tree and the rule crate's items and findings.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

use reuben_a11y::{
    Item, LinkKind, LocalLink, Rule, RuleSet, check_page, check_tree, fragment_items,
};

use crate::doc::{Document, Fill, Node, NodeKind, Origin, Span};
use crate::html;
use crate::site::{InstanceId, InstanceRef, PageKeyRef};
use crate::splice::{Markup, Output};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Finding {
    /// The page's source file.
    pub path: PathBuf,
    /// The page's item or number, when it is one of several pages built from `path`; `None` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<Box<InstanceId>>,
    /// The line in `path` the problem is traced to. `None` for HTML-pass findings, which have `built` instead; a
    /// missing anchor on a plain link has a location and no `built`.
    pub location: Option<Span>,
    #[serde(with = "crate::incremental::cache::rule_name")]
    pub rule: Rule,
    pub message: String,
    /// The include line that wrote the offending HTML, when it came from an include. Boxed, since few findings have
    /// one.
    pub include: Option<Box<Origin>>,
    /// The output file and the line in it, for findings from the HTML pass.
    pub built: Option<(PathBuf, usize)>,
}

impl Finding {
    /// The page the finding is on.
    pub fn page(&self) -> PageKeyRef<'_> {
        PageKeyRef {
            source: &self.path,
            instance: self.item(),
        }
    }

    /// [`Finding::instance`], borrowed.
    pub fn item(&self) -> Option<InstanceRef<'_>> {
        self.instance.as_deref().map(InstanceId::borrowed)
    }
}

/// `instance` as [`Finding::instance`] holds it.
pub fn boxed_instance(instance: Option<InstanceRef<'_>>) -> Option<Box<InstanceId>> {
    instance.map(|instance| Box::new(instance.owned()))
}

/// The order of [`sort`]: by path and item, then line and column (a finding with no location counts as line 0 and is
/// ordered by its built line, which stands in for a location), then rule, message and include. Findings that differ
/// only in whether a location of line 0, column 0 is there compare equal.
pub fn compare(a: &Finding, b: &Finding) -> std::cmp::Ordering {
    let place = |f: &Finding| f.location.map_or((0, 0), |s| (s.line, s.column));
    fn include(f: &Finding) -> Option<(&Path, usize)> {
        f.include.as_ref().map(|o| (o.file.as_path(), o.line))
    }
    a.path
        .cmp(&b.path)
        .then_with(|| a.instance.cmp(&b.instance))
        .then_with(|| place(a).cmp(&place(b)))
        .then_with(|| a.built.cmp(&b.built))
        .then_with(|| a.rule.cmp(&b.rule))
        .then_with(|| a.message.cmp(&b.message))
        .then_with(|| include(a).cmp(&include(b)))
}

/// Orders findings by [`compare`] and drops repeats, so the result doesn't depend on render order.
///
/// The sort is stable, so findings that compare equal keep their order, and the result depends only on the order of
/// those. Findings sort by path first, and every finding of a page's own checks is on its source, so a render sorts
/// each page's findings on its own (its own, then its anchor and `link-target` findings, each a presorted run that
/// the stable sort merges in a pass) and lays the pages out in path order; only the script findings, which may be on
/// any file, are sorted in afterwards.
pub fn sort(findings: &mut Vec<Finding>) {
    findings.sort_by(compare);
    findings.dedup();
}

/// Sorts one page's findings in [`sort`]'s order, keeping repeats, so the site's list arrives as sorted runs. The
/// final sort is stable and this keeps the order of findings that compare equal, so the result is the same either
/// way.
pub(crate) fn presort(findings: &mut [Finding]) {
    findings.sort_by(compare);
}

/// The sort [`sort`] replaced: a cached key of cloned fields, on findings in render order.
#[cfg(test)]
pub(crate) fn legacy_sort(findings: &mut Vec<Finding>) {
    type SortKey = (
        PathBuf,
        usize,
        usize,
        Option<(PathBuf, usize)>,
        Rule,
        String,
        Option<(PathBuf, usize)>,
    );
    let key = |f: &Finding| -> SortKey {
        let (line, column) = f.location.map_or((0, 0), |s| (s.line, s.column));
        (
            f.path.clone(),
            line,
            column,
            f.built.clone(),
            f.rule,
            f.message.clone(),
            f.include.as_ref().map(|o| (o.file.clone(), o.line)),
        )
    };
    findings.sort_by_cached_key(key);
    findings.dedup();
}

/// Switches off the rules named by `ids`, returning the ids that aren't rules.
pub fn switch_off(rules: RuleSet, ids: &[String]) -> (RuleSet, Vec<String>) {
    switch(rules, ids, RuleSet::disable)
}

/// Switches on the rules named by `ids`, returning the ids that aren't rules.
pub fn switch_on(rules: RuleSet, ids: &[String]) -> (RuleSet, Vec<String>) {
    switch(rules, ids, RuleSet::enable)
}

fn switch(
    mut rules: RuleSet,
    ids: &[String],
    set: fn(&mut RuleSet, Rule),
) -> (RuleSet, Vec<String>) {
    let mut unknown = Vec::new();
    for id in ids {
        match Rule::from_id(id) {
            Some(rule) => set(&mut rules, rule),
            None => unknown.push(id.clone()),
        }
    }
    (rules, unknown)
}

/// Where a tree item came from: its position in the page source, and the include that wrote it, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct At {
    pub span: Span,
    pub include: Option<Origin>,
}

/// What the tree pass found, plus what the HTML pass and the page shell need to know about it.
pub struct TreeReport {
    pub findings: Vec<Finding>,
    /// Heading ids already reported as duplicates, so the HTML pass doesn't report them again.
    pub reported_ids: HashSet<String>,
    pub has_h1: bool,
}

/// Runs the tree-pass rules over the final body tree of `page`.
pub fn tree_pass(
    page: PageKeyRef<'_>,
    rules: &RuleSet,
    doc: &Document,
    outputs: &[Output],
) -> TreeReport {
    let items = tree_items(doc, outputs);
    let has_h1 = items
        .iter()
        .any(|item| matches!(item, Item::Heading { level: 1, .. }));
    let mut reported_ids = HashSet::new();
    if rules.is_on(Rule::HeadingIdUnique) {
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for item in &items {
            if let Item::Heading { id, .. } = item
                && !id.is_empty()
            {
                let count = seen.entry(id).or_default();
                *count += 1;
                if *count == 2 {
                    reported_ids.insert(id.clone());
                }
            }
        }
    }
    let findings = check_tree(&items, rules)
        .into_iter()
        .map(|f| Finding {
            path: page.source.to_path_buf(),
            instance: boxed_instance(page.instance),
            location: Some(f.at.span),
            rule: f.rule,
            message: f.message,
            include: f.at.include.map(Box::new),
            built: None,
        })
        .collect();
    TreeReport {
        findings,
        reported_ids,
        has_h1,
    }
}

pub struct HtmlReport {
    pub findings: Vec<Finding>,
    /// Local links still to be checked against what the build produced.
    pub links: Vec<LocalLink>,
    /// Every id in the finished page, for checking links to `#anchors`.
    pub ids: HashSet<String>,
}

/// Runs the HTML-pass rules over the finished HTML of `page`. `built` is the output file the HTML is written to.
pub fn html_pass(
    page: PageKeyRef<'_>,
    built: &Path,
    html: &str,
    rules: &RuleSet,
    reported_ids: &HashSet<String>,
) -> HtmlReport {
    #[cfg(test)]
    HTML_SCANS.lock().unwrap().push(page.source.to_path_buf());
    let report = check_page(html, rules, reported_ids);
    let findings = report
        .findings
        .into_iter()
        .map(|f| Finding {
            path: page.source.to_path_buf(),
            instance: boxed_instance(page.instance),
            location: None,
            rule: f.rule,
            message: f.message,
            include: None,
            built: Some((built.to_path_buf(), f.line)),
        })
        .collect();
    HtmlReport {
        findings,
        links: report.links,
        ids: report.ids,
    }
}

/// Every id in the finished page of `source`, for a page whose HTML pass was skipped but whose anchors are linked.
pub fn page_ids(source: &Path, html: &str) -> HashSet<String> {
    #[cfg(test)]
    HTML_SCANS.lock().unwrap().push(source.to_path_buf());
    #[cfg(not(test))]
    let _ = source;
    reuben_a11y::page_ids(html)
}

/// The source of every page whose finished HTML was tokenized, for tests that check the HTML pass is skipped.
#[cfg(test)]
pub(crate) static HTML_SCANS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// The path part of `base_url`, with a leading and a trailing slash.
pub fn base_path(base_url: &str) -> String {
    let path = match base_url.split_once("://") {
        Some((_, rest)) => rest.find('/').map_or("", |i| &rest[i..]),
        None => base_url,
    };
    let path = path.split(['?', '#']).next().unwrap_or("");
    let mut out = path.to_string();
    if !out.starts_with('/') {
        out.insert(0, '/');
    }
    if !out.ends_with('/') {
        out.push('/');
    }
    out
}

/// A `link-target` finding for each of the links of `page` that no built file answers.
/// `page_url` is the page's URL without the base path; `built_exists` says whether an output file exists, and
/// `redirected` gives the URL of the page an output file redirects to, which a link should name instead.
pub fn unbuilt_links<'r>(
    page: PageKeyRef<'_>,
    built: &Path,
    page_url: &str,
    base_path: &str,
    links: &[LocalLink],
    built_exists: impl Fn(&str) -> bool,
    redirected: impl Fn(&str) -> Option<&'r str>,
) -> Vec<Finding> {
    let full_url = format!("{}{page_url}", base_path.trim_end_matches('/'));
    links
        .iter()
        .filter_map(|link| {
            let reuben_a11y::LinkKeys::Candidates { exact, other } =
                reuben_a11y::link_keys(&full_url, base_path, &link.href)
            else {
                return None;
            };
            let through = |to: &str| {
                let kind = match link.kind {
                    LinkKind::Anchor => "links to",
                    LinkKind::Resource => "references",
                };
                format!(
                    "{kind} `{}`, which redirects to `{to}`; link to the page",
                    link.href
                )
            };
            // A redirect is checked before what's built, since a redirect page may be built at the same file. A link to
            // the other form of a redirect's address names the redirect too, as following it ends up there.
            let message = if let Some(to) = exact.iter().find_map(|k| redirected(k)) {
                through(to)
            } else if exact.iter().any(|k| built_exists(k)) {
                return None;
            } else if let Some(to) = other.iter().find_map(|k| redirected(k)) {
                through(to)
            } else if other.iter().any(|k| built_exists(k)) {
                other_form_message(&link.href)
            } else {
                match link.kind {
                    LinkKind::Anchor => format!("links to `{}`, which isn't built", link.href),
                    LinkKind::Resource => format!("references `{}`, which isn't built", link.href),
                }
            };
            Some(Finding {
                path: page.source.to_path_buf(),
                instance: boxed_instance(page.instance),
                location: None,
                rule: Rule::LinkTarget,
                message,
                include: None,
                built: Some((built.to_path_buf(), link.line)),
            })
        })
        .collect()
}

/// The message for a link to the form of a page's address that the site doesn't serve.
fn other_form_message(href: &str) -> String {
    let (path, rest) = href
        .find(['?', '#'])
        .map_or((href, ""), |i| href.split_at(i));
    let (written, served) = match path.strip_suffix('/') {
        Some(bare) => (path.to_string(), bare.to_string()),
        None => (path.to_string(), format!("{path}/")),
    };
    format!(
        "links to `{written}{rest}`, but the page is served at `{served}{rest}`; use the form the site serves"
    )
}

/// Walks the final body tree and turns what the tree pass looks at into items. HTML that Reuben didn't parse
/// (raw blocks, include output) is parsed as HTML so its headings, links and images are seen too.
pub fn tree_items(doc: &Document, outputs: &[Output]) -> Vec<Item<At>> {
    let mut items = Vec::new();
    walk(doc, outputs, &mut items);
    items
}

fn walk(node: &Node, outputs: &[Output], items: &mut Vec<Item<At>>) {
    let at = At {
        span: node.span,
        include: None,
    };
    match &node.kind {
        NodeKind::HtmlBlock(text) | NodeKind::Raw(text) => {
            fragment(
                &[(
                    text.clone(),
                    Place::Written {
                        added: 0,
                        removed: 0,
                    },
                )],
                &[],
                node.span,
                items,
            );
        }
        NodeKind::FilledHtmlBlock { html, fills } => {
            let mut origins = Vec::new();
            let pieces = filled_pieces(html, fills, outputs, &mut origins);
            fragment(&pieces, &origins, node.span, items);
        }
        NodeKind::Generated {
            html,
            block,
            inline: false,
        } => {
            let mut origins = Vec::new();
            let pieces = generated_pieces(html, outputs.get(*block), 1, &mut origins);
            fragment(&pieces, &origins, node.span, items);
        }
        _ if has_inline_html(node) => mixed(node, outputs, items),
        NodeKind::Heading { level, id } => {
            items.push(Item::Heading {
                level: *level,
                id: id.clone(),
                text: html::plain_text(node),
                at,
            });
            walk_children(node, outputs, items);
        }
        NodeKind::Link { url, title } => {
            let text = html::plain_text(node);
            items.push(Item::Link {
                // Like an HTML link's `title`, a Markdown title names the link only when nothing else does.
                name: if text.trim().is_empty() {
                    title.clone()
                } else {
                    text
                },
                href: url.clone(),
                at,
            });
            walk_children(node, outputs, items);
        }
        NodeKind::Image { .. } => {
            // Markdown can't mark an image as decorative, so an empty alt is a missing one.
            let alt = Some(html::plain_text(node)).filter(|alt| !alt.is_empty());
            items.push(Item::Image { alt, at });
        }
        NodeKind::Table { .. } => {
            let has_header = node.children.first().is_some_and(|row| {
                matches!(row.kind, NodeKind::TableRow { header: true })
                    && row.children.iter().any(|cell| !cell_is_empty(cell))
            });
            items.push(Item::Table { has_header, at });
            walk_children(node, outputs, items);
        }
        _ => walk_children(node, outputs, items),
    }
}

fn walk_children(node: &Node, outputs: &[Output], items: &mut Vec<Item<At>>) {
    for child in &node.children {
        walk(child, outputs, items);
    }
}

fn cell_is_empty(cell: &Node) -> bool {
    cell.children.iter().all(|child| match &child.kind {
        NodeKind::Text(text) => text.trim().is_empty(),
        NodeKind::SoftBreak | NodeKind::LineBreak => true,
        _ => false,
    })
}

fn has_inline_html(node: &Node) -> bool {
    node.children.iter().any(|child| {
        matches!(
            child.kind,
            NodeKind::HtmlInline(_) | NodeKind::Generated { inline: true, .. }
        )
    })
}

/// A node with inline HTML among its children is rendered whole and parsed as HTML in one go, so a tag opened in
/// one child and closed in another (`<a href>` text `</a>`) is one element. Every item is at the node's own span.
fn mixed(node: &Node, outputs: &[Output], items: &mut Vec<Item<At>>) {
    let mut generated: Vec<(String, usize)> = Vec::new();
    let marked = with_markers(node, &mut generated);
    let rendered = html::render_node(&marked);

    let own = Place::Made {
        line: 1,
        origin: None,
    };
    let mut origins = Vec::new();
    let mut pieces: Vec<(String, Place)> = Vec::new();
    let mut rest = rendered.as_str();
    while let Some(start) = rest.find(MARK_OPEN) {
        pieces.push((rest[..start].to_string(), own));
        let after = &rest[start + MARK_OPEN.len_utf8()..];
        let Some((number, tail)) = after.split_once(MARK_CLOSE) else {
            rest = after;
            continue;
        };
        if let Some((text, block)) = number.parse::<usize>().ok().and_then(|n| generated.get(n)) {
            pieces.extend(generated_pieces(text, outputs.get(*block), 1, &mut origins));
        }
        rest = tail;
    }
    pieces.push((rest.to_string(), own));
    fragment(&pieces, &origins, node.span, items);
}

const MARK_OPEN: char = '\u{E100}';
const MARK_CLOSE: char = '\u{E101}';

/// A copy of `node` where each inline `Generated` child is a marker naming its place in `generated`, and each
/// Markdown image with an empty alt has none, so the HTML parser sees what the tree pass counts as missing.
fn with_markers(node: &Node, generated: &mut Vec<(String, usize)>) -> Node {
    let replaced = match &node.kind {
        NodeKind::Generated {
            html,
            block,
            inline: true,
        } => {
            generated.push((html.clone(), *block));
            Some(format!("{MARK_OPEN}{}{MARK_CLOSE}", generated.len() - 1))
        }
        NodeKind::Image { .. } if html::plain_text(node).is_empty() => {
            Some(html::render_node(node).replace(" alt=\"\"", ""))
        }
        _ => None,
    };
    match replaced {
        Some(text) => Node {
            kind: NodeKind::Raw(text),
            span: node.span,
            children: Vec::new(),
        },
        None => Node {
            kind: node.kind.clone(),
            span: node.span,
            children: node
                .children
                .iter()
                .map(|child| with_markers(child, generated))
                .collect(),
        },
    }
}

/// Where the items in a piece of HTML are located, relative to the node the HTML belongs to.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Place {
    /// HTML written in the page, so its lines are page lines: an item is at the node's line plus its line in the
    /// whole input, less `added`, the lines that generated HTML before it added, plus `removed`, the lines that the
    /// blocks before it spanned in the page.
    Written { added: usize, removed: usize },
    /// HTML a block made, or a node rendered whole: every item is at the node's `line`-th line (1-based), and
    /// `origin` indexes the include that wrote it. Lines within generated HTML aren't lines of the page.
    Made { line: usize, origin: Option<usize> },
}

/// Cuts a block's `html` at the ranges its `Markup` says came from includes. Every piece is made at `line`; a range's
/// piece names an index into `origins`. A `Markup` that doesn't match `html` contributes no origins.
fn generated_pieces(
    text: &str,
    output: Option<&Output>,
    line: usize,
    origins: &mut Vec<Origin>,
) -> Vec<(String, Place)> {
    let mut ranges: Vec<&(Range<usize>, Origin)> = match output {
        Some(Output::Html(Markup { html, origins, .. })) if html == text => {
            origins.iter().collect()
        }
        _ => Vec::new(),
    };
    let made = |origin| Place::Made { line, origin };
    // Where ranges nest, the outer one is cut first and the inner is skipped.
    ranges.sort_by_key(|(range, _)| (range.start, Reverse(range.end)));
    let mut pieces = Vec::new();
    let mut pos = 0;
    for (range, origin) in ranges {
        let (Some(gap), Some(piece)) = (text.get(pos..range.start), text.get(range.clone())) else {
            continue;
        };
        if !gap.is_empty() {
            pieces.push((gap.to_string(), made(None)));
        }
        origins.push(origin.clone());
        pieces.push((piece.to_string(), made(Some(origins.len() - 1))));
        pos = range.end;
    }
    if let Some(tail) = text.get(pos..).filter(|tail| !tail.is_empty()) {
        pieces.push((tail.to_string(), made(None)));
    }
    pieces
}

/// Cuts a filled HTML block into the text written in the page and each block's output, which is made at the line of
/// its placeholder.
fn filled_pieces(
    html: &str,
    fills: &[Fill],
    outputs: &[Output],
    origins: &mut Vec<Origin>,
) -> Vec<(String, Place)> {
    let mut pieces = Vec::new();
    let mut pos = 0;
    let (mut added, mut removed) = (0, 0);
    for fill in fills {
        let (Some(gap), Some(text)) = (
            html.get(pos..fill.range.start),
            html.get(fill.range.clone()),
        ) else {
            continue;
        };
        pieces.push((gap.to_string(), Place::Written { added, removed }));
        pieces.extend(generated_pieces(
            text,
            outputs.get(fill.block),
            fill.line,
            origins,
        ));
        added += text.matches('\n').count();
        removed += fill.newlines;
        pos = fill.range.end;
    }
    if let Some(tail) = html.get(pos..) {
        pieces.push((tail.to_string(), Place::Written { added, removed }));
    }
    pieces
}

/// Parses `pieces` as HTML and adds the items found, each located by its piece's `Place`.
fn fragment(pieces: &[(String, Place)], origins: &[Origin], span: Span, items: &mut Vec<Item<At>>) {
    let refs: Vec<(&str, Place)> = pieces.iter().map(|(t, p)| (t.as_str(), *p)).collect();
    for item in fragment_items(&refs) {
        items.push(map_at(item, |(place, line)| {
            let (line, origin) = match place {
                Place::Written { added, removed } => {
                    ((span.line + line - 1 + removed).saturating_sub(added), None)
                }
                Place::Made { line, origin } => (span.line + line - 1, origin),
            };
            At {
                span: Span {
                    line,
                    column: span.column,
                },
                include: origin.and_then(|i| origins.get(i).cloned()),
            }
        }));
    }
}

fn map_at<O, P>(item: Item<O>, f: impl FnOnce(O) -> P) -> Item<P> {
    match item {
        Item::Heading {
            level,
            id,
            text,
            at,
        } => Item::Heading {
            level,
            id,
            text,
            at: f(at),
        },
        Item::Link { name, href, at } => Item::Link {
            name,
            href,
            at: f(at),
        },
        Item::Image { alt, at } => Item::Image { alt, at: f(at) },
        Item::Table { has_header, at } => Item::Table {
            has_header,
            at: f(at),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::placeholder;
    use crate::{markdown, splice};

    fn items(md: &str, outputs: &[Output]) -> Vec<Item<At>> {
        let mut doc = markdown::parse(md, 1);
        splice::splice(&mut doc, outputs, &[]);
        tree_items(&doc, outputs)
    }

    fn at(line: usize, include: Option<Origin>) -> At {
        At {
            span: Span { line, column: 1 },
            include,
        }
    }

    #[test]
    fn inline_html_link_is_one_item() {
        assert_eq!(
            items("see <a href=\"/x/\">here</a> now\n", &[]),
            [Item::Link {
                name: "here".into(),
                href: "/x/".into(),
                at: at(1, None),
            }]
        );
    }

    #[test]
    fn generated_items_carry_the_include() {
        let html = "<h4>Card</h4>";
        let origin = Origin {
            file: "modules/card.rhai".into(),
            line: 3,
        };
        let outputs = [Output::Html(Markup {
            html: html.into(),
            origins: vec![(0..html.len(), origin.clone())],
            headings: Vec::new(),
        })];
        assert_eq!(
            items(&format!("{}\n", placeholder(0)), &outputs),
            [Item::Heading {
                level: 4,
                id: String::new(),
                text: "Card".into(),
                at: at(1, Some(origin)),
            }]
        );
    }

    #[test]
    fn generated_inline_links_keep_their_own_include() {
        let html = "<a href=\"/c/\">more</a>";
        let origin = Origin {
            file: "modules/more.rhai".into(),
            line: 2,
        };
        let outputs = [Output::Html(Markup {
            html: html.into(),
            origins: vec![(0..html.len(), origin.clone())],
            headings: Vec::new(),
        })];
        let found = items(
            &format!("a {} b <a href=\"/d/\">d</a>\n", placeholder(0)),
            &outputs,
        );
        let includes: Vec<_> = found
            .iter()
            .map(|item| match item {
                Item::Link { href, at, .. } => (href.as_str(), at.include.clone()),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(includes, [("/c/", Some(origin)), ("/d/", None)]);
    }

    #[test]
    fn multi_line_include_output_is_located_at_the_call() {
        let html = "<div>\n<p>text</p>\n<h2>Deep</h2></div>";
        let origin = Origin {
            file: "modules/card.rhai".into(),
            line: 7,
        };
        let outputs = [Output::Html(Markup {
            html: html.into(),
            origins: vec![(0..html.len(), origin.clone())],
            headings: Vec::new(),
        })];
        let found = items(&format!("one\n\n{}\n", placeholder(0)), &outputs);
        assert_eq!(
            found,
            [Item::Heading {
                level: 2,
                id: String::new(),
                text: "Deep".into(),
                at: at(3, Some(origin)),
            }]
        );
    }

    #[test]
    fn empty_markdown_alt_is_missing() {
        let alt = |md: &str| match items(md, &[]).remove(0) {
            Item::Image { alt, .. } => alt,
            other => panic!("{other:?}"),
        };
        assert_eq!(alt("![](a.png)\n"), None);
        assert_eq!(alt("![Logo](a.png)\n"), Some("Logo".into()));
    }

    #[test]
    fn empty_markdown_alt_stays_missing_beside_inline_html() {
        let found = items("<b>x</b> ![](a.png)\n", &[]);
        assert_eq!(
            found,
            [Item::Image {
                alt: None,
                at: at(1, None)
            }]
        );
    }

    #[test]
    fn table_header_needs_a_non_empty_cell() {
        let has_header = |md: &str| match items(md, &[]).remove(0) {
            Item::Table { has_header, .. } => has_header,
            other => panic!("{other:?}"),
        };
        assert!(has_header("| A | B |\n| - | - |\n| 1 | 2 |\n"));
        assert!(!has_header("|  |  |\n| - | - |\n| 1 | 2 |\n"));
    }

    #[test]
    fn html_blocks_are_offset_by_their_line() {
        let found = items("text\n\n<div>\n<h2>Inside</h2>\n</div>\n", &[]);
        assert_eq!(
            found,
            [Item::Heading {
                level: 2,
                id: String::new(),
                text: "Inside".into(),
                at: at(4, None),
            }]
        );
    }

    #[test]
    fn links_to_a_redirect_name_its_page() {
        let link = |href: &str| LocalLink {
            href: href.into(),
            line: 1,
            kind: LinkKind::Anchor,
        };
        let links = [
            link("/2019/hello.html"),
            link("/2019/hello.html#top"),
            link("/blog/hello/"),
            link("/2019/hello"),
            LocalLink {
                href: "/2019/hello.html".into(),
                line: 2,
                kind: LinkKind::Resource,
            },
        ];
        let built = ["2019/hello.html", "blog/hello/index.html", "index.html"];
        let found = unbuilt_links(
            PageKeyRef {
                source: Path::new("content/index.md"),
                instance: None,
            },
            Path::new("index.html"),
            "/",
            "/",
            &links,
            |key| built.contains(&key),
            |key| (key == "2019/hello.html").then_some("/blog/hello/"),
        );
        let messages: Vec<&str> = found.iter().map(|f| f.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "links to `/2019/hello.html`, which redirects to `/blog/hello/`; link to the page",
                "links to `/2019/hello.html#top`, which redirects to `/blog/hello/`; link to the page",
                "links to `/2019/hello`, which redirects to `/blog/hello/`; link to the page",
                "references `/2019/hello.html`, which redirects to `/blog/hello/`; link to the page",
            ]
        );
        assert!(found.iter().all(|f| f.rule == Rule::LinkTarget));
    }

    #[test]
    fn base_path_is_the_path_of_the_base_url() {
        assert_eq!(base_path("https://e.x/blog/"), "/blog/");
        assert_eq!(base_path("https://e.x"), "/");
        assert_eq!(base_path("/"), "/");
        assert_eq!(base_path("/blog"), "/blog/");
    }

    /// Random findings, many of them alike in every compared field, and some that compare equal without being equal
    /// (no location against line 0, column 0), sorted the new way (each chunk presorted, then the stable sort) and
    /// the old way (the cloned key, on the list as it came).
    #[test]
    fn presorted_chunks_sort_exactly_as_the_key_sort() {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = |n: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n) as usize
        };
        let rules = [Rule::LinkText, Rule::ImgAlt, Rule::LinkTarget];
        for round in 0..200 {
            let len = next(60);
            let findings: Vec<Finding> = (0..len)
                .map(|_| Finding {
                    path: ["a.md", "b.md", "a/b.md"][next(3)].into(),
                    instance: None,
                    location: match next(4) {
                        0 => None,
                        1 => Some(Span { line: 0, column: 0 }),
                        _ => Some(Span {
                            line: next(3),
                            column: next(2),
                        }),
                    },
                    rule: rules[next(3)],
                    message: ["x", "y"][next(2)].into(),
                    include: (next(3) == 0).then(|| {
                        Box::new(Origin {
                            file: "i.md".into(),
                            line: next(2),
                        })
                    }),
                    built: (next(2) == 0).then(|| (PathBuf::from("a.html"), next(3))),
                })
                .collect();
            let mut old = findings.clone();
            legacy_sort(&mut old);
            let mut new = findings;
            let mut start = 0;
            while start < new.len() {
                let end = (start + 1 + next(8)).min(new.len());
                new[start..end].sort_by(compare);
                start = end;
            }
            new.sort_by(compare);
            new.dedup();
            assert_eq!(new, old, "round {round}");
        }
    }

    #[test]
    fn sort_orders_and_drops_repeats() {
        let finding = |path: &str, line: usize, message: &str| Finding {
            path: path.into(),
            instance: None,
            location: Some(Span { line, column: 1 }),
            rule: Rule::LinkText,
            message: message.into(),
            include: None,
            built: None,
        };
        let built = Finding {
            location: None,
            built: Some(("index.html".into(), 3)),
            ..finding("a.md", 0, "built")
        };
        let mut all = vec![
            finding("b.md", 1, "x"),
            finding("a.md", 2, "x"),
            built.clone(),
            finding("a.md", 2, "x"),
            finding("a.md", 1, "x"),
        ];
        sort(&mut all);
        let order: Vec<_> = all
            .iter()
            .map(|f| (f.path.to_str().unwrap(), f.location.map(|s| s.line)))
            .collect();
        assert_eq!(
            order,
            [
                ("a.md", None),
                ("a.md", Some(1)),
                ("a.md", Some(2)),
                ("b.md", Some(1))
            ]
        );
    }

    fn finding(instance: Option<InstanceId>, line: usize) -> Finding {
        Finding {
            path: "m.md".into(),
            instance: instance.map(Box::new),
            location: Some(Span { line, column: 1 }),
            rule: Rule::LinkText,
            message: "x".into(),
            include: None,
            built: None,
        }
    }

    /// One problem on every page built from a source is a finding on each page, kept next to the others of its page.
    #[test]
    fn sort_keeps_findings_that_differ_only_by_instance() {
        let item = |slug: &str| Some(InstanceId::Item(slug.into()));
        let mut all = vec![
            finding(item("b"), 1),
            finding(item("a"), 2),
            finding(None, 3),
            finding(item("a"), 1),
            finding(item("b"), 1),
        ];
        sort(&mut all);
        let order: Vec<_> = all
            .iter()
            .map(|f| (f.instance.as_deref().cloned(), f.location.map(|s| s.line)))
            .collect();
        assert_eq!(
            order,
            [
                (None, Some(3)),
                (item("a"), Some(1)),
                (item("a"), Some(2)),
                (item("b"), Some(1))
            ]
        );
    }

    /// The pages of one paginated file are told apart by number, and in number order.
    #[test]
    fn sort_keeps_findings_that_differ_only_by_page_number() {
        let page = |n: u32| Some(InstanceId::Page(std::num::NonZeroU32::new(n).unwrap()));
        let mut all = vec![
            finding(page(10), 1),
            finding(page(2), 1),
            finding(None, 1),
            finding(page(2), 1),
        ];
        sort(&mut all);
        let order: Vec<_> = all.iter().map(|f| f.instance.as_deref().cloned()).collect();
        assert_eq!(order, [None, page(2), page(10)]);
    }

    /// The numbered pages of an item are told apart from it and from each other, and kept after it in number order,
    /// before the next item.
    #[test]
    fn sort_keeps_an_items_numbered_pages_after_it() {
        let item = |slug: &str| Some(InstanceId::Item(slug.into()));
        let page = |slug: &str, n: u32| {
            Some(InstanceId::ItemPage(
                slug.into(),
                std::num::NonZeroU32::new(n).unwrap(),
            ))
        };
        let mut all = vec![
            finding(page("a", 10), 1),
            finding(item("b"), 1),
            finding(page("a", 2), 1),
            finding(item("a"), 1),
            finding(page("a", 2), 1),
            finding(None, 1),
        ];
        sort(&mut all);
        let order: Vec<_> = all.iter().map(|f| f.instance.as_deref().cloned()).collect();
        assert_eq!(
            order,
            [None, item("a"), page("a", 2), page("a", 10), item("b")]
        );
        let shown: Vec<_> = all.iter().map(|f| f.page().to_string()).collect();
        assert_eq!(shown[2], "m.md (item \"a\", page 2)");
    }

    /// A build keeps a finding for every problem on every page, and `serve` keeps them between rebuilds, so the
    /// fields most findings leave empty, the item and the include, each cost a pointer rather than their contents.
    #[test]
    fn a_finding_holds_its_item_and_include_behind_a_pointer_each() {
        assert_eq!(std::mem::size_of::<Finding>(), 128);
    }
}
