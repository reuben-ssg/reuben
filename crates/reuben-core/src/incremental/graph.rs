//! The dependency graph's data: what each page read, in a form a later step can write to disk.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The collection-item fields a page's code can read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fields {
    /// Only these names.
    Names(BTreeSet<String>),
    /// Any field: the code reads one it can't name, or uses a whole item.
    Any,
}

impl Fields {
    /// Whether a change to any of `changed` can reach code that reads these fields.
    pub fn touches<'a>(&self, mut changed: impl Iterator<Item = &'a String>) -> bool {
        match self {
            Fields::Any => changed.next().is_some(),
            Fields::Names(names) => changed.any(|c| names.contains(c)),
        }
    }
}

/// The top-level `data` keys a page's code can read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DataReads {
    Keys(BTreeSet<String>),
    /// Any key: the code indexes `data` with a key it can't name, or uses `data` whole.
    Any,
}

impl DataReads {
    pub fn touches<'a>(&self, mut changed: impl Iterator<Item = &'a String>) -> bool {
        match self {
            DataReads::Any => changed.next().is_some(),
            DataReads::Keys(keys) => changed.any(|c| keys.contains(c)),
        }
    }
}

/// What the value a property is read from holds, as far as the analysis can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Receiver {
    /// The page's own `page` map.
    Page,
    /// A collection item: another page's map, reached from `collections`.
    Item,
    /// `data` or a value inside it.
    Data,
    Unknown,
}

/// Where in a file a property is read: the file and the 1-based line and column of the property name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ReadSite {
    pub file: PathBuf,
    pub line: usize,
    pub column: usize,
}

/// One property read: the name read and what it's read from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct FieldRead {
    pub name: String,
    pub receiver: Receiver,
    /// For a `Receiver::Data` read below `data.<top>`, the `<top>`. `None` for a read of `data.<top>` itself.
    pub data_file: Option<String>,
    /// The site assigns, or mutates in place, this field (`x.name = …`, `x.name op= …` or `x.name.y = …`) rather
    /// than only reading it.
    pub write: bool,
}

/// What the static analysis found in all the code one page runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reads {
    /// Some code names `collections`, so the page depends on each collection's members and their order.
    pub collections: bool,
    /// Some code names `taxonomies`, so the page depends on every term and the items of its pages.
    pub taxonomies: bool,
    /// The item fields it can read. Only matters when `collections` is set.
    pub fields: Fields,
    /// It depends on which fields an item has (`len`, `keys`), not only on their values.
    pub presence: bool,
    pub data: DataReads,
    /// Some code names `item_key`, so a generated page depends on its item's key as well as on its item: an array
    /// item's key is its index, which an insert before it shifts.
    pub item_key: bool,
    /// Some code of one of a paginated file's pages may read `pager.total`: it names `total` on `pager`, or uses
    /// `pager` in a way that can show every field, such as printing it whole or passing it on. The total changes on
    /// every page of a list when an item comes or goes, so only a page that may show it renders again for that alone.
    /// The analysis looks for it only in a paginated file's code; a page whose code couldn't be analysed has it set,
    /// paginated or not.
    pub pager_total: bool,
    /// The property read at each site whose position is known. A read the analysis saw with two different
    /// receivers or data files is `Unknown`, and so is one the code expects may be missing: on the left of a `??`,
    /// followed by `?.` or `?[`, or of a name the same file tests for with `"name" in x` or `x.contains("name")` on
    /// the same receiver (for `data`, only on `data` itself or `data.<top>`).
    ///
    /// Never saved: only the `missing-field` scan reads it, and that analyses the code itself. JSON can't key a map
    /// by a struct, so saving it would fail.
    #[serde(skip)]
    pub receivers: BTreeMap<ReadSite, FieldRead>,
}

impl Reads {
    /// What a page whose code couldn't be analysed depends on: everything.
    pub fn everything() -> Self {
        Self {
            collections: true,
            taxonomies: true,
            fields: Fields::Any,
            presence: true,
            data: DataReads::Any,
            item_key: true,
            pager_total: true,
            receivers: BTreeMap::new(),
        }
    }

    /// What a page that runs no code depends on: nothing beyond its own files.
    pub fn nothing() -> Self {
        Self {
            collections: false,
            taxonomies: false,
            fields: Fields::Names(BTreeSet::new()),
            presence: false,
            data: DataReads::Keys(BTreeSet::new()),
            item_key: false,
            pager_total: false,
            receivers: BTreeMap::new(),
        }
    }
}
