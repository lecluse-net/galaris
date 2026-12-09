use crate::modules::Module;

mod catalogue;
mod corpus;
mod indexing;
mod models;
mod readiness;
mod search;
mod snapshots;
#[cfg(test)]
mod tests;

pub(crate) use catalogue::{PageInfo, catalogue, page_info, page_list, read_page};
pub(crate) use corpus::{Corpus, Page, SourceError, load};
pub(crate) use indexing::serve_indexing;
pub(crate) use readiness::{check_corpus, command};
#[cfg(test)]
pub(crate) use search::synchronize;
pub(crate) use search::{
    EmbeddingQuery, SearchError, SearchFilters, SearchResult, index_embeddings, index_status,
    search, validate_query,
};
pub(crate) use snapshots::Snapshots;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    ..Module::new("app.documentation")
};
