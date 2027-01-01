//! Page address patterns: slugs, date prefixes and `:token` expansion.

use std::num::NonZeroU32;
use std::path::Path;

use jiff::civil;
use unicode_normalization::UnicodeNormalization;

/// Lower-cases, strips accents, transliterates the letters that have no decomposition (`ß` to `ss`, `ø` to `o`,
/// `ł` to `l`, `æ` to `ae`, `œ` to `oe`, `đ` to `d`, `þ` to `th`), replaces each run of anything but ASCII letters
/// and digits with one `-`, and trims `-` from both ends.
pub(crate) fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for c in s
        .nfkd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .flat_map(char::to_lowercase)
    {
        let letters = match c {
            'ß' => "ss",
            'ø' => "o",
            'ł' => "l",
            'æ' => "ae",
            'œ' => "oe",
            'đ' => "d",
            'þ' => "th",
            _ => "",
        };
        if !letters.is_empty() || c.is_ascii_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            if letters.is_empty() {
                out.push(c);
            } else {
                out.push_str(letters);
            }
        } else {
            pending_dash = true;
        }
    }
    out
}

/// What a Markdown page takes from its file's `stem`: the date of its prefix, if it has one, and what `:filename`
/// gives, the stem without that prefix. An `index.md` is its folder's page, which no prefix dates.
pub(crate) fn page_stem(stem: &str) -> (Option<civil::Date>, &str) {
    if stem == "index" {
        return (None, stem);
    }
    match date_prefix(stem) {
        Some((date, rest)) => (Some(date), rest),
        None => (None, stem),
    }
}

/// Splits a leading `YYYY-MM-DD-` off a file stem when it is a real date followed by more text.
pub(crate) fn date_prefix(stem: &str) -> Option<(civil::Date, &str)> {
    let head = stem.get(..11)?;
    let b = head.as_bytes();
    let shape = b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
        && b[10] == b'-';
    if !shape {
        return None;
    }
    let date = head[..10].parse::<civil::Date>().ok()?;
    let rest = &stem[11..];
    (!rest.is_empty()).then_some((date, rest))
}

/// A front matter `date` read the one way every consumer reads it: an RFC 3339 timestamp in its written offset,
/// then a civil datetime, then a civil date.
pub(crate) enum ParsedDate {
    Timestamp(jiff::Zoned),
    DateTime(civil::DateTime),
    Date(civil::Date),
}

impl ParsedDate {
    pub(crate) fn parse(s: &str) -> Option<ParsedDate> {
        if let Ok(ts) = s.parse::<jiff::Timestamp>() {
            // `Z` is UTC; any other offset is the one the author wrote.
            let offset = jiff::fmt::temporal::Pieces::parse(s)
                .ok()
                .and_then(|p| p.to_numeric_offset())
                .unwrap_or(jiff::tz::Offset::UTC);
            return Some(ParsedDate::Timestamp(
                ts.to_zoned(jiff::tz::TimeZone::fixed(offset)),
            ));
        }
        if let Ok(dt) = s.parse::<civil::DateTime>() {
            return Some(ParsedDate::DateTime(dt));
        }
        s.parse::<civil::Date>().ok().map(ParsedDate::Date)
    }

    pub(crate) fn format(&self, fmt: &str) -> Result<String, jiff::Error> {
        match self {
            ParsedDate::Timestamp(z) => jiff::fmt::strtime::format(fmt, z),
            ParsedDate::DateTime(dt) => jiff::fmt::strtime::format(fmt, *dt),
            ParsedDate::Date(d) => jiff::fmt::strtime::format(fmt, *d),
        }
    }

    pub(crate) fn date(&self) -> civil::Date {
        match self {
            ParsedDate::Timestamp(z) => z.date(),
            ParsedDate::DateTime(dt) => dt.date(),
            ParsedDate::Date(d) => *d,
        }
    }
}

/// The calendar date a front matter `date` was written with.
pub(crate) fn civil_date(s: &str) -> Option<civil::Date> {
    ParsedDate::parse(s).map(|d| d.date())
}

/// A slug names one segment of an address, so it can't be empty, hold a `/`, or be `.` or `..`.
pub(crate) fn check_slug(slug: &str) -> Result<(), String> {
    if slug.is_empty() {
        Err("`slug` can't be empty".to_string())
    } else if slug.contains('/') {
        Err(format!("`slug` \"{slug}\" can't contain `/`"))
    } else if let Some(c) = slug.chars().find(|c| matches!(c, '?' | '#' | '\\' | '\0')) {
        Err(format!(
            "`slug` \"{slug}\" can't contain `{}`",
            c.escape_default()
        ))
    } else if slug == "." || slug == ".." {
        Err(format!("`slug` can't be `{slug}`"))
    } else {
        Ok(())
    }
}

/// The checks every address passes, both as written and once its tokens are filled in.
fn check_address(s: &str) -> Result<(), String> {
    if let Some(c) = s.chars().find(|c| matches!(c, '?' | '#' | '\\' | '\0')) {
        return Err(format!(
            "address `{}` can't contain `{}`",
            s.escape_default(),
            c.escape_default()
        ));
    }
    if s.split('/').any(|seg| seg == "." || seg == "..") {
        return Err(format!("address `{s}` can't contain a `.` or `..` segment"));
    }
    if s.rsplit('/').next() == Some(".html") {
        return Err(format!("address `{s}` names no file before `.html`"));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    Year,
    Month,
    Day,
    Slug,
    Filename,
    Title,
    Section,
    Path,
    Categories,
    /// A page's number among the pages a file is split into, which only `paginate.address` can hold.
    Number,
}

impl Token {
    fn from_name(name: &str) -> Option<Token> {
        Some(match name {
            "year" => Token::Year,
            "month" => Token::Month,
            "day" => Token::Day,
            "slug" => Token::Slug,
            "filename" => Token::Filename,
            "title" => Token::Title,
            "section" => Token::Section,
            "path" => Token::Path,
            "categories" => Token::Categories,
            "number" => Token::Number,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Token::Year => "year",
            Token::Month => "month",
            Token::Day => "day",
            Token::Slug => "slug",
            Token::Filename => "filename",
            Token::Title => "title",
            Token::Section => "section",
            Token::Path => "path",
            Token::Categories => "categories",
            Token::Number => "number",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Literal(String),
    Token(Token),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pattern {
    parts: Vec<Part>,
}

/// What a pattern can read from a page.
pub(crate) struct Facts<'a> {
    pub slug: &'a str,
    pub filename: &'a str,
    pub title: &'a str,
    pub date: Option<&'a str>,
    /// The page's folder relative to `content/`.
    pub rel_dir: &'a Path,
    pub categories: Option<Categories<'a>>,
    /// The page's number, for a page of a file split into numbered pages.
    pub number: Option<NonZeroU32>,
}

/// A page's `categories` field, as `:categories` reads it.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Categories<'a> {
    /// With no `categories` taxonomy declared: each text entry slugified, or the one text.
    Field(&'a serde_json::Value),
    /// With one declared: the taxonomy's slugs, `slugs` table included, each once.
    Taxonomy(
        &'a serde_json::Value,
        &'a std::collections::BTreeMap<String, String>,
    ),
}

impl Pattern {
    /// Parses a pattern, which can't hold `:number`: only the pattern for numbered pages has a number to give it.
    pub(crate) fn parse(s: &str) -> Result<Pattern, String> {
        let pattern = Pattern::parse_paged(s)?;
        if pattern.uses_number() {
            return Err(format!(
                "address `{s}` uses `:number`, which only `paginate.address` can hold"
            ));
        }
        Ok(pattern)
    }

    /// Parses the pattern for a file's numbered pages, which may hold `:number`.
    pub(crate) fn parse_paged(s: &str) -> Result<Pattern, String> {
        if !s.starts_with('/') {
            return Err(format!("address `{s}` must start with `/`"));
        }
        check_address(s)?;
        let mut parts = Vec::new();
        let mut literal = String::new();
        let mut rest = s;
        while let Some(c) = rest.chars().next() {
            let after = &rest[c.len_utf8()..];
            let starts_token = c == ':' && after.starts_with(|n: char| n.is_ascii_lowercase());
            if starts_token {
                let len = after
                    .find(|n: char| !n.is_ascii_lowercase())
                    .unwrap_or(after.len());
                let name = &after[..len];
                let token = Token::from_name(name)
                    .ok_or_else(|| format!("address `{s}` has an unknown token `:{name}`"))?;
                if !literal.is_empty() {
                    parts.push(Part::Literal(std::mem::take(&mut literal)));
                }
                parts.push(Part::Token(token));
                rest = &after[len..];
            } else {
                literal.push(c);
                rest = after;
            }
        }
        if !literal.is_empty() {
            parts.push(Part::Literal(literal));
        }
        Ok(Pattern { parts })
    }

    // `expand` reports a missing date itself, so nothing outside the tests asks yet.
    #[allow(dead_code)]
    pub(crate) fn needs_date(&self) -> bool {
        self.parts
            .iter()
            .any(|p| matches!(p, Part::Token(Token::Year | Token::Month | Token::Day)))
    }

    /// Whether the pattern reads a value that can differ between the items of a `generate` source: the slug, the
    /// title or the date.
    pub(crate) fn reads_item(&self) -> bool {
        self.parts.iter().any(|p| {
            matches!(
                p,
                Part::Token(Token::Slug | Token::Title | Token::Year | Token::Month | Token::Day)
            )
        })
    }

    pub(crate) fn uses_categories(&self) -> bool {
        self.parts
            .iter()
            .any(|p| matches!(p, Part::Token(Token::Categories)))
    }

    pub(crate) fn uses_number(&self) -> bool {
        self.parts
            .iter()
            .any(|p| matches!(p, Part::Token(Token::Number)))
    }

    /// Whether the pattern is one exact address, with no `:token`.
    pub(crate) fn is_exact(&self) -> bool {
        self.parts.iter().all(|p| matches!(p, Part::Literal(_)))
    }

    /// The pattern as written with the tokens a `generate` file's own place gives replaced by their values in
    /// `facts`: `:path`, `:section` and `:filename` always, `:title` when `title` (the file's title stands for every
    /// item's) and `:year`, `:month` and `:day` when `date`. The rest stay tokens. A value may itself read as a token
    /// or splice with the text around it into one, so only expanding the result shows whether it gives what the
    /// pattern gave.
    pub(crate) fn frozen(&self, facts: &Facts, title: bool, date: bool) -> Result<String, String> {
        let mut out = String::new();
        for part in &self.parts {
            match part {
                Part::Literal(l) => out.push_str(l),
                Part::Token(t) => {
                    let fixed = match t {
                        Token::Path | Token::Section | Token::Filename => true,
                        Token::Title => title,
                        Token::Year | Token::Month | Token::Day => date,
                        Token::Slug | Token::Categories | Token::Number => false,
                    };
                    match fixed {
                        true => out.push_str(&expand_token(*t, facts)?),
                        false => {
                            out.push(':');
                            out.push_str(t.name());
                        }
                    }
                }
            }
        }
        let mut collapsed = String::with_capacity(out.len());
        for c in out.chars() {
            if c == '/' && collapsed.ends_with('/') {
                continue;
            }
            collapsed.push(c);
        }
        Ok(collapsed)
    }

    pub(crate) fn expand(&self, facts: &Facts) -> Result<String, String> {
        let mut out = String::new();
        for part in &self.parts {
            match part {
                Part::Literal(l) => out.push_str(l),
                Part::Token(t) => out.push_str(&expand_token(*t, facts)?),
            }
        }
        let mut collapsed = String::with_capacity(out.len());
        for c in out.chars() {
            if c == '/' && collapsed.ends_with('/') {
                continue;
            }
            collapsed.push(c);
        }
        // A token's value can bring in what the pattern as written couldn't hold.
        check_address(&collapsed)?;
        Ok(collapsed)
    }
}

/// Why a date token can't be read, for a page without a `date`.
pub(crate) const NO_DATE: &str = "the address uses a date token but the page has no `date`";

fn expand_token(token: Token, facts: &Facts) -> Result<String, String> {
    Ok(match token {
        Token::Year | Token::Month | Token::Day => {
            let raw = facts.date.ok_or(NO_DATE)?;
            let d =
                civil_date(raw).ok_or_else(|| format!("can't read `date` \"{raw}\" as a date"))?;
            match token {
                Token::Year => format!("{:04}", d.year()),
                Token::Month => format!("{:02}", d.month()),
                _ => format!("{:02}", d.day()),
            }
        }
        Token::Slug => facts.slug.to_string(),
        Token::Filename => facts.filename.to_string(),
        Token::Title => {
            let s = slugify(facts.title);
            if s.is_empty() {
                return Err(format!(
                    "the title \"{}\" slugifies to nothing, so `:title` has no value",
                    facts.title
                ));
            }
            s
        }
        Token::Section => facts
            .rel_dir
            .components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .unwrap_or_default(),
        Token::Path => facts
            .rel_dir
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/"),
        Token::Categories => match facts.categories {
            Some(Categories::Taxonomy(value, slugs)) => {
                crate::taxonomy::category_path(value, slugs)
            }
            Some(Categories::Field(serde_json::Value::String(s))) => slugify(s),
            Some(Categories::Field(serde_json::Value::Array(items))) => items
                .iter()
                .filter_map(|v| v.as_str())
                .map(slugify)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("/"),
            _ => String::new(),
        },
        Token::Number => facts
            .number
            .ok_or("the address uses `:number` but the page has no number")?
            .to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn d(y: i16, m: i8, day: i8) -> civil::Date {
        civil::date(y, m, day)
    }

    #[test]
    fn a_frozen_pattern_fills_in_the_files_own_values() {
        let facts = |rel_dir: &'static str| Facts {
            slug: "alice",
            filename: "member",
            title: "The Crew",
            date: Some("2024-05-01"),
            rel_dir: Path::new(rel_dir),
            categories: None,
            number: None,
        };
        let frozen = |p: &str, title: bool, date: bool| {
            Pattern::parse(p)
                .unwrap()
                .frozen(&facts("team/sub"), title, date)
                .unwrap()
        };
        assert_eq!(frozen("/:path/:slug/", true, true), "/team/sub/:slug/");
        assert_eq!(
            frozen("/:section/:filename/:slug", true, true),
            "/team/member/:slug"
        );
        assert_eq!(
            frozen("/:year/:month/:day/:title/:slug/", true, true),
            "/2024/05/01/the-crew/:slug/"
        );
        assert_eq!(
            frozen("/:year/:title/:slug/", false, false),
            "/:year/:title/:slug/"
        );
        // An empty folder leaves no doubled `/`.
        let root = Pattern::parse("/:path/:slug/")
            .unwrap()
            .frozen(&facts(""), true, true);
        assert_eq!(root.unwrap(), "/:slug/");
        // A value can read as a token once written in, which only parsing the result shows.
        let colon = Pattern::parse("/:path/:slug/")
            .unwrap()
            .frozen(&facts("a:b"), true, true);
        assert_eq!(colon.as_deref(), Ok("/a:b/:slug/"));
        assert!(Pattern::parse("/a:b/:slug/").is_err());
    }

    #[test]
    fn slugify_follows_the_frozen_rule() {
        assert_eq!(slugify("Héllo, Wörld!"), "hello-world");
        assert_eq!(slugify("  --A__b--  "), "a-b");
        assert_eq!(slugify("ﬁve"), "five");
        assert_eq!(slugify("日本"), "");
    }

    #[test]
    fn slugify_collapses_hyphens() {
        assert_eq!(slugify("a - b"), "a-b");
        assert_eq!(slugify("a--b"), "a-b");
        assert_eq!(slugify("Rust - A Guide"), "rust-a-guide");
        assert_eq!(slugify("Rust — A Guide"), "rust-a-guide");
    }

    #[test]
    fn slugify_transliterates() {
        for (input, want) in [
            ("Straße", "strasse"),
            ("Øre", "ore"),
            ("Łódź", "lodz"),
            ("Æsir", "aesir"),
            ("Œuvre", "oeuvre"),
            ("Đorđe", "dorde"),
            ("Þór", "thor"),
            ("ẞ", "ss"),
        ] {
            assert_eq!(slugify(input), want, "{input}");
        }
    }

    #[test]
    fn odd_categories_are_dropped_or_absent() {
        let dir = Path::new("");
        let mixed = json!(["Web", 3, null, "Rust"]);
        assert_eq!(
            expand("/:categories/", &facts(dir, Some(&mixed))),
            "/web/rust/"
        );
        let number = json!(7);
        assert_eq!(
            expand("/:categories/:slug/", &facts(dir, Some(&number))),
            "/hello/"
        );
    }

    #[test]
    fn only_real_dates_at_the_start_are_prefixes() {
        assert_eq!(
            date_prefix("2024-05-01-hello"),
            Some((d(2024, 5, 1), "hello"))
        );
        for s in [
            "2024-13-01-x",
            "2024-02-30-x",
            "2024-05-01x",
            "2024-05-01",
            "x-2024-05-01-y",
        ] {
            assert_eq!(date_prefix(s), None, "{s}");
        }
    }

    #[test]
    fn date_parts_keep_the_written_offset() {
        assert_eq!(civil_date("2024-05-01T23:30:00-02:00"), Some(d(2024, 5, 1)));
        assert_eq!(civil_date("2024-05-01 10:00"), Some(d(2024, 5, 1)));
        assert_eq!(civil_date("2024-05-01"), Some(d(2024, 5, 1)));
        assert_eq!(civil_date("May 1"), None);
    }

    fn facts<'a>(rel_dir: &'a Path, categories: Option<&'a serde_json::Value>) -> Facts<'a> {
        Facts {
            slug: "hello",
            filename: "hello-file",
            title: "Hello World",
            date: Some("2024-05-01"),
            rel_dir,
            categories: categories.map(Categories::Field),
            number: None,
        }
    }

    fn expand(p: &str, f: &Facts) -> String {
        Pattern::parse(p).unwrap().expand(f).unwrap()
    }

    #[test]
    fn patterns_expand_every_token() {
        let cats = json!(["Rust Lang", "web"]);
        let dir = Path::new("guides/install");
        let f = facts(dir, Some(&cats));
        assert_eq!(
            expand("/:year/:month/:day/:slug/", &f),
            "/2024/05/01/hello/"
        );
        assert_eq!(expand("/:title.html", &f), "/hello-world.html");
        assert_eq!(expand("/:filename", &f), "/hello-file");
        assert_eq!(expand("/:section/:path/", &f), "/guides/guides/install/");
        assert_eq!(expand("/:categories/:slug/", &f), "/rust-lang/web/hello/");
    }

    #[test]
    fn empty_tokens_collapse() {
        let dir = Path::new("");
        let f = facts(dir, None);
        assert_eq!(expand("/:categories/:section/:slug/", &f), "/hello/");
        let one = json!("News");
        let f = facts(dir, Some(&one));
        assert_eq!(expand("/:categories/:slug/", &f), "/news/hello/");
    }

    #[test]
    fn pattern_errors_name_the_problem() {
        let e = Pattern::parse("/blog/:yaer/").unwrap_err();
        assert!(e.contains("`:yaer`"), "{e}");
        for bad in ["blog/", "/a/../b/", "/a?b", "/a#b"] {
            assert!(Pattern::parse(bad).is_err(), "{bad}");
        }
        assert!(Pattern::parse("/a:1/").is_ok());
        assert!(Pattern::parse("/:year/").unwrap().needs_date());
        assert!(!Pattern::parse("/:slug/").unwrap().needs_date());
    }

    #[test]
    fn a_page_stem_loses_its_date_prefix_unless_it_is_an_index() {
        let (date, filename) = page_stem("2024-01-02-list");
        assert_eq!(date.map(|d| d.to_string()).as_deref(), Some("2024-01-02"));
        assert_eq!(filename, "list");
        assert_eq!(page_stem("index"), (None, "index"));
        assert_eq!(page_stem("archive"), (None, "archive"));
    }

    #[test]
    fn only_the_paged_pattern_holds_number() {
        let e = Pattern::parse("/blog/:number/").unwrap_err();
        assert!(e.contains("only `paginate.address`"), "{e}");
        let paged = Pattern::parse_paged("/blog/page/:number/").unwrap();
        assert!(paged.uses_number());
        assert!(!Pattern::parse_paged("/blog/").unwrap().uses_number());
        let dir = Path::new("");
        let mut f = facts(dir, None);
        let e = paged.expand(&f).unwrap_err();
        assert!(e.contains("`:number`"), "{e}");
        f.number = NonZeroU32::new(3);
        assert_eq!(paged.expand(&f).unwrap(), "/blog/page/3/");
    }

    #[test]
    fn exact_patterns_have_no_tokens() {
        assert!(Pattern::parse("/a/b.html").unwrap().is_exact());
        assert!(Pattern::parse("/a:1/").unwrap().is_exact());
        assert!(!Pattern::parse("/a/:slug/").unwrap().is_exact());
    }

    #[test]
    fn expand_errors_name_the_problem() {
        let dir = Path::new("");
        let mut f = facts(dir, None);
        f.date = None;
        let e = Pattern::parse("/:year/").unwrap().expand(&f).unwrap_err();
        assert!(e.contains("date"), "{e}");
        f.date = Some("May 1");
        let e = Pattern::parse("/:year/").unwrap().expand(&f).unwrap_err();
        assert!(e.contains("can't read"), "{e}");
        f.title = "日本";
        let e = Pattern::parse("/:title/").unwrap().expand(&f).unwrap_err();
        assert!(e.contains("slugifies to nothing"), "{e}");
    }

    #[test]
    fn expanded_addresses_are_checked_again() {
        let dir = Path::new("");
        let mut f = facts(dir, None);
        for slug in ["a?b", "a#b", "a\\b", "a\0b", "..", "."] {
            f.slug = slug;
            let e = Pattern::parse("/p/:slug/").unwrap().expand(&f).unwrap_err();
            assert!(e.contains("address"), "{slug}: {e}");
        }
        let e = Pattern::parse("/:categories.html")
            .unwrap()
            .expand(&f)
            .unwrap_err();
        assert!(e.contains(".html"), "{e}");
        assert!(Pattern::parse("/a/.html").is_err());
    }

    #[test]
    fn slugs_must_name_one_segment() {
        for bad in ["", "a/b", ".", "..", "a\\b", "a?b", "a#b", "a\0b"] {
            assert!(check_slug(bad).is_err(), "{bad:?}");
        }
        assert!(check_slug("a b").is_ok());
    }
}
