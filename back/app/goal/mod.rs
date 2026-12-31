use crate::modules::Module;

mod agenda;
mod cadence;
mod calendar;
mod categories;
mod commands;
mod cycles;
mod forced_work;
mod judgement;
mod manual_run;
pub(crate) mod mcp;
pub(crate) mod memory_source;
mod models;
mod privileges;
mod process;
pub(crate) use process::owns_run;
mod read;
mod referrers;
pub(crate) mod resources;
mod retrospective;
mod router;
mod schedule;
mod terminal;
mod windows;

pub(crate) use commands::tracking_documents_changed;
pub(crate) use forced_work::close_cycle_after_forced_work;
pub(crate) use judgement::{
    SOURCE_KIND as TRACKING_SOURCE_KIND, authorize_tracking_call, authorize_tracking_call_in,
    tracking_scope,
};
pub(crate) use manual_run::serve_manual_runs;
pub(crate) use read::lock_work_context;
#[cfg(test)]
pub(crate) use retrospective::initialize_retrospective;
pub(crate) use retrospective::{serve_weekly_retrospectives, subscribe_to_agents};
pub(crate) use router::{EVENTS, routes};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    enums: models::ENUMS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.goal")
};
