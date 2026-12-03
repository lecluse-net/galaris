//! Embedded execution loops for agent Tasks and conversations.

pub mod checkpoint_policy;
pub mod conversation;
mod effect_control;
mod process_evidence;
mod provider_turn;
mod replay;
mod reply_filter;
mod skill_catalog;
pub mod task;
pub mod task_loop;
mod text;

pub use skill_catalog::run_guide as run_skill_guide;
pub use skill_catalog::bootstrap_chat_catalogue;
pub use skill_catalog::bootstrap_chat_skill;
pub use text::confirm;
