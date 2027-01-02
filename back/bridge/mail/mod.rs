use crate::modules::Module;

mod administration;
mod admission;
mod approval_notifications;
pub(crate) use approval_notifications::serve as serve_approval_notifications;
pub(crate) mod agent;
pub(crate) mod browser;
mod dbadmin;
mod diagnostic;
pub(crate) use diagnostic::check_connection;
mod imap;
pub(crate) mod indexed;
mod journal;
mod personal;
pub(crate) use personal::sync::serve as serve_inboxes;
mod models;
mod privileges;
mod smtp;

pub(crate) use administration::{
    browser_message, connection_test, mailbox_list, test_saved_connection,
};
pub(crate) use admission::admit_message;
pub(crate) use journal::{
    answer_approval, approval_users, approve_delivery, inbound_detail, inbound_list, journal_status,
    operations_list, outbound_agents, outbound_detail, outbound_list, reject_delivery,
};
pub(crate) use personal::{
    account_list, activity, attachment_download, draft_detail, draft_list, folders_change, mailbox,
    preferences, probe as test_personal, serve_scheduled, submit_message,
};

pub(crate) const MODULE: Module = Module {
    models: models::MODELS,
    privileges: privileges::DEFINITIONS,
    actions: &[&dbadmin::BACKFILL_OUTBOUND_AGENT_SNAPSHOTS],
    ..Module::new("bridge.mail")
};

pub(crate) mod execution_port;
