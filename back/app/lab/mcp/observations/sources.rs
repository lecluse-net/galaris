//! Source tools require the live global inspection grants in LabRead::account.
//! Check only identities that contributed to the receipt. Moving a Work
//! into the Lab or changing a search term on an item cannot revoke access.
use super::*;

pub(super) async fn authorize(
    tx: &mut Transaction<'_, Postgres>,
    op: LabRead,
    args: &Map<String, Value>,
    result: &Value,
) -> Check {
    use LabRead::*;
    let storage = |_: sqlx::Error| InferenceError::Storage;
    let int = |v: &Value| v.as_i64().and_then(|n| i32::try_from(n).ok()).ok_or(DENIED);
    if op == TopicPreview {
        let data = args.get("data").ok_or(DENIED)?;
        let connection = int(&data["connection_id"])?;
        if !crate::app::connection::lock_agent_link(tx, connection, int(&data["agent_id"])?, true)
            .await
            .map_err(storage)?
        {
            return Err(DENIED);
        }
        let messages = ids(&result["messages"], "journal_message_id")?;
        let visible = sqlx::query_scalar::<_, Uuid>(
            "SELECT m.id FROM messenger_messages m
            WHERE m.id=ANY($1) AND m.deleted_at IS NULL AND m.connection_id=$2
              AND (m.direction='outbound' OR m.user_id=$3) AND EXISTS (
                SELECT FROM messenger_messages i WHERE i.connection_id=$2 AND i.room_id=m.room_id
                  AND i.direction='inbound' AND i.user_id=$3 AND i.deleted_at IS NULL)
            ORDER BY m.id FOR SHARE",
        )
        .bind(&messages)
        .bind(connection)
        .bind(data["user_id"].as_str().ok_or(DENIED)?)
        .fetch_all(&mut **tx)
        .await
        .map_err(storage)?;
        return (visible.len() == messages.len())
            .then_some(())
            .ok_or(DENIED);
    }
    let items = result["items"].as_array().ok_or(DENIED)?;
    if items.is_empty() {
        return Ok(());
    }
    match op {
        WorkCandidates | WorkList => {
            let work = ids(&result["items"], "work_id")?;
            let visible = sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM work
                WHERE id=ANY($1) AND deleted_at IS NULL ORDER BY id FOR SHARE",
            )
            .bind(&work)
            .fetch_all(&mut **tx)
            .await
            .map_err(storage)?;
            (visible.len() == work.len()).then_some(()).ok_or(DENIED)
        }
        TopicAgentList => {
            let agents = items
                .iter()
                .map(|item| int(&item["agent_id"]))
                .collect::<Result<Vec<_>, _>>()?;
            let visible = sqlx::query_scalar::<_, i32>(
                "SELECT id FROM agents
                WHERE id=ANY($1) AND deleted_at IS NULL ORDER BY id FOR SHARE",
            )
            .bind(&agents)
            .fetch_all(&mut **tx)
            .await
            .map_err(storage)?;
            (visible.len() == agents.len()).then_some(()).ok_or(DENIED)
        }
        TopicPersonList => {
            let agent = int(args.get("agent_id").ok_or(DENIED)?)?;
            let visible = sqlx::query_scalar::<_, i32>("SELECT c.id
                FROM jsonb_to_recordset($1) AS item(connection_id int, user_id text, platform text)
                JOIN connections c ON c.id=item.connection_id AND c.agent_id=$2
                WHERE EXISTS (SELECT FROM messenger_messages m WHERE m.connection_id=c.id
                    AND m.user_id=item.user_id AND m.platform=item.platform AND m.direction='inbound'
                    AND m.deleted_at IS NULL)
                ORDER BY c.id FOR SHARE OF c")
                .bind(&result["items"]).bind(agent).fetch_all(&mut **tx).await.map_err(storage)?;
            (visible.len() == items.len()).then_some(()).ok_or(DENIED)
        }
        SourceList => {
            let mechanism = args
                .get("mechanism")
                .and_then(Value::as_str)
                .ok_or(DENIED)?;
            let previous = ids(&result["items"], "source_id")?;
            let visible = if super::super::sources::markers(mechanism).is_empty() {
                let projection =
                    super::super::sources::projection(mechanism).map_err(|_| DENIED)?;
                let sql = format!("SELECT id FROM ({projection}) source WHERE id=ANY($1)");
                sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(&previous)
                    .fetch_all(&mut **tx)
                    .await
            } else {
                sqlx::query_scalar::<_, Uuid>(
                    "SELECT id FROM llm_calls WHERE id=ANY($1)
                    AND deleted_at IS NULL AND usage->>'trace_retention' IS DISTINCT FROM 'expired'
                    ORDER BY id FOR SHARE",
                )
                .bind(&previous)
                .fetch_all(&mut **tx)
                .await
            }
            .map_err(storage)?;
            (visible.len() == previous.len())
                .then_some(())
                .ok_or(DENIED)
        }
        _ => Err(DENIED),
    }
}
