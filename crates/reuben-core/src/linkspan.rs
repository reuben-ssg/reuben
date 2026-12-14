//! Where each link destination is written in a file, byte for byte, so `mv` can rewrite it and nothing else.
//!
//! A page is parsed as the build parses it: front matter split off, blocks extracted, then comrak. comrak gives each
//! link's start reliably but not where its destination is, so the destination is read from the text after the link's
//! own `]`, by CommonMark's rules, and kept only when it decodes to the URL comrak gave the link. A link that can't be
//! placed that way is reported, never guessed.

// `mv` reads these from its link edits, which come in the next part of the work.
#![allow(dead_code)]

use std::ops::Range;

use comrak::nodes::NodeValue;
use comrak::{Arena, parse_document};

use crate::{blocks, frontmatter, markdown, page};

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
    Reference,
    HtmlAttr,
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

/// Every inline link and image destination in a page or template file with front matter.
pub(crate) fn markdown_dests(file: &str, math: bool) -> Result<Vec<DestSpan>, Vec<Located>> {
    let raw = frontmatter::parse_raw(file).map_err(|_| vec![Located { line: 1 }])?;
    let body = raw.body;
    // The body is a slice of the file, after the BOM and front matter.
    let body_start = body.as_ptr() as usize - file.as_ptr() as usize;
    let file_starts = line_starts(file);
    let code = page::code_ranges(body, math);
    let extracted = blocks::extract(body, raw.body_line, &code)
        .map_err(|e| vec![Located { line: e.span.line }])?;
    let text = extracted.text.as_str();
    let text_starts = line_starts(text);
    let body_starts = line_starts(body);
    // A position in the extracted text, as a byte offset in the file.
    let to_file = |offset: usize| {
        let line = line_of(&text_starts, offset);
        let column = offset - text_starts[line - 1] + 1;
        let at = extracted.map.source(line, column);
        body_start + body_starts[at.line - 1] + at.column - 1
    };
    let arena = Arena::new();
    let options = markdown::options(math);
    let root = parse_document(&arena, text, &options);
    let mut spans = Vec::new();
    let mut lost = Vec::new();
    // Each link's start as comrak gives it, which is wrong after a title of several lines in the same paragraph.
    let mut links = Vec::new();
    for node in root.descendants() {
        let ast = node.data.borrow();
        let (kind, url) = match &ast.value {
            NodeValue::Link(l) => (DestKind::Inline, l.url.clone()),
            NodeValue::Image(l) => (DestKind::Image, l.url.clone()),
            _ => continue,
        };
        let start = ast.sourcepos.start;
        match text_starts
            .get(start.line - 1)
            .map(|s| s + start.column - 1)
        {
            Some(at) if at < text.len() => links.push((at, kind, url)),
            _ => lost.push(Located {
                line: start.line + raw.body_line - 1,
            }),
        }
    }
    let mut starts: Vec<usize> = links.iter().map(|l| l.0).collect();
    starts.sort_unstable();
    let shared = |at: usize| {
        starts.binary_search(&at).is_ok_and(|i| {
            starts.get(i + 1) == Some(&at)
                || i.checked_sub(1).and_then(|p| starts.get(p)) == Some(&at)
        })
    };
    for (at, kind, url) in &links {
        let (at, kind) = (*at, *kind);
        let line = || Located {
            line: line_of(&file_starts, to_file(at)),
        };
        // Two links can't start at one place: one of them, at least, was placed wrongly.
        if shared(at) {
            lost.push(line());
            continue;
        }
        match inline_dest(text, at, kind, url) {
            Found::Dest { range, pointy } => {
                let written = &text[range.clone()];
                if written.contains('\u{E000}') || !decodes_to(written, pointy, url) {
                    lost.push(line());
                    continue;
                }
                let path = range.start..range.start + path_end(written);
                spans.push(DestSpan {
                    range: to_file(path.start)..to_file(path.end),
                    kind,
                    url: url.clone(),
                });
            }
            Found::Elsewhere => {}
            Found::Lost => lost.push(line()),
        }
    }
    spans.sort_by_key(|s| s.range.start);
    match lost.is_empty() {
        true => Ok(spans),
        false => Err(lost),
    }
}

enum Found {
    /// The destination's range in the text, and whether it was written in `<` `>`.
    Dest { range: Range<usize>, pointy: bool },
    /// Not an inline link: an autolink or a reference link, which has its destination elsewhere.
    Elsewhere,
    /// An inline link whose destination couldn't be read.
    Lost,
}

/// The destination of the link or image starting at `at` in `text`.
fn inline_dest(text: &str, at: usize, kind: DestKind, url: &str) -> Found {
    let bytes = text.as_bytes();
    let open = match kind {
        DestKind::Image if bytes.get(at) == Some(&b'!') => at + 1,
        DestKind::Image => return Found::Lost,
        _ => at,
    };
    if bytes.get(open) != Some(&b'[') {
        return match is_autolink(&text[at..], url) {
            true => Found::Elsewhere,
            false => Found::Lost,
        };
    }
    let Some(close) = closing_bracket(bytes, open) else {
        return Found::Lost;
    };
    if bytes.get(close + 1) != Some(&b'(') {
        return Found::Elsewhere;
    }
    let start = skip_space(bytes, close + 2);
    let (range, pointy, after) = match bytes.get(start) {
        Some(b'<') => {
            let mut i = start + 1;
            loop {
                match bytes.get(i) {
                    Some(b'>') => break (start + 1..i, true, i + 1),
                    Some(b'\\') => i += 2,
                    Some(b'\n' | b'\r' | b'<') | None => return Found::Elsewhere,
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
                Some(b'(') if quote == b'(' => return Found::Elsewhere,
                Some(_) => i += 1,
                None => return Found::Elsewhere,
            }
        }
        i = skip_space(bytes, i + 1);
    }
    match bytes.get(i) {
        Some(b')') => Found::Dest { range, pointy },
        _ => Found::Elsewhere,
    }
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

/// The `]` that closes the `[` at `open`, counting nested brackets and skipping escapes and code spans.
fn closing_bracket(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = open;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'\\' => i += 1,
            b'`' => {
                let run = bytes[i..].iter().take_while(|&&c| c == b'`').count();
                if let Some(end) = closing_backticks(bytes, i + run, run) {
                    i = end;
                    continue;
                }
                i += run - 1;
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

/// The offset after a run of exactly `run` backticks at or after `from`, which closes a code span.
fn closing_backticks(bytes: &[u8], from: usize, run: usize) -> Option<usize> {
    let mut i = from;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let n = bytes[i..].iter().take_while(|&&c| c == b'`').count();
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
        while matches!(bytes.get(*i), Some(b' ' | b'\t')) {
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
        assert_eq!(written(&file), Vec::<String>::new());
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

    /// comrak places the links after a title of several lines too early in their paragraph, so they are reported
    /// rather than read from the wrong place, whatever they land on.
    #[test]
    fn links_after_a_title_of_several_lines_are_reported() {
        for body in [
            "* [r](s.md \"title\n  more\")\n[t](u.md) [v](u.md)\n",
            "[r](s.md \"a\nb\")\n[t](s.md)\n",
            "[r][x] [q](s.md \"a\nb\")\n[t](s.md)\n\n[x]: y.md\n",
        ] {
            let file = page(body);
            assert!(markdown_dests(&file, false).is_err(), "{body:?}");
        }
        // After the title, on its last line, comrak has them right.
        assert_eq!(
            written(&page("[a](b.md \"t\nu\") [c](d.md)\n")),
            ["b.md", "d.md"]
        );
    }

    #[test]
    fn a_destination_holding_a_block_is_reported() {
        let file = page("ok [a](b.md)\n\n[a]({{ x }}.md)\n");
        assert_eq!(markdown_dests(&file, false), Err(vec![Located { line: 6 }]));
    }

    #[test]
    fn math_is_parsed_as_the_build_does() {
        let file = page("$[a](b.md)$ [c](d.md)\n");
        let spans = markdown_dests(&file, true).unwrap();
        let got: Vec<&str> = spans.iter().map(|s| &file[s.range.clone()]).collect();
        assert_eq!(got, ["d.md"]);
    }
}
