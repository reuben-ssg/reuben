//! Incremental rebuilds: what each page's render depends on, and re-rendering only the pages a change can affect.

// Used by the hooks and the session added next.
// Used by the session added next.
#[allow(dead_code)]
pub(crate) mod analysis;
pub mod graph;
#[allow(dead_code)]
pub(crate) mod record;
