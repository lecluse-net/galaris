use crate::{app::llm::provider_catalog::ManagedProvider, modules::Module};

mod chat;
mod embeddings;
mod endpoint;
mod models;

pub(crate) const MODULE: Module = Module::new("bridge.ollama");

pub(crate) static PROVIDER: ManagedProvider = ManagedProvider {
    code: "ollama",
    capabilities: &["chat", "vision", "embedding", "decision"],
    catalog_url: models::catalog_url,
    catalog_request: models::catalog,
    models: models::models,
    manage: models::manage,
    management_failure: "Ollama model management failed",
    management_rejection: "Ollama rejected the model operation",
};

pub(crate) static TRANSPORT: crate::app::inference::adapters::ManagedTransport =
    crate::app::inference::adapters::ManagedTransport {
        provider: &PROVIDER,
        connect: chat::connect,
        adapt_chat: chat::adapt_chat,
        embedding_base: embeddings::base_url,
    };

#[cfg(test)]
mod tests;
