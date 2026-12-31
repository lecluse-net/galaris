//! Private atomic Work memories. Keep journal, source, revision and outbox
//! in the transaction that also commits the tool receipt.
use super::projection::{digest, fingerprint, snapshot_revision, stage_index};
use crate::app::{contact, inference::contracts::InferenceError};
use serde_json::{Value, json};
use sqlx::PgConnection;
type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;
use uuid::Uuid;
// A matching fact alone cannot move a private memory into another contact's scope.
// The alias m always denotes the candidate memory item.
macro_rules! contact_scope {
    ($param:literal) => {
        concat!(
            " AND (SELECT c.contact_item_id FROM public.memory_contact_items c
                   WHERE c.item_id=m.id) IS NOT DISTINCT FROM ", $param, "::uuid
              AND NOT EXISTS(SELECT FROM public.memory_contact_items c
                   WHERE c.item_id=m.id AND c.owner_agent_id<>m.owner_agent_id)
              AND NOT EXISTS(SELECT FROM public.memory_topic_contact_items c
                   JOIN public.memory_topic_contact_scopes s ON c.scope_id=s.id WHERE c.item_id=m.id
                   AND (s.owner_agent_id<>m.owner_agent_id OR s.contact_item_id IS DISTINCT FROM ", $param, ")) "
        )
    };
}

mod capture;
mod consolidation;
mod correction;
mod enqueue;
pub(crate) mod extraction;
mod fact;
pub(crate) mod summary;
mod worker;
use fact::Draft;
pub(crate) use worker::serve;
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
            "predicate":{"type":"string","minLength":1},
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
        AND deleted_at IS NULL AND (contact_memory_item_id IS NULL OR EXISTS(
          SELECT FROM public.memory_items m WHERE m.id=work.contact_memory_item_id
          AND m.owner_agent_id=$2 AND m.source_managed AND m.managed_source_kind='messenger_contact'
          AND m.deleted_at IS NULL)) FOR SHARE)",
    )
    .bind(work)
    .bind(agent)
    .fetch_one(db)
    .await
    .map_err(|_| InferenceError::Storage)
}

async fn work_scope(
    db: &mut PgConnection,
    agent: i32,
    work: Uuid,
) -> Result<(Option<Uuid>, Option<Uuid>), InferenceError> {
    let (contact, topic) = crate::app::work::memory_scope(db, agent, work)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Storage)?;
    if let Some(id) = contact
        && !contact::reference::validate(db, agent, id)
            .await
            .map_err(|_| InferenceError::Storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    Ok((contact, topic))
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
    let (contact, topic) = work_scope(db, agent, work).await?;
    let target = correction::Target::lock(db, agent, contact, &args).await?;
    validate_documents(db, requester, agent, work, &draft, true).await?;
    let mut result = store_scoped(
        db,
        agent,
        WorkSource { work, contact },
        draft,
        french,
        None,
        None,
    )
    .await
    .map_err(|_| InferenceError::Storage)?;
    associate_locked_work(
        db,
        agent,
        WorkSource { work, contact },
        topic,
        std::slice::from_mut(&mut result),
    )
    .await?;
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

// A summary can contain independent facts. A reference grants no access.
// Keep the original errors for storage failures and cancellation.
async fn rejected_fact(
    db: &mut Tx<'_>,
    requester: i32,
    agent: i32,
    work: Uuid,
    draft: &Draft,
) -> Result<Option<&'static str>, InferenceError> {
    if contact::acquisition::contains_coordinates(db, &draft.fields())
        .await
        .map_err(|_| InferenceError::Storage)?
    {
        return Ok(Some("contact_coordinates"));
    }
    let references = match validate_contacts(db, agent, draft).await {
        Ok(()) => validate_documents(db, requester, agent, work, draft, true).await,
        Err(error) => Err(error),
    };
    match references {
        Ok(()) => Ok(None),
        Err(InferenceError::Forbidden | InferenceError::InvalidRequest(_)) => {
            Ok(Some("unavailable_reference"))
        }
        Err(error) => Err(error),
    }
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
    let (contact, _) = work_scope(db, agent, work).await?;
    let item = value["memory_id"]
        .as_str()
        .and_then(|v| Uuid::parse_str(v).ok())
        .ok_or(InferenceError::Forbidden)?;
    let matches: bool = sqlx::query_scalar(concat!(
        "SELECT EXISTS(SELECT FROM public.memory_items m JOIN public.memory_sources s ON s.item_id=m.id
         WHERE m.id=$1 AND m.owner_agent_id=$2 AND s.source_kind='work' AND s.work_id=$3 ",
        contact_scope!("$4"), ")"))
        .bind(item).bind(agent).bind(work).bind(contact).fetch_one(&mut **db).await.map_err(|_| InferenceError::Storage)?;
    if !matches {
        return Err(InferenceError::Forbidden);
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

#[derive(Clone, Copy)]
struct WorkSource {
    work: Uuid,
    contact: Option<Uuid>,
}

/// Recheck the origin after extraction. A change of contact invalidates the batch.
async fn associate_work(
    db: &mut PgConnection,
    agent: i32,
    source: WorkSource,
    results: &mut [Value],
) -> Result<Vec<Uuid>, InferenceError> {
    if !results.iter().any(|r| r["memory_id"].is_string()) {
        return Ok(Vec::new());
    }
    let (contact, topic) = crate::app::work::memory_scope(db, agent, source.work)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Storage)?;
    if contact != source.contact {
        return Err(InferenceError::Storage);
    }
    associate_locked_work(db, agent, source, topic, results).await
}

/// A Topic owns the projection link only. The fact stays private to its agent.
async fn associate_locked_work(
    db: &mut PgConnection,
    agent: i32,
    WorkSource { work, contact }: WorkSource,
    topic: Option<Uuid>,
    results: &mut [Value],
) -> Result<Vec<Uuid>, InferenceError> {
    let ids = results
        .iter()
        .filter_map(|r| r["memory_id"].as_str())
        .map(|s| Uuid::parse_str(s).map_err(|_| InferenceError::Storage))
        .collect::<Result<Vec<_>, _>>()?;
    if ids.is_empty() {
        return Ok(ids);
    }
    let topic = super::topic_projection::current_item(db, topic)
        .await
        .map_err(|_| InferenceError::Storage)?;
    let sources = sqlx::query("INSERT INTO public.memory_sources AS s(id,item_id,work_id,source_kind,source_ref,excerpt,metadata)
        SELECT gen_random_uuid(),item,$2,'work','work:'||$2::uuid::text,'',jsonb_build_object('projection_deferred_until_topic',$3::bool)
        FROM (SELECT DISTINCT unnest($1::uuid[]) AS item) items
        ON CONFLICT(item_id,source_kind,source_ref) DO UPDATE SET metadata=s.metadata||excluded.metadata
        WHERE s.work_id=excluded.work_id AND NOT s.metadata @> excluded.metadata")
        .bind(&ids).bind(work).bind(topic.is_none()).execute(&mut *db).await.map_err(|_| InferenceError::Storage)?;
    let mut changed = sources.rows_affected() > 0;
    if let (Some(topic), Some(contact)) = (topic, contact) {
        changed |= Box::pin(associate_contact_topic(
            db, agent, work, contact, topic, &ids,
        ))
        .await
        .map_err(|_| InferenceError::Storage)?;
    }
    if let Some(topic) = topic {
        let links = sqlx::query(r#"INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,
            confidence,suggested,projection_key,projection_version,metadata)
            SELECT gen_random_uuid(),$2,m.id,'topic_contains',1.0,false,'memory.topic_membership',1,
                '{"managed_projection":true,"projection_kind":"topic"}'
            FROM public.memory_items m WHERE m.id=ANY($1) AND m.owner_agent_id=$3 AND NOT m.source_managed AND m.deleted_at IS NULL
            ON CONFLICT(source_item_id,target_item_id,relation_type) DO NOTHING"#)
            .bind(&ids).bind(topic).bind(agent).execute(&mut *db).await.map_err(|_| InferenceError::Storage)?;
        changed |= links.rows_affected() > 0;
        for result in results.iter_mut().filter(|r| r["memory_id"].is_string()) {
            result["topic_projection_pending"] = json!(false);
        }
    }
    if changed && !results.iter().any(|r| r["created"] == true) {
        super::realtime::invalidate_agent(db, agent)
            .await
            .map_err(|_| InferenceError::Storage)?;
    }
    Ok(ids)
}

async fn associate_contact_topic(
    db: &mut PgConnection,
    agent: i32,
    work: Uuid,
    contact: Uuid,
    topic: Uuid,
    ids: &[Uuid],
) -> Result<bool, sqlx::Error> {
    sqlx::query("INSERT INTO public.memory_topic_contact_scopes(id,owner_agent_id,topic_item_id,contact_item_id)
        VALUES(gen_random_uuid(),$1,$2,$3) ON CONFLICT(owner_agent_id,topic_item_id,contact_item_id) DO NOTHING")
        .bind(agent).bind(topic).bind(contact).execute(&mut *db).await?;
    let memberships = sqlx::query("INSERT INTO public.memory_topic_contact_items(id,scope_id,item_id,source_kind,source_ref)
        SELECT gen_random_uuid(),s.id,c.item_id,'work',$5 FROM public.memory_topic_contact_scopes s
        JOIN public.memory_contact_items c ON c.owner_agent_id=s.owner_agent_id AND c.contact_item_id=s.contact_item_id
        WHERE s.owner_agent_id=$1 AND s.topic_item_id=$2 AND s.contact_item_id=$3 AND c.item_id=ANY($4)
        ON CONFLICT(scope_id,item_id) DO NOTHING")
        .bind(agent).bind(topic).bind(contact).bind(ids).bind(format!("work:{work}")).execute(&mut *db).await?;
    let links = sqlx::query(r#"INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,
        confidence,suggested,projection_key,projection_version,metadata)
        SELECT gen_random_uuid(),$2,item_id,'contact_contains',1.0,false,'memory.contact_membership',1,
            '{"managed_projection":true,"projection_kind":"contact","scope_mode":"topic_contact"}'
        FROM public.memory_contact_items WHERE item_id=ANY($1) AND contact_item_id=$2 AND owner_agent_id=$3
        ON CONFLICT(source_item_id,target_item_id,relation_type) DO NOTHING"#)
        .bind(ids).bind(contact).bind(agent).execute(&mut *db).await?;
    Ok(memberships.rows_affected() + links.rows_affected() > 0)
}

async fn store_scoped(
    db: &mut PgConnection,
    agent: i32,
    WorkSource { work, contact }: WorkSource,
    draft: Draft,
    french: bool,
    room: Option<&crate::app::messenger::native_history::summary::Source>,
    capture: Option<&capture::Context>,
) -> Result<Value, sqlx::Error> {
    let (kind, source) = match room {
        Some(room) => ("messenger_room", format!("room:{}", room.room)),
        None => ("work", format!("work:{work}")),
    };
    // The title is a varchar(500) projection. The fact and HTML retain the full predicate.
    let title: String = draft.fact.predicate.chars().take(500).collect();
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
    if let Some(id) = contact {
        key.push_str(&format!("\x1fcontact:{id}"));
    }
    let fact = json!(draft.fact);
    // The historical HTML view cannot distinguish false from "false".
    let key = capture
        .map(|ctx| ctx.key.clone())
        .unwrap_or_else(|| digest(&format!("{}\x1f{fact}", digest(&key))));
    let contradiction = capture.and_then(|ctx| ctx.contradiction);
    let mut versioned = fact.clone();
    versioned["version"] = json!(1);
    let temporal = draft
        .temporal
        .as_deref()
        .map(serde_json::from_str::<Value>)
        .transpose()
        .map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
    if let Some((id, status, previous)) =
        sqlx::query_as::<_, (Uuid, String, Option<Uuid>)>(concat!(
            "SELECT c.id,c.status,m.id FROM public.memory_candidates c
         LEFT JOIN public.memory_items m ON m.id=c.target_item_id AND m.owner_agent_id=c.agent_id
            AND m.node_kind='memory' AND NOT m.source_managed AND m.deleted_at IS NULL
            AND m.metadata->'atomic_fact'=$5 AND m.temporal IS NOT DISTINCT FROM $6
            ",
            contact_scope!("$9"),
            "
         WHERE c.agent_id=$1 AND c.source_kind=$8 AND c.source_ref=$2 AND c.deleted_at IS NULL
         AND (c.idempotency_key=$3 OR (c.idempotency_key=$7 AND m.id IS NOT NULL)
           OR (c.status='rejected' AND c.metadata->>'forget_kind'='explicit'
           AND c.metadata->>'forgotten_content_hash'=$4))
         ORDER BY (c.status='rejected') DESC,c.created_at,c.id LIMIT 1 FOR SHARE OF c"
        ))
        .bind(agent)
        .bind(&source)
        .bind(&key)
        .bind(&hash)
        .bind(&versioned)
        .bind(&temporal)
        .bind(&legacy_key)
        .bind(kind)
        .bind(contact)
        .fetch_optional(&mut *db)
        .await?
    {
        if status == "rejected" || previous.is_none() {
            return Ok(response(id, false, "rejected", None));
        }
        return Ok(response(id, false, &status, previous));
    }
    let previous: Option<Uuid> = if contradiction.is_some() {
        None
    } else {
        sqlx::query_scalar(
            concat!("SELECT m.id FROM public.memory_items m WHERE m.owner_agent_id=$1 AND m.node_kind='memory'
              AND NOT m.source_managed AND m.deleted_at IS NULL AND m.metadata->'atomic_fact'=$2
              AND m.temporal IS NOT DISTINCT FROM $3 AND m.metadata->>'evidence_validator' IS NULL
              ", contact_scope!("$4"), " ORDER BY m.created_at,m.id LIMIT 1 FOR UPDATE"),
        )
        .bind(agent)
        .bind(&versioned)
        .bind(&temporal)
        .bind(contact)
        .fetch_optional(&mut *db)
        .await?
    };
    let item = previous.unwrap_or_else(Uuid::new_v4);
    let status = if previous.is_some() {
        "merged"
    } else {
        "accepted"
    };
    let language = capture
        .map(|ctx| ctx.language.as_str())
        .unwrap_or(if french { "fr" } else { "en" });
    let keywords = json!(draft.keywords);
    let mut metadata = json!({"media_type":"text/html","requested_by":"agent","language":language,
        "item_metadata":{"atomic_fact":versioned},"atomic_fact":fact,"temporal":temporal,
        "resolution":"automatic","result_memory_id":item,"result_source_backed":false});
    if let Some(contact) = contact {
        metadata["scope_mode"] = json!("contact");
        metadata["contact_item_id"] = json!(contact);
    }
    if let Some(ctx) = capture {
        metadata
            .as_object_mut()
            .expect("acquisition metadata")
            .extend(ctx.metadata.clone());
    }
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
        let semantic = fingerprint(&hash, &title, &draft.keywords, "text", "text/html", "");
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
        .bind(&title)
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
        status,idempotency_key,metadata,action,reviewed_at) VALUES($1,$2,$3,$4,$5,$6,$11,$7,$8,$9,$10,$12,statement_timestamp())")
        .bind(id).bind(agent).bind(contradiction.unwrap_or(item)).bind(&title).bind(&draft.html).bind(&keywords).bind(&source)
        .bind(status).bind(&key).bind(&metadata).bind(kind).bind(if contradiction.is_some(){"contradict"}else{"create"}).execute(&mut *db).await?;
    if let Some(contact) = contact {
        sqlx::query("INSERT INTO public.memory_contact_items(id,owner_agent_id,contact_item_id,item_id,source_kind,source_ref)
            VALUES(gen_random_uuid(),$1,$2,$3,'work',$4) ON CONFLICT(item_id) DO NOTHING")
            .bind(agent).bind(contact).bind(item).bind(&source).execute(&mut *db).await?;
    }
    if let Some(target) = contradiction {
        sqlx::query("INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,created_by_agent_id,metadata)
            VALUES(gen_random_uuid(),$1,$2,'contradicts',$3,$4)")
            .bind(target).bind(item).bind(agent).bind(json!({"acquisition_id":id})).execute(&mut *db).await?;
    }
    if room.is_none() && capture.is_none() {
        metadata["projection_deferred_until_topic"] = json!(true);
    }
    sqlx::query("INSERT INTO public.memory_sources(id,item_id,work_id,source_kind,source_ref,excerpt,metadata)
        VALUES(gen_random_uuid(),$1,$2,$6,$3,$4,$5)
        ON CONFLICT(item_id,source_kind,source_ref) DO NOTHING")
        .bind(item).bind(room.is_none().then_some(work)).bind(&source).bind(&draft.html).bind(metadata).bind(kind).execute(&mut *db).await?;
    let (roles, targets): (Vec<_>, Vec<_>) = draft.contacts.into_iter().chain(draft.documents).unzip();
    if !targets.is_empty() {
        sqlx::query("INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,created_by_agent_id,projection_key,projection_version)
            SELECT gen_random_uuid(),$1,target,relation,$4,'atomic_fact',1
            FROM unnest($2::uuid[],$3::text[]) AS facts(target,relation)
            ON CONFLICT(source_item_id,target_item_id,relation_type) DO NOTHING")
            .bind(item).bind(&targets).bind(&roles).bind(agent).execute(&mut *db).await?;
    }
    super::realtime::invalidate_agent(db, agent).await?;
    Ok(response(id, true, status, Some(item)))
}
