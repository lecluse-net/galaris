use crate::modules::Module;

mod embeddings;

pub(crate) use embeddings::{EmbeddingError, EmbeddingProtocol, HuggingFaceEmbeddings};

pub(crate) const MODULE: Module = Module::new("bridge.huggingface");
