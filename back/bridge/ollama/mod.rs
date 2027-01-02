use galaris_app_llm::definitions::ManagedProvider;
use galaris_app_inference::text::ManagedTransport;

mod chat;
mod embeddings;
mod endpoint;
mod models;

pub static PROVIDER: ManagedProvider = ManagedProvider {
    code: "ollama",
    capabilities: &["chat", "vision", "embedding", "decision"],
    catalog_url: models::catalog_url,
    catalog_request: models::catalog,
    models: models::models,
    manage: models::manage,
    management_failure: "Ollama model management failed",
    management_rejection: "Ollama rejected the model operation",
};

pub static TRANSPORT: ManagedTransport =
    ManagedTransport {
        provider: &PROVIDER,
        connect: chat::connect,
        adapt_chat: chat::adapt_chat,
        embedding_base: embeddings::base_url,
    };

#[cfg(test)]
mod tests;
