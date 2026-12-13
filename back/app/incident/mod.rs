use crate::modules::Module;

mod agent_run;
mod capture;
pub(crate) mod inspection;
mod models;
mod observation;
mod privileges;
mod read;
mod retention;
mod router;
mod sanitizer;

pub(crate) use agent_run::{AgentRunFailure, RunOrigin};
pub(crate) use capture::{
    ConversationRecovery, FailureEvent, Kind, mark_conversation_recovered, mark_work_recovered, record,
};
pub(crate) use observation::observe;
pub(crate) use retention::serve as serve_retention;
pub(crate) use router::routes;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.incident")
};
