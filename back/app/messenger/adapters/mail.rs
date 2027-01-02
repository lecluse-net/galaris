use super::*;

operation!(CHECK_CONNECTION, "messenger.mail_check_connection", check_connection, <'a>,
    (state: &'a AppState, scope: Scope), Identity);
operation!(ANSWER_APPROVAL, "messenger.mail_approval_answered", answer_approval, <'a>,
    (state: &'a AppState, actor: &'a crate::core::user::Actor, headers: &'a axum::http::HeaderMap,
     agent: i32, interaction: Uuid, claim: &'a crate::app::messenger::interaction_answer::MailClaim,
     option: &'a str), Result<(), crate::core::http::ApiError>);

// Route construction is synchronous. Workers are started once by the server.
#[derive(Clone)]
pub(crate) enum Transport {
    System,
    #[cfg(test)]
    Fixture(std::sync::Arc<rustls::ClientConfig>),
}

type Route = axum::routing::MethodRouter<AppState>;
type Worker<T> = fn(T, tokio_util::sync::CancellationToken) -> Reply<'static, ()>;
pub(crate) struct Handlers {
    pub browser_message: fn() -> Route,
    pub connection_test: fn(Transport) -> Route,
    pub mailbox_list: fn(Transport) -> Route,
    pub journal_status: fn() -> Route,
    pub operations_list: fn() -> Route,
    pub inbound_list: fn() -> Route,
    pub inbound_detail: fn() -> Route,
    pub outbound_list: fn() -> Route,
    pub outbound_agents: fn() -> Route,
    pub outbound_detail: fn() -> Route,
    pub approval_users: fn() -> Route,
    pub approve_delivery: fn() -> Route,
    pub reject_delivery: fn() -> Route,
    pub account_list: fn() -> Route,
    pub preferences: fn() -> Route,
    pub activity: fn() -> Route,
    pub folders_change: fn() -> Route,
    pub mailbox: fn() -> Route,
    pub attachment_download: fn() -> Route,
    pub submit_message: fn() -> Route,
    pub draft_list: fn() -> Route,
    pub draft_detail: fn() -> Route,
    pub admit_message: fn() -> Route,
    pub serve_scheduled: Worker<AppState>,
    pub serve_inboxes: Worker<AppState>,
    pub serve_approval_notifications: Worker<sqlx::PgPool>,
}

pub(crate) static HANDLERS: std::sync::OnceLock<Handlers> = std::sync::OnceLock::new();

pub(crate) fn handlers() -> &'static Handlers {
    #[cfg(test)]
    crate::bind_domain_adapters();
    HANDLERS.get().expect("registered mail adapter")
}

macro_rules! route {
    ($($name:ident),+) => {
        $(pub(crate) fn $name() -> Route { (handlers().$name)() })+
    };
}
route!(
    browser_message,
    journal_status,
    operations_list,
    inbound_list,
    inbound_detail,
    outbound_list,
    outbound_agents,
    outbound_detail,
    approval_users,
    approve_delivery,
    reject_delivery,
    account_list,
    preferences,
    activity,
    folders_change,
    mailbox,
    attachment_download,
    submit_message,
    draft_list,
    draft_detail,
    admit_message
);
pub(crate) fn connection_test(transport: Transport) -> Route { (handlers().connection_test)(transport) }
pub(crate) fn mailbox_list(transport: Transport) -> Route { (handlers().mailbox_list)(transport) }

operation!(TEST_PERSONAL, "messenger.mail_test_personal", test_personal, <'a>,
    (state: &'a AppState, id: i32, user: i32), Option<bool>);
operation!(TEST_SAVED_CONNECTION, "messenger.mail_test_saved_connection", test_saved_connection, <'a>,
    (state: &'a AppState, actor: &'a crate::core::user::Actor, headers: &'a axum::http::HeaderMap, id: i32),
    Result<(), crate::core::http::ApiError>);

use crate::app::messenger::mail::approval::{Payload, EditPlan};
operation!(VALIDATE, "messenger.mail_validate", validate, <'a, 't>,
    (proposal: &'a Payload, tx: &'a mut Tx<'t>, key: &'a Encryption, agent: i32),
    Result<(), InferenceError>);
operation!(EDIT, "messenger.mail_edit", edit, <'a, 't>,
    (proposal: &'a Payload, tx: &'a mut Tx<'t>, key: &'a Encryption, agent: i32),
    Result<Box<dyn EditPlan>, InferenceError>);
operation!(REJECT, "messenger.mail_reject", reject, <'a, 't>,
    (proposal: &'a Payload, tx: &'a mut Tx<'t>, id: Uuid),
    Result<(), InferenceError>);
operation!(ATTACH, "messenger.mail_attach", attach, <'a, 't>,
    (proposal: &'a Payload, tx: &'a mut Tx<'t>, id: Uuid),
    Result<(), InferenceError>);
operation!(APPROVE, "messenger.mail_approve", approve, <'a, 't>,
    (proposal: &'a Payload, tx: &'a mut Tx<'t>, id: Uuid),
    Result<serde_json::Value, InferenceError>);
