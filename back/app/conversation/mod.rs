use crate::modules::Module;

pub(crate) mod activity;
type TopicUpdate<'a> = (&'a mut sqlx::PgConnection, uuid::Uuid, &'a [uuid::Uuid], i32, i32, uuid::Uuid);
pub(crate) static LINKED_WORK_TOPIC: crate::core::events::Request<
    for<'a> fn(TopicUpdate<'a>) -> crate::core::events::Reply<'a, Result<(), sqlx::Error>>,
> = crate::core::events::Request::new("conversation.linked_work_topic");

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
use galaris_app_conversation::delivery;
mod rounds;
pub(crate) use rounds::{
    LOCK_TOPIC, apply_live_topic, current_for_display, delete_round_in, interrupt_voice_rounds,
    lock_voice_rounds, memory_scope, message_rounds, move_topic_items,
    reassign_retired_topic, replace_contact_reference, round_requester, round_sources,
    subscribe_to_process, voice_rounds, work_rounds,
};
pub(crate) use monitoring::routes;
mod privileges;
pub(crate) mod resources;
pub(crate) use resources::browse_rounds;
pub(crate) mod round_control;
pub(crate) mod routing;
pub(crate) mod work_command;
pub(crate) mod work_notifications;
pub(crate) mod process_notifications;
pub(crate) mod text_admission;
pub(crate) mod response;

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.conversation")
};

pub(crate) mod execution_port;

pub(crate) mod mcp_port;
