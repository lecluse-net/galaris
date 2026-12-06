use crate::modules::Module;

mod decision_execution;
pub(crate) mod decision_router;
pub(crate) mod embedded_anthropic;
pub(crate) mod embedded_limit;
pub(crate) mod embedded_receipts;
mod embedding;
pub(crate) mod embedding_router;
pub(crate) mod inference_router;
pub(crate) mod model_admission;
mod models;
mod privileges;
pub(crate) mod profile_selection;
pub(crate) mod rig;
pub(crate) mod store;
pub(crate) mod worker;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.llm")
};
