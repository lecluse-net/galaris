use super::*;
use crate::app::{
    agent::directory::{active_team_agent_ids, profile},
    contact, conversation,
    services::native_capabilities::local_management_scope,
    voice,
};

// Delegation is a local setting of the exact native service, never a global
// parameter or a consequence of managing the caller's human account.
async fn owners(tx: &mut Tx, agent: i32, service: &str) -> Result<Option<Vec<i32>>, ApiError> {
    let active: Vec<i32> = sqlx::query_scalar(
        "SELECT c.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.active AND s.code=$2 LIMIT 2 FOR SHARE OF c,s",
    )
    .bind(agent)
    .bind(service)
    .fetch_all(&mut **tx)
    .await?;
    let [id] = active.as_slice() else {
        return Ok(Some(vec![agent]));
    };
    match local_management_scope(tx, *id)
        .await
        .map_err(|_| ApiError::internal())?
        .as_deref()
    {
        Some("all") => Ok(None),
        Some("team") => Ok(Some(active_team_agent_ids(tx, agent).await?)),
        _ => Ok(Some(vec![agent])),
    }
}

// Only personal text whose authority is entirely on this item. Managed,
// sealed and evidence-backed memories require their source owner's resolver.
const MEMORY_SELECT:&str="
 SELECT jsonb_build_object('id',m.id,'name',coalesce(nullif(m.metadata->>'memory_filename',''),m.title),
    'media_type',m.media_type,'size',m.size_bytes,'revision',m.revision,
    'updated_at',m.updated_at,'checksum',m.content_hash,
    'metadata',jsonb_build_object('temporal',m.temporal,'node_kind',m.node_kind,
        'document_format','text','folder',coalesce(m.metadata->>'document_path',''),
        'content_profile','rich-text','content_profile_version',m.content_profile_version,
        'offset_unit',CASE WHEN m.media_type='text/html' THEN 'block' ELSE 'character' END),
    'content',CASE WHEN $2::text IS NOT NULL THEN m.content END)
 FROM public.memory_items m
 WHERE m.owner_agent_id=$1 AND m.node_kind='memory' AND m.deleted_at IS NULL
   AND m.provider_code='native' AND m.content_type='text' AND m.content IS NOT NULL
   AND NOT m.source_managed AND m.metadata->>'evidence_validator' IS NULL
   AND NOT EXISTS(SELECT FROM public.memory_sources s WHERE s.item_id=m.id AND s.metadata->>'evidence_validator' IS NOT NULL)
   AND NOT EXISTS(SELECT FROM public.memory_contact_items c WHERE c.item_id=m.id)
   AND NOT EXISTS(SELECT FROM public.memory_topic_contact_items c WHERE c.item_id=m.id)
   AND (m.valid_from IS NULL OR m.valid_from<=statement_timestamp())
   AND (m.valid_until IS NULL OR m.valid_until>statement_timestamp())
   AND ($2::text IS NULL OR m.id=$2::text::uuid)
   AND ($3='' OR strpos(lower(m.title),lower($3))>0 OR strpos(lower(m.metadata->>'memory_filename'),lower($3))>0)
 ORDER BY m.updated_at DESC NULLS LAST,m.created_at DESC,m.id";

const TOPICS:&str="
 SELECT jsonb_build_object('id',t.id,'title',t.title,'description',CASE WHEN $2::text IS NOT NULL THEN t.description END,
    'revision',t.revision,'keywords',t.keywords,'memory_item_id',t.memory_item_id,
    'created_at',t.created_at,'updated_at',t.updated_at)
 FROM public.topics t WHERE t.deleted_at IS NULL AND ($2::text IS NULL OR t.id=$2::text::uuid)
 AND EXISTS(SELECT FROM public.connections c JOIN public.services s ON s.id=c.service_id
       WHERE c.agent_id=$1 AND c.active AND s.code='topic')
 AND ($3='' OR strpos(lower(t.title),lower($3))>0 OR strpos(lower(t.description),lower($3))>0)
 ORDER BY t.title,t.id";

const CODE:&str="
 SELECT jsonb_build_object('id',w.id,'label',w.label,'branch',w.branch,'head',w.head,
    'uri','galaris://code/'||w.id,'description','Current shared Git checkout; this reference is not a historical snapshot.')
 FROM public.code_workspaces w JOIN public.code_grants g ON g.workspace_id=w.id
 WHERE g.agent_id=$1 AND ($2::text IS NULL OR w.id=$2::text::uuid)
 AND ($3='' OR strpos(lower(w.label),lower($3))>0)
 ORDER BY w.created_at DESC,w.id";

const CALENDAR:&str="
 SELECT jsonb_build_object('id',f.id,'uri','galaris://calendar/'||f.id,'agent_id',c.agent_id,
   'label',f.label,'owner_label',f.owner_label,'source_kind',f.source_kind,'timezone',f.timezone,
   'active',f.active,'writable',f.writable,'created_at',f.created_at,'updated_at',f.updated_at)
 FROM public.calendar_feeds f JOIN public.connections c ON c.id=f.connection_id
 WHERE c.active AND ($1::integer[] IS NULL OR c.agent_id=ANY($1)) AND ($2::text IS NULL OR f.id=$2::text::integer)
 AND ($3='' OR strpos(lower(f.label),lower($3))>0 OR strpos(lower(f.owner_label),lower($3))>0)
 ORDER BY f.label,f.id";

const AGENTS: &str = "
 SELECT jsonb_build_object('id',a.id,'title',a.first_name||' '||a.last_name)
 FROM public.agents a JOIN public.agents actor ON actor.id=$1 AND actor.deleted_at IS NULL
 WHERE a.deleted_at IS NULL AND ($2::text IS NULL OR a.id=$2::text::integer)
 AND ($3='' OR strpos(lower(a.first_name||' '||a.last_name),lower($3))>0)
 ORDER BY a.id";

const WORK:&str="
 SELECT jsonb_build_object('id',w.id,'label',w.label,'revision',w.revision,'status',w.status,
    'paused',w.paused,'agent_id',w.agent_id,'requester_agent_id',w.requester_agent_id,
    'created_at',w.created_at,'updated_at',w.updated_at,'resource_uri','galaris://work/'||w.id)
 || CASE WHEN $2::text IS NULL THEN '{}'::jsonb ELSE
    jsonb_build_object('objective',w.objective,'objective_media_type',w.objective_media_type,
      'content_profile','rich-text','content_profile_version',1,'feedback',w.feedback,
      'cost',w.cost,'effort',w.effort,'ai',w.ai,'auto_approve',w.auto_approve,'goal_id',w.goal_id,
      'topic_id',w.topic_id,'parent_id',w.parent_id,'source_work_id',w.source_work_id,
      'forced_route',w.forced_route,'forced_effort',w.forced_effort,'reasoning_effort_override',w.reasoning_effort_override,
      'requester_user_id',w.requester_user_id,'messenger_message_id',w.messenger_message_id,
      'message_platform',w.message_platform,'message_group_id',w.message_group_id,'plan',w.plan)
    END
 FROM public.work w WHERE w.deleted_at IS NULL AND (w.agent_id=$1 OR w.requester_agent_id=$1)
    AND ($2::text IS NULL OR w.id=$2::text::uuid)
    AND ($3='' OR strpos(lower(w.label),lower($3))>0 OR strpos(lower(w.objective),lower($3))>0
       OR strpos(lower(w.feedback),lower($3))>0 OR strpos(w.id::text,lower($3))>0)
 ORDER BY w.updated_at DESC,w.created_at DESC,w.id DESC";

const GOAL:&str="
 SELECT jsonb_build_object('id',g.id,'title',g.title,'revision',g.revision,'status',g.status,
    'agent_id',g.agent_id,'created_at',g.created_at,'updated_at',g.updated_at,'resource_uri','galaris://goal/'||g.id)
 || CASE WHEN $2::text IS NULL THEN '{}'::jsonb ELSE
    jsonb_build_object('description',g.description,'tracking_document_id',g.tracking_document_id,
        'tracking_content',d.content,'content_media_type','text/html','content_profile','rich-text',
        'content_profile_version',1,'cycle_delay_seconds',g.cycle_delay_seconds,
        'parent_goal_id',g.parent_goal_id,'next_cycle_at',g.next_cycle_at,'completed_at',g.completed_at,
        'last_error',g.last_error,'pause_reason',g.pause_reason,'schedule_enabled',g.schedule_enabled,
        'schedule',g.schedule,'recurrence',g.recurrence,'process_definition_id',g.process_definition_id)
    END
 FROM public.goals g LEFT JOIN public.documents d ON d.id=g.tracking_document_id
    AND d.owner_agent_id=g.agent_id AND d.deleted_at IS NULL AND d.deletion_protected AND d.media_type='text/html'
 WHERE g.deleted_at IS NULL AND ($1::integer[] IS NULL OR g.agent_id=ANY($1)) AND ($2::text IS NULL OR g.id=$2::text::uuid)
    AND ($3='' OR strpos(lower(g.title),lower($3))>0 OR strpos(lower(g.description),lower($3))>0
       OR strpos(g.id::text,lower($3))>0)
 ORDER BY g.updated_at DESC,g.created_at DESC,g.id DESC";

const CYCLE:&str="
 SELECT jsonb_build_object('id',c.id,'goal_id',c.goal_id,'sequence',c.sequence,'status',c.status,
    'label',lpad(c.sequence::text,greatest(4,length(c.sequence::text)),'0'),
    'work_id',c.work_id,'trigger_kind',c.trigger_kind,'verdict',c.verdict,'reason',c.reason,
    'progress_changed',c.progress_changed,'progress_summary',c.progress_summary,
    'evidence',c.evidence,'work_finished_at',c.work_finished_at,'work_cost',c.work_cost,
    'judge_cost',c.judge_cost,'created_at',c.created_at,'updated_at',c.updated_at,
    'judge_finished_at',c.judge_finished_at,'resource_uri','galaris://goal_cycle/'||c.id)
 FROM public.goal_cycles c JOIN public.goals g ON g.id=c.goal_id
 WHERE g.deleted_at IS NULL AND ($1::integer[] IS NULL OR g.agent_id=ANY($1)) AND c.id=$2::text::uuid AND $3=''";

const ROUNDS:&str="
 SELECT jsonb_build_object('id',t.id,'status',t.status,'created_at',t.created_at,'finished_at',t.finished_at,
     'label',CASE WHEN t.voice_session_id IS NULL THEN 'Text' ELSE 'Voice' END ||
     CASE WHEN nullif(r.label,'') IS NOT NULL THEN ' conversation — '||r.label ELSE ' conversation round '||t.id END)
 FROM public.conversation_rounds t JOIN public.messenger_rooms r ON r.id=t.room_id
 JOIN public.connections c ON c.id=r.connection_id
 WHERE ($1::integer[] IS NULL OR c.agent_id=ANY($1)) AND ($2::text IS NULL OR t.id=$2::text::uuid)
    AND ($3='' OR strpos(lower(r.label),lower($3))>0 OR strpos(lower(t.status),lower($3))>0 OR strpos(t.id::text,lower($3))>0
         OR EXISTS(SELECT FROM public.conversation_round_messages p JOIN public.messenger_messages m ON m.id=p.message_id
             WHERE p.round_id=t.id AND m.connection_id=c.id AND m.deleted_at IS NULL AND strpos(lower(m.text),lower($3))>0))
    AND t.voice_session_id IS ";

pub(super) async fn fetch(
    tx: &mut Tx,
    kind: &str,
    agent: i32,
    id: Option<&str>,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<Vec<Value>, ApiError> {
    let rounds;
    let sql = match kind {
        "contact" => {
            return match id {
                Some(value) => {
                    Ok(
                        contact::resources::read(tx, agent, value.parse().map_err(|_| invalid())?)
                            .await?
                            .into_iter()
                            .collect(),
                    )
                }
                None => {
                    contact::resources::list(tx, agent, query, limit as i64, offset as i64).await
                }
            };
        }
        "memory" => MEMORY_SELECT,
        "work" => WORK,
        "goal" => GOAL,
        "goal_cycle" => CYCLE,
        "topic" => TOPICS,
        "code" => CODE,
        "agent" => AGENTS,
        "calendar" => CALENDAR,
        "text" | "voice" => {
            let predicate = if kind == "text" { "NULL" } else { "NOT NULL" };
            rounds = format!("{ROUNDS}{predicate} ORDER BY t.created_at DESC,t.id DESC");
            &rounds
        }
        _ => return Err(missing()),
    };
    let statement = format!("{sql} OFFSET $4 LIMIT $5");
    let builder = sqlx::query_scalar::<_, Value>(&statement);
    let builder = match kind {
        "calendar" => builder.bind(owners(tx, agent, "calendar").await?),
        "goal" | "goal_cycle" => builder.bind(owners(tx, agent, "goal").await?),
        "text" | "voice" => builder.bind(owners(tx, agent, "service").await?),
        _ => builder.bind(agent),
    };
    Ok(builder
        .bind(id)
        .bind(query)
        .bind(offset as i64)
        .bind(limit as i64)
        .fetch_all(&mut **tx)
        .await?)
}

pub(super) async fn content(
    tx: &mut Tx,
    agent: i32,
    reference: &Reference<'_>,
    row: &mut Value,
    descriptor: &mut Value,
) -> Result<Bytes, ApiError> {
    let id = reference.id.ok_or_else(invalid)?;
    let kind = reference.kind;
    match kind {
        "memory" => {
            return Ok(Bytes::from(
                row["content"]
                    .take()
                    .as_str()
                    .ok_or_else(missing)?
                    .to_owned(),
            ));
        }
        "agent" => {
            let target = id.parse::<i32>().map_err(|_| invalid())?;
            let profile = profile::resource(tx, agent, target)
                .await
                .map_err(|_| missing())?;
            if reference.avatar {
                let bytes:Vec<u8>=sqlx::query_scalar("SELECT avatar FROM public.agents WHERE id=$1 AND deleted_at IS NULL AND avatar IS NOT NULL")
                    .bind(target).fetch_optional(&mut **tx).await?.ok_or_else(missing)?;
                let (mime, ext) = if bytes.starts_with(b"\x89PNG") {
                    ("image/png", "png")
                } else if bytes.starts_with(b"GIF8") {
                    ("image/gif", "gif")
                } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
                    ("image/webp", "webp")
                } else {
                    ("image/jpeg", "jpg")
                };
                descriptor["uri"] = json!(format!("galaris://agent/{id}/avatar"));
                descriptor["name"] = json!(format!("agent-{id}.{ext}"));
                descriptor["media_type"] = json!(mime);
                descriptor["entry_name"] = json!("avatar");
                return Ok(Bytes::from(bytes));
            }
            *row = serde_json::to_value(profile).map_err(|_| ApiError::internal())?;
        }
        "voice" | "text" => {
            let turn = id.parse().map_err(|_| invalid())?;
            let members = owners(tx, agent, "service").await?;
            let encoded = if kind == "text" {
                conversation::inspect_round(tx, None, members.as_deref(), turn).await
            } else {
                voice::inspect_turn(tx, None, members.as_deref(), turn).await
            }
            .map_err(|_| missing())?;
            *row = serde_json::from_str(&encoded).map_err(|_| ApiError::internal())?;
            row["medium"] = json!(kind);
            row["resource_uri"] = descriptor["uri"].clone();
        }
        _ => {}
    }
    if kind != "agent"
        && let Some(map) = row.as_object_mut()
    {
        map.retain(|_, v| !v.is_null());
    }
    Ok(Bytes::from(
        serde_json::to_vec_pretty(row).map_err(|_| ApiError::internal())?,
    ))
}
