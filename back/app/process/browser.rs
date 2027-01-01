//! Bounded public fields only. Definition and run visibility is rechecked on every read.
use super::run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG, visible_run_projection};
use crate::core::{http::ApiError, user::Actor};
use serde_json::Value;
use sqlx::{Postgres, Transaction};

pub enum Target<'a> {
    Runs(Option<uuid::Uuid>),
    Definitions(Option<&'a str>, bool),
}

pub async fn resources(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent: i32,
    management: bool,
    target: Target<'_>,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<Vec<Value>, ApiError> {
    let user = actor.user.id;
    let (global, admin) = if management {
        super::run_access::lock_management(db, user, actor.role_id).await?
    } else {
        (false, false)
    };
    let acting = (!management).then_some(agent);
    match target {
        Target::Runs(id) => {
            let mut sql=visible_run_projection(
                "jsonb_build_object('id',r.id,'label',coalesce(nullif(r.launch_snapshot->>'process_label',''),d.label),
                 'process_id',r.process_id,'engine_code',r.engine_code,'status',r.status,'created_at',r.created_at,
                 'workflow_id',d.engine_process_id,'started_at',r.started_at,'finished_at',r.finished_at,'updated_at',r.updated_at)
                 || CASE WHEN $1::uuid IS NOT NULL AND r.engine_code='galaris' THEN
                    jsonb_build_object('data',r.data,'data_revision',r.data_revision,
                    'data_uri','galaris://processes/runs/'||r.id||'/data',
                    'output',r.output,'error',r.error_message,'error_code',r.error_code,
                    'definition_revision',r.launch_snapshot#>'{definition,revision}',
                    'paused',coalesce(r.engine_metadata#>'{native,paused}','false'::jsonb),
                    'page',1,'page_size',greatest(1,(SELECT count(*) FROM public.process_node_runs n WHERE n.run_id=r.id)),
                    'total',(SELECT count(*) FROM public.process_node_runs n WHERE n.run_id=r.id),
                    'nodes',coalesce((SELECT jsonb_agg(n ORDER BY n.admission_order,n.id) FROM
                        (SELECT id,node_key,occurrence,admission_order,status,started_at,finished_at
                         FROM public.process_node_runs WHERE run_id=r.id ORDER BY admission_order,id) n),'[]'::jsonb),
                    'events',coalesce((SELECT jsonb_agg(e ORDER BY e.id) FROM
                        (SELECT id,event_type AS type,payload FROM public.process_run_events
                         WHERE run_id=r.id AND event_type<>'run.inputs.provenance' ORDER BY id) e),'[]'::jsonb))
                 ELSE '{}'::jsonb END",
                "",
                "($1::uuid IS NULL OR r.id=$1) AND (strpos(lower(concat_ws(' ',d.label,d.engine_process_id,r.status,r.id::text)),lower($6))>0)");
            sql.push_str(" ORDER BY r.created_at DESC,r.id OFFSET $7 LIMIT $8");
            Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(id)
                .bind(user)
                .bind(global)
                .bind(acting)
                .bind(admin)
                .bind(query)
                .bind(i64::try_from(offset).unwrap_or(i64::MAX))
                .bind(i64::try_from(limit).unwrap_or(i64::MAX))
                .fetch_all(&mut **db)
                .await?)
        }
        Target::Definitions(id, native) => {
    let engines = crate::app::process::capabilities::engines::catalogue(db, false).await?;
            let sql=format!("{PRINCIPALS}
                SELECT jsonb_build_object('workflow_id',d.engine_process_id,'definition_id',d.id,
                  'native_code',d.code,'label',d.label,'description',d.description,'service_id',d.service_id,
                  'service_code',$11::jsonb->d.service_id::text->>'code','revision',d.revision,'created_at',d.created_at,'updated_at',d.updated_at)
                FROM public.process_definitions d  {SHARE_CONFIG}
                WHERE $11::jsonb ? d.service_id::text AND d.deleted_at IS NULL AND NOT d.archived AND NOT starts_with(d.engine_process_id,'agent_admin:')
                 AND ((d.code IS NULL AND d.agent_id=$6) OR (d.code IS NOT NULL AND d.bpmn_xml IS NOT NULL AND {NATIVE_ACL}))
                 AND ($1::text IS NULL OR CASE WHEN $7 THEN d.code ELSE d.engine_process_id END=$1)
                 AND strpos(lower(concat_ws(' ',d.label,d.code,d.description,d.engine_process_id)),lower($8))>0
                ORDER BY d.label,d.engine_process_id,d.id OFFSET $9 LIMIT $10");
            Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(id)
                .bind(user)
                .bind(global)
                .bind(acting)
                .bind(admin)
                .bind(agent)
                .bind(native)
                .bind(query)
                .bind(i64::try_from(offset).unwrap_or(i64::MAX))
                .bind(i64::try_from(limit).unwrap_or(i64::MAX)).bind(engines)
                .fetch_all(&mut **db)
                .await?)
        }
    }
}
