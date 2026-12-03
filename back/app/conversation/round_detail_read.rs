//! Supervisor-only Conversation round detail, not the room member activity view.

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use galaris_messenger::round_message_read;
use galaris_params::ParameterEncryption;
use serde_json::{Value, json};

pub const READ_PRIVILEGES: &[&str] = &["CONVERSATION_ACCESS", "CONVERSATION_CONTROL"];

pub struct Detail {
    pub agent_id: i32,
    pub body: Value,
}

/// A topic link is not a grant. The authority is the live round Room's
/// Connection Agent and the caller's exact management role, not membership or
/// the recorded requester. Do not fetch prompts/messages before admission.
pub async fn read(
    db: &mut PgConnection,
    round_id: &str,
    user: i32,
    global_manager: bool,
    encryption: Option<&ParameterEncryption>,
) -> Result<Option<Detail>, Error> {
    let Some(row) = query(ROUND)
        .bind(round_id)
        .bind(user)
        .bind(global_manager)
        .fetch_optional(&mut *db)
        .await?
    else {
        return Ok(None);
    };
    let mut body: Value = decode(row.try_get("body")?)?;
    let name = row.try_get::<&str, _>("agent_name")?.trim();
    body["agent_name"] = json!((!name.is_empty()).then_some(name));
    let inputs = query(INPUTS).bind(round_id).fetch_all(&mut *db).await?;
    let ids = inputs
        .iter()
        .map(|row| row.try_get::<String, _>("id"))
        .collect::<Result<Vec<_>, _>>()?;
    let rendered =
        round_message_read::read(db, &ids, encryption.map(ParameterEncryption::fernet)).await?;
    let newest = rendered.last();
    body["channel_kind"] = json!(
        newest
            .and_then(|m| m.rendered["platform"].as_str())
            .unwrap_or("messenger")
    );
    body["participant_key"] = json!(
        newest
            .map(|m| m.participant_key.as_str())
            .unwrap_or_default()
    );
    body["response_text"] = json!(
        query_scalar::<_, String>(OUTPUT)
            .bind(round_id)
            .fetch_optional(&mut *db)
            .await?
    );
    body["contact_authorization"] = if row.try_get::<bool, _>("has_contact")? {
        // Contact consent sorts by the round's input sequence, not timestamp.
        let last = inputs
            .iter()
            .enumerate()
            .map(|(index, row)| Ok((row.try_get::<i32, _>("sequence")?, index)))
            .collect::<Result<Vec<_>, Error>>()?
            .into_iter()
            .max()
            .and_then(|(_, index)| rendered.get(index));
        json!({
            "permission_id": row.try_get::<Option<&str>,_>("permission_id")?,
            "allowed": row.try_get::<Option<bool>,_>("allowed")?,
            "manager_user_id": row.try_get::<i32,_>("manager_user_id")?,
            "external_id": last.and_then(|m|m.rendered["sender_external_id"].as_str()).unwrap_or_default(),
            "display_name": last.and_then(|m|m.rendered["sender_display_name"].as_str()).unwrap_or_default(),
            "profile": last.map(|m|m.contact_profile.clone()).unwrap_or_else(||json!({})),
        })
    } else {
        Value::Null
    };
    body["rendered_input"] = json!(rendered.into_iter().map(|m| m.rendered).collect::<Vec<_>>());
    let notices: String = query_scalar(NOTIFICATIONS)
        .bind(round_id)
        .fetch_one(db)
        .await?;
    body["unknown_notifications"] = decode(&notices)?;
    Ok(Some(Detail {
        agent_id: row.try_get("agent_id")?,
        body,
    }))
}

fn decode(value: &str) -> Result<Value, Error> {
    serde_json::from_str(value).map_err(|error| Error::Decode(Box::new(error)))
}

const ROUND: &str = r#"
WITH admitted AS MATERIALIZED (
    SELECT r.id, a.id AS agent_id, a.first_name, a.last_name, a.user_id AS manager_user_id, c.id AS connection_id
    FROM public.conversation_rounds r
    JOIN public.messenger_rooms mr ON mr.id=r.room_id AND mr.deleted_at IS NULL
    JOIN public.connections c ON c.id=mr.connection_id
    JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
    WHERE r.id=$1::text::uuid AND (a.user_id=$2 OR $3::boolean)
)
SELECT to_jsonb(projected)::text AS body, permitted.agent_id, permitted.manager_user_id,
       concat(permitted.first_name,' ',permitted.last_name) AS agent_name,
       coalesce(r.contact_permission_key,'') <> '' AS has_contact,
       d.id::text AS permission_id,d.allowed
FROM admitted permitted JOIN public.conversation_rounds r ON r.id=permitted.id
LEFT JOIN public.permission_decisions d ON d.agent_id=permitted.agent_id AND
    d.permission_key=r.contact_permission_key AND d.approver_user_id=permitted.manager_user_id AND d.deleted_at IS NULL
CROSS JOIN LATERAL (
    SELECT r.id,NULL::integer AS requester_user_id,r.topic_id,r.status,
           r.execution_result,r.delivery_state,r.effect_started,r.attempt_count,
           CASE WHEN r.status NOT IN ('SUCCEEDED','COMPLETED') THEN r.last_error END AS last_error,
           replace(to_char(r.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z','Z') AS created_at,
           replace(to_char(r.finished_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z','Z') AS finished_at,
           permitted.agent_id, permitted.connection_id, r.room_id, r.language
) projected
"#;

const INPUTS: &str = r#"
SELECT m.id::text, link.sequence
FROM public.conversation_round_messages link
JOIN public.conversation_rounds r ON r.id=link.round_id
JOIN public.messenger_rooms room ON room.id=r.room_id
JOIN public.messenger_messages m ON m.id=link.message_id AND m.deleted_at IS NULL
       AND m.messenger_room_id=room.id AND m.connection_id=room.connection_id
WHERE link.round_id=$1::text::uuid AND link.role='input'
ORDER BY m.created_at,m.id
"#;

const OUTPUT: &str = r#"
SELECT m.text
FROM public.conversation_round_messages link
JOIN public.conversation_rounds r ON r.id=link.round_id
JOIN public.messenger_rooms room ON room.id=r.room_id
JOIN public.messenger_messages m ON m.id=link.message_id AND m.deleted_at IS NULL
       AND m.messenger_room_id=room.id AND m.connection_id=room.connection_id
WHERE link.round_id=$1::text::uuid AND link.role='output'
ORDER BY link.sequence DESC LIMIT 1
"#;

const NOTIFICATIONS: &str = r#"
SELECT coalesce(jsonb_agg(jsonb_build_object('kind',kind,'link_id',id,'target_id',target_id,
     'attempt_number',attempt,'error',error) ORDER BY ordinal,created_at,id),'[]'::jsonb)::text
FROM (
    SELECT 0 AS ordinal,'task' AS kind,id,task_id AS target_id,created_at,
           notification_attempt_count AS attempt,notification_error AS error
    FROM public.conversation_task_links WHERE round_id=$1::text::uuid AND notification_state='UNKNOWN'
    UNION ALL
    SELECT 1,'process',id,process_run_id,created_at,notification_attempt_count,notification_error
    FROM public.conversation_process_links WHERE round_id=$1::text::uuid AND notification_state='UNKNOWN'
) notices
"#;
