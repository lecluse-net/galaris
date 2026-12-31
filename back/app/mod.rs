pub(crate) mod signals;
pub(crate) mod agent;
#[cfg(test)]
#[path = "../tests/backend/agent_lifecycle/mod.rs"]
mod agent_lifecycle;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_app_audio as audio;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod audio {
    include!("audio/mod.rs");

    // These server integration tests use the runtime image with FFmpeg.
    #[cfg(test)]
    #[path = "tests/support/normalization.rs"]
    pub(crate) mod normalization;
    #[cfg(test)]
    #[path = "tests/support/transcription.rs"]
    pub(crate) mod transcription;
}
pub(crate) mod browser;
pub(crate) mod calendar;
pub(crate) mod chat;
pub(crate) mod code;
pub(crate) mod code_server;
pub(crate) mod connection;
pub(crate) mod console;
pub(crate) mod contact;
pub(crate) mod conversation;
pub(crate) mod dashboard;
pub(crate) mod dataset;
pub(crate) mod dispatch;
pub(crate) mod document;
pub(crate) mod documentation;
pub(crate) mod dream;
pub(crate) mod file_share;
pub(crate) mod goal;
pub(crate) mod project;
pub(crate) mod inference;
pub(crate) mod orchestration;
pub(crate) mod harnesses;
pub(crate) mod image;
pub(crate) mod incident;
pub(crate) mod lab;
pub(crate) mod llm;
pub(crate) mod mcp;
pub(crate) mod memory;
pub(crate) mod messenger;
pub(crate) mod multimedia;
pub(crate) mod onboarding;
pub(crate) mod plugin;
pub(crate) mod process;
pub(crate) mod realtime;
pub(crate) mod services;
pub(crate) mod share;
pub(crate) mod skill;
pub(crate) mod work;
pub(crate) mod topic;
pub(crate) mod voice;
