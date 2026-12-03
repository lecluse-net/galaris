//! Canonical messaging contracts owned by the Messenger domain.

mod admission_dbadmin;
pub mod contact_access;
pub mod contact_memory_reconcile;
mod contact_projection_links;
pub mod conversation_tools;
pub mod dbadmin;
pub mod inbound_task;
pub mod permission_read;
pub mod standalone_choices;
pub mod standalone_conversation_history;
pub mod standalone_topic_approval_outbound;
pub mod standalone_event_scope;
pub mod standalone_recipients;
pub mod standalone_room_create;
pub mod standalone_room_read;
pub mod room_read_marker;
pub mod round_message_read;
pub mod standalone_room_write;
pub mod standalone_voice_journal;
