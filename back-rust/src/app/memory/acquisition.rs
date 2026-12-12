//! Private atomic Work memories. Keep journal, source, revision and outbox
//! in the transaction that also commits the tool receipt.
use super::projection::{digest, fingerprint, snapshot_revision, stage_index};
use crate::app::{contact, harness::contracts::InferenceError};
use serde_json::{Value, json};
use sqlx::PgConnection;
type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;
use uuid::Uuid;
mod correction;
mod fact;
pub(crate) mod summary;
use fact::Draft;
const INVALID: InferenceError = InferenceError::InvalidRequest(
    "Use one structured fact for the current agent and no contact coordinates.",
);

pub(crate) fn schema() -> Value {
    json!({"type":"object","additionalProperties":false,"properties":{
        "content":{"type":"string","description":"Optional legacy JSON encoded fact."},
        "title":{"type":"string"},
        "contradicts_memory_id":{"type":["string","null"],"format":"uuid","description":"Personal memory to contradict. Both claims are preserved. Supply its current expected_revision."},
        "expected_revision":{"type":["integer","null"],"minimum":1},
        "keywords":{"anyOf":[{"type":"array","items":{"type":"string"}},{"type":["string","null"]}]},
        "temporal":{"type":["object","null"],"additionalProperties":false,"properties":{
            "year":{"type":["integer","null"]},"month":{"type":["integer","null"]},"day":{"type":["integer","null"]},
            "weekday":{"type":["integer","null"]},"hour":{"type":["integer","null"]},"minute":{"type":["integer","null"]}}},
        "fact":{"type":"object","additionalProperties":false,"required":["predicate","value"],"properties":{
            "subject_ref":{"type":"string","description":"A Contact memory:// UUID, an accessible document:// UUID or this agent. Omit for this agent."},
            "predicate":{"type":"string","minLength":1,"maxLength":80},
            "value":{"anyOf":[{"type":["string","number","boolean"]},{"type":"object","required":["ref"],"additionalProperties":false,"properties":{"ref":{"type":"string"}}}]},"unit":{"type":["string","null"]},"negated":{"type":"boolean"}
        }}
    }})
}

pub(crate) async fn available(
    db: &mut PgConnection,
    agent: i32,
    work: Uuid,
) -> Result<bool, InferenceError> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.work WHERE id=$1 AND agent_id=$2
        AND deleted_at IS NULL AND topic_id IS NULL AND contact_memory_item_id IS NULL FOR SHARE)",
    )
    .bind(work)
    .bind(agent)
    .fetch_one(db)
    .await
    .map_err(|_| InferenceError::Storage)
}

pub(crate) async fn remember(
    db: &mut Tx<'_>,
    requester: i32,
    agent: i32,
    work: Uuid,
    args: Value,
    french: bool,
) -> Result<Value, InferenceError> {
    let draft = Draft::parse(&args, agent)?;
    if contact::acquisition::contains_coordinates(db, &draft.fields())
        .await
        .map_err(|_| InferenceError::Storage)?
    {
        return Ok(
            json!({"status":"rejected","memory_id":null,"rejection_reason":"contact_coordinates",
            "message":"Contact coordinates belong in Contacts and cannot be copied into a personal memory."}),
        );
    }
    // Match the Contact/forget directory lock order before any item locks.
    sqlx::query("SELECT pg_advisory_xact_lock(38172,$1)")
        .bind(agent)
        .execute(&mut **db)
        .await
        .map_err(|_| InferenceError::Storage)?;
    validate_contacts(db, agent, &draft).await?;
    let target = correction::Target::lock(db, agent, &args).await?;
    validate_documents(db, requester, agent, work, &draft, true).await?;
    let result = store(db, agent, work, draft, french, None)
        .await
        .map_err(|_| InferenceError::Storage)?;
    match target {
        Some(target) => target.link(db, agent, work, result).await,
        None => Ok(result),
    }
}

async fn validate_documents(
    db: &mut Tx<'_>,
    requester: i32,
    agent: i32,
    work: Uuid,
    draft: &Draft,
    refresh: bool,
) -> Result<(), InferenceError> {
    for &(_, id) in &draft.documents {
        Box::pin(crate::app::document::work_files::read(
            db,
            requester,
            agent,
            work,
            "file_info",
            json!({"uri":format!("document://{id}")}),
            false,
        ))
        .await?;
        if !super::indexing::documents::fact_target(db, id, refresh)
            .await
            .map_err(|_| InferenceError::Storage)?
        {
            return Err(InferenceError::Forbidden);
        }
    }
    Ok(())
}

async fn validate_contacts(
    db: &mut PgConnection,
    agent: i32,
    draft: &Draft,
) -> Result<(), InferenceError> {
    for &(_, id) in &draft.contacts {
        if !contact::reference::validate(db, agent, id)
            .await
            .map_err(|_| InferenceError::Storage)?
        {
            return Err(INVALID);
        }
    }
    Ok(())
}

pub(crate) async fn verify(
    db: &mut Tx<'_>,
    requester: i32,
    agent: i32,
    work: Uuid,
    args: Value,
    result: &Value,
) -> Result<(), InferenceError> {
    let value: Value = serde_json::from_str(result.as_str().ok_or(InferenceError::Forbidden)?)
        .map_err(|_| InferenceError::Forbidden)?;
    if value["memory_id"].is_null() {
        return Ok(());
    }
    let draft = Draft::parse(&args, agent)?;
    validate_documents(db, requester, agent, work, &draft, false).await?;
    validate_contacts(db, agent, &draft)
        .await
        .map_err(|_| InferenceError::Forbidden)
}

fn response(id: Uuid, created: bool, status: &str, item: Option<Uuid>) -> Value {
    json!({"acquisition_id":id,"created":created,"status":status,"memory_id":item,
        "source_associated":item.is_some(),"source_kind":item.map(|_|"work"),
        "work_associated":item.is_some(),"links_created":0,"topic_projection_pending":item.is_some()})
}

async fn store(
    db: &mut PgConnection,
    agent: i32,
    work: Uuid,
    draft: Draft,
    french: bool,
    room: Option<&crate::app::messenger::native_history::summary::Source>,
) -> Result<Value, sqlx::Error> {
    let (kind, source) = match room {
        Some(room) => ("messenger_room", format!("room:{}", room.room)),
        None => ("work", format!("work:{work}")),
    };
    let title = &draft.fact.predicate;
    let hash = digest(&draft.html);
    let mut key = format!(
        "{agent}\x1fcreate\x1f\x1f{kind}\x1f{source}\x1f{}",
        draft.html
    );
    if let Some(anchor) = &draft.temporal {
        key.push('\x1f');
        key.push_str(anchor);
    }
    let legacy_key = digest(&key);
    let fact = json!(draft.fact);
    // The historical HTML view cannot distinguish false from "false".
    let key = digest(&format!("{legacy_key}\x1f{fact}"));
    let mut versioned = fact.clone();
    versioned["version"] = json!(1);
    let temporal = draft
        .temporal
        .as_deref()
        .map(serde_json::from_str::<Value>)
        .transpose()
        .map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
    if let Some((id, status, previous)) = sqlx::query_as::<_, (Uuid, String, Option<Uuid>)>(
        "SELECT c.id,c.status,m.id FROM public.memory_candidates c
         LEFT JOIN public.memory_items m ON m.id=c.target_item_id AND m.owner_agent_id=c.agent_id
            AND m.node_kind='memory' AND NOT m.source_managed AND m.deleted_at IS NULL
            AND m.metadata->'atomic_fact'=$5 AND m.temporal IS NOT DISTINCT FROM $6
            AND NOT EXISTS(SELECT FROM public.memory_contact_items x WHERE x.item_id=m.id)
            AND NOT EXISTS(SELECT FROM public.memory_topic_contact_items x WHERE x.item_id=m.id)
         WHERE c.agent_id=$1 AND c.source_kind=$8 AND c.source_ref=$2 AND c.deleted_at IS NULL
         AND (c.idempotency_key=$3 OR (c.idempotency_key=$7 AND m.id IS NOT NULL)
           OR (c.status='rejected' AND c.metadata->>'forget_kind'='explicit'
           AND c.metadata->>'forgotten_content_hash'=$4))
         ORDER BY (c.status='rejected') DESC,c.created_at,c.id LIMIT 1 FOR SHARE OF c",
    )
    .bind(agent)
    .bind(&source)
    .bind(&key)
    .bind(&hash)
    .bind(&versioned)
    .bind(&temporal)
    .bind(&legacy_key)
    .bind(kind)
    .fetch_optional(&mut *db)
    .await?
    {
        if status == "rejected" || previous.is_none() {
            return Ok(response(id, false, "rejected", None));
        }
        return Ok(response(id, false, &status, previous));
    }
    let previous: Option<Uuid> = sqlx::query_scalar(
        "SELECT m.id FROM public.memory_items m WHERE m.owner_agent_id=$1 AND m.node_kind='memory'
          AND NOT m.source_managed AND m.deleted_at IS NULL AND m.metadata->'atomic_fact'=$2
          AND m.temporal IS NOT DISTINCT FROM $3 AND m.metadata->>'evidence_validator' IS NULL
          AND NOT EXISTS(SELECT FROM public.memory_contact_items c WHERE c.item_id=m.id)
          AND NOT EXISTS(SELECT FROM public.memory_topic_contact_items c WHERE c.item_id=m.id)
         ORDER BY m.created_at,m.id LIMIT 1 FOR UPDATE",
    )
    .bind(agent)
    .bind(&versioned)
    .bind(&temporal)
    .fetch_optional(&mut *db)
    .await?;
    let item = previous.unwrap_or_else(Uuid::new_v4);
    let status = if previous.is_some() {
        "merged"
    } else {
        "accepted"
    };
    let language = if french { "fr" } else { "en" };
    let keywords = json!(draft.keywords);
    let mut metadata = json!({"media_type":"text/html","requested_by":"agent","language":language,
        "item_metadata":{"atomic_fact":versioned},"atomic_fact":fact,"temporal":temporal,
        "resolution":"automatic","result_memory_id":item,"result_source_backed":false});
    if let Some(room) = room {
        metadata["room_id"] = json!(room.room);
        metadata["summary_label"] = json!(room.title);
        metadata["message_count"] = json!(room.count);
        metadata["transcript_truncated"] = json!(room.truncated);
    }
    if previous.is_some() {
        metadata["deduplication_decision"] = json!("merge");
        metadata["deduplication_kind"] = json!("exact_atomic_fact");
    } else {
        let semantic = fingerprint(&hash, title, &draft.keywords, "text", "text/html", "");
        sqlx::query(
            "INSERT INTO public.memory_items
            (id,owner_agent_id,resource_id,content,title,content_type,media_type,
            content_profile_version,content_hash,semantic_fingerprint,search_text,
            size_bytes,keywords,temporal,metadata)
            VALUES($1,$2,$3,$4,$5,'text','text/html',1,$6,$7,$8,$9,$10,$11,$12)",
        )
        .bind(item)
        .bind(agent)
        .bind(Uuid::new_v4().to_string())
        .bind(&draft.html)
        .bind(title)
        .bind(&hash)
        .bind(&semantic)
        .bind(&draft.visible)
        .bind(draft.html.len() as i64)
        .bind(&keywords)
        .bind(&temporal)
        .bind(json!({"atomic_fact":versioned,"language":language}))
        .execute(&mut *db)
        .await?;
        snapshot_revision(db, item, Some(agent)).await?;
        stage_index(db, item, &semantic).await?;
    }
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO public.memory_candidates(id,agent_id,target_item_id,title,content,keywords,source_kind,source_ref,
        status,idempotency_key,metadata,reviewed_at) VALUES($1,$2,$3,$4,$5,$6,$11,$7,$8,$9,$10,statement_timestamp())")
        .bind(id).bind(agent).bind(item).bind(title).bind(&draft.html).bind(&keywords).bind(&source)
        .bind(status).bind(&key).bind(&metadata).bind(kind).execute(&mut *db).await?;
    if room.is_none() {
        metadata["projection_deferred_until_topic"] = json!(true);
    }
    sqlx::query("INSERT INTO public.memory_sources(id,item_id,work_id,source_kind,source_ref,excerpt,metadata)
        VALUES(gen_random_uuid(),$1,$2,$6,$3,left($4,1000),$5)
        ON CONFLICT(item_id,source_kind,source_ref) DO NOTHING")
        .bind(item).bind(room.is_none().then_some(work)).bind(&source).bind(&draft.html).bind(metadata).bind(kind).execute(&mut *db).await?;
    for (role, target) in draft.contacts.into_iter().chain(draft.documents) {
        sqlx::query("INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,created_by_agent_id,projection_key,projection_version)
            VALUES(gen_random_uuid(),$1,$2,$3,$4,'atomic_fact',1)
            ON CONFLICT(source_item_id,target_item_id,relation_type) DO NOTHING")
            .bind(item).bind(target).bind(role).bind(agent).execute(&mut *db).await?;
    }
    super::realtime::invalidate_agent(db, agent).await?;
    Ok(response(id, true, status, Some(item)))
}
