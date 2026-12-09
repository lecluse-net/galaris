//! Transactions for plain, independent native memories.

use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use super::projection::{digest, fingerprint, snapshot_revision, stage_index};

pub(super) struct Draft {
    pub html: String,
    pub visible: String,
    pub keywords: Option<Vec<String>>,
}

#[derive(FromRow)]
pub(super) struct Head {
    pub id: Uuid,
    pub revision: i32,
    pub lock_version: i32,
    pub read_only: bool,
    pub content: Option<String>,
    pub keywords: Value,
    pub content_hash: String,
    pub can_replace_content: bool,
}

const INDEPENDENT: &str = "
      m.node_kind='memory' AND NOT m.source_managed AND m.deleted_at IS NULL
      AND m.provider_code='native' AND m.content_type='text' AND m.media_type='text/html'
      AND m.content_profile_version=1 AND m.metadata->>'evidence_validator' IS NULL
      AND NOT EXISTS (SELECT FROM public.memory_sources s WHERE s.item_id=m.id
                      AND s.metadata->>'evidence_validator' IS NOT NULL)
      AND NOT EXISTS (SELECT FROM public.memory_contact_items c WHERE c.item_id=m.id)
      AND NOT EXISTS (SELECT FROM public.memory_topic_contact_items c WHERE c.item_id=m.id)";

/// Keep the current row through revision selection or compare-and-update.
pub(super) async fn head(
    db: &mut PgConnection,
    item: Uuid,
    agent: Option<i32>,
    lock_write: bool,
) -> Result<Option<Head>, sqlx::Error> {
    let lock = if lock_write { "UPDATE" } else { "SHARE" };
    sqlx::query_as(&format!(
        "SELECT m.id,m.revision,m.lock_version,m.read_only,m.content,
                m.keywords,m.content_hash,
                (m.temporal IS NULL AND NOT (m.metadata ? 'atomic_fact')) AS can_replace_content
         FROM public.memory_items m JOIN public.agents a ON a.id=m.owner_agent_id AND a.deleted_at IS NULL
         WHERE m.id=$1 AND ($2::integer IS NULL OR a.id=$2) AND {INDEPENDENT}
         FOR {lock} OF m FOR SHARE OF a"
    ))
    .bind(item)
    .bind(agent)
    .fetch_optional(db)
    .await
}

/// The legacy workflow can consult its indexed sources before creating a
/// manual memory. Do not silently skip that governed decision.
pub(super) async fn any_vector_candidates(
    db: &mut PgConnection,
    agent: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (
           SELECT FROM public.params setting JOIN public.llm_profiles profile ON profile.id=
              CASE WHEN pg_input_is_valid(btrim(setting.value),'integer') THEN btrim(setting.value)::integer END
           WHERE setting.name='llm_profile_id' AND profile.vector_llm_id IS NOT NULL
             AND EXISTS (SELECT FROM public.memory_embedding_chunks chunk
                         JOIN public.memory_items m ON m.id=chunk.item_id
                         WHERE m.deleted_at IS NULL AND m.semantic_fingerprint=chunk.source_fingerprint
                           AND (m.owner_agent_id=$1 OR m.owner_agent_id IS NULL
                                OR m.node_kind IN ('document','attachment','folder')))
         )",
    )
        .bind(agent)
        .fetch_one(db)
        .await
}

pub(super) async fn exact_duplicate(
    db: &mut PgConnection,
    agent: i32,
    hash: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT m.id FROM public.memory_items m
         WHERE m.owner_agent_id=$1 AND m.content_hash=$2 AND m.deleted_at IS NULL
           AND m.node_kind='memory' AND NOT m.source_managed AND m.temporal IS NULL
           AND m.valid_from IS NULL AND m.valid_until IS NULL
         ORDER BY m.created_at,m.id LIMIT 1 FOR UPDATE",
    )
    .bind(agent)
    .bind(hash)
    .fetch_optional(db)
    .await
}

pub(super) async fn create(
    db: &mut PgConnection,
    agent: i32,
    user: i32,
    draft: &Draft,
    read_only: bool,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let title: String = draft.visible.chars().take(120).collect();
    let hash = digest(&draft.html);
    let keywords = draft.keywords.as_deref().unwrap_or_default();
    let semantic = fingerprint(&hash, &title, keywords, "text", "text/html", "");
    sqlx::query(
        "INSERT INTO public.memory_items
           (id,owner_agent_id,resource_id,content,title,content_type,media_type,
            content_profile_version,content_hash,semantic_fingerprint,search_text,
            size_bytes,keywords,read_only,created_by,updated_by)
         VALUES($1,$2,$3,$4,$5,'text','text/html',1,$6,$7,$8,$9,$10,$11,$12,$12)",
    )
    .bind(id)
    .bind(agent)
    .bind(Uuid::new_v4().to_string())
    .bind(&draft.html)
    .bind(title)
    .bind(&hash)
    .bind(&semantic)
    .bind(&draft.visible)
    .bind(draft.html.len() as i64)
    .bind(json!(keywords))
    .bind(read_only)
    .bind(user)
    .execute(&mut *db)
    .await?;
    snapshot_revision(db, id, Some(agent)).await?;
    stage_index(db, id, &semantic).await?;
    Ok(id)
}

/// Record the manual decision and provenance in the same transaction as the
/// note. A repeated body keeps its revision and doesn't enqueue another job.
pub(super) async fn manual_acquisition(
    db: &mut PgConnection,
    item: Uuid,
    agent: i32,
    draft: &Draft,
    title: &str,
    read_only: bool,
    merged: bool,
) -> Result<(), sqlx::Error> {
    let source_ref = format!("memory-admin:{}", Uuid::new_v4());
    let hash = digest(&draft.html);
    let source_metadata = json!({
        "visibility":"private","read_only":read_only,"valid_from":null,"valid_until":null,
        "provider_code":"native","content_type":"text","media_type":"text/html","filename":null,
        "item_metadata":{},"requested_by":"memory_admin","temporal":null,
    });
    let mut acquisition_metadata = source_metadata.clone();
    acquisition_metadata["resolution"] = json!("automatic");
    acquisition_metadata["result_memory_id"] = json!(item);
    acquisition_metadata["result_source_backed"] = json!(false);
    sqlx::query(
        "INSERT INTO public.memory_candidates
           (id,agent_id,action,target_item_id,title,content,keywords,source_kind,source_ref,
            status,idempotency_key,metadata,reviewed_at)
         VALUES($1,$2,'create',$3,$4,$5,$6,'manual',$7,$8,$9,$10,statement_timestamp())",
    )
    .bind(Uuid::new_v4())
    .bind(agent)
    .bind(item)
    .bind(title)
    .bind(&draft.html)
    .bind(json!(draft.keywords.as_deref().unwrap_or_default()))
    .bind(&source_ref)
    .bind(if merged { "merged" } else { "accepted" })
    .bind(digest(&format!(
        "{agent}\x1fcreate\x1f\x1fmanual\x1f{source_ref}\x1f{}",
        draft.html
    )))
    .bind(acquisition_metadata)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref,excerpt,content_hash,metadata)
         VALUES($1,$2,'manual',$3,$4,$5,$6)",
    )
    .bind(Uuid::new_v4())
    .bind(item)
    .bind(source_ref)
    .bind(draft.html.chars().take(1_000).collect::<String>())
    .bind(hash)
    .bind(source_metadata)
    .execute(db)
    .await?;
    Ok(())
}

pub(super) async fn replace(
    db: &mut PgConnection,
    head: &Head,
    user: i32,
    author_agent: Option<i32>,
    draft: &Draft,
) -> Result<(), sqlx::Error> {
    let hash = digest(&draft.html);
    let keywords: Vec<String> = match &draft.keywords {
        Some(keywords) => keywords.clone(),
        None => serde_json::from_value(head.keywords.clone())
            .map_err(|error| sqlx::Error::Decode(error.into()))?,
    };
    if hash == head.content_hash && json!(keywords) == head.keywords {
        return Ok(());
    }
    let title: String = draft.visible.chars().take(120).collect();
    let semantic = fingerprint(&hash, &title, &keywords, "text", "text/html", "");
    sqlx::query(
        "UPDATE public.memory_items SET
           revision=revision+1,lock_version=lock_version+1,resource_id=CASE WHEN content_hash<>$6
             THEN $2 ELSE resource_id END,content=$3,title=$4,search_text=$5,content_hash=$6,
           semantic_fingerprint=$7,size_bytes=$8,keywords=$9,updated_by=$10,
           updated_at=statement_timestamp(),old_at=NULL,old_reason=NULL
         WHERE id=$1",
    )
    .bind(head.id)
    .bind(Uuid::new_v4().to_string())
    .bind(&draft.html)
    .bind(title)
    .bind(&draft.visible)
    .bind(hash)
    .bind(&semantic)
    .bind(draft.html.len() as i64)
    .bind(json!(keywords))
    .bind(user)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "UPDATE public.memory_findings SET status='obsolete',resolved_at=statement_timestamp()
         WHERE primary_item_id=$1 AND kind='aging' AND status='pending'",
    )
    .bind(head.id)
    .execute(&mut *db)
    .await?;
    snapshot_revision(db, head.id, author_agent).await?;
    stage_index(db, head.id, &semantic).await?;
    Ok(())
}

pub(super) async fn public_item(
    db: &mut PgConnection,
    item: Uuid,
    can_write: bool,
) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar(include_str!("item-public.sql"))
        .bind(item)
        .bind(can_write)
        .fetch_one(db)
        .await
}

pub(super) async fn source_refs(
    db: &mut PgConnection,
    item: Uuid,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT DISTINCT ref FROM (
            SELECT s.source_ref AS ref FROM public.memory_sources s WHERE s.item_id=$1
            UNION ALL SELECT u.url FROM public.memory_urls u WHERE u.memory_node_id=$1
         ) sources ORDER BY ref",
    )
    .bind(item)
    .fetch_all(db)
    .await
}

pub(super) async fn revision(
    db: &mut PgConnection,
    item: Uuid,
    revision: i32,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('text',content,'revision',revision,'title',title,
              'keywords',keywords,'content_hash',content_hash,'temporal',temporal)
         FROM public.memory_revisions WHERE item_id=$1 AND revision=$2
           AND provider_code='native' AND content_type='text' AND media_type='text/html'
           AND content_profile_version=1 AND content IS NOT NULL",
    )
    .bind(item)
    .bind(revision)
    .fetch_optional(db)
    .await
}

pub(super) async fn revisions(
    db: &mut PgConnection,
    item: Uuid,
    limit: i64,
    offset: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('revision',revision,'task_id',work_id,'work_id',work_id,
              'content_hash',content_hash,'title',title,'keywords',keywords,'author_agent_id',author_agent_id,
              'created_at',created_at,'temporal',temporal,'media_type',media_type,
              'content_profile_version',content_profile_version)
         FROM public.memory_revisions WHERE item_id=$1 ORDER BY revision LIMIT $2 OFFSET $3",
    )
    .bind(item)
    .bind(limit)
    .bind(offset)
    .fetch_all(db)
    .await
}
