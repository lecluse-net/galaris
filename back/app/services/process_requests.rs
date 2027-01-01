use super::{deferred, management_read, native_capabilities::{self, ResourceScope, PROCESS_START}};
use crate::app::{connection::capabilities, process::capabilities::engines::*};
use crate::core::http::ApiError;
use sqlx::PgConnection;

pub(crate) fn subscribe() {
    use crate::app::process::capabilities::{VISIBILITY, Visibility};
    VISIBILITY.subscribe(|(db, agent)| Box::pin(async move {
        // Read-only inspections and writes use the same local account policy.
        let (ambiguous, launchers) = sqlx::query_as(
            "WITH accounts AS (
                SELECT scope.param_value AS level FROM public.connections c
                JOIN public.services s ON s.id=c.service_id AND s.code='process'
                LEFT JOIN public.connection_params scope ON scope.connection_id=c.id
                    AND scope.param_name='services.management_scope'
                WHERE c.agent_id=$1 AND c.active
             )
             SELECT count(*)>1, CASE
               WHEN count(*)=1 AND bool_or(level='all') THEN NULL::integer[]
               WHEN count(*)=1 AND bool_or(level='team') THEN ARRAY(
                 SELECT launcher.id FROM public.agents launcher
                 WHERE launcher.deleted_at IS NULL AND (launcher.id=$1 OR EXISTS (
                   SELECT FROM public.agent_team_peers m JOIN public.agents actor ON actor.id=m.agent_id
                   WHERE m.peer_id=launcher.id AND actor.id=$1 AND actor.deleted_at IS NULL)))
               ELSE ARRAY[]::integer[] END FROM accounts"
        ).bind(agent).fetch_one(db).await?;
        Ok(Visibility { ambiguous, launchers })
    })).expect("unique process visibility responder");
    LIST.subscribe(|(source, codes)| Box::pin(async move {
        let rows = match source {
            Catalogue::Cached(pool) => management_read::references(pool, codes).await?,
            Catalogue::Assigned(db, ids, lock) => {
                let sql = if lock {
                    "SELECT id,code,label FROM public.services WHERE id=ANY($1) ORDER BY id FOR SHARE"
                } else {
                    "SELECT id,code,label FROM public.services WHERE id=ANY($1) ORDER BY id"
                };
                sqlx::query_as(sql).bind(ids).fetch_all(db).await?
            }
            Catalogue::Snapshot(db) => management_read::references_in(db, codes).await?,
        };
        Ok(rows.into_iter().map(|row| EngineReference {
            id: row.id, code: row.code, label: row.label,
        }).collect())
    })).expect("unique service catalogue responder");
    ID.subscribe(|(db, code)| Box::pin(management_read::lock_by_code(db, code)))
        .expect("unique service id responder");
    CODE.subscribe(|(db, id)| Box::pin(management_read::lock_code(db, id)))
        .expect("unique service code responder");
    STAMP.subscribe(|(db, code)| Box::pin(management_read::lock_stamp(db, code)))
        .expect("unique service version responder");
    AUTOMATIC.subscribe(|(db, agent)| Box::pin(automatic_start(db, agent)))
        .expect("unique launch access responder");

    SCOPE.subscribe(|(tx, agent)| Box::pin(async move {
        Ok(match native_capabilities::resource_scope(tx, agent, "process").await? {
            ResourceScope::Personal => Some(Vec::new()),
            ResourceScope::Team(ids) => Some(ids),
            ResourceScope::All => None,
        })
    })).expect("unique process scope responder");
    RECONCILE.subscribe(|(db, key, permit, agent, receipt, success)| Box::pin(async move {
        let outcome = if success { deferred::Outcome::Completed } else { deferred::Outcome::Failed };
        deferred::reconcile_dispatch_in(db, key, permit, agent, &receipt, outcome).await
            .map_err(|error| match error {
                deferred::Error::Storage(db) => db.into(),
                deferred::Error::Closed | deferred::Error::InvalidSnapshot => ApiError::internal(),
            })
    })).expect("unique dispatch reconciliation responder");
}

// No one-action approval is active in a scheduled job. The built-in
// process_start declaration defaults to Ask, so only an Enabled policy permits it.
async fn automatic_start(db: &mut PgConnection, agent: i32) -> Result<bool, sqlx::Error> {
    match capabilities::lock_agent_enabled(db, agent, "process", PROCESS_START.capability()).await {
        Ok(enabled) => Ok(enabled),
        Err(capabilities::Error::Storage(error)) => Err(error),
        Err(_) => Ok(false),
    }
}
