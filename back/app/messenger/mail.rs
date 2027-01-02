use super::adapters::mail;
pub(crate) use mail::answer_approval;
use crate::core::http::AppState;
use axum::Router;

pub(crate) mod approval;
use tokio_util::sync::CancellationToken;

pub(crate) async fn test_connection(
    state: &AppState,
    actor: &crate::core::user::Actor,
    headers: &axum::http::HeaderMap,
    id: i32,
    owner: crate::app::connection::diagnostics::MailOwner,
) -> Option<bool> {
    use crate::app::connection::diagnostics::MailOwner;
    match owner {
        MailOwner::Personal => mail::test_personal(state, id, actor.user.id).await,
        MailOwner::Agent => Some(mail::test_saved_connection(state, actor, headers, id).await.is_ok()),
    }
}

pub(crate) async fn serve_scheduled(state: AppState, shutdown: CancellationToken) {
    (mail::handlers().serve_scheduled)(state, shutdown).await
}

pub(crate) async fn serve_inboxes(state: AppState, shutdown: CancellationToken) {
    (mail::handlers().serve_inboxes)(state, shutdown).await
}

pub(crate) async fn serve_approval_notifications(pool: sqlx::PgPool, shutdown: CancellationToken) {
    (mail::handlers().serve_approval_notifications)(pool, shutdown).await
}

pub(crate) fn routes() -> Router<AppState> {
    routes_with_transport(mail::Transport::System)
}

pub(crate) fn routes_with_transport(transport: mail::Transport) -> Router<AppState> {
    Router::new()
        .route("/api/mail/browser/message", mail::browser_message())
        .route("/api/mail/connections/{connection_id}/test", mail::connection_test(transport.clone()))
        .route("/api/mail/connections/{connection_id}/mailboxes", mail::mailbox_list(transport))
        .route("/api/mail/status", mail::journal_status())
        .route("/api/mail/operations", mail::operations_list())
        .route("/api/mail/inbound", mail::inbound_list())
        .route("/api/mail/inbound/{receipt_id}", mail::inbound_detail())
        .route("/api/mail/outbound", mail::outbound_list())
        .route("/api/mail/outbound/agents", mail::outbound_agents())
        .route("/api/mail/outbound/{delivery_id}", mail::outbound_detail())
        .route("/api/mail/approvers", mail::approval_users())
        .route("/api/mail/outbound/{delivery_id}/approve", mail::approve_delivery())
        .route("/api/mail/outbound/{delivery_id}/reject", mail::reject_delivery())
        .route("/api/mail/accounts", mail::account_list())
        .route("/api/connections/{id}/mail/preferences", mail::preferences())
        .route("/api/connections/{id}/mail/activity", mail::activity())
        .route("/api/connections/{id}/mail/folders", mail::folders_change())
        .route("/api/connections/{id}/mail", mail::mailbox())
        .route("/api/connections/{id}/mail/attachment/{reference}/{part}/{filename}", mail::attachment_download())
        .route("/api/connections/{id}/mail/send", mail::submit_message())
        .route("/api/connections/{id}/mail/drafts", mail::draft_list())
        .route("/api/connections/{id}/mail/drafts/{draft}", mail::draft_detail())
        .route("/api/mail/inbound/{receipt_id}/admit", mail::admit_message())
}
