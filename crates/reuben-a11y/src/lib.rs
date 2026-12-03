//! Check rules for Reuben: the rule catalogue, accessibility and script rules
//! alike, the checks that run on a parsed tree of headings, links, images and
//! tables, and fragment parsing.

#![forbid(unsafe_code)]

mod fragment;
mod links;
mod page;
mod rules;
mod scan;
mod tree;

pub use fragment::fragment_items;
pub use links::{LinkKeys, link_keys};
pub use page::{HtmlFinding, LinkKind, LocalLink, PageReport, check_page, page_ids};
pub use rules::{Rule, RuleSet};
pub use tree::{Finding, Item, check_tree};
