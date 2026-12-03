//! Task persistence for an already-authorized direct Chat root. The
//! Conversation owner commits this together with its link and Services receipt.

use galaris_database::{Error, Postgres, Transaction, query, query_scalar};
use serde_json::json;

pub struct Root<'a> {
    pub agent: i32,
    pub requester: i32,
    pub connection: i32,
    pub room: &'a str,
    pub round: &'a str,
    pub topic: Option<&'a str>,
    pub contact: Option<&'a str>,
    pub input: &'a str,
    pub remote_input: &'a str,
    pub sender: &'a str,
    pub language: &'a str,
    pub action: &'a str,
    pub label: &'a str,
    pub objective: &'a str,
    pub demand: &'a str,
}

/// The caller must lock and verify human consent and scope before invoking this
/// port. No caller-supplied grants, execution route, parent or recipient.
pub async fn insert_authorized(
    tx: &mut Transaction<'_, Postgres>,
    root: Root<'_>,
) -> Result<String, Error> {
    let task: String = query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&mut **tx)
        .await?;
    let reference = format!("galaris://text/{}", root.round);
    let data = json!({
        "origin": "conversation", "conversation_effect_scope": format!("text:{}", root.round),
        "conversation_round_id": root.round, "conversation_action_key": root.action,
        "conversation_requested_disposition": "CREATE_NEW", "objective_is_standalone": true,
        "room_id": root.room, "group_id": root.room, "platform": "internal",
        "user_id": root.sender, "sender.id": root.sender, "sender.user_id": root.sender,
        "sender_is_ai": false, "language": root.language,
        "message_id": root.remote_input, "messenger_message_id": root.input,
        "connection_id": root.connection, "messenger_connection_id": root.connection,
        "_original_demand": root.demand, "_resolved_write_targets": [],
        "execution_scope": {
            "schema_version": "galaris.execution-scope/v1", "revision": 1,
            "source_task_id": task, "delivery_owner_task_id": task,
            "requirements": [{"key": "demand", "source_reference": reference, "instruction": root.demand}],
            "grants": [{
                "target": format!("messenger://room/{}", root.room), "capability": "messenger.send",
                "source_reference": reference, "requirement_key": "demand"
            }]
        }
    });
    query("INSERT INTO public.tasks
           (id,label,objective,objective_media_type,status,ai,cost,effort,agent_id,requester_user_id,
            messenger_connection_id,message_platform,message_group_id,topic_id,contact_memory_item_id,data)
           VALUES ($1::text::uuid,$2,$3,'text/html','CREATE',true,0,'standard',$4,$5,$6,'internal',$7,
                   $8::text::uuid,$9::text::uuid,$10)")
        .bind(&task).bind(root.label).bind(root.objective).bind(root.agent).bind(root.requester)
        .bind(root.connection).bind(root.room).bind(root.topic).bind(root.contact).bind(data)
        .execute(&mut **tx).await?;
    query("SELECT pg_notify($1,$2)")
        .bind(crate::http_create::CREATED_CHANNEL)
        .bind(&task)
        .execute(&mut **tx)
        .await?;
    Ok(task)
}
