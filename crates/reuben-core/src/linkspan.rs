//! Where each link destination is written in a file, byte for byte, so `mv` can rewrite it and nothing else.
//!
//! A page is parsed as the build parses it: front matter split off, blocks extracted, then comrak. comrak gives each
//! link's start reliably but not where its destination is, so the destination is read from the text after the link's
//! own `]`, by CommonMark's rules, and kept only when it decodes to the URL comrak gave the link. A link that can't be
//! placed that way is reported, never guessed.
//!
//! Reference definitions have no node in comrak's tree, so each line that could be one is tried by parsing the page
//! again with its destination replaced by a sentinel: it is a definition in use exactly when some link's URL becomes
//! the sentinel. Raw HTML `href` and `src` values are read from each HTML node, placed line by line.

use std::ops::Range;

use comrak::nodes::NodeValue;
use comrak::{Arena, parse_document};

use crate::{blocks, frontmatter, links, markdown, page};

/// A link destination as written: `range` is its byte range in the whole file (BOM and front matter included),
/// without `<` `>`, title, anchor or query; `url` is the whole destination as comrak gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DestSpan {
    pub range: Range<usize>,
    pub kind: DestKind,
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DestKind {
    Inline,
    Image,
    /// A reference definition that some link or image uses.
    Reference,
    /// A reference definition that nothing uses, which the build never reads.
    UnusedReference,
    /// An `href` or `src` value in raw HTML or a layout, which the build reads as written.
    HtmlAttr,
}

impl DestSpan {
    /// Whether a `{{ }}` or `{% %}` block makes part of the destination, so where it points isn't known until it runs.
    pub(crate) fn has_block(&self) -> bool {
        self.url.contains('\u{E000}')
    }
}

/// A link whose destination couldn't be placed, by its 1-based line in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Located {
    pub line: usize,
}

/// The byte offset each line of `text` starts at.
fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}

/// The 1-based line holding `offset`.
fn line_of(starts: &[usize], offset: usize) -> usize {
    starts.partition_point(|&s| s <= offset)
}

/// A page's body as the build parses it, with the way back from the parsed text to the file.
struct Parsed<'f> {
    file: &'f str,
    front_matter: bool,
    body_line: usize,
    body_start: usize,
    file_starts: Vec<usize>,
    body_starts: Vec<usize>,
    extracted: blocks::Extracted,
    text_starts: Vec<usize>,
}

impl<'f> Parsed<'f> {
    fn new(file: &'f str, math: bool, front_matter: bool) -> Result<Self, Vec<Located>> {
        let (body, body_line) = match front_matter {
            true => {
                let raw = frontmatter::parse_raw(file).map_err(|_| vec![Located { line: 1 }])?;
                (raw.body, raw.body_line)
            }
            false => (file, 1),
        };
        let code = page::code_ranges(body, math);
        let extracted = blocks::extract(body, body_line, &code)
            .map_err(|e| vec![Located { line: e.span.line }])?;
        Ok(Self {
            file,
            front_matter,
            body_line,
            // The body is a slice of the file, after the BOM and front matter.
            body_start: body.as_ptr() as usize - file.as_ptr() as usize,
            file_starts: line_starts(file),
            body_starts: line_starts(body),
            text_starts: line_starts(&extracted.text),
            extracted,
        })
    }

    fn text(&self) -> &str {
        &self.extracted.text
    }

    /// A position in the parsed text, as a byte offset in the file.
    fn to_file(&self, offset: usize) -> usize {
        let line = line_of(&self.text_starts, offset);
        let column = offset - self.text_starts[line - 1] + 1;
        let at = self.extracted.map.source(line, column);
        self.body_start + self.body_starts[at.line - 1] + at.column - 1
    }

    fn located(&self, offset: usize) -> Located {
        Located {
            line: line_of(
                &self.file_starts,
                self.to_file(offset.min(self.text().len())),
            ),
        }
    }

    /// The byte range in the text of `lines` (1-based, inclusive).
    fn lines(&self, lines: (usize, usize)) -> Range<usize> {
        let start = self.text_starts.get(lines.0 - 1).copied().unwrap_or(0);
        let end = self
            .text_starts
            .get(lines.1)
            .copied()
            .unwrap_or(self.text().len());
        start..end
    }
}

/// What the tree holds at one node, compared before and after a splice.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Sig {
    Link { url: String, title: String },
    Html(String),
    Other(String),
}

struct Info {
    sig: Sig,
    kind: Option<DestKind>,
    /// Where comrak says the node starts in the text.
    at: Option<usize>,
    /// Where comrak says the node ends in the text, just after its last byte.
    end: Option<usize>,
    /// The lines of the paragraph, heading or table row a link is in.
    lines: Option<(usize, usize)>,
    /// The first line a block covers, and its last, for code and HTML blocks.
    block: Option<(usize, usize)>,
    /// A link's text, when it is a single piece of text, which an autolink's is.
    child: Option<String>,
}

fn infos(text: &str, text_starts: &[usize], math: bool) -> Vec<Info> {
    let arena = Arena::new();
    let root = parse_document(&arena, text, &markdown::options(math));
    root.descendants()
        .map(|node| {
            let ast = node.data.borrow();
            let pos = ast.sourcepos;
            let at = text_starts
                .get(pos.start.line.max(1) - 1)
                .map(|s| s + pos.start.column.max(1) - 1)
                .filter(|&at| at < text.len());
            let end = text_starts
                .get(pos.end.line.max(1) - 1)
                .map(|s| s + pos.end.column)
                .filter(|&end| end <= text.len());
            let lines = || {
                node.ancestors().skip(1).find_map(|a| {
                    let d = a.data.borrow();
                    matches!(
                        d.value,
                        NodeValue::Paragraph | NodeValue::Heading(_) | NodeValue::TableRow(_)
                    )
                    .then_some((d.sourcepos.start.line, d.sourcepos.end.line))
                })
            };
            let span = Some((pos.start.line, pos.end.line));
            let (sig, kind, block) = match &ast.value {
                NodeValue::Link(l) => (
                    Sig::Link {
                        url: l.url.clone(),
                        title: l.title.clone(),
                    },
                    Some(DestKind::Inline),
                    None,
                ),
                NodeValue::Image(l) => (
                    Sig::Link {
                        url: l.url.clone(),
                        title: l.title.clone(),
                    },
                    Some(DestKind::Image),
                    None,
                ),
                NodeValue::HtmlBlock(h) => (Sig::Html(h.literal.clone()), None, span),
                NodeValue::HtmlInline(h) => (Sig::Html(h.clone()), None, None),
                NodeValue::CodeBlock(_) => (Sig::Other(format!("{:?}", ast.value)), None, span),
                value => (Sig::Other(format!("{value:?}")), None, None),
            };
            let child = match (node.first_child(), node.last_child()) {
                (Some(a), Some(b)) if kind.is_some() && a.same_node(b) => {
                    match &a.data.borrow().value {
                        NodeValue::Text(t) => Some(t.to_string()),
                        _ => None,
                    }
                }
                _ => None,
            };
            Info {
                sig,
                kind,
                at,
                end,
                lines: kind.and_then(|_| lines()),
                block,
                child,
            }
        })
        .collect()
}

/// What a span's destination makes, as the node indexes (and attribute indexes, for raw HTML) it is read into.
#[derive(Debug, Clone)]
enum Target {
    Links(Vec<usize>),
    Attr(usize, usize),
}

/// Every link and image destination in a page or template file with front matter: inline, in reference definitions,
/// and in raw HTML. Each is checked by splicing a sentinel into every span and parsing again: exactly the nodes it
/// should make must change, and nothing else.
pub(crate) fn markdown_dests(file: &str, math: bool) -> Result<Vec<DestSpan>, Vec<Located>> {
    dests_in(Parsed::new(file, math, true)?, math)
}

/// [`markdown_dests`] for an include, which has no front matter.
pub(crate) fn include_dests(file: &str, math: bool) -> Result<Vec<DestSpan>, Vec<Located>> {
    dests_in(Parsed::new(file, math, false)?, math)
}

/// [`html_dests`] for a template, after its front matter.
pub(crate) fn template_dests(file: &str) -> Result<Vec<DestSpan>, Vec<Located>> {
    let raw = frontmatter::parse_raw(file).map_err(|_| vec![Located { line: 1 }])?;
    let start = raw.body.as_ptr() as usize - file.as_ptr() as usize;
    let lines = raw.body_line - 1;
    let spans = html_dests(raw.body).map_err(|e| {
        e.into_iter()
            .map(|l| Located {
                line: l.line + lines,
            })
            .collect::<Vec<_>>()
    })?;
    Ok(spans
        .into_iter()
        .map(|s| DestSpan {
            range: s.range.start + start..s.range.end + start,
            ..s
        })
        .collect())
}

/// What a file is, for reading its links.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    /// A Markdown page, with front matter.
    Page,
    /// A Markdown include, without.
    Include,
    /// A template with front matter that isn't Markdown.
    Template,
    /// A layout, or an HTML include.
    Layout,
}

/// Every link destination in `file`, read as `shape`.
pub(crate) fn dests(file: &str, shape: Shape, math: bool) -> Result<Vec<DestSpan>, Vec<Located>> {
    match shape {
        Shape::Page => markdown_dests(file, math),
        Shape::Include => include_dests(file, math),
        Shape::Template => template_dests(file),
        Shape::Layout => html_dests(file),
    }
}

/// [`verify`] for a file of any shape.
pub(crate) fn verify_as(
    shape: Shape,
    file: &str,
    edited: &str,
    math: bool,
    changed: &[(Range<usize>, String)],
) -> Result<(), Located> {
    verify_with(file, edited, changed, |f| dests(f, shape, math))
}

fn dests_in(parsed: Parsed<'_>, math: bool) -> Result<Vec<DestSpan>, Vec<Located>> {
    let text = parsed.text();
    let nodes = infos(text, &parsed.text_starts, math);
    let mut found: Vec<(DestSpan, Target, usize)> = Vec::new();
    let mut lost = Vec::new();
    let place = |found: &mut Vec<(DestSpan, Target, usize)>,
                 range: Range<usize>,
                 kind,
                 url: String,
                 target| {
        found.push((
            DestSpan {
                range: parsed.to_file(range.start)..parsed.to_file(range.end),
                kind,
                url,
            },
            target,
            range.start,
        ));
    };
    let link_url = |i: usize| match &nodes[i].sig {
        Sig::Link { url, .. } => url.as_str(),
        _ => "",
    };
    // Inline links where comrak says they start; the rest wait for the definitions and a search.
    let mut starts: Vec<usize> = nodes
        .iter()
        .filter(|n| n.kind.is_some())
        .filter_map(|n| n.at)
        .collect();
    starts.sort_unstable();
    let shared =
        |at: usize| starts.partition_point(|&s| s <= at) - starts.partition_point(|&s| s < at) > 1;
    let mut used: Vec<usize> = Vec::new();
    let mut waiting = Vec::new();
    for (i, node) in nodes.iter().enumerate() {
        let Some(kind) = node.kind else {
            continue;
        };
        let url = link_url(i);
        let hint = node.at.filter(|&at| !shared(at));
        match hint.map(|at| (at, inline_dest(text, at, kind, url, math))) {
            Some((at, Found::Dest { range, pointy }))
                if decodes_to(&text[range.clone()], pointy, url) =>
            {
                used.push(at);
                let end = range.start + path_end(&text[range.clone()]);
                place(
                    &mut found,
                    range.start..end,
                    kind,
                    url.to_string(),
                    Target::Links(vec![i]),
                );
            }
            // Only a link that is its own URL, written there, is an autolink; any other is looked for below.
            Some((at, Found::Autolink))
                if is_autolink_of(
                    node.end.and_then(|end| text.get(at..end)).unwrap_or(""),
                    node.child.as_deref(),
                    url,
                ) => {}
            _ => waiting.push(i),
        }
    }

    // Reference definitions, each tried with its destination replaced by a sentinel.
    let not_definitions: Vec<_> = nodes
        .iter()
        .filter_map(|n| n.block)
        .map(|(a, b)| a..=b)
        .collect();
    let mut claimed = vec![false; nodes.len()];
    let candidates = definition_candidates(text, &not_definitions);
    // One parse with every candidate's destination replaced by its own sentinel; where that changes the tree's
    // shape, one parse per candidate instead.
    let classes = match classify(text, &candidates, &nodes, math) {
        Some(c) => c,
        None => candidates
            .iter()
            .map(|c| {
                classify(text, std::slice::from_ref(c), &nodes, math)
                    .and_then(|mut v| v.pop())
                    .unwrap_or(Class::NotDefinition)
            })
            .collect(),
    };
    for ((range, pointy), class) in candidates.into_iter().zip(classes) {
        let written = &text[range.clone()];
        let (kind, url, users) = match class {
            Class::Used(users) => (DestKind::Reference, link_url(users[0]).to_string(), users),
            Class::NotDefinition => continue,
            Class::Unused => match definition_url(written, pointy) {
                Some(url) => (DestKind::UnusedReference, url, Vec::new()),
                None => {
                    lost.push(parsed.located(range.start));
                    continue;
                }
            },
        };
        for &i in &users {
            claimed[i] = true;
        }
        let end = range.start + path_end(written);
        place(
            &mut found,
            range.start..end,
            kind,
            url,
            Target::Links(users),
        );
    }

    // A link comrak placed wrongly, found by searching its paragraph for a destination that reads as its URL. The
    // check below tells a right guess from a wrong one.
    for i in waiting.into_iter().filter(|&i| !claimed[i]) {
        let node = &nodes[i];
        let kind = node.kind.unwrap_or(DestKind::Inline);
        let url = link_url(i);
        let within = node.lines.map(|l| parsed.lines(l)).unwrap_or(0..text.len());
        let opener = if kind == DestKind::Image { "![" } else { "[" };
        let hit = text[within.clone()]
            .match_indices(opener)
            .map(|(p, _)| within.start + p)
            .filter(|p| !used.contains(p))
            .find_map(|p| match inline_dest(text, p, kind, url, math) {
                Found::Dest { range, pointy } if decodes_to(&text[range.clone()], pointy, url) => {
                    Some((p, range))
                }
                _ => None,
            });
        match hit {
            Some((p, range)) => {
                used.push(p);
                let end = range.start + path_end(&text[range.clone()]);
                place(
                    &mut found,
                    range.start..end,
                    kind,
                    url.to_string(),
                    Target::Links(vec![i]),
                );
            }
            None => lost.push(parsed.located(node.at.unwrap_or(within.start))),
        }
    }

    // `href` and `src` in raw HTML, placed line by line, since a container's prefix isn't in an HTML node's text.
    for (i, node) in nodes.iter().enumerate() {
        let Sig::Html(literal) = &node.sig else {
            continue;
        };
        let values = links::attr_values(literal, |_| true);
        if values.is_empty() {
            continue;
        }
        let line = node.block.map_or(0, |b| b.0);
        let first_line = node.at.map_or(line, |at| line_of(&parsed.text_starts, at));
        let Some(placed) = node
            .at
            .and_then(|at| place_lines(text, &parsed.text_starts, at, first_line, literal))
        else {
            lost.push(parsed.located(node.at.unwrap_or(0)));
            continue;
        };
        for (a, value) in values.into_iter().enumerate() {
            let written = &literal[value.clone()];
            let end = value.start + html_path_end(written);
            match (placed(value.start), placed(end)) {
                (Some(start), Some(end)) if end >= start => {
                    place(
                        &mut found,
                        start..end,
                        DestKind::HtmlAttr,
                        written.to_string(),
                        Target::Attr(i, a),
                    );
                }
                _ => lost.push(parsed.located(node.at.unwrap_or(0))),
            }
        }
    }

    if lost.is_empty() {
        lost = check_by_splicing(&parsed, &nodes, &found, math);
    }
    if !lost.is_empty() {
        lost.sort_by_key(|l| l.line);
        lost.dedup();
        return Err(lost);
    }
    let mut spans: Vec<DestSpan> = found.into_iter().map(|f| f.0).collect();
    spans.sort_by_key(|s| s.range.start);
    Ok(spans)
}

/// Splices a sentinel into every span and parses again: each span must change exactly the nodes it targets, to the
/// sentinel and the rest of the URL after its path, and no other node may change. The lines of what doesn't hold.
fn check_by_splicing(
    parsed: &Parsed<'_>,
    nodes: &[Info],
    found: &[(DestSpan, Target, usize)],
    math: bool,
) -> Vec<Located> {
    let mut order: Vec<usize> = (0..found.len()).collect();
    order.sort_by_key(|&k| found[k].0.range.start);
    let file = parsed.file;
    let mut spliced = String::with_capacity(file.len());
    let mut from = 0;
    let sentinel = |k: usize| format!("\u{E004}{k}\u{E005}");
    let everywhere = || {
        vec![Located {
            line: parsed.body_line,
        }]
    };
    for &k in &order {
        let range = &found[k].0.range;
        // Spans never overlap.
        if range.start < from {
            return vec![parsed.located(found[k].2)];
        }
        spliced.push_str(&file[from..range.start]);
        spliced.push_str(&sentinel(k));
        from = range.end;
    }
    spliced.push_str(&file[from..]);
    let Ok(after_parse) = Parsed::new(&spliced, math, parsed.front_matter) else {
        return everywhere();
    };
    let after = infos(after_parse.text(), &after_parse.text_starts, math);
    if after.len() != nodes.len() {
        return everywhere();
    }
    // What each node should read after the splice.
    let mut urls: Vec<Option<(usize, String)>> = vec![None; nodes.len()];
    let mut attrs: Vec<Vec<(usize, usize)>> = vec![Vec::new(); nodes.len()];
    for (k, (span, target, _)) in found.iter().enumerate() {
        match target {
            Target::Links(users) => {
                for &i in users {
                    urls[i] = Some((k, span.url.clone()));
                }
            }
            Target::Attr(i, a) => attrs[*i].push((*a, k)),
        }
    }
    let rest = |url: &str| {
        url.find(['?', '#'])
            .map_or(String::new(), |q| url[q..].to_string())
    };
    let mut lost = Vec::new();
    for (i, (b, a)) in nodes.iter().zip(&after).enumerate() {
        let line = || match urls[i]
            .as_ref()
            .map(|u| u.0)
            .or(attrs[i].first().map(|x| x.1))
        {
            Some(k) => parsed.located(found[k].2),
            None => parsed.located(b.at.unwrap_or(0)),
        };
        let fine = match (&b.sig, &a.sig) {
            (Sig::Link { url, title }, Sig::Link { url: u2, title: t2 }) => {
                let expected = match &urls[i] {
                    Some((k, _)) => format!("{}{}", sentinel(*k), rest(url)),
                    None => url.clone(),
                };
                *u2 == expected && title == t2
            }
            (Sig::Html(x), Sig::Html(y)) => {
                let (vx, vy) = (
                    links::attr_values(x, |_| true),
                    links::attr_values(y, |_| true),
                );
                let masked = |s: &str, v: &[Range<usize>]| {
                    let mut out = String::new();
                    let mut from = 0;
                    for r in v {
                        out.push_str(&s[from..r.start]);
                        out.push('\u{E00F}');
                        from = r.end;
                    }
                    out.push_str(&s[from..]);
                    out
                };
                vx.len() == vy.len()
                    && masked(x, &vx) == masked(y, &vy)
                    && vx.iter().zip(&vy).enumerate().all(|(n, (rx, ry))| {
                        let value = &x[rx.clone()];
                        let expected = match attrs[i].iter().find(|(a, _)| *a == n) {
                            Some((_, k)) => {
                                format!("{}{}", sentinel(*k), &value[html_path_end(value)..])
                            }
                            None => value.to_string(),
                        };
                        y[ry.clone()] == expected
                    })
            }
            (x, y) => x == y,
        };
        if !fine {
            lost.push(line());
        }
    }
    lost
}

/// For an HTML node's `literal` that starts at `at` (on `line`) in `text`, a map from an offset in the literal to
/// one in the text; `None` when a line of it can't be found where it should be.
fn place_lines<'t>(
    text: &'t str,
    text_starts: &'t [usize],
    at: usize,
    line: usize,
    literal: &str,
) -> Option<impl Fn(usize) -> Option<usize> + 't> {
    // Each literal line's start in the literal, and where it is in the text.
    let mut map: Vec<(usize, usize, usize)> = Vec::new();
    let mut from = 0;
    let pieces: Vec<&str> = literal.split_inclusive('\n').collect();
    for (k, piece) in pieces.iter().enumerate() {
        let content = piece.trim_end_matches(['\n', '\r']);
        let start = if k == 0 {
            text[at..].starts_with(content).then_some(at)?
        } else {
            let line_start = *text_starts.get(line - 1 + k)?;
            let line_end = text_starts.get(line + k).copied().unwrap_or(text.len());
            let source = text[line_start..line_end].trim_end_matches(['\n', '\r']);
            let last = k + 1 == pieces.len() && !piece.ends_with('\n');
            // After the container's prefix, the line must hold this piece, and all of the rest when it goes on.
            let fits: Vec<usize> = (0..=source.len())
                .take_while(|&p| p == 0 || matches!(source.as_bytes()[p - 1], b' ' | b'\t' | b'>'))
                .filter(|&p| {
                    source.is_char_boundary(p)
                        && source[p..].starts_with(content)
                        && (last || source.len() == p + content.len())
                })
                .collect();
            match fits.as_slice() {
                [p] => line_start + p,
                _ => return None,
            }
        };
        map.push((from, start, content.len()));
        from += piece.len();
    }
    Some(move |offset: usize| {
        let i = map
            .partition_point(|&(f, _, _)| f <= offset)
            .checked_sub(1)?;
        let (f, start, len) = map[i];
        (offset - f <= len).then_some(start + offset - f)
    })
}

/// What a line that could hold a reference definition turned out to be.
enum Class {
    /// A definition these links and images use.
    Used(Vec<usize>),
    /// A definition nothing uses.
    Unused,
    /// Text, or anything else that isn't a definition.
    NotDefinition,
}

/// Parses `text` with each of `candidates` replaced by its own sentinel, and tells what each is: a definition in use
/// when a link's URL becomes its sentinel, text when its sentinel shows anywhere else, and an unused definition when
/// it shows nowhere. `None` when the tree's shape changed, so its nodes can't be compared.
fn classify(
    text: &str,
    candidates: &[(Range<usize>, bool)],
    nodes: &[Info],
    math: bool,
) -> Option<Vec<Class>> {
    let sentinel = |n: usize| format!("\u{E002}{n}\u{E003}");
    let mut tried = String::with_capacity(text.len());
    let mut from = 0;
    for (n, (range, _)) in candidates.iter().enumerate() {
        tried.push_str(&text[from..range.start]);
        tried.push_str(&sentinel(n));
        from = range.end;
    }
    tried.push_str(&text[from..]);
    let after = infos(&tried, &line_starts(&tried), math);
    if after.len() != nodes.len() {
        return None;
    }
    Some(
        (0..candidates.len())
            .map(|n| {
                let s = sentinel(n);
                let users: Vec<usize> = after
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| matches!(&a.sig, Sig::Link { url, .. } if *url == s))
                    .map(|(i, _)| i)
                    .collect();
                if !users.is_empty() {
                    Class::Used(users)
                } else if after.iter().any(|a| shows(&a.sig, &s)) {
                    Class::NotDefinition
                } else {
                    Class::Unused
                }
            })
            .collect(),
    )
}

/// Whether `sentinel` is anywhere in what a node holds. A node's Debug text escapes it, so that is searched for too.
fn shows(sig: &Sig, sentinel: &str) -> bool {
    match sig {
        Sig::Link { url, title } => url.contains(sentinel) || title.contains(sentinel),
        Sig::Html(t) => t.contains(sentinel),
        Sig::Other(debug) => {
            let escaped = format!("{sentinel:?}");
            debug.contains(sentinel) || debug.contains(escaped.trim_matches('"'))
        }
    }
}

/// Lines that could hold a reference definition, as the range of the destination in `text` and whether it is in
/// `<` `>`. Only a parse tells which are definitions in use.
fn definition_candidates(
    text: &str,
    not_definitions: &[std::ops::RangeInclusive<usize>],
) -> Vec<(Range<usize>, bool)> {
    let bytes = text.as_bytes();
    let starts = line_starts(text);
    let mut found = Vec::new();
    for (index, &line_start) in starts.iter().enumerate() {
        if not_definitions.iter().any(|r| r.contains(&(index + 1))) {
            continue;
        }
        let mut i = skip_prefix(bytes, line_start);
        if bytes.get(i) != Some(&b'[') || bytes.get(i + 1) == Some(&b'^') {
            continue;
        }
        // The label: no unescaped `[`, on this line.
        i += 1;
        loop {
            match bytes.get(i) {
                Some(b'\\') => i += 2,
                Some(b']') => break,
                Some(b'[' | b'\n') | None => break,
                Some(_) => i += 1,
            }
        }
        if bytes.get(i) != Some(&b']') || bytes.get(i + 1) != Some(&b':') {
            continue;
        }
        let start = skip_space(bytes, i + 2);
        match bytes.get(start) {
            Some(b'<') => {
                let mut e = start + 1;
                let end = loop {
                    match bytes.get(e) {
                        // A backslash escapes the next byte, but never the line's end.
                        Some(b'\\') if !matches!(bytes.get(e + 1), Some(b'\n') | None) => e += 2,
                        Some(b'>') => break Some(e),
                        Some(b'\n' | b'<') | None => break None,
                        Some(_) => e += 1,
                    }
                };
                let Some(end) = end else {
                    continue;
                };
                found.push((start + 1..end, true));
            }
            Some(_) => {
                let end = bare_dest_end(bytes, start);
                if end > start {
                    found.push((start..end, false));
                }
            }
            None => {}
        }
    }
    found
}

/// Past a line's container prefix: spaces, `>` and list markers.
fn skip_prefix(bytes: &[u8], from: usize) -> usize {
    let mut i = from;
    loop {
        let before = i;
        while matches!(bytes.get(i), Some(b' ' | b'\t' | b'>')) {
            i += 1;
        }
        let digits = bytes[i..].iter().take_while(|b| b.is_ascii_digit()).count();
        let marker = match bytes.get(i + digits) {
            Some(b'.' | b')') if digits > 0 => digits + 1,
            Some(b'-' | b'*' | b'+') if digits == 0 => 1,
            _ => 0,
        };
        if marker > 0 && matches!(bytes.get(i + marker), Some(b' ' | b'\t')) {
            i += marker;
        }
        if i == before {
            return i;
        }
    }
}

/// What comrak reads a definition's destination as, from a document of that definition and one link that uses it.
fn definition_url(written: &str, pointy: bool) -> Option<String> {
    let doc = match pointy {
        true => format!("[x]\n\n[x]: <{written}>\n"),
        false => format!("[x]\n\n[x]: {written}\n"),
    };
    let arena = Arena::new();
    let root = parse_document(&arena, &doc, &markdown::options(false));
    root.descendants()
        .find_map(|n| match &n.data.borrow().value {
            NodeValue::Link(l) => Some(l.url.clone()),
            _ => None,
        })
}

/// Where the path ends in an attribute value, which the build reads without escapes: at its first `?` or `#`.
fn html_path_end(written: &str) -> usize {
    written.find(['?', '#']).unwrap_or(written.len())
}

/// Every `href` and `src` value in a layout, outside its blocks and comments, which the build reads as written.
pub(crate) fn html_dests(file: &str) -> Result<Vec<DestSpan>, Vec<Located>> {
    let extracted =
        blocks::extract_all(file, 1).map_err(|e| vec![Located { line: e.span.line }])?;
    let text = extracted.text.as_str();
    let text_starts = line_starts(text);
    let file_starts = line_starts(file);
    let to_file = |offset: usize| {
        let line = line_of(&text_starts, offset);
        let column = offset - text_starts[line - 1] + 1;
        let at = extracted.map.source(line, column);
        file_starts[at.line - 1] + at.column - 1
    };
    let mut spans: Vec<DestSpan> = links::attr_values(text, |_| true)
        .into_iter()
        .map(|value| {
            let written = &text[value.clone()];
            let end = value.start + html_path_end(written);
            DestSpan {
                range: to_file(value.start)..to_file(end),
                kind: DestKind::HtmlAttr,
                url: written.to_string(),
            }
        })
        .collect();
    spans.sort_by_key(|s| s.range.start);
    Ok(spans)
}

/// Checks that `edited` is `file` with exactly the destinations in `changed` (ranges in `file`, and their new text)
/// replaced: every other byte the same, the same links in the same places, each holding what it should.
#[cfg(test)]
pub(crate) fn verify(
    file: &str,
    edited: &str,
    math: bool,
    changed: &[(Range<usize>, String)],
) -> Result<(), Located> {
    verify_with(file, edited, changed, |f| markdown_dests(f, math))
}

/// [`verify`] for a layout.
#[cfg(test)]
pub(crate) fn verify_html(
    file: &str,
    edited: &str,
    changed: &[(Range<usize>, String)],
) -> Result<(), Located> {
    verify_with(file, edited, changed, html_dests)
}

fn verify_with(
    file: &str,
    edited: &str,
    changed: &[(Range<usize>, String)],
    find: impl Fn(&str) -> Result<Vec<DestSpan>, Vec<Located>>,
) -> Result<(), Located> {
    let first = |e: Vec<Located>| e.first().copied().unwrap_or(Located { line: 1 });
    // The edited text must be the file with exactly these changes.
    let mut sorted = changed.to_vec();
    sorted.sort_by_key(|c| std::cmp::Reverse(c.0.start));
    let mut expected = file.to_string();
    for (range, text) in &sorted {
        if range.start > range.end
            || range.end > expected.len()
            || !expected.is_char_boundary(range.start)
            || !expected.is_char_boundary(range.end)
        {
            return Err(Located { line: 1 });
        }
        expected.replace_range(range.clone(), text);
    }
    if expected != edited {
        let at = expected
            .bytes()
            .zip(edited.bytes())
            .position(|(x, y)| x != y)
            .unwrap_or(expected.len().min(edited.len()));
        return Err(Located {
            line: line_of(&line_starts(edited), at),
        });
    }
    let before = find(file).map_err(first)?;
    let after = find(edited).map_err(first)?;
    let line_in = |text: &str, offset: usize| Located {
        line: line_of(&line_starts(text), offset),
    };
    // Every change is to a destination that is there.
    for (range, _) in changed {
        if !before.iter().any(|s| s.range == *range) {
            return Err(line_in(file, range.start));
        }
    }
    if before.len() != after.len() {
        return Err(Located { line: 1 });
    }
    for (b, a) in before.iter().zip(&after) {
        let expected = changed
            .iter()
            .find(|(r, _)| *r == b.range)
            .map_or(&file[b.range.clone()], |(_, t)| t.as_str());
        if b.kind != a.kind || &edited[a.range.clone()] != expected {
            return Err(line_in(edited, a.range.start));
        }
    }
    // Outside the destinations, not a byte differs.
    let masked = |text: &str, spans: &[DestSpan]| {
        let mut out = String::with_capacity(text.len());
        let mut from = 0;
        for s in spans {
            out.push_str(&text[from..s.range.start]);
            out.push('\u{E00F}');
            from = s.range.end;
        }
        out.push_str(&text[from..]);
        out
    };
    let (m_before, m_after) = (masked(file, &before), masked(edited, &after));
    if m_before != m_after {
        let at = m_before
            .bytes()
            .zip(m_after.bytes())
            .position(|(x, y)| x != y)
            .unwrap_or(m_before.len().min(m_after.len()));
        return Err(line_in(&m_after, at));
    }
    Ok(())
}

enum Found {
    /// The destination's range in the text, and whether it was written in `<` `>`.
    Dest { range: Range<usize>, pointy: bool },
    /// A reference link, whose destination is in its definition.
    Reference,
    /// An autolink, whose destination is its text.
    Autolink,
    /// An inline link whose destination couldn't be read.
    Lost,
}

/// The destination of the link or image starting at `at` in `text`.
fn inline_dest(text: &str, at: usize, kind: DestKind, url: &str, math: bool) -> Found {
    let bytes = text.as_bytes();
    let open = match kind {
        DestKind::Image if bytes.get(at) == Some(&b'!') => at + 1,
        DestKind::Image => return Found::Lost,
        _ => at,
    };
    if bytes.get(open) != Some(&b'[') {
        return match is_autolink(&text[at..], url) {
            true => Found::Autolink,
            false => Found::Lost,
        };
    }
    let Some(close) = closing_bracket(bytes, open, math) else {
        return Found::Lost;
    };
    if bytes.get(close + 1) != Some(&b'(') {
        return Found::Reference;
    }
    let start = skip_space(bytes, close + 2);
    let (range, pointy, after) = match bytes.get(start) {
        Some(b'<') => {
            let mut i = start + 1;
            loop {
                match bytes.get(i) {
                    Some(b'>') => break (start + 1..i, true, i + 1),
                    Some(b'\\') => i += 2,
                    Some(b'\n' | b'\r' | b'<') | None => return Found::Reference,
                    Some(_) => i += 1,
                }
            }
        }
        _ => {
            let end = bare_dest_end(bytes, start);
            (start..end, false, end)
        }
    };
    // What follows must be an optional title and the `)`; otherwise comrak read a reference link here.
    let mut i = skip_space(bytes, after);
    if i > after
        && let Some(&quote) = bytes.get(i)
        && matches!(quote, b'"' | b'\'' | b'(')
    {
        let end = if quote == b'(' { b')' } else { quote };
        i += 1;
        loop {
            match bytes.get(i) {
                Some(b'\\') => i += 2,
                Some(&b) if b == end => break,
                Some(b'(') if quote == b'(' => return Found::Reference,
                Some(_) => i += 1,
                None => return Found::Reference,
            }
        }
        i = skip_space(bytes, i + 1);
    }
    match bytes.get(i) {
        Some(b')') => Found::Dest { range, pointy },
        _ => Found::Reference,
    }
}

/// Whether `rest` starts with an autolink whose only text is `child`, to `url`: `<child>` or `child` bare, with `url`
/// being `child` or `child` with the scheme comrak adds.
fn is_autolink_of(written: &str, child: Option<&str>, url: &str) -> bool {
    let Some(child) = child.filter(|c| !c.is_empty()) else {
        return false;
    };
    let named = [
        url,
        url.trim_start_matches("mailto:"),
        url.trim_start_matches("http://"),
    ]
    .contains(&child);
    if !named {
        return false;
    }
    if written == child || written == format!("<{child}>") {
        return true;
    }
    // `<…>` with entities in it, which comrak decodes: it must parse, alone, as an autolink to `url`.
    if !(written.starts_with('<') && written.ends_with('>') && written.contains('&')) {
        return false;
    }
    let arena = Arena::new();
    let root = parse_document(&arena, written, &markdown::options(false));
    let links: Vec<String> = root
        .descendants()
        .filter_map(|n| match &n.data.borrow().value {
            NodeValue::Link(l) => Some(l.url.clone()),
            _ => None,
        })
        .collect();
    links == [url]
}

/// Whether `rest` starts with an autolink to `url`, as `<…>` or as a bare URL or address.
fn is_autolink(rest: &str, url: &str) -> bool {
    let bare = [
        url,
        url.trim_start_matches("mailto:"),
        url.trim_start_matches("http://"),
    ];
    rest.starts_with('<') || bare.iter().any(|u| !u.is_empty() && rest.starts_with(u))
}

/// The `]` that closes the `[` at `open`, counting nested brackets and skipping escapes, code spans, math and raw
/// HTML, as comrak does. Where this differs from comrak, the splice check finds it.
fn closing_bracket(bytes: &[u8], open: usize, math: bool) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = open;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'\\' => i += 1,
            b'`' | b'$' if b == b'`' || math => {
                let run = bytes[i..].iter().take_while(|&&c| c == b).count();
                if let Some(end) = closing_run(bytes, i + run, run, b) {
                    i = end;
                    continue;
                }
                i += run - 1;
            }
            b'<' if bytes
                .get(i + 1)
                .is_some_and(|n| n.is_ascii_alphabetic() || matches!(n, b'/' | b'!' | b'?')) =>
            {
                let close: &[u8] = if bytes[i + 1..].starts_with(b"!--") {
                    b"-->"
                } else {
                    b">"
                };
                if let Some(end) = bytes[i + 1..]
                    .windows(close.len())
                    .take_while(|w| w[0] != b'\n' || close.len() > 1)
                    .position(|w| w == close)
                {
                    i += 1 + end + close.len();
                    continue;
                }
            }
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The offset after a run of exactly `run` of `mark` (a backtick or `$`) at or after `from`, which closes a code
/// span or math.
fn closing_run(bytes: &[u8], from: usize, run: usize, mark: u8) -> Option<usize> {
    let mut i = from;
    while i < bytes.len() {
        if bytes[i] == mark {
            let n = bytes[i..].iter().take_while(|&&c| c == mark).count();
            if n == run {
                return Some(i + n);
            }
            i += n;
        } else {
            i += 1;
        }
    }
    None
}

/// Past spaces, tabs and at most one line ending, with the next line's container prefix (`>` and indentation).
fn skip_space(bytes: &[u8], from: usize) -> usize {
    let blank = |i: &mut usize| {
        while matches!(bytes.get(*i), Some(b' ' | b'\t' | b'\x0b' | b'\x0c')) {
            *i += 1;
        }
    };
    let mut i = from;
    blank(&mut i);
    let ending = match (bytes.get(i), bytes.get(i + 1)) {
        (Some(b'\r'), Some(b'\n')) => 2,
        (Some(b'\n' | b'\r'), _) => 1,
        _ => 0,
    };
    if ending > 0 {
        i += ending;
        while matches!(bytes.get(i), Some(b' ' | b'\t' | b'>')) {
            i += 1;
        }
    }
    i
}

/// The end of a destination not in `<` `>`: up to a space or control character, with parentheses balanced.
fn bare_dest_end(bytes: &[u8], start: usize) -> usize {
    let mut depth = 0usize;
    let mut i = start;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'\\' if bytes.get(i + 1).is_some_and(u8::is_ascii_punctuation) => i += 1,
            b'(' => depth += 1,
            b')' if depth == 0 => break,
            b')' => depth -= 1,
            b if b.is_ascii_whitespace() || b.is_ascii_control() => break,
            _ => {}
        }
        i += 1;
    }
    i
}

/// Where the path ends in a written destination: at its first unescaped `?` or `#`.
fn path_end(written: &str) -> usize {
    let bytes = written.as_bytes();
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'\\' => i += 1,
            b'?' | b'#' => return i,
            _ => {}
        }
        i += 1;
    }
    written.len()
}

/// Whether the destination written as `written` is `url` once escapes and entities are read, as comrak reads them.
fn decodes_to(written: &str, pointy: bool, url: &str) -> bool {
    if !written.contains(['\\', '&']) {
        return written == url;
    }
    let link = match pointy {
        true => format!("[x](<{written}>)"),
        false => format!("[x]({written})"),
    };
    let arena = Arena::new();
    let root = parse_document(&arena, &link, &markdown::options(false));
    root.descendants().any(|n| match &n.data.borrow().value {
        NodeValue::Link(l) => l.url == url,
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(body: &str) -> String {
        format!("---\ntitle: T\n---\n{body}")
    }

    /// Each span as (the text it covers, its kind, its URL).
    fn dests(file: &str) -> Vec<(String, DestKind, String)> {
        let spans = markdown_dests(file, false).unwrap_or_else(|e| panic!("{e:?} in {file:?}"));
        spans
            .into_iter()
            .map(|s| (file[s.range].to_string(), s.kind, s.url))
            .collect()
    }

    fn written(file: &str) -> Vec<String> {
        dests(file).into_iter().map(|d| d.0).collect()
    }

    use DestKind::{Image, Inline};

    #[test]
    fn plain_links_and_images() {
        let file = page("See [a](b.md) and ![i](img/x.png).\n");
        assert_eq!(
            dests(&file),
            [
                ("b.md".into(), Inline, "b.md".into()),
                ("img/x.png".into(), Image, "img/x.png".into())
            ]
        );
    }

    #[test]
    fn escapes_entities_and_brackets() {
        let file = page(concat!(
            "[a](b\\)c.md) [a [b] c](d.md) [a](a&amp;b.md) [`]`](e.md) [x\\]](f.md)\n",
            "[a](<d e.md>) [a](p(1).md)\n",
        ));
        let got = dests(&file);
        let pairs: Vec<(&str, &str)> = got.iter().map(|d| (d.0.as_str(), d.2.as_str())).collect();
        assert_eq!(
            pairs,
            [
                ("b\\)c.md", "b)c.md"),
                ("d.md", "d.md"),
                ("a&amp;b.md", "a&b.md"),
                ("e.md", "e.md"),
                ("f.md", "f.md"),
                ("d e.md", "d e.md"),
                ("p(1).md", "p(1).md"),
            ]
        );
    }

    #[test]
    fn titles_anchors_and_queries_are_left_out() {
        let file = page(concat!(
            "[a](d.md \"t\") [a](e.md 't') [a](f.md (t)) [a](g.md#x) [a](h.md?q=1#x) [a](#top)\n",
            "[a](<i.md> \"t\")\n",
        ));
        assert_eq!(
            written(&file),
            ["d.md", "e.md", "f.md", "g.md", "h.md", "", "i.md"]
        );
        assert_eq!(dests(&file)[3].2, "g.md#x");
    }

    #[test]
    fn destinations_across_lines_and_containers() {
        let file = page(concat!(
            "[a](\nd.md)\n\n",
            "[a](e.md\n)\n\n",
            "> quote [a\n> b](\n>   f.md \"t\")\n\n",
            "- item [a\n  b](\n  g.md)\n",
            "  - deeper [c](h.md)\n",
        ));
        assert_eq!(written(&file), ["d.md", "e.md", "f.md", "g.md", "h.md"]);
    }

    #[test]
    fn crlf_bom_and_front_matter_of_many_lines() {
        let file =
            "\u{feff}---\r\ntitle: T\r\ntags:\r\n  - a\r\n---\r\nx [a](b.md)\r\n[c](\r\nd.md)\r\n";
        assert_eq!(written(file), ["b.md", "d.md"]);
        let file = "+++\ntitle = \"T\"\n\n[extra]\nx = 1\n+++\n[a](b.md)\n";
        assert_eq!(written(file), ["b.md"]);
    }

    #[test]
    fn tables_and_footnotes() {
        let file = page(concat!(
            "| a | b |\n|---|---|\n| [x](c.md) | `y` [z](d.md) |\n\n",
            "Text.[^1]\n\n[^1]: See [n](e.md).\n",
        ));
        assert_eq!(written(&file), ["c.md", "d.md", "e.md"]);
    }

    #[test]
    fn blocks_before_and_inside_links() {
        let file = page(concat!(
            "{%\n let xs = [1, 2];\n    let y = \"](no.md)\";\n%}\n",
            "{{ xs[0] }} [a](b.md) {{ \"[\" }} [c](d.md)\n",
            "[{{ title }}](e.md)\n",
        ));
        assert_eq!(written(&file), ["b.md", "d.md", "e.md"]);
    }

    #[test]
    fn an_image_inside_a_link_is_two_destinations() {
        let file = page("[![i](x.png)](y.md)\n");
        assert_eq!(
            dests(&file),
            [
                ("x.png".into(), Image, "x.png".into()),
                ("y.md".into(), Inline, "y.md".into())
            ]
        );
    }

    #[test]
    fn code_comments_and_other_links_are_skipped() {
        let file = page(concat!(
            "`[a](b.md)`\n\n```\n[a](c.md)\n```\n\n    [a](d.md)\n\n",
            "<!-- [a](e.md) -->\n\n",
            "<https://x.org/> https://y.org/ [r] [s][r]\n\n[r]: f.md\n",
        ));
        // Only the definition the reference links use.
        assert_eq!(written(&file), ["f.md"]);
    }

    #[test]
    fn harder_places() {
        let file = page(concat!(
            "# Head [a](b.md)\n\n",
            "{% let x = 1;\n%} [c](d.md) é ü [e](f.md)\n\n",
            "-\t[g](h.md)\n\n",
            "1. > [i](j.md)\n   > [k\n   > l](m.md)\n\n",
            "| a \\| b | [n](o.md) |\n|---|---|\n|  é  | x[p](q.md) |\n\n",
            "* [r](s.md\n  \"title\n  more\")\n",
        ));
        assert_eq!(
            written(&file),
            [
                "b.md", "d.md", "f.md", "h.md", "j.md", "m.md", "o.md", "q.md", "s.md"
            ]
        );
    }

    /// comrak places links too early after a title of several lines, or a definition, in their paragraph; they are
    /// found by a search, and each checked by splicing, so a wrong place is never kept.
    #[test]
    fn links_comrak_places_wrongly_are_found_or_reported() {
        let found = [
            (
                "* [r](s.md \"title\n  more\")\n[t](u.md) [v](u.md)\n",
                vec!["s.md", "u.md", "u.md"],
            ),
            ("[r](s.md \"a\nb\")\n[t](s.md)\n", vec!["s.md", "s.md"]),
            (
                "[r][x] [q](s.md \"a\nb\")\n[t](s.md)\n\n[x]: y.md\n",
                vec!["s.md", "s.md", "y.md"],
            ),
            ("[a](b.md \"t\nu\") [c](d.md)\n", vec!["b.md", "d.md"]),
            ("[r]: x.md\n[a](b.md)\n", vec!["x.md", "b.md"]),
            (
                "[r]: x.md\n[r2]: y.md\n[a](b.md)\n[c](d.md)\n",
                vec!["x.md", "y.md", "b.md", "d.md"],
            ),
            ("> [r]: x.md\n[a](b.md)\n", vec!["x.md", "b.md"]),
            // `[r]: x.md` is text in the paragraph; `[s]` is a definition nothing uses.
            (
                "[a](b.md)\n[r]: x.md\n\n[s]: y.md\n[c](d.md)\n",
                vec!["b.md", "y.md", "d.md"],
            ),
            ("| a |\n|---|\n| \\| [n](o.md) |\n", vec!["o.md"]),
        ];
        for (body, want) in found {
            let file = page(body);
            assert_eq!(written(&file), want, "{body:?}");
        }
        // Where a search could be fooled, the splice check reports it instead.
        for body in [
            "[r]: x.md \"[q](b.md)\"\nxxxxxxxxxx [a](b.md)\n",
            "[a](b.md \"t\nxxx [c](d.md)\")\nxxx [c](d.md)\n",
            "[a <span title=\"](b.md)\">x</span>](b.md)\n",
            "[a <span title=\"]\">x</span>](c.md)\n",
            "[a <!-- ] -->](b.md)\n",
            "[a <https://x.org/]> b](c.md)\n",
            "| a |\n|---|\n| \\| [[n](o.md)](o.md) |\n",
        ] {
            let file = page(body);
            let got = markdown_dests(&file, false);
            // Either reported, or every span covers exactly the destination it names.
            if let Ok(spans) = &got {
                check_spans(&file, spans);
            }
        }
    }

    /// Each span's text, spliced with a new path, changes exactly its own link's URL.
    fn check_spans(file: &str, spans: &[DestSpan]) {
        for s in spans {
            let mut edited = file.to_string();
            edited.replace_range(s.range.clone(), "Q");
            let after =
                markdown_dests(&edited, false).unwrap_or_else(|e| panic!("{e:?} after {edited:?}"));
            assert!(
                after.iter().any(|a| a.url.starts_with('Q')),
                "{s:?} in {file:?}"
            );
        }
    }

    /// A link comrak places on a `<` or on text that starts with its URL isn't taken for an autolink.
    #[test]
    fn a_misplaced_link_is_never_taken_for_an_autolink() {
        for body in [
            "Read [x](y.md)\n\n[r]: <a.md>\nRead [x](y.md)\n",
            "[r]: b.md\nxxxxx[a](b.md)\n",
            "> [r]: <x.md>\n> Read [x](y.md)\n",
            "- [r]: <x.md>\n  Read [x](y.md)\n",
            "| a |\n|---|\n| \\|<[n](o.md) |\n",
        ] {
            let file = page(body);
            if let Ok(spans) = markdown_dests(&file, false) {
                let inline = spans.iter().filter(|s| matches!(s.kind, Inline)).count();
                assert_eq!(inline, body.matches("](").count(), "{body:?}: {spans:?}");
                check_spans(&file, &spans);
            }
        }
        // Real autolinks are still just skipped.
        assert_eq!(
            written(&page("<https://x.org/a> www.y.org <me@z.org> [a](b.md)\n")),
            ["b.md"]
        );
    }

    #[test]
    fn an_escaped_bracket_in_a_pointy_definition() {
        assert_eq!(written(&page("[a][r]\n\n[r]: <a\\>b.md>\n")), ["a\\>b.md"]);
    }

    #[test]
    fn many_definitions_take_one_parse() {
        let mut body = String::new();
        for n in 0..300 {
            body.push_str(&format!("[l{n}][r{n}] "));
        }
        body.push_str("\n\n");
        for n in 0..300 {
            body.push_str(&format!("[r{n}]: p{n}.md\n"));
        }
        let start = std::time::Instant::now();
        let spans = markdown_dests(&page(&body), false).unwrap();
        assert_eq!(spans.len(), 300);
        // One parse per definition took seconds here.
        assert!(start.elapsed().as_secs() < 2, "{:?}", start.elapsed());
    }

    #[test]
    fn verify_wants_the_changes_and_nothing_else() {
        let file = page("[a](b.md) \u{E00F}\n");
        let spans = markdown_dests(&file, false).unwrap();
        let change = [(spans[0].range.clone(), "c.md".to_string())];
        let edited = file.replace("b.md", "c.md");
        assert_eq!(verify(&file, &edited, false, &change), Ok(()));
        assert!(verify(&file, &edited.replace('\u{E00F}', "x"), false, &change).is_err());
    }

    #[test]
    fn entities_and_escapes_at_the_end_of_a_path_are_reported() {
        for body in [
            "[a](b&#46;md)\n",
            "[a](b&#35;x)\n",
            "[a](b.md&#63;q)\n",
            "[a](b.md\\#x)\n",
            "[a](b.md\\?x)\n",
            "[a](b&num;x)\n",
            "[a](<b\\#x>)\n",
        ] {
            let file = page(body);
            assert!(markdown_dests(&file, false).is_err(), "{body:?}");
        }
        // An entity or escape before the path's end is fine.
        assert_eq!(
            written(&page("[a](b&amp;c.md#x) [d](e\\_f.md?q)\n")),
            ["b&amp;c.md", "e\\_f.md"]
        );
    }

    #[test]
    fn math_and_vertical_tabs() {
        let file = page("[a $](b.md)$](b.md)\n");
        if let Ok(spans) = markdown_dests(&file, true) {
            let got: Vec<&str> = spans.iter().map(|s| &file[s.range.clone()]).collect();
            assert_eq!(got, ["b.md"]);
            assert_eq!(spans[0].range.start, file.rfind("b.md").unwrap());
        }
        assert!(markdown_dests(&page("[a $]$](b.md)\n"), true).is_ok_and(|s| s.len() == 1));
        assert_eq!(written(&page("[a](b.md\u{0B})\n")), ["b.md"]);
    }

    #[test]
    fn a_destination_holding_a_block_says_so() {
        let file = page("ok [a](b.md)\n\n[a]({{ x }}.md)\n");
        let spans = markdown_dests(&file, false).unwrap();
        assert_eq!(&file[spans[1].range.clone()], "{{ x }}.md");
        assert!(spans[1].has_block() && !spans[0].has_block());
    }

    #[test]
    fn math_is_parsed_as_the_build_does() {
        let file = page("$[a](b.md)$ [c](d.md)\n");
        let spans = markdown_dests(&file, true).unwrap();
        let got: Vec<&str> = spans.iter().map(|s| &file[s.range.clone()]).collect();
        assert_eq!(got, ["d.md"]);
    }

    use DestKind::{HtmlAttr, Reference, UnusedReference};

    #[test]
    fn reference_definitions() {
        let file = page(concat!(
            "[a][r] and [b][r] and [r] and ![i][img] and [c][T]\n\n",
            "[r]: one.md\n",
            "[img]: <pic one.png> \"title\"\n",
            "> [t]:\n>   two.md#x 'title'\n",
            "- [u]: three.md (title)\n",
            "  [d][u]\n\n",
            "Text then [r2]: no.md in the middle.\n\n",
            "[r]: shadowed.md\n",
            "[unused]: four.md\n\n",
            "```\n[r3]: code.md\n```\n",
        ));
        let got = dests(&file);
        assert_eq!(
            got,
            [
                ("one.md".into(), Reference, "one.md".into()),
                ("pic one.png".into(), Reference, "pic one.png".into()),
                ("two.md".into(), Reference, "two.md#x".into()),
                ("three.md".into(), Reference, "three.md".into()),
                ("shadowed.md".into(), UnusedReference, "shadowed.md".into()),
                ("four.md".into(), UnusedReference, "four.md".into()),
            ]
        );
    }

    #[test]
    fn a_definition_starting_a_paragraph_and_escaped_ones() {
        let file = page("[r]: a&amp;b.md\nText after it.\n\n[s]: c\\_d.md\n\n[x][r] [y][s]\n");
        let got: Vec<(String, String)> = dests(&file).into_iter().map(|d| (d.0, d.2)).collect();
        assert_eq!(
            got,
            [
                ("a&amp;b.md".into(), "a&b.md".into()),
                ("c\\_d.md".into(), "c_d.md".into())
            ]
        );
    }

    #[test]
    fn a_reference_without_a_found_definition_is_reported() {
        // A label across two lines is a definition, but not one this finds.
        let file = page("[a][long label]\n\n[long\nlabel]: x.md\n");
        assert!(markdown_dests(&file, false).is_err());
    }

    #[test]
    fn raw_html_in_blocks_and_inline() {
        let file = page(concat!(
            "<div>\n<a href=\"a.md\" class=x>A</a> <img src='b.png'>\n<img src=c.png alt=\"\">\n</div>\n\n",
            "Text <a href=\"d.md?q#top\">d</a> and <!-- <a href=\"no.md\"> -->.\n\n",
            "> <a\n> href=\"e.md\">quoted</a>\n\n",
            "- item <a href=\"{{ base }}f.md\">f</a>\n",
        ));
        let got: Vec<(String, DestKind)> = dests(&file).into_iter().map(|d| (d.0, d.1)).collect();
        let want = ["a.md", "b.png", "c.png", "d.md", "e.md", "{{ base }}f.md"];
        assert_eq!(got, want.map(|w| (w.to_string(), HtmlAttr)));
    }

    #[test]
    fn layouts() {
        let file = concat!(
            "<html><head><link href=\"/style.css\" rel=stylesheet></head>\n",
            "{% let d = page.draft; %}<a href='/drafts/'>d</a>{{ if d { \"<a href='/no/'>\" } }}\n",
            "{{ \"<a href='/inside/'>\" }}\n",
            "<!-- <a href=\"/comment/\"> -->\n",
            "<img src=/img/a.png?v=1><a href=\"{{ page.url }}\">self</a>\n",
            "</html>\n",
        );
        let spans = html_dests(file).unwrap();
        let got: Vec<&str> = spans.iter().map(|s| &file[s.range.clone()]).collect();
        assert_eq!(
            got,
            ["/style.css", "/drafts/", "/img/a.png", "{{ page.url }}"]
        );
        assert!(spans[3].has_block());
    }

    fn apply(file: &str, changes: &[(Range<usize>, String)]) -> String {
        let mut out = file.to_string();
        let mut sorted = changes.to_vec();
        sorted.sort_by_key(|c| std::cmp::Reverse(c.0.start));
        for (range, text) in sorted {
            out.replace_range(range, &text);
        }
        out
    }

    #[test]
    fn verify_accepts_exactly_the_changes() {
        let file = page("[a](b.md) [c][r] <a href=\"d.md\">d</a>\n\n[r]: e.md\n");
        let spans = markdown_dests(&file, false).unwrap();
        let changes: Vec<(Range<usize>, String)> = spans
            .iter()
            .map(|s| (s.range.clone(), format!("new/{}", &file[s.range.clone()])))
            .collect();
        let edited = apply(&file, &changes);
        assert_eq!(verify(&file, &edited, false, &changes), Ok(()));
        // One change missing, a change that breaks the link, or an edit outside a destination.
        assert!(verify(&file, &edited, false, &changes[1..]).is_err());
        let broken = apply(&file, &[(spans[0].range.clone(), "b c.md".into())]);
        assert!(
            verify(
                &file,
                &broken,
                false,
                &[(spans[0].range.clone(), "b c.md".into())]
            )
            .is_err()
        );
        let outside = edited.replacen("[a]", "[A]", 1);
        assert!(verify(&file, &outside, false, &changes).is_err());
        let layout = "<a href=\"/x/\">x</a>\n";
        let change = [(9..12, "/y/".to_string())];
        assert_eq!(
            verify_html(layout, &apply(layout, &change), &change),
            Ok(())
        );
    }

    /// A small seeded generator, so a failure repeats.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self, n: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 33) as usize) % n
        }
    }

    #[test]
    fn verify_holds_for_random_documents() {
        let pieces = [
            "Text [a](x.md) more.\n",
            "![i](img/p.png \"t\")\n",
            "[r][ref] and [ref]\n",
            "> quote [q](\n> y.md)\n",
            "- item [l](z.md#a)\n  - [m](<w v.md>)\n",
            "<div><a href=\"h.md\">h</a></div>\n",
            "Inline <img src='s.png'> html.\n",
            "{% let n = [1]; %}\n",
            "{{ n[0] }} [b](a&amp;b.md)\n",
            "`[c](code.md)`\n",
            "```\n[d](fence.md)\n```\n",
            "| t | u |\n|---|---|\n| [e](cell.md) | v |\n",
            "Note.[^1]\n\n[^1]: [f](foot.md)\n",
            "[k]: kept.md\n[g](after-def.md) [h][k]\n",
            "[t](title.md \"two\nlines\")\n[u](next.md)\n",
            "| \\| x | [c](piped.md) |\n|---|---|\n",
        ];
        let mut rng = Rng(7);
        for _ in 0..200 {
            let mut body = String::new();
            for _ in 0..1 + rng.next(6) {
                body.push_str(pieces[rng.next(pieces.len())]);
                body.push('\n');
            }
            body.push_str("[ref]: def.md\n");
            let file = page(&body);
            let spans =
                markdown_dests(&file, false).unwrap_or_else(|e| panic!("{e:?} in {file:?}"));
            let changes: Vec<(Range<usize>, String)> = spans
                .iter()
                .enumerate()
                .map(|(i, s)| (s.range.clone(), format!("moved/n{i}.md")))
                .collect();
            let edited = apply(&file, &changes);
            assert_eq!(verify(&file, &edited, false, &changes), Ok(()), "{file:?}");
            // Any other one-byte change fails.
            let ascii: Vec<usize> = edited
                .bytes()
                .enumerate()
                .filter(|(_, b)| b.is_ascii())
                .map(|(i, _)| i)
                .collect();
            let at = ascii[rng.next(ascii.len())];
            let mut bytes = edited.clone().into_bytes();
            let swaps = b"x.[]()<>\"' \n#`";
            let mut by = swaps[rng.next(swaps.len())];
            if by == bytes[at] {
                by = b'q';
            }
            bytes[at] = by;
            let changed = String::from_utf8(bytes).unwrap();
            assert!(
                verify(&file, &changed, false, &changes).is_err(),
                "byte {at} to {:?} passed in {changed:?}",
                by as char
            );
        }
    }

    #[test]
    fn a_backslash_before_the_end_of_a_pointy_definition_line_is_no_escape() {
        let file = page("[a]: <x\\\n[b]: y.md>\n");
        let _ = markdown_dests(&file, false);
    }

    #[test]
    fn a_misplaced_link_named_by_its_url_is_never_an_autolink() {
        let file = page("[guide]: guide.md\nRead the [guide.md](guide.md) first.\n");
        // Reported is fine; dropped is not.
        if let Ok(spans) = markdown_dests(&file, false) {
            assert!(
                spans.iter().any(|s| s.kind == DestKind::Inline),
                "{spans:?}"
            );
        }
    }

    #[test]
    fn autolinks_with_entities_are_autolinks() {
        for body in [
            "<https://x.org/a&amp;b>\n",
            "Visit <https://x.org/?a=1&amp;b=2> or [l](b.md).\n",
        ] {
            let file = page(body);
            assert!(markdown_dests(&file, false).is_ok(), "{body:?}");
        }
    }

    #[test]
    fn verify_refuses_a_reversed_range_and_names_the_line_text_was_added_on() {
        let file = page("[a](b.md)\n");
        let at = file.find("b.md").unwrap();
        assert!(verify(&file, &file, false, &[(at + 4..at, String::new())]).is_err());
        let longer = format!("{file}more\n");
        assert_eq!(verify(&file, &longer, false, &[]), Err(Located { line: 5 }));
    }
}
