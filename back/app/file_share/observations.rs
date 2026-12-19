//! Queue metadata in the incoming journal transaction. The shared acquisition
//! worker rechecks the exact binding before projecting the observation.
use sqlx::PgConnection;
use uuid::Uuid;

pub(crate) async fn observe_received_resource(
    db: &mut PgConnection,
    connection_id: i32,
    room_locator: &str,
    file: Uuid,
    name: &str,
    mime: &str,
) -> Result<(), sqlx::Error> {
    let room = room_locator.trim();
    if room.is_empty() || room.chars().any(char::is_control) {
        return Ok(());
    }
    let Some(agent) = sqlx::query_scalar::<_, i32>(
        "SELECT agent_id FROM public.connections WHERE id=$1 AND active",
    )
    .bind(connection_id)
    .fetch_optional(&mut *db)
    .await?
    else {
        return Ok(());
    };
    let encoded = super::console_browser::uri::encode(room, b"!$&'()*+,;=@:");
    let queued = sqlx::query(concat!(include_str!("live_bindings.sql"),"
        INSERT INTO public.file_observation_repairs
            (id,agent_id,connection_id,binding_stamp,runtime,started_at,payload,status,attempts,next_attempt_at)
        SELECT gen_random_uuid(),agent_id,connection_id,binding_stamp,'internal',statement_timestamp(),
            jsonb_build_object('kind','ResourceDescriptor','recursive',false,
                'result',jsonb_build_object('uri',service_code||'://'||$3::text||'/'||$4::uuid::text,
                   'name',$5::text,'media_type',coalesce(nullif($6::text,''),'application/octet-stream'),
                   'metadata','{}'::jsonb)),
            'pending',0,statement_timestamp()
        FROM live_bindings WHERE connection_id=$2 AND service_code COLLATE \"C\" ~ '^[a-z][a-z0-9+.-]*$'
            AND service_code NOT IN ('console','document','galaris','memory','messenger','workspace')
    ")).bind(agent).bind(connection_id).bind(encoded).bind(file).bind(name).bind(mime)
        .execute(&mut *db).await?;
    if queued.rows_affected() > 0 {
        wake_repair(db).await?;
    }
    Ok(())
}

/// A confirmed remote mutation cannot be rolled back by PostgreSQL. Journal
/// its metadata before releasing the account lock and preserve the provider's
/// success even when catalogue reconciliation will need operator attention.
pub(super) async fn finish_mutation(
    mut db: sqlx::Transaction<'_, sqlx::Postgres>,
    agent: i32,
    connection: i32,
    stamp: Option<&str>,
    started: chrono::DateTime<chrono::Utc>,
    recursive: bool,
    mut result: serde_json::Value,
) -> serde_json::Value {
    let queued = if let Some(stamp) = stamp {
        let kind = if result["moved"] == true {
            "ResourceTransfer"
        } else {
            "ResourceMutation"
        };
        let payload = serde_json::json!({"kind":kind,"result":result,"recursive":recursive});
        sqlx::query(concat!(include_str!("live_bindings.sql"),"
 INSERT INTO public.file_observation_repairs
 (id,agent_id,connection_id,binding_stamp,runtime,started_at,payload,status,attempts,next_attempt_at)
 SELECT gen_random_uuid(),agent_id,connection_id,binding_stamp,'internal',$3,$4,'pending',0,statement_timestamp()
 FROM live_bindings WHERE connection_id=$2 AND binding_stamp=$5"))
 .bind(agent).bind(connection).bind(started).bind(payload).bind(stamp).execute(&mut *db).await.map(|row|row.rows_affected()!=0)
    } else {
        Ok(false)
    };
    let queued = match queued {
        Ok(true) => wake_repair(&mut db).await.map(|()| true),
        other => other,
    };
    match (queued, db.commit().await) {
        (Ok(true), Ok(())) => result["indexing_status"] = "indexed".into(),
        (Ok(false), Ok(())) => {}
        _ => {
            tracing::warn!(
                connection,
                "Provider operation committed, catalogue reconciliation unavailable"
            );
            result["indexing_status"] = "failed".into();
        }
    }
    result
}

pub(super) async fn wake_repair(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(db, "file.repair", None, serde_json::Value::Null).await
}
