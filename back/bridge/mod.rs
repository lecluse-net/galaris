#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_bridge_affine as affine;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod affine;
pub(crate) mod anthropic;
pub(crate) mod azure_speech;
pub(crate) mod calendar;
pub(crate) mod claude_agent;
pub(crate) mod cerebras;
pub(crate) mod vscode;
pub(crate) mod cohere;
pub(crate) mod deepseek;
pub(crate) mod elevenlabs;
pub(crate) mod fireworks;
pub(crate) mod google;
pub(crate) mod groq;
pub(crate) mod huggingface;
pub(crate) mod mail;
pub(crate) mod mammouth;
pub(crate) mod matrix;
pub(crate) mod mistral;
#[path = "models_dev/server.rs"]
pub(crate) mod models_dev;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_bridge_n8n as n8n;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod n8n;
pub(crate) mod openai_messages;
include!(concat!(env!("OUT_DIR"), "/installed.rs"));
pub(crate) mod nvidia;
pub(crate) mod ollama;
pub(crate) mod one_bot;
pub(crate) mod openai;
pub(crate) mod openrouter;
pub(crate) mod perplexity;
pub(crate) mod rig;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_bridge_samba as samba;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod samba;
pub(crate) mod sunoapi;
pub(crate) mod systemone;
pub(crate) mod telegram;
pub(crate) mod together;
pub(crate) mod whatsapp;
pub(crate) mod xai;
