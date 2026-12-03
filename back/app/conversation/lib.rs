//! Preparation of Tasks requested in a conversation.

pub mod task_objective;
pub mod agent_directory_tools;

pub mod chat_approved_task;
pub mod chat_task_review;
pub mod chat_task_proposal;
pub mod checkpoint_codec;
pub mod checkpoint_storage;
mod contact_gate;
pub mod deep_read;
pub mod document_presentation;
mod inference_admission;
mod scheduler_recovery;
pub mod scheduler_storage;
pub mod standalone_admission;
pub mod standalone_command_catalog;
pub mod standalone_control;
pub mod standalone_deep;
pub mod standalone_deep_events;
pub mod standalone_events;
pub mod standalone_round;
pub mod standalone_task_read_tool;
pub mod standalone_voice_round;
pub mod turn_admission;
pub use inference_admission::ConversationAuthorization;
pub mod activity_read;
pub mod round_detail_read;
