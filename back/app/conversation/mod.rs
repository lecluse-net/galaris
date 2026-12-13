use crate::modules::Module;

pub(crate) mod activity;
mod inspection;
pub(crate) use inspection::inspect_round;
pub(crate) mod approval_wait;
pub(crate) mod deep_control;
pub(crate) mod deep_text_admission;
mod deep_checkout;
pub(crate) mod deep_tools;
pub(crate) mod execution;
pub(crate) mod external_text_admission;
pub(crate) mod image_input;
pub(crate) mod inference;
mod models;
mod monitoring;
mod rounds;
pub(crate) use rounds::delete_round_in;
pub(crate) use monitoring::routes;
mod privileges;
pub(crate) mod resources;
pub(crate) mod round_control;
pub(crate) mod routing;
pub(crate) mod work_command;
pub(crate) mod work_notifications;
pub(crate) mod process_notifications;
pub(crate) mod text_admission;

pub(crate) const TEXT_ONLY_INSTRUCTIONS: &str =
    "\n\nYou cannot invoke tools, change resources, enqueue work, or claim to have done so.";

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.conversation")
};
