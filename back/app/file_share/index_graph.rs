//! Map persisted, confirmed index links to memory node IDs. The caller supplies
//! the agent ($1) and the graph's eligible node set in the same SQL statement.
pub(crate) const LINKS: &str = include_str!("index_graph.sql");
