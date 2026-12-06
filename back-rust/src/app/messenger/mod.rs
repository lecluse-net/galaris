use crate::modules::Module;

mod models;
pub(crate) mod native_fork;
pub(crate) mod native_history;
pub(crate) mod native_input;
pub(crate) mod native_read_marker;
pub(crate) mod native_recipients;
pub(crate) mod native_reply;
pub(crate) mod native_resources;
pub(crate) mod native_room;
pub(crate) mod native_room_list;
mod privileges;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.messenger")
};
