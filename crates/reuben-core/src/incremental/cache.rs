//! The session on disk, in one file, `<cache>/state`: the magic `REUBENC1`, every cached page's HTML back to back,
//! a JSON header, the header's length as a little-endian `u64`, then an xxh3-64 of everything before it, also a
//! little-endian `u64`.
//!
//! The HTML sits outside the JSON so it is written as it is, without escaping. A save writes a temporary file beside
//! `state` and renames it over, so a reader sees a whole old file or a whole new one. Reading is all or nothing:
//! anything wrong with the file gives `None`, and the session starts empty.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use xxhash_rust::xxh3::{Xxh3Default, xxh3_64};

use super::changes::Prints;
use super::snapshot::Snapshot;
use super::{PageNode, State};
use crate::output::OutputIndex;
use crate::site::{Kept, PageKey, Rendered};

const MAGIC: &[u8; 8] = b"REUBENC1";
const FORMAT: u32 = 8;
const STATE: &str = "state";
/// The header's length and the checksum.
const TRAILER: usize = 16;

/// What a cache was saved from. A session warms from a cache only when everything but `config` matches its own run;
/// a config change is caught by the first rebuild, which compares the snapshot with the new load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Header {
    pub format: u32,
    pub version: String,
    /// The site root as the session was given it, since every path in the cache is under it as given.
    pub root: PathBuf,
    /// The environments, in the order they were given.
    pub envs: Vec<String>,
    pub drafts: bool,
    pub config: u64,
}

impl Header {
    pub fn new(root: &Path, envs: Vec<String>, drafts: bool, config: u64) -> Self {
        Self {
            format: FORMAT,
            version: env!("CARGO_PKG_VERSION").to_string(),
            root: root.to_path_buf(),
            envs,
            drafts,
            config,
        }
    }
}

/// The JSON header as written, borrowing from the session.
#[derive(Serialize)]
struct ContentsRef<'a> {
    header: &'a Header,
    snapshot: &'a Snapshot,
    prints: &'a Prints,
    outputs: &'a Option<OutputIndex>,
    pages: Vec<PageRef<'a>>,
}

#[derive(Serialize)]
struct PageRef<'a> {
    key: &'a PageKey,
    node: Cow<'a, PageNode>,
    /// Where the page's HTML is in the HTML section: its offset and length.
    html: Option<(u64, u64)>,
    rendered: Option<&'a Rendered>,
}

/// The JSON header as read.
#[derive(Deserialize)]
struct Contents {
    header: Header,
    snapshot: Snapshot,
    prints: Prints,
    outputs: Option<OutputIndex>,
    pages: Vec<CachedPage>,
}

#[derive(Deserialize)]
struct CachedPage {
    key: PageKey,
    node: PageNode,
    html: Option<(u64, u64)>,
    rendered: Option<Rendered>,
}

/// A cache read back.
pub(super) struct Loaded {
    pub header: Header,
    pub state: State,
    pub prints: Prints,
}

/// Writes `state` and `prints` to `cache`, replacing what was there. `staged` has the HTML of the pages whose results
/// keep none, by page; one whose HTML is `None` is saved with no result, to render again.
pub(super) fn write(
    cache: &Path,
    header: &Header,
    state: &State,
    staged: &HashMap<&PageKey, Option<String>>,
    prints: &Prints,
) -> io::Result<()> {
    fs::create_dir_all(cache)?;
    remove_stale_temps(cache);
    let (tmp, file) = temp_file(cache)?;
    let written = write_to(file, header, state, staged, prints)
        .and_then(|()| fs::rename(&tmp, cache.join(STATE)));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// How old another process's temporary file must be before a save deletes it. A save takes well under this, so an
/// older one was left by a save that never finished, such as one `serve` was stopped in with Ctrl-C.
const STALE_TEMP: Duration = Duration::from_secs(60);

/// Deletes the temporary files in `cache` that other processes left more than [`STALE_TEMP`] ago. What can't be read
/// or deleted is left alone.
fn remove_stale_temps(cache: &Path) {
    let Ok(entries) = fs::read_dir(cache) else {
        return;
    };
    let temp = format!("{STATE}.tmp-");
    let ours = format!("{temp}{}-", std::process::id());
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with(&temp) || name.starts_with(&ours) {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|m| now.duration_since(m).is_ok_and(|age| age > STALE_TEMP));
        if stale {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// A new temporary file in `cache`. Two saves in one process can read the same time, so a name already taken is
/// tried again with the next one.
fn temp_file(cache: &Path) -> io::Result<(PathBuf, File)> {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut last = None;
    for n in nanos..nanos + 64 {
        let path = cache.join(format!("{STATE}.tmp-{pid}-{n}"));
        match File::options().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("no free temporary name")))
}

/// Writes the whole file. It isn't synced to disk: a file a crash leaves half written fails its checksum, and the
/// session then starts empty, which is always correct.
fn write_to(
    file: File,
    header: &Header,
    state: &State,
    staged: &HashMap<&PageKey, Option<String>>,
    prints: &Prints,
) -> io::Result<()> {
    let mut out = Hashing {
        inner: BufWriter::new(file),
        hasher: Xxh3Default::new(),
        written: 0,
    };
    out.write_all(MAGIC)?;
    let mut keys: Vec<&PageKey> = state.nodes.keys().collect();
    keys.sort();
    let mut pages = Vec::with_capacity(keys.len());
    let mut offset = 0;
    for key in keys {
        let mut node = Cow::Borrowed(&state.nodes[key]);
        let mut rendered = state.results.get(key);
        let text = match staged.get(key) {
            Some(Some(html)) => rendered.map(|_| html.as_str()),
            Some(None) => {
                node.to_mut().failed = true;
                rendered = None;
                None
            }
            None => rendered.map(|r| &*r.html),
        };
        let html = match text {
            Some(text) => {
                out.write_all(text.as_bytes())?;
                let len = text.len() as u64;
                offset += len;
                Some((offset - len, len))
            }
            None => None,
        };
        pages.push(PageRef {
            key,
            node,
            html,
            rendered,
        });
    }
    let contents = ContentsRef {
        header,
        snapshot: &state.snapshot,
        prints,
        outputs: &state.outputs,
        pages,
    };
    let start = out.written;
    serde_json::to_writer(&mut out, &contents).map_err(io::Error::other)?;
    let len = out.written - start;
    out.write_all(&len.to_le_bytes())?;
    let sum = out.hasher.digest();
    let mut inner = out.inner;
    inner.write_all(&sum.to_le_bytes())?;
    inner.flush()
}

/// A writer that hashes and counts what passes through it.
struct Hashing<W> {
    inner: W,
    hasher: Xxh3Default,
    written: u64,
}

impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// The cache in `cache`, or `None` when it is missing or anything about it is wrong.
pub(super) fn read(cache: &Path) -> Option<Loaded> {
    parse(&fs::read(cache.join(STATE)).ok()?)
}

fn parse(bytes: &[u8]) -> Option<Loaded> {
    if bytes.len() < MAGIC.len() + TRAILER || !bytes.starts_with(MAGIC) {
        return None;
    }
    let sum_at = bytes.len() - 8;
    let sum = u64::from_le_bytes(bytes[sum_at..].try_into().ok()?);
    if xxh3_64(&bytes[..sum_at]) != sum {
        return None;
    }
    let len_at = sum_at - 8;
    let len = u64::from_le_bytes(bytes[len_at..sum_at].try_into().ok()?);
    let json_at = len_at.checked_sub(usize::try_from(len).ok()?)?;
    if json_at < MAGIC.len() {
        return None;
    }
    let contents: Contents = serde_json::from_slice(&bytes[json_at..len_at]).ok()?;
    let html = &bytes[MAGIC.len()..json_at];
    let mut nodes = HashMap::with_capacity(contents.pages.len());
    let mut results = HashMap::with_capacity(contents.pages.len());
    for page in contents.pages {
        match (page.rendered, page.html) {
            (Some(mut rendered), Some((offset, len))) => {
                let start = usize::try_from(offset).ok()?;
                let end = start.checked_add(usize::try_from(len).ok()?)?;
                rendered.html = std::str::from_utf8(html.get(start..end)?).ok()?.into();
                results.insert(page.key.clone(), rendered);
            }
            (None, None) => {}
            _ => return None,
        }
        nodes.insert(page.key, page.node);
    }
    Some(Loaded {
        header: contents.header,
        state: State {
            snapshot: contents.snapshot,
            nodes,
            results,
            outputs: contents.outputs,
            staged: HashMap::new(),
            kept: Kept::default(),
            load: None,
        },
        prints: contents.prints,
    })
}

/// A map as a list of its pairs, for one whose keys aren't strings, which JSON objects need.
pub(crate) mod pairs {
    use std::collections::BTreeMap;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer, K: Serialize, V: Serialize>(
        map: &BTreeMap<K, V>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        s.collect_seq(map)
    }

    pub fn deserialize<
        'de,
        D: Deserializer<'de>,
        K: Deserialize<'de> + Ord,
        V: Deserialize<'de>,
    >(
        d: D,
    ) -> Result<BTreeMap<K, V>, D::Error> {
        Ok(Vec::<(K, V)>::deserialize(d)?.into_iter().collect())
    }
}

/// A rule by the name `a11y.disable` takes, so the cache doesn't depend on the order of the rule enum.
pub(crate) mod rule_name {
    use reuben_a11y::Rule;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(rule: &Rule, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(rule.id())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Rule, D::Error> {
        let name = String::deserialize(d)?;
        Rule::from_id(&name).ok_or_else(|| D::Error::custom(format!("unknown rule `{name}`")))
    }
}

/// A page's local links. Their type is `reuben-a11y`'s, which doesn't depend on serde.
pub(crate) mod local_links {
    use reuben_a11y::{LinkKind, LocalLink};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    enum Kind {
        Anchor,
        Resource,
    }

    #[derive(Serialize)]
    struct LinkRef<'a> {
        href: &'a str,
        line: usize,
        kind: Kind,
    }

    #[derive(Deserialize)]
    struct Link {
        href: String,
        line: usize,
        kind: Kind,
    }

    pub fn serialize<S: Serializer>(links: &[LocalLink], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(links.iter().map(|l| LinkRef {
            href: &l.href,
            line: l.line,
            kind: match l.kind {
                LinkKind::Anchor => Kind::Anchor,
                LinkKind::Resource => Kind::Resource,
            },
        }))
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: From<Vec<LocalLink>>>(
        d: D,
    ) -> Result<T, D::Error> {
        let links = Vec::<Link>::deserialize(d)?;
        let links: Vec<LocalLink> = links
            .into_iter()
            .map(|l| LocalLink {
                href: l.href,
                line: l.line,
                kind: match l.kind {
                    Kind::Anchor => LinkKind::Anchor,
                    Kind::Resource => LinkKind::Resource,
                },
            })
            .collect();
        Ok(links.into())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::num::NonZeroU32;

    use crate::site::{InstanceId, PageKey};

    /// Keys as a cache saved before numbered pages of an item had keys holds them: a file's own page, an item and
    /// a numbered page, as pairs with a value.
    const PREV_KEYS: &str = r#"[[{"source":"content/about.md","instance":null},0],[{"source":"content/team/member.md","instance":{"Item":"alice"}},1],[{"source":"content/blog/index.md","instance":{"Page":2}},2]]"#;

    #[derive(serde::Serialize, serde::Deserialize)]
    struct Keyed(#[serde(with = "super::pairs")] BTreeMap<PageKey, u32>);

    fn prev_keys() -> BTreeMap<PageKey, u32> {
        BTreeMap::from([
            (PageKey::new("content/about.md"), 0),
            (
                PageKey {
                    source: "content/team/member.md".into(),
                    instance: Some(InstanceId::Item("alice".into())),
                },
                1,
            ),
            (
                PageKey {
                    source: "content/blog/index.md".into(),
                    instance: Some(InstanceId::Page(NonZeroU32::new(2).unwrap())),
                },
                2,
            ),
        ])
    }

    /// A cache from before still parses, and keys of the kinds it had are written as they were, so a site with no
    /// numbered pages of an item saves the cache it did.
    #[test]
    fn keys_saved_before_numbered_item_pages_parse_and_are_written_alike() {
        let Keyed(read) = serde_json::from_str(PREV_KEYS).unwrap();
        assert_eq!(read, prev_keys());
        let mut written: Vec<(PageKey, u32)> = prev_keys().into_iter().collect();
        written.sort_by_key(|(_, v)| *v);
        assert_eq!(serde_json::to_string(&written).unwrap(), PREV_KEYS);
    }

    /// A numbered page of an item is written as its slug and number, and read back to the same key.
    #[test]
    fn a_numbered_page_of_an_item_is_saved_and_read_back() {
        let mut keys = prev_keys();
        let key = PageKey {
            source: "content/tags/term.md".into(),
            instance: Some(InstanceId::ItemPage(
                "rust".into(),
                NonZeroU32::new(2).unwrap(),
            )),
        };
        keys.insert(key.clone(), 3);
        keys.insert(
            PageKey {
                source: "content/tags/term.md".into(),
                instance: Some(InstanceId::Item("rust".into())),
            },
            4,
        );
        let json = serde_json::to_string(&Keyed(keys.clone())).unwrap();
        assert!(
            json.contains(
                r#"{"source":"content/tags/term.md","instance":{"ItemPage":["rust",2]}}"#
            ),
            "{json}"
        );
        let Keyed(read) = serde_json::from_str(&json).unwrap();
        assert_eq!(read, keys);
        assert_eq!(read.get(&key), Some(&3));
    }
}
