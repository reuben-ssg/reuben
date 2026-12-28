//! Core build pipeline for Reuben: front matter, the typed document tree, HTML output and site builds.

#![forbid(unsafe_code)]

pub(crate) mod address;
pub(crate) mod assets;
pub mod blocks;
pub mod check;
pub mod collections;
pub mod config;
pub mod css;
pub mod data;
pub mod dirs;
pub mod doc;
pub mod error;
pub mod explain;
pub(crate) mod fmedit;
pub mod frontmatter;
pub(crate) mod generate;
pub mod headings;
pub mod highlight;
pub mod html;
pub mod ignore;
pub mod incremental;
pub(crate) mod lastmod;
pub mod layout;
pub mod links;
pub(crate) mod linkspan;
pub mod locate;
pub mod markdown;
pub mod math;
pub mod merge;
pub mod mv;
pub mod output;
pub mod page;
pub(crate) mod paginate;
pub(crate) mod redirects;
pub(crate) mod rhai_literals;
pub mod route;
pub(crate) mod scan;
pub mod script;
pub mod serve;
pub mod site;
pub mod sitemap;
pub mod splice;
pub(crate) mod taxonomy;
pub mod template;
#[doc(hidden)]
pub mod testsite;
pub mod theme;
pub(crate) mod tomledit;

pub use error::{Error, ErrorKind};
