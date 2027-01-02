//! Identity-bound, inbound-only Service deletion. Query fragments consist only
//! of quoted, declared schema identifiers. Values are bound as typed records.
use super::{management, not_found};
use crate::app::connection::capabilities::lock_service_policy_write;
use crate::app::{services::round_requests, services::providers::messenger, services::execution_port::work::service_deleted as work};
use crate::core::{
    authorize,
    http::{ApiError, AppState, query_flag},
    crypto::Encryption,
    user::Actor,
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use subtle::ConstantTimeEq;
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
type Rows = BTreeMap<String, BTreeSet<String>>;

const OWNED: &[&str] = &[
    "service_action_authorizations",
    "file_catalog_entries",
    "file_index_runs",
    "file_observation_repairs",
];

#[derive(sqlx::FromRow)]
struct Edge {
    parent: String,
    child: String,
    predicate: String,
    nullable: Vec<String>,
    required: bool,
    detach: bool,
}

#[derive(sqlx::FromRow)]
struct Run {
    id: Uuid,
    child: Option<Uuid>,
    label: String,
    status: String,
    output: Option<Value>,
    error_message: Option<String>,
}

struct Schema {
    keys: BTreeMap<String, Vec<String>>,
    edges: Vec<Edge>,
}

impl Schema {
    async fn read(db: &mut Tx<'_>) -> Result<Self, ApiError> {
        let tables: Vec<_> = crate::modules::ACTIVE
            .iter()
            .flat_map(|m| m.models.iter().map(|t| t.table))
            .collect();
        let keys = sqlx::query_as::<_, (String, Vec<String>)>(
            "SELECT r.relname::text,array_agg(a.attname::text ORDER BY n.i)
             FROM pg_catalog.pg_constraint f JOIN pg_catalog.pg_class r ON r.oid=f.conrelid
             CROSS JOIN LATERAL generate_subscripts(f.conkey,1) n(i)
             JOIN pg_catalog.pg_attribute a ON a.attrelid=f.conrelid AND a.attnum=f.conkey[n.i]
             WHERE f.contype='p' AND r.relnamespace='public'::regnamespace
             AND r.relname::text=ANY($1) GROUP BY r.relname",
        )
        .bind(&tables)
        .fetch_all(&mut **db)
        .await?
        .into_iter()
        .collect();
        let mut edges=sqlx::query_as::<_,Edge>(
            "SELECT p.relname::text AS parent,c.relname::text AS child,
                string_agg(format('c.%I=p.%I',a.attname,b.attname),' AND ' ORDER BY n.i) AS predicate,
                COALESCE(array_agg(quote_ident(a.attname)) FILTER(WHERE NOT a.attnotnull),'{}') AS nullable,
                bool_or(a.attnotnull) AS required,f.confdeltype='n' AS detach
             FROM pg_catalog.pg_constraint f JOIN pg_catalog.pg_class p ON p.oid=f.confrelid
             JOIN pg_catalog.pg_class c ON c.oid=f.conrelid
             CROSS JOIN LATERAL generate_subscripts(f.conkey,1) n(i)
             JOIN pg_catalog.pg_attribute a ON a.attrelid=f.conrelid AND a.attnum=f.conkey[n.i]
             JOIN pg_catalog.pg_attribute b ON b.attrelid=f.confrelid AND b.attnum=f.confkey[n.i]
             WHERE f.contype='f' AND c.relnamespace='public'::regnamespace
               AND p.relnamespace='public'::regnamespace AND c.relname::text=ANY($1)
               AND c.relname<>'desktop_mcp_requests'
             GROUP BY f.oid,p.relname,c.relname,f.confdeltype ORDER BY c.relname,f.oid")
            .bind(&tables).fetch_all(&mut **db).await?;
        // A Process owns its share policy, which is an outbound FK.
        edges.push(Edge {
            parent: "process_definitions".into(),
            child: "share_configs".into(),
            predicate: "c.id=p.share_id".into(),
            nullable: vec![],
            required: false,
            detach: false,
        });
        Ok(Self { keys, edges })
    }

    fn columns(&self, table: &str) -> Result<&[String], ApiError> {
        let names = self.keys.get(table).ok_or_else(ApiError::internal)?;
        if names.is_empty()
            || names
                .iter()
                .any(|key| !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        {
            return Err(ApiError::internal());
        }
        Ok(names)
    }
    fn matching(&self, table: &str, alias: &str) -> Result<String, ApiError> {
        let pk = self
            .columns(table)?
            .iter()
            .map(|name| format!("{alias}.\"{name}\"=k.\"{name}\""))
            .collect::<Vec<_>>()
            .join(" AND ");
        Ok(format!(
            "EXISTS(SELECT FROM jsonb_populate_recordset(NULL::public.\"{table}\",$1::jsonb) k WHERE {pk})"
        ))
    }
}

fn batch(values: &[String]) -> Result<Value, ApiError> {
    values
        .iter()
        .map(|s| serde_json::from_str::<Value>(s).map_err(|_| ApiError::internal()))
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
}

#[derive(Default)]
struct Plan {
    removed: Rows,
    detached: Rows,
}

impl Plan {
    async fn collect(
        tx: &mut Tx<'_>,
        schema: &Schema,
        id: i32,
        lock: bool,
    ) -> Result<Self, ApiError> {
        let mut plan = Plan::default();
        let root = json!({"id":id}).to_string();
        plan.removed
            .insert("services".into(), BTreeSet::from([root.clone()]));
        let mut pending = vec![("services".to_owned(), vec![root])];
        while let Some((parent, keys)) = pending.pop() {
            let filter = schema.matching(&parent, "p")?;
            for edge in schema.edges.iter().filter(|e| e.parent == parent) {
                let child = &edge.child;
                let columns = schema.columns(child)?;
                let fields = columns
                    .iter()
                    .map(|k| format!("'{k}',c.\"{k}\""))
                    .collect::<Vec<_>>()
                    .join(",");
                let detach = edge.detach && !OWNED.contains(&child.as_str());
                let rows = if detach {
                    &mut plan.detached
                } else {
                    &mut plan.removed
                };
                let known = rows.entry(child.clone()).or_default();
                let mut new = Vec::new();
                let suffix = if lock && !detach {
                    " FOR UPDATE OF c"
                } else {
                    ""
                };
                let sql = format!(
                    "SELECT jsonb_build_object({fields})::text FROM public.\"{child}\" c
                   JOIN public.\"{parent}\" p ON {} WHERE {filter} ORDER BY 1{suffix}",
                    edge.predicate
                );
                for chunk in keys.chunks(500) {
                    let found = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql.as_str()))
                        .bind(batch(chunk)?)
                        .fetch_all(&mut **tx)
                        .await?;
                    for key in found {
                        if known.insert(key.clone()) && !detach {
                            new.push(key)
                        }
                    }
                }
                if !new.is_empty() {
                    pending.push((child.clone(), new))
                }
            }
        }
        Ok(plan)
    }

    fn preview(&self, tool: &Value, key: &Encryption) -> Value {
        let mut counts = BTreeMap::<&str, usize>::new();
        for (table, keys) in &self.removed {
            if table == "services" || keys.is_empty() {
                continue;
            }
            let kind = match table.as_str() {
                "connections" => "connections",
                "connection_params" => "parameters",
                "connection_function_state"
                | "service_function_state"
                | "service_action_authorizations" => "authorizations",
                "connection_oauth" => "accounts",
                name if ["messenger_", "conversation_", "chat_", "voice_"]
                    .iter()
                    .any(|prefix| name.starts_with(prefix)) =>
                {
                    "messaging"
                }
                name if name.starts_with("process_") => "processes",
                name if name.starts_with("file_") => "fileIndex",
                name if name.starts_with("code_") => "workspaces",
                _ => "other",
            };
            *counts.entry(kind).or_default() += keys.len();
        }
        if let Some(params) = tool["global_params"]
            .as_object()
            .filter(|params| !params.is_empty())
        {
            *counts.entry("parameters").or_default() += params.len();
        }
        let detached: usize = self
            .detached
            .iter()
            .map(|(table, keys)| {
                keys.iter()
                    .filter(|k| {
                        !self
                            .removed
                            .get(table)
                            .is_some_and(|removed| removed.contains(*k))
                    })
                    .count()
            })
            .sum();
        let state = json!({"service":tool,"deleted":self.removed,"detached":self.detached});
        let version =
            hex::encode(key.authenticate(b"service-deletion-v1\0", state.to_string().as_bytes()));
        json!({"service_id":tool["id"],"version":version,"detached_count":detached,
               "deleted":counts.into_iter().map(|(kind,count)|json!({"kind":kind,"count":count})).collect::<Vec<_>>()})
    }

    async fn execute(
        &self,
        tx: &mut Tx<'_>,
        schema: &Schema,
        actor: i32,
        key: &Encryption,
    ) -> Result<(), ApiError> {
        let mut approvals = Vec::new();
        let mut tables: BTreeSet<_> = self
            .removed
            .iter()
            .filter(|(_, keys)| !keys.is_empty())
            .map(|(t, _)| t.clone())
            .collect();
        for table in &tables {
            let filter = schema.matching(table, "c")?;
            let nullable = schema
                .edges
                .iter()
                .filter(|e| e.child == *table && tables.contains(&e.parent))
                .flat_map(|e| e.nullable.iter())
                .map(|key| format!("{key}=NULL"))
                .collect::<BTreeSet<_>>();
            let keys = self.removed[table].iter().cloned().collect::<Vec<_>>();
            for chunk in keys.chunks(500) {
                let ids = batch(chunk)?;
                if table == "process_runs" {
                    let runs = sqlx::query_as::<_,Run>(sqlx::AssertSqlSafe(format!(
                        "SELECT c.id, CASE WHEN c.await_resolved_at IS NULL THEN c.await_work_id END AS child,
                            COALESCE(NULLIF(c.launch_snapshot->>'process_label',''),
                                     NULLIF(c.launch_snapshot->>'workflow_id',''),c.id::text) AS label,
                            CASE WHEN c.status IN ('success','error') THEN c.status ELSE 'cancelled' END AS status,
                            c.output,c.error_message FROM public.process_runs c WHERE {filter} ORDER BY c.id"
                    )))
                    .bind(&ids)
                    .fetch_all(&mut **tx)
                    .await?;
                    for run in runs {
                        let id = run.id;
                        if let Some(child) = run.child {
                            work::settle_process(
                                tx,
                                crate::app::services::execution_port::work::ProcessResult {
                                    run: id,
                                    child,
                                    label: run.label,
                                    status: run.status,
                                    output: run.output,
                                    error: run.error_message,
                                },
                            )
                            .await?;
                        }
                        retire_attachments(tx, id, actor).await?;
                    }
                }
                if table == "service_action_authorizations" {
                    let rows=sqlx::query_as::<_,(Uuid,i32,String)>(sqlx::AssertSqlSafe(format!(
                        "SELECT c.id,c.agent_id,c.context_key FROM public.service_action_authorizations c
                         WHERE {filter} AND c.status IN ('pending','approved') ORDER BY c.id")))
                        .bind(&ids).fetch_all(&mut **tx).await?;
                    approvals.extend(rows);
                }
                if !nullable.is_empty() {
                    let assignments = nullable.iter().cloned().collect::<Vec<_>>().join(",");
                    sqlx::query(sqlx::AssertSqlSafe(format!(
                        "UPDATE public.\"{table}\" c SET {assignments} WHERE {filter}"
                    )))
                    .bind(ids)
                    .execute(&mut **tx)
                    .await?;
                }
            }
        }
        while !tables.is_empty() {
            let leaf = tables
                .iter()
                .find(|table| {
                    !schema
                        .edges
                        .iter()
                        .any(|e| e.required && e.parent == **table && tables.contains(&e.child))
                })
                .cloned()
                .ok_or_else(conflict)?;
            let filter = schema.matching(&leaf, "c")?;
            let keys = self.removed[&leaf].iter().cloned().collect::<Vec<_>>();
            for chunk in keys.chunks(500) {
                sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM public.\"{leaf}\" c WHERE {filter}")))
                    .bind(batch(chunk)?)
                    .execute(&mut **tx)
                    .await?;
            }
            tables.remove(&leaf);
        }
        // Check the remaining wait conditions only after all confirmed rows
        // have gone. A rollback restores prompts, waits and service together.
        for (request, agent, context) in approvals {
            messenger::service_deleted::withdraw(tx, agent, request).await?;
            let released = if let Some(id) = context
                .strip_prefix("work:")
                .and_then(|s| Uuid::parse_str(s).ok())
            {
                work::release_approval(tx, agent, id).await?
            } else {
                round_requests::release(
                    tx, agent, request, &context, key,
                )
                .await?
            };
            if !released {
                return Err(conflict());
            }
        }
        Ok(())
    }
}

async fn retire_attachments(tx: &mut Tx<'_>, id: Uuid, actor: i32) -> Result<(), ApiError> {
    let prefix = format!("galaris://processes/runs/{id}/attachments/");
    let present = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.file_aliases WHERE starts_with(uri,$1))",
    )
    .bind(&prefix)
    .fetch_one(&mut **tx)
    .await?;
    if !present {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        let root = crate::core::storage::configured_file_root().ok_or_else(ApiError::internal)?;
        crate::core::storage::retire_file_references(tx, &root, &prefix, Some(actor))
            .await
            .map_err(|_| ApiError::internal())?;
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = actor;
        Err(ApiError::internal())
    }
}

fn conflict() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "Service dependencies changed or are still active",
    )
}

async fn checked(
    tx: &mut Tx<'_>,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
) -> Result<Value, ApiError> {
    if !authorize::lock_any(tx, actor.user.id, actor.role_id, &["SERVICE_EDIT"]).await? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Missing privilege"));
    }
    lock_service_policy_write(tx, id).await?;
    let tool = sqlx::query_scalar::<_, Value>(
        "SELECT to_jsonb(s) FROM public.services s WHERE s.id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| not_found(headers))?;
    if !management::can_edit_service(
        tool["code"].as_str().ok_or_else(ApiError::internal)?,
        tool["can_disable"] == true,
    ) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "System Service is read-only",
        ));
    }
    Ok(tool)
}

pub(super) async fn impact(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    let tool = checked(&mut tx, &actor, &headers, id).await?;
    let schema = Schema::read(&mut tx).await?;
    let plan = Plan::collect(&mut tx, &schema, id, false).await?;
    let response = plan.preview(
        &tool,
        state.encryption.as_deref().ok_or_else(ApiError::internal)?,
    );
    tx.commit().await?;
    Ok(Json(response))
}

#[derive(Deserialize)]
pub(super) struct Confirm {
    cascade: Option<String>,
    expected_version: Option<String>,
}

impl Plan {
    async fn remove_unreferenced(&self, tx: &mut Tx<'_>, id: i32) -> Result<(), ApiError> {
        if self.removed.iter().any(|(name, keys)| {
            !keys.is_empty() && !matches!(name.as_str(), "services" | "service_function_state")
        }) || self.detached.values().any(|keys| !keys.is_empty())
        {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "This Service still has dependencies",
            ));
        }
        sqlx::query("DELETE FROM public.services WHERE id=$1")
            .bind(id)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }
}

pub(super) async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(query): Query<Confirm>,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pool.begin().await?;
    let tool = checked(&mut tx, &actor, &headers, id).await?;
    let schema = Schema::read(&mut tx).await?;
    let plan = Plan::collect(&mut tx, &schema, id, true).await?;
    if query_flag(query.cascade.as_deref())?.unwrap_or(false) {
        let response = plan.preview(
            &tool,
            state.encryption.as_deref().ok_or_else(ApiError::internal)?,
        );
        if !bool::from(
            response["version"]
                .as_str()
                .ok_or_else(ApiError::internal)?
                .as_bytes()
                .ct_eq(
                    query
                        .expected_version
                        .as_deref()
                        .unwrap_or_default()
                        .as_bytes(),
                ),
        ) {
            return Err(conflict());
        }
        plan.execute(
            &mut tx,
            &schema,
            actor.user.id,
            state.encryption.as_deref().ok_or_else(ApiError::internal)?,
        )
        .await?;
    } else {
        plan.remove_unreferenced(&mut tx, id).await?;
    }
    crate::core::store::Invalidation::listeners(&["services", "connections", "connection_params"]).commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}
