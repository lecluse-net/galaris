//! Transactions for Memory reads and native rich-text writes.

use crate::core::http::ApiError;
use axum::http::StatusCode;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use std::{collections::BTreeMap, sync::LazyLock};
use uuid::Uuid;

use super::projection::{digest, fingerprint, snapshot_revision, stage_index};
use crate::{
    app::llm::{
        configured_embeddings::{self, ConfiguredEmbedding},
        profile_selection,
    },
    core::params,
};

/// Maintenance can bypass provider probes only while both the item and all
/// of its sources are free from live evidence requirements.
pub(crate) async fn independent_note(
    db: &mut PgConnection,
    id: Uuid,
    agent: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.memory_items m
         WHERE m.id=$1 AND m.owner_agent_id=$2 AND m.deleted_at IS NULL
           AND m.node_kind='memory' AND NOT m.source_managed
           AND NOT (m.metadata ?| ARRAY['evidence_validator','source_evidence'])
           AND NOT EXISTS (SELECT FROM public.memory_sources s
               WHERE s.item_id=m.id AND s.metadata ?| ARRAY['evidence_validator','source_evidence']))",
    )
    .bind(id)
    .bind(agent)
    .fetch_one(db)
    .await
}

pub(super) struct Draft {
    pub html: String,
    pub visible: String,
    pub keywords: Option<Vec<String>>,
    pub temporal: Option<Value>,
}

#[derive(FromRow)]
pub(super) struct Head {
    pub id: Uuid,
    pub revision: i32,
    pub lock_version: i32,
    pub read_only: bool,
    pub content: Option<String>,
    pub keywords: Value,
    pub temporal: Option<Value>,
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
                m.keywords,m.content_hash,m.temporal,
                (NOT (m.metadata ? 'atomic_fact')) AS can_replace_content
         FROM public.memory_items m JOIN public.agents a ON a.id=m.owner_agent_id AND a.deleted_at IS NULL
         WHERE m.id=$1 AND ($2::integer IS NULL OR a.id=$2) AND {INDEPENDENT}
         FOR {lock} OF m FOR SHARE OF a"
    ))
    .bind(item)
    .bind(agent)
    .fetch_optional(db)
    .await
}

pub(super) async fn duplicate_probe(
    db: &mut PgConnection,
    agent: i32,
) -> Result<Option<ConfiguredEmbedding>, sqlx::Error> {
    let Some(model) = configured_embeddings::current(db).await? else {
        return Ok(None);
    };
    Ok(profile_selection::has_memory_duplicate_decision(db, agent)
        .await?
        .then_some(model))
}

pub(super) async fn similar_notes(
    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    agent: i32,
    mail: bool,
    key: &str,
    vector: &[f32],
) -> Result<(Vec<super::deduplication::Candidate>, f64), sqlx::Error> {
    const THRESHOLD: &str = "MEMORY_DUPLICATE_SIMILARITY_THRESHOLD";
    if vector.is_empty() || vector.len() > 16000 || vector.iter().all(|v| *v == 0.0) {
        return Ok((Vec::new(), 0.0));
    }
    let values = params::lock_stored_values(db, &[THRESHOLD]).await?;
    let threshold = params::normalized_runtime_value(
        THRESHOLD,
        values.get(THRESHOLD).and_then(|v| v.as_deref()),
    )
    .and_then(|value| value.parse::<f64>().ok())
    .ok_or_else(|| sqlx::Error::Protocol("Invalid Memory duplicate threshold".into()))?;
    let candidates = super::browse::semantic::duplicate_candidates(
        db,
        agent,
        mail,
        key,
        Some((vector, threshold)),
    )
    .await?;
    Ok((candidates, threshold))
}

pub(super) async fn exact_duplicate(
    db: &mut PgConnection,
    agent: i32,
    hash: &str,
    temporal: Option<&Value>,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT m.id FROM public.memory_items m
         WHERE m.owner_agent_id=$1 AND m.content_hash=$2 AND m.deleted_at IS NULL
           AND m.node_kind='memory' AND NOT m.source_managed AND m.temporal IS NOT DISTINCT FROM $3::jsonb
           AND m.valid_from IS NULL AND m.valid_until IS NULL
         ORDER BY m.created_at,m.id LIMIT 1 FOR UPDATE",
    )
    .bind(agent)
    .bind(hash)
    .bind(temporal)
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
            size_bytes,keywords,read_only,created_by,updated_by,temporal)
         VALUES($1,$2,$3,$4,$5,'text','text/html',1,$6,$7,$8,$9,$10,$11,$12,$12,$13)",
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
    .bind(draft.temporal.as_ref())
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
    decision: Option<(&super::deduplication::Decision, Option<Uuid>)>,
) -> Result<(), sqlx::Error> {
    let source_ref = format!("memory-admin:{}", Uuid::new_v4());
    let mut source_metadata = json!({
        "visibility":"private","read_only":read_only,"valid_from":null,"valid_until":null,
        "provider_code":"native","content_type":"text","media_type":"text/html","filename":null,
        "item_metadata":{},"requested_by":"memory_admin","temporal":draft.temporal,
    });
    use super::deduplication::Provenance;
    let provenance = decision
        .map(|(decision, target)| decision.record(&mut source_metadata, target))
        .unwrap_or_default();
    let mut acquisition_metadata = source_metadata.clone();
    acquisition_metadata["resolution"] = json!("automatic");
    acquisition_metadata["result_memory_id"] = json!(item);
    acquisition_metadata["result_source_backed"] = json!(provenance != Provenance::Personal);
    let mut key = format!(
        "{agent}\x1fcreate\x1f\x1fmanual\x1f{source_ref}\x1f{}",
        draft.html
    );
    if let Some(anchor) = &draft.temporal {
        key.push('\x1f');
        key.push_str(
            &super::canonical_anchor(anchor).ok_or_else(|| {
                sqlx::Error::Protocol("Invalid Memory calendar components".into())
            })?,
        );
    }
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
    .bind(digest(&key))
    .bind(acquisition_metadata)
    .execute(&mut *db)
    .await?;
    // Every reader of a public Topic sees its source_refs. Keep even the
    // opaque manual reference in the private receipt, as for Documents.
    if provenance == Provenance::Shared {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref,excerpt,content_hash,metadata)
         SELECT $1,id,'manual',$3,$4,content_hash,$5 FROM public.memory_items
         WHERE id=$2 AND node_kind='memory' AND owner_agent_id=$6 AND deleted_at IS NULL RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(item)
    .bind(source_ref)
    .bind(draft.html.chars().take(1_000).collect::<String>())
    .bind(source_metadata)
    .bind(agent)
    .fetch_one(db)
    .await?;
    Ok(())
}

pub(super) async fn replace(
    db: &mut PgConnection,
    head: &Head,
    user: i32,
    author_agent: Option<i32>,
    draft: &Draft,
) -> Result<bool, sqlx::Error> {
    let hash = digest(&draft.html);
    let keywords: Vec<String> = match &draft.keywords {
        Some(keywords) => keywords.clone(),
        None => serde_json::from_value(head.keywords.clone())
            .map_err(|error| sqlx::Error::Decode(error.into()))?,
    };
    let reindex = hash != head.content_hash || json!(keywords) != head.keywords;
    if !reindex && draft.temporal == head.temporal {
        return Ok(false);
    }
    let title: String = draft.visible.chars().take(120).collect();
    let semantic = fingerprint(&hash, &title, &keywords, "text", "text/html", "");
    sqlx::query(
        "UPDATE public.memory_items SET
           revision=revision+1,lock_version=lock_version+1,resource_id=CASE WHEN content_hash<>$6
             THEN $2 ELSE resource_id END,content=$3,
           title=CASE WHEN $12 THEN $4 ELSE title END,
           search_text=CASE WHEN $12 THEN $5 ELSE search_text END,content_hash=$6,
           semantic_fingerprint=CASE WHEN $12 THEN $7 ELSE semantic_fingerprint END,
           size_bytes=$8,keywords=$9,updated_by=$10,temporal=$11,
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
    .bind(draft.temporal.as_ref())
    .bind(reindex)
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
    if reindex {
        stage_index(db, head.id, &semantic).await?;
    }
    Ok(true)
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

#[derive(FromRow, PartialEq)]
pub(super) struct ItemScope {
    pub owner_agent_id: Option<i32>,
    pub read_only: bool,
    pub source_managed: bool,
    pub catalogue: bool,
    pub structural: bool,
    pub public_projection: bool,
    pub document: bool,
    pub orphan_process: bool,
    pub live_source: bool,
}

/// Revision metadata does not require the editable paragraph profile or
/// loading any current content. Source-dependent rows need full admission.
pub(super) async fn item_scopes<const N: usize>(
    db: &mut PgConnection,
    ids: [Uuid; N],
) -> Result<Option<[ItemScope; N]>, sqlx::Error> {
    let scopes: Vec<ItemScope> = sqlx::query_as(
        "SELECT m.owner_agent_id, m.read_only, m.source_managed,
                m.managed_source_kind IS NOT DISTINCT FROM 'file_catalogue' AS catalogue,
                m.node_kind IN ('attachment','folder') AS structural,
                m.source_managed AND m.owner_agent_id IS NULL AND m.owner_user_id IS NULL AS public_projection,
                m.node_kind='document' OR d.id IS NOT NULL AS document,
                d.document_format IS NOT DISTINCT FROM 'process'
                  AND NOT EXISTS (SELECT FROM public.agents a WHERE a.id=d.owner_agent_id AND a.deleted_at IS NULL)
                  AND NOT EXISTS (SELECT FROM public.users u WHERE u.id=d.owner_user_id AND u.is_active) AS orphan_process,
                m.node_kind IN ('attachment','folder')
                  OR coalesce(m.managed_source_kind IN ('file_catalogue','media_analysis'),false)
                  OR m.metadata ?| ARRAY['evidence_validator','source_evidence']
                  OR EXISTS (SELECT FROM public.memory_sources s WHERE s.item_id=m.id
                      AND s.metadata ?| ARRAY['evidence_validator','source_evidence'])
                  OR coalesce(d.metadata ?| ARRAY['evidence_validator','source_evidence'],false)
                  OR EXISTS (SELECT FROM public.document_sources s WHERE s.document_id=d.id
                      AND s.metadata ?| ARRAY['evidence_validator','source_evidence']) AS live_source
         FROM unnest($1::uuid[]) WITH ORDINALITY AS requested(id,ordinal)
         JOIN public.memory_items m ON m.id=requested.id
         LEFT JOIN public.documents d ON d.id=m.id AND d.deleted_at IS NULL
         WHERE m.deleted_at IS NULL ORDER BY requested.ordinal",
    )
    .bind(ids.as_slice())
    .fetch_all(db)
    .await?;
    // A link is visible only when both endpoint scopes are present.
    Ok(scopes.try_into().ok())
}

pub(super) async fn document_access(
    db: &mut PgConnection,
    agent: i32,
    items: &[Uuid],
) -> Result<BTreeMap<Uuid, bool>, sqlx::Error> {
    if items.is_empty() {
        return Ok(BTreeMap::new());
    }
    static DOCUMENTS: LazyLock<String> = LazyLock::new(|| format!(
        "SELECT id,can_write FROM ({}) refs WHERE refs.id=ANY($2) AND refs.node_kind='document'",
        crate::app::document::agent_graph_references_sql(),
    ));
    let rows = sqlx::query_as::<_, (Uuid, bool)>(&DOCUMENTS)
        .bind(agent)
        .bind(items)
        .fetch_all(db)
        .await?;
    Ok(rows.into_iter().collect())
}

pub(super) async fn revisions(
    db: &mut PgConnection,
    item: Uuid,
    limit: i64,
    offset: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('revision',revision,'work_id',work_id,
              'content_hash',content_hash,'title',title,'keywords',keywords,'author_agent_id',author_agent_id,
              'created_at',created_at,'temporal',CASE WHEN jsonb_typeof(temporal)='object' THEN
                  jsonb_build_object('year',temporal->'year','month',temporal->'month','day',temporal->'day',
                                     'weekday',temporal->'weekday','hour',temporal->'hour','minute',temporal->'minute')
              END,'media_type',media_type,
              'content_profile_version',content_profile_version)
         FROM public.memory_revisions WHERE item_id=$1 ORDER BY revision LIMIT $2 OFFSET $3",
    )
    .bind(item)
    .bind(limit)
    .bind(offset)
    .fetch_all(db)
    .await
}

#[derive(FromRow)]
struct Payload {
    provider_code: String,
    resource_id: String,
    content: Option<String>,
    fields: Value,
}

impl Payload {
    async fn read(self, db: &mut PgConnection, output: &mut Value) -> Result<Vec<u8>, ApiError> {
        output
            .as_object_mut()
            .ok_or_else(ApiError::internal)?
            .extend(
                self.fields
                    .as_object()
                    .ok_or_else(ApiError::internal)?
                    .clone(),
            );
        if self.resource_id.is_empty() {
            return Ok(Vec::new());
        }
        let hash = output["content_hash"]
            .as_str()
            .ok_or_else(ApiError::internal)?;
        if self.provider_code != "native" {
            return Err(ApiError::internal());
        }
        if let Some(content) = self.content {
            if digest(&content) != hash {
                return Err(ApiError::internal());
            }
            return Ok(content.into_bytes());
        }
        #[cfg(target_os = "linux")]
        {
            let id = Uuid::parse_str(&self.resource_id).map_err(|_| ApiError::internal())?;
            crate::core::storage::read_memory_resource(db, id, hash)
                .await
                .map_err(|_| ApiError::internal())
        }
        #[cfg(not(target_os = "linux"))]
        Err(ApiError::internal())
    }
}

/// A Document companion only exposes its current synthesis here. Even when
/// a revision is requested, document source bytes are never selected.
async fn payload(
    db: &mut PgConnection,
    item: Uuid,
    document: bool,
    revision: Option<i32>,
) -> Result<Payload, ApiError> {
    if document {
        return sqlx::query_as(
            "SELECT summary_provider_code AS provider_code,
                    CASE WHEN summary_size_bytes > 0 THEN summary_resource_id ELSE '' END AS resource_id,
                    summary_content AS content,
                    jsonb_build_object(
                        'topic_id',topic_id,'document_id',id,'thumbnail_id',thumbnail_id,'document_revision',revision,
                        'revision',revision,'lock_version',lock_version,'title',title,
                        'summary_outdated',summary_pending AND summary_size_bytes>0,
                        'provider_code',summary_provider_code,'content_type','text','media_type',summary_media_type,
                        'content_profile_version',1,'filename',NULL,'visibility',visibility,'read_only',read_only,
                        'content_hash',summary_content_hash,'size_bytes',summary_size_bytes,
                        'keywords',keywords,'temporal',temporal,'valid_from',valid_from,'valid_until',valid_until
                    ) AS fields
             FROM public.documents WHERE id=$1 AND deleted_at IS NULL",
        ).bind(item).fetch_optional(db).await?
         .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Memory not found."));
    }
    if let Some(revision) = revision {
        return sqlx::query_as(
            "SELECT provider_code,resource_id,content,jsonb_build_object('revision',revision,
                    'title',title,'keywords',keywords,'content_hash',content_hash,'temporal',temporal,
                    'content_type',content_type,'media_type',media_type,
                    'content_profile_version',content_profile_version) AS fields
             FROM public.memory_revisions WHERE item_id=$1 AND revision=$2",
        ).bind(item).bind(revision).fetch_optional(db).await?
         .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Memory revision not found."));
    }
    Ok(sqlx::query_as(
        "SELECT provider_code,resource_id,content,'{}'::jsonb AS fields
         FROM public.memory_items WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(item)
    .fetch_one(db)
    .await?)
}

pub(super) async fn detail(
    db: &mut PgConnection,
    item: Uuid,
    scope: &ItemScope,
    write: bool,
    revision: Option<i32>,
) -> Result<Value, ApiError> {
    let mut output = public_item(db, item, write).await?;
    if scope.public_projection {
        output["visibility"] = json!("public");
    }
    let bytes = if output["managed_source_kind"] == "messenger_contact" {
        // A contact revision contains no address book snapshot.
        let agent = scope.owner_agent_id.ok_or_else(ApiError::internal)?;
        let text = crate::app::contact::resources::memory_json(db, agent, item)
            .await?
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Contact not found."))?;
        output["content_type"] = json!("text");
        output["media_type"] = json!("application/json");
        output["content_profile_version"] = Value::Null;
        output["content_hash"] = json!(digest(&text));
        output["size_bytes"] = json!(text.len());
        text.into_bytes()
    } else {
        let selected = revision.filter(|r| !scope.document && output["revision"] != *r);
        let source = payload(db, item, scope.document, selected).await?;
        let bytes = source.read(db, &mut output).await?;
        if selected.is_some() {
            output["size_bytes"] = json!(bytes.len());
        } else if !scope.document && output["media_type"] != "text/html" {
            output["content_profile_version"] = Value::Null;
        }
        bytes
    };
    if let Some(anchor) = output["temporal"].as_object_mut() {
        for key in ["year", "month", "day", "weekday", "hour", "minute"] {
            anchor.entry(key).or_insert(Value::Null);
        }
    }
    let textual = output["content_type"] == "text"
        || output["media_type"]
            .as_str()
            .is_some_and(|media| media.starts_with("text/"));
    output["payload"] = match std::str::from_utf8(&bytes) {
        Ok(text) if textual && text.chars().count() > 2_000_000 => {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Memory text exceeds the character limit.",
            ));
        }
        Ok(text) if textual => json!({"text":text,"base64":null}),
        _ => json!({"text":null,"base64":STANDARD.encode(bytes)}),
    };
    let mut refs: Vec<String> = sqlx::query_scalar(
        "SELECT source_ref FROM public.memory_sources WHERE item_id=$1
         UNION ALL SELECT source_ref FROM public.document_sources WHERE document_id=$1 AND $2",
    )
    .bind(item)
    .bind(scope.document)
    .fetch_all(db)
    .await?;
    if let Some(urls) = output["urls"].as_array_mut() {
        urls.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        urls.dedup();
        refs.extend(urls.iter().filter_map(|u| u.as_str().map(str::to_owned)));
    }
    let mut seen = std::collections::HashSet::new();
    refs.retain(|s| seen.insert(s.clone()));
    output["source_refs"] = json!(refs);
    Ok(output)
}

pub(super) async fn links(
    db: &mut PgConnection,
    item: Uuid,
) -> Result<Vec<(Uuid, Value)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT CASE WHEN source_item_id=$1 THEN target_item_id ELSE source_item_id END,
                jsonb_build_object('id',id,'source_item_id',source_item_id,'target_item_id',target_item_id,
                    'relation_type',relation_type,'confidence',confidence,'suggested',suggested,
                    'created_by_agent_id',created_by_agent_id,'metadata',metadata,'created_at',created_at)
         FROM public.memory_links WHERE (source_item_id=$1 OR target_item_id=$1) AND deleted_at IS NULL
         ORDER BY relation_type,created_at",
    ).bind(item).fetch_all(db).await
}
