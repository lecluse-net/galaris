//! Agent-facing run observations never refresh an engine or start a worker.
use super::super::run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG};
use crate::app::harness::contracts::InferenceError;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
type Result<T> = std::result::Result<T, InferenceError>;
const PAGE: i64 = 50;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Process run page.");

fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

#[derive(sqlx::FromRow)]
struct Entry {
    process_id: i32,
    engine_code: String,
    summary: Value,
}

fn protect_text(row: &mut Value, fields: &[&str]) {
    for &field in fields {
        if let Some(text) = row[field].as_str() {
            row[field] = json!(super::safe(text));
        }
    }
}

async fn visible(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Option<Uuid>,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Entry>> {
    // Personal launch is sufficient only for external runs. A native run
    // inherits the current definition's sharing policy, even for its launcher.
    let delegated = super::delegation(tx, agent).await?;
    let sql = format!(
        "{PRINCIPALS}
         SELECT r.process_id,r.engine_code,jsonb_build_object(
            'id',r.id,'label',d.label,'status',r.status,'created_at',r.created_at,
            'workflow_id',d.engine_process_id,'resource_uri','galaris://processes/runs/'||r.id
         ) AS summary
         FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
         {SHARE_CONFIG}
         WHERE r.deleted_at IS NULL AND d.deleted_at IS NULL
           AND NOT starts_with(d.engine_process_id,'agent_admin:')
           AND ($1::uuid IS NULL OR r.id=$1)
           AND ($6::int[] IS NULL OR r.launcher_agent_id=ANY($6)
             OR CASE WHEN r.engine_code='galaris' THEN d.code IS NOT NULL AND {NATIVE_ACL}
                     ELSE r.launcher_agent_id=$4 END)
           AND ($7='' OR strpos(lower(d.label),lower($7))>0
              OR strpos(lower(d.engine_process_id),lower($7))>0
              OR strpos(lower(r.status),lower($7))>0 OR strpos(r.id::text,lower($7))>0)
         ORDER BY r.created_at DESC,r.id OFFSET $8 LIMIT $9 FOR SHARE OF r,d"
    );
    let read = || {
        sqlx::query_as::<_, Entry>(&sql)
            .bind(id)
            .bind(None::<i32>)
            .bind(false)
            .bind(agent)
            .bind(false)
            .bind(delegated.as_deref())
            .bind(query)
            .bind(offset.max(0))
            .bind(limit.clamp(1, 501))
    };
    let mut rows = read().fetch_all(&mut **tx).await.map_err(storage)?;
    let definitions: Vec<i32> = rows.iter()
        .filter(|row| row.engine_code == "galaris")
        .map(|row| row.process_id)
        .collect();
    // A grant can change between selecting the page and locking its evidence.
    // Recheck the selection after acquiring those locks, including page order.
    if !definitions.is_empty() {
        super::lock_sharing(tx, agent, &definitions).await?;
        let current = read().fetch_all(&mut **tx).await.map_err(storage)?;
        if rows.iter().map(|r| &r.summary["id"]).ne(current.iter().map(|r| &r.summary["id"])) {
            return Err(InferenceError::Forbidden);
        }
        rows = current;
    }
    for row in &mut rows {
        protect_text(&mut row.summary, &["label", "workflow_id", "status"]);
    }
    Ok(rows)
}

pub(crate) async fn matching(
    tx: &mut Tx<'_>,
    agent: i32,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>> {
    Ok(visible(tx, agent, None, query, offset, limit)
        .await?
        .into_iter()
        .map(|row| row.summary)
        .collect())
}

async fn entry(tx: &mut Tx<'_>, agent: i32, id: Uuid) -> Result<Entry> {
    visible(tx, agent, Some(id), "", 0, 1)
        .await?
        .pop()
        .ok_or(InferenceError::Forbidden)
}

/// Data, attachments and provenance are native resources only.
pub(super) async fn authorize(tx: &mut Tx<'_>, agent: i32, id: Uuid) -> Result<()> {
    if entry(tx, agent, id).await?.engine_code != "galaris" {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

pub(crate) async fn data(tx: &mut Tx<'_>, agent: i32, id: Uuid) -> Result<(Value, i32)> {
    authorize(tx, agent, id).await?;
    sqlx::query_as("SELECT data,data_revision FROM public.process_runs WHERE id=$1")
        .bind(id)
        .fetch_one(&mut **tx)
        .await
        .map_err(storage)
}

pub(crate) async fn fetch(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Uuid,
    page: i64,
    after_event: i64,
) -> Result<Value> {
    if page < 1 || after_event < 0 {
        return Err(INVALID);
    }
    let end = page.checked_mul(PAGE).ok_or(INVALID)?;
    let offset = end - PAGE;
    let row = entry(tx, agent, id).await?;
    let native = row.engine_code == "galaris";
    if !native && (page != 1 || after_event != 0) {
        return Err(INVALID);
    }
    // Select public facts explicitly. Raw snapshots, callback material,
    // arbitrary outputs, occurrence contexts and event payloads stay private.
    let mut detail: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('process_id',process_id,'engine_code',engine_code,
          'service_code',engine_code,'started_at',started_at,'finished_at',finished_at,
          'updated_at',updated_at,'error_code',error_code,
          'duration_seconds',CASE WHEN finished_at IS NOT NULL THEN
            greatest(0,extract(epoch FROM finished_at-created_at)) END)
         || CASE WHEN engine_code='galaris' THEN jsonb_build_object(
            'paused',engine_metadata#>'{native,paused}' IS NOT DISTINCT FROM 'true'::jsonb,
            'data_revision',data_revision,
            'definition_revision',CASE WHEN jsonb_typeof(launch_snapshot#>'{definition,revision}')='number'
                THEN launch_snapshot#>'{definition,revision}' END,
            'data_uri','galaris://processes/runs/'||id||'/data',
            'attachments_uri','galaris://processes/runs/'||id||'/attachments/')
         ELSE '{}'::jsonb END
         FROM public.process_runs WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await
    .map_err(storage)?;
    protect_text(&mut detail, &["engine_code","service_code","error_code"]);
    let mut view = row.summary;
    view.as_object_mut().ok_or(InferenceError::Storage)?
        .append(detail.as_object_mut().ok_or(InferenceError::Storage)?);
    if !native {
        return Ok(view);
    }
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM public.process_node_runs WHERE run_id=$1")
        .bind(id)
        .fetch_one(&mut **tx)
        .await
        .map_err(storage)?;
    let mut nodes: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id',id,'node_key',node_key,'status',status,
            'started_at',started_at,'finished_at',finished_at,
            'iteration',CASE WHEN jsonb_typeof(coalesce(context#>'{loop,index}',context->'foreach_index'))='number'
                THEN coalesce(context#>'{loop,index}',context->'foreach_index') END)
         FROM public.process_node_runs WHERE run_id=$1
         ORDER BY admission_order,id OFFSET $2 LIMIT $3 FOR SHARE",
    )
    .bind(id).bind(offset).bind(PAGE)
    .fetch_all(&mut **tx).await.map_err(storage)?;
    let mut events: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id',id,'type',event_type,'created_at',created_at)
         FROM public.process_run_events
         WHERE run_id=$1 AND id>$2::bigint AND event_type<>'run.inputs.provenance'
         ORDER BY id LIMIT $3 FOR SHARE",
    )
    .bind(id).bind(after_event).bind(PAGE)
    .fetch_all(&mut **tx).await.map_err(storage)?;
    for node in &mut nodes {
        protect_text(node, &["node_key","status"]);
    }
    for event in &mut events {
        protect_text(event, &["type"]);
    }
    let cursor = events.last().and_then(|event| event["id"].as_i64()).unwrap_or(after_event);
    view["page"] = json!(page);
    view["total"] = json!(total);
    view["page_size"] = json!(PAGE);
    view["next_node_page"] = json!((total > end).then_some(page + 1));
    view["event_cursor"] = json!(cursor);
    view["next_event_cursor"] = json!((events.len() == PAGE as usize).then_some(cursor));
    view["nodes"] = Value::Array(nodes);
    view["events"] = Value::Array(events);
    Ok(view)
}

#[cfg(test)]
pub(super) async fn fixture(
    tx: &mut Tx<'_>,
) -> std::result::Result<(i32, i32, Uuid, Uuid), sqlx::Error> {
    let tag = Uuid::new_v4().simple().to_string();
    let (owner, viewer): (i32, i32) = sqlx::query_as(
        "WITH manager AS (
             INSERT INTO public.users(email,hashed_password,is_active)
             VALUES($1,'unused',true) RETURNING id
         ), t AS (
             INSERT INTO public.titles(label,gender) VALUES('Synthetic','N') RETURNING id
         ), a AS (
             INSERT INTO public.agents(user_id,title_id,code,first_name,last_name)
             SELECT manager.id,t.id,$2::text||n,'Synthetic','Process' FROM manager,t,generate_series(1,2) n
             RETURNING id
         ) SELECT min(id),max(id) FROM a",
    )
    .bind(format!("run-{tag}@example.invalid"))
    .bind(&tag)
    .fetch_one(&mut **tx)
    .await?;
    let run = Uuid::new_v4();
    let share = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES('galaris','Galaris','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "WITH sharing AS (
            INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'process') RETURNING id
         ), permission AS (
            INSERT INTO public.share_grants(id,share_id,agent_id)
            SELECT gen_random_uuid(),id,$2 FROM sharing
         ), definition AS (
            INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,code,share_id,share_kind)
            SELECT $3,s.id,$4,'Synthetic run %_',$4,sharing.id,'process'
            FROM public.services s,sharing WHERE s.code='galaris' RETURNING id
         )
         INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,
             callback_token,status,launch_snapshot,engine_metadata,raw_snapshot)
         SELECT $5,id,$3,'galaris',$4,'private-synthetic','running',
             jsonb_build_object('private','private-synthetic'),
             jsonb_build_object('private','private-synthetic'),
             jsonb_build_object('private','private-synthetic') FROM definition",
    )
    .bind(share)
    .bind(viewer)
    .bind(owner)
    .bind(format!("run-{tag}"))
    .bind(run)
    .execute(&mut **tx)
    .await?;
    Ok((owner, viewer, run, share))
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_directory_runs_rechecks_sharing_and_pages_public_events()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    use crate::core::{database, settings::Settings};
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (owner, viewer, run, share) = fixture(&mut tx).await?;
    // A native launcher must not retain access merely by having started it.
    sqlx::query("UPDATE public.process_runs SET launcher_agent_id=$2,data=$3 WHERE id=$1")
        .bind(run)
        .bind(viewer)
        .bind(json!({"amount":{"type":"int","value":12}}))
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO public.process_node_runs
            (id,run_id,node_key,occurrence,admission_order,status,context,output)
         SELECT gen_random_uuid(),$1,'step-'||i,i::text,i,'success',
            jsonb_build_object('private','private-synthetic','foreach_index',i),
            jsonb_build_object('private','private-synthetic')
         FROM generate_series(1,51) i",
    )
    .bind(run)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.process_run_events(run_id,source,event_type,payload)
         SELECT $1,'native',CASE WHEN i=0 THEN 'run.inputs.provenance' ELSE 'step.'||i END,
            jsonb_build_object('private','private-synthetic')
         FROM generate_series(0,51) i ORDER BY i",
    )
    .bind(run)
    .execute(&mut *tx)
    .await?;
    let rows = matching(&mut tx, viewer, "RUN %_", 0, 1).await?;
    assert_eq!(rows[0]["id"], json!(run));
    assert_eq!(data(&mut tx, viewer, run).await?.0["amount"]["value"], 12);
    let first = fetch(&mut tx, viewer, run, 1, 0).await?;
    assert_eq!(first["total"], 51);
    assert_eq!(first["next_node_page"], 2);
    assert_eq!(first["nodes"][49]["iteration"], 50);
    assert_eq!(first["events"][0]["type"], "step.1");
    assert_eq!(first["events"][49]["type"], "step.50");
    assert!(!first.to_string().contains("private-synthetic"));
    let cursor = first["next_event_cursor"].as_i64().unwrap();
    let second = fetch(&mut tx, viewer, run, 2, cursor).await?;
    assert_eq!(second["nodes"][0]["node_key"], "step-51");
    assert_eq!(second["events"][0]["type"], "step.51");
    assert!(second["next_event_cursor"].is_null());
    assert!(second["next_node_page"].is_null());
    assert!(matches!(fetch(&mut tx, owner, run, i64::MAX, 0).await, Err(InferenceError::InvalidRequest(_))));
    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1")
        .bind(share)
        .execute(&mut *tx)
        .await?;
    assert!(matching(&mut tx, viewer, &run.to_string(), 0, 1).await?.is_empty());
    assert!(matches!(fetch(&mut tx, viewer, run, 1, 0).await, Err(InferenceError::Forbidden)));
    assert!(matches!(data(&mut tx, viewer, run).await, Err(InferenceError::Forbidden)));
    assert_eq!(fetch(&mut tx, owner, run, 1, 0).await?, first);

    // The launcher rule for external engines is independent of native grants.
    let external = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token)
         SELECT $2,process_id,$3,'n8n',$2::uuid::text,'private-synthetic' FROM public.process_runs WHERE id=$1",
    )
    .bind(run)
    .bind(external)
    .bind(viewer)
    .execute(&mut *tx)
    .await?;
    let observed = fetch(&mut tx, viewer, external, 1, 0).await?;
    assert_eq!(observed["engine_code"], "n8n");
    assert!(!observed.to_string().contains("private-synthetic"));
    assert!(matches!(fetch(&mut tx, owner, external, 1, 0).await, Err(InferenceError::Forbidden)));
    assert!(matches!(fetch(&mut tx, viewer, external, 2, 0).await, Err(InferenceError::InvalidRequest(_))));
    assert!(matches!(data(&mut tx, viewer, external).await, Err(InferenceError::Forbidden)));
    tx.rollback().await?;
    Ok(())
}
