//! The graph consumes indexed relationships, never live resource descriptors.
pub(super) use crate::app::file_share::index_graph::LINKS;

#[cfg(test)]
#[path = "tests/graph_resources/mod.rs"]
mod tests;
