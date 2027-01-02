#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_app_signals as signals;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod signals;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_app_agent as agent;
#[cfg(any(test, galaris_coverage))]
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
#[path = "browser/server.rs"]
pub(crate) mod browser;
pub(crate) mod calendar;
pub(crate) mod chat;
pub(crate) mod code;
pub(crate) mod code_server;
#[path = "connection/server.rs"]
pub(crate) mod connection;
pub(crate) mod console;
pub(crate) mod contact;
pub(crate) mod conversation;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_app_dashboard as dashboard;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod dashboard;
pub(crate) mod dataset;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_app_dispatch as dispatch;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod dispatch;
pub(crate) mod document;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_app_documentation as documentation;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod documentation;
pub(crate) mod dream;
pub(crate) mod file_share;
pub(crate) mod goal;
pub(crate) mod project;
pub(crate) mod inference;
pub(crate) mod orchestration;
pub(crate) mod harnesses;
pub(crate) mod image;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_app_incident as incident;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod incident;
pub(crate) mod lab;
pub(crate) mod llm;
pub(crate) mod mcp;
pub(crate) mod memory;
pub(crate) mod messenger;
pub(crate) mod multimedia;
pub(crate) mod onboarding;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_app_plugin as plugin;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod plugin;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_app_process as process;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod process;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_app_process_runner as process_runner;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod process_runner;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_app_rest as rest;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod rest;
pub(crate) mod services;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_app_share as share;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod share;
pub(crate) mod skill;
pub(crate) mod work;
#[cfg(not(any(test, galaris_coverage)))]
pub(crate) use galaris_app_tools as tools;
#[cfg(any(test, galaris_coverage))]
pub(crate) mod tools;
pub(crate) mod topic;
pub(crate) mod voice;
