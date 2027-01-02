#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_bridge_affine as affine;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod affine;
#[path = "anthropic/server.rs"]
pub(crate) mod anthropic;
#[path = "azure_speech/server.rs"]
pub(crate) mod azure_speech;
pub(crate) mod claude_agent;
#[path = "cerebras/server.rs"]
pub(crate) mod cerebras;
pub(crate) mod vscode;
#[path = "cohere/server.rs"]
pub(crate) mod cohere;
#[path = "deepseek/server.rs"]
pub(crate) mod deepseek;
#[path = "elevenlabs/server.rs"]
pub(crate) mod elevenlabs;
#[path = "fireworks/server.rs"]
pub(crate) mod fireworks;
#[path = "google/server.rs"]
pub(crate) mod google;
#[path = "groq/server.rs"]
pub(crate) mod groq;
#[path = "huggingface/server.rs"]
pub(crate) mod huggingface;
pub(crate) mod mail;
#[path = "mammouth/server.rs"]
pub(crate) mod mammouth;
pub(crate) mod matrix;
#[path = "mistral/server.rs"]
pub(crate) mod mistral;
#[path = "models_dev/server.rs"]
pub(crate) mod models_dev;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_bridge_n8n as n8n;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod n8n;
pub(crate) mod openai_messages;
include!(concat!(env!("OUT_DIR"), "/installed.rs"));
#[path = "nvidia/server.rs"]
pub(crate) mod nvidia;
#[path = "ollama/server.rs"]
pub(crate) mod ollama;
pub(crate) mod one_bot;
pub(crate) mod openai;
#[path = "openrouter/server.rs"]
pub(crate) mod openrouter;
#[path = "perplexity/server.rs"]
pub(crate) mod perplexity;
pub(crate) mod rig;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_bridge_samba as samba;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod samba;
#[path = "sunoapi/server.rs"]
pub(crate) mod sunoapi;
#[path = "systemone/server.rs"]
pub(crate) mod systemone;
pub(crate) mod telegram;
#[path = "together/server.rs"]
pub(crate) mod together;
pub(crate) mod whatsapp;
#[path = "xai/server.rs"]
pub(crate) mod xai;
