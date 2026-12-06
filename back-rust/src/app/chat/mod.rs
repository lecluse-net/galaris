use crate::modules::Module;

pub(crate) mod activity_router;
pub(crate) mod deep_router;
pub(crate) mod history_router;
pub(crate) mod message_router;
pub(crate) mod read_marker_router;
pub(crate) mod recipients_router;
pub(crate) mod room_list_router;
pub(crate) mod room_router;
mod models;
mod privileges;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.chat")
};
