mod catalogue;
mod corpus;
mod indexing;
mod models;
mod readiness;
mod search;
mod snapshots;
#[cfg(test)]
mod tests;

pub use catalogue::{PageInfo, catalogue, page_info, page_list, read_page};
pub use corpus::{Corpus, SourceError, load};
pub use indexing::{EMBEDDING_MODEL, EmbeddingModel, INDEX_NEEDED, serve_indexing};
pub use readiness::command;
#[cfg(test)]
pub use search::{index_embeddings, synchronize};
pub use search::{
    EmbeddingQuery, SearchError, SearchFilters,
    search, validate_query,
};
pub use snapshots::Snapshots;

pub use models::MODELS;

pub const TOOL_INVENTORY: &str = include_str!("tools.json");
