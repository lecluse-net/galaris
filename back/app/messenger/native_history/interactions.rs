use crate::core::{authorize, user::Actor};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

/// Never serialize the interaction metadata or resolution wholesale. Domain
/// payloads, processing tokens, option aliases and capture keys stay private.
pub(super) const PROJECTION: &str = "jsonb_build_object(
    'id',i.id,'reference',i.reference,'title',i.title,'body',i.body,
    'kind',i.kind,'options',i.options,'free_text',i.free_text,
    'status',i.status,'expires_at',i.expires_at,'selected_option',i.resolution->'option_id',
    'connection_unavailable',i.kind='tool_action_authorization' AND i.resolution->'connection_unavailable'='true'::jsonb,
    'body_html',i.metadata->'_body_html',
    'process_diagram',i.metadata->'_authorization_process_diagram')";

#[derive(Clone, Copy)]
pub(super) struct Rights {
    pub(super) decide: bool,
    pub(super) edit_mail: bool,
}

pub(super) async fn rights(db: &mut PgConnection, actor: &Actor) -> Result<Rights, sqlx::Error> {
    let grants = authorize::granted_codes_in(db, actor, &["PERMISSION_DECIDE", "MAIL_EDIT"]).await?;
    let decide = grants.contains("PERMISSION_DECIDE");
    let edit_mail = decide && grants.contains("MAIL_EDIT");
    Ok(Rights { decide, edit_mail })
}

pub(crate) async fn read(
    tx: &mut super::Tx<'_>,
    actor: &Actor,
    room: Uuid,
    interaction: Uuid,
) -> Result<Option<Prompt>, sqlx::Error> {
    let value = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(format!(
        "SELECT {PROJECTION}::text
         FROM public.messenger_interactions i
         JOIN public.messenger_rooms r ON r.id=$1 AND r.connection_id=i.connection_id
         JOIN public.connections c ON c.id=r.connection_id AND c.service_id=i.service_id AND c.agent_id=i.agent_id
         WHERE i.id=$2 AND i.room_id=r.id::text
           AND (i.user_id IS NULL OR i.user_id='user:' || $3::integer::text)"
    )))
    .bind(room)
    .bind(interaction)
    .bind(actor.user.id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(value) = value else { return Ok(None) };
    Ok(project(&value, Some(rights(tx, actor).await?)))
}

#[derive(Deserialize, Serialize)]
pub(super) struct Answer {
    title: String,
    reference: String,
    answer: String,
}

#[derive(Deserialize)]
struct StoredPrompt {
    id: Uuid,
    kind: String,
    reference: String,
    title: String,
    body: String,
    body_html: Option<Value>,
    process_diagram: Option<Value>,
    options: Vec<OptionLabel>,
    free_text: bool,
    status: String,
    expires_at: Option<DateTime<Utc>>,
    selected_option: Option<Value>,
    connection_unavailable: Option<bool>,
}

#[derive(Deserialize, Serialize)]
struct OptionLabel {
    id: String,
    label: String,
}

#[derive(Serialize)]
pub(crate) struct Prompt {
    id: Uuid,
    reference: String,
    title: String,
    body: String,
    body_html: Option<Value>,
    process_diagram: Option<Value>,
    options: Vec<OptionLabel>,
    free_text: bool,
    status: String,
    expires_at: Option<DateTime<Utc>>,
    selected_option_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    connection_unavailable: Option<bool>,
    can_answer: bool,
    is_authorization: bool,
}

pub(super) fn project(value: &str, rights: Option<Rights>) -> Option<Prompt> {
    let prompt: StoredPrompt = serde_json::from_str(value).ok()?;
    let status = match prompt.status.as_str() {
        "PENDING" if prompt.expires_at.is_some_and(|until| until <= Utc::now()) => "EXPIRED".into(),
        _ => prompt.status,
    };
    let (is_authorization, allowed) = match prompt.kind.as_str() {
        "remembered_permission" | "tool_action_authorization" => {
            (true, rights.is_some_and(|r| r.decide))
        }
        "mail_approval" => (true, rights.is_some_and(|r| r.edit_mail)),
        _ => (false, rights.is_some()),
    };
    Some(Prompt {
        id: prompt.id,
        reference: prompt.reference,
        title: prompt.title,
        body: prompt.body,
        body_html: prompt.body_html.filter(|v| allowed && v.is_string()),
        process_diagram: prompt
            .process_diagram
            .filter(|v| allowed && is_authorization && v.is_object()),
        options: prompt.options,
        free_text: prompt.free_text,
        can_answer: allowed && status == "PENDING",
        connection_unavailable: prompt.connection_unavailable.filter(|v| *v),
        status,
        expires_at: prompt.expires_at,
        selected_option_id: prompt
            .selected_option
            .and_then(|id| id.as_str().map(str::to_owned)),
        is_authorization,
    })
}
