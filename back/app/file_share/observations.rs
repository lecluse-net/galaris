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
    observe_received_resources(db, connection_id, room_locator, &[(file, name, mime)]).await
}

pub(crate) async fn observe_received_resources(
    db: &mut PgConnection,
    connection_id: i32,
    room_locator: &str,
    files: &[(Uuid, &str, &str)],
) -> Result<(), sqlx::Error> {
    let room = room_locator.trim();
    if files.is_empty() || room.is_empty() || room.chars().any(char::is_control) {
        return Ok(());
    }
    let encoded = super::console_browser::uri::encode(room, b"!$&'()*+,;=@:");
    static INCOMING: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        super::catalogue_binding::indexed_accounts_sql() + "
        INSERT INTO public.file_observation_repairs
            (id,agent_id,connection_id,binding_stamp,runtime,started_at,payload,status,attempts,next_attempt_at)
        SELECT gen_random_uuid(),agent_id,connection_id,binding_stamp,'internal',statement_timestamp(),
            jsonb_build_object('kind','ResourceDescriptor','recursive',false,
                'result',jsonb_build_object('uri',service_code||'://'||$2::text||'/'||f.id::text,
                   'name',f.name,'media_type',coalesce(nullif(f.mime,''),'application/octet-stream'),
                   'metadata','{}'::jsonb)),
            'pending',0,statement_timestamp()
        FROM live_bindings
        CROSS JOIN unnest($3::uuid[],$4::text[],$5::text[]) AS f(id,name,mime)
        WHERE connection_id=$1 AND service_code COLLATE \"C\" ~ '^[a-z][a-z0-9+.-]*$'
            AND service_code NOT IN ('console','document','galaris','memory','messenger','workspace')
        "
    });
    let queued = sqlx::query(INCOMING.as_str())
        .bind(connection_id)
        .bind(encoded)
        .bind(files.iter().map(|f| f.0).collect::<Vec<_>>())
        .bind(files.iter().map(|f| f.1).collect::<Vec<_>>())
        .bind(files.iter().map(|f| f.2).collect::<Vec<_>>())
        .execute(&mut *db)
        .await?;
    if queued.rows_affected() > 0 {
        wake_repair(db).await?;
    }
    Ok(())
}

/// A read may only journal known URIs. Mutations also update recursive
/// sources, and the Console route must still identify the Console service.
pub(super) enum Browser<'a> {
    Connected(&'a str),
    Console,
}

pub(super) struct Observation<'a> {
    pub(super) agent: i32,
    pub(super) connection: i32,
    pub(super) stamp: &'a str,
    pub(super) started: chrono::DateTime<chrono::Utc>,
}

impl Observation<'_> {
    pub(super) async fn record(
        self,
        db: &mut PgConnection,
        browser: Browser<'_>,
        result: &serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        use serde_json::json;
        let payload = if let Some(hits) = result["hits"].as_array() {
            let entries = hits.iter().map(|hit| &hit["resource"]).collect::<Vec<_>>();
            let uri = match browser {
                Browser::Connected(reference) => json!(reference),
                Browser::Console => result["uri"].clone(),
            };
            json!({"kind":"ResourceListing","recursive":true,
                "result":{"uri":uri,"entries":entries,"truncated":true}})
        } else if result["entries"].is_array() {
            json!({"kind":"ResourceListing","recursive":false,"result":result})
        } else {
            json!({"kind":"ResourceDescriptor","recursive":false,"result":result})
        };
        self.enqueue(db, payload, Some(browser)).await?;
        Ok(())
    }

    pub(super) async fn enqueue(
        self,
        db: &mut PgConnection,
        payload: serde_json::Value,
        browser: Option<Browser<'_>>,
    ) -> Result<bool, sqlx::Error> {
        let queued = sqlx::query(concat!(include_str!(concat!(env!("OUT_DIR"), "/live_bindings.sql")), "
            INSERT INTO public.file_observation_repairs
             (id,agent_id,connection_id,binding_stamp,runtime,started_at,payload,status,attempts,next_attempt_at)
            SELECT gen_random_uuid(),agent_id,connection_id,binding_stamp,'internal',$3,$4,'pending',0,statement_timestamp()
            FROM live_bindings WHERE connection_id=$2 AND binding_stamp=$5
               AND (NOT $6 OR indexing_mode='known_uris') AND (NOT $7 OR service_code='console')"
        ))
        .bind(self.agent)
        .bind(self.connection)
        .bind(self.started)
        .bind(payload)
        .bind(self.stamp)
        .bind(browser.is_some())
        .bind(matches!(browser, Some(Browser::Console)))
        .execute(&mut *db)
        .await?;
        if queued.rows_affected() == 0 {
            return Ok(false);
        }
        wake_repair(db).await?;
        Ok(true)
    }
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
        Observation { agent, connection, stamp, started }.enqueue(&mut db, payload, None).await
    } else {
        Ok(false)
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
