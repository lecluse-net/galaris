use super::super::capabilities::{ROOM_RUNS, engines, unavailable};
use sqlx::PgConnection;
use uuid::Uuid;

type Hint = (String, String, String, String, bool);

pub async fn dispatch_hints(
    db: &mut PgConnection,
    agent: i32,
    user: i32,
    room: Option<Uuid>,
    pending: bool,
    prepare: bool,
) -> Result<Vec<Hint>, sqlx::Error> {
    let mut hints = Vec::new();
    if pending {
        let linked = match room {
            Some(room) => Some(ROOM_RUNS.emit((&mut *db, room, user)).await.map_err(unavailable)??),
            None => None,
        };
        hints = sqlx::query_as(RUNS).bind(agent).bind(user).bind(linked).fetch_all(&mut *db).await?;
    }
    if prepare {
        let engine = engines::lock_by_code(db, "galaris").await?;
        hints.extend(sqlx::query_as::<_, Hint>(DEFINITIONS).bind(agent).bind(engine).fetch_all(db).await?);
    }
    Ok(hints)
}

/// Prefer live runs over a new launch. The query never projects variables,
/// input dossiers, answers or process bodies.
const RUNS: &str = "
    SELECT 'run','galaris://processes/runs/'||r.id,d.label,r.status,false
    FROM process_runs r
    JOIN process_definitions d ON d.id=r.process_id AND d.deleted_at IS NULL AND d.code IS NOT NULL
    JOIN share_configs c ON c.id=d.share_id AND c.deleted_at IS NULL AND c.resource_kind='process'
    WHERE r.launcher_agent_id=$1 AND r.requester_user_id=$2 AND r.deleted_at IS NULL AND r.engine_code='galaris' AND r.status IN ('waiting','running','queued')
      AND EXISTS (SELECT FROM share_effective_access e WHERE e.share_id=c.id AND e.agent_id=$1)
      AND ($3::uuid[] IS NULL OR r.id=ANY($3))
    ORDER BY (r.status='waiting') DESC,r.created_at DESC,r.id";

const DEFINITIONS: &str = "
    SELECT 'workflow',d.engine_process_id,d.label,'',false
    FROM process_definitions d WHERE d.agent_id=$1 AND d.service_id=$2 AND d.deleted_at IS NULL AND NOT d.archived AND d.code IS NOT NULL
      AND d.engine_process_id <> ''
      AND NOT starts_with(d.engine_process_id,'agent_admin:')
      AND NOT starts_with(d.engine_process_id,'service_admin:')
      AND EXISTS (SELECT FROM share_effective_access e WHERE e.share_id=d.share_id AND e.agent_id=$1)
    ORDER BY d.id DESC";
