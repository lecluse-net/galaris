use crate::modules::Module;

mod models;
mod policy;

pub(crate) use policy::{
    Collaborator, Grant, Kind, Level, Policy, Principal, SingleGrantUpdate, State, Update,
    UpdateError,
};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    ..Module::new("app.share")
};
