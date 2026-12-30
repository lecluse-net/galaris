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

#[derive(serde::Deserialize)]
pub(super) struct Source {
    pub source_kind: String,
    pub source_ref: String,
    #[serde(default)]
    pub excerpt: String,
    #[serde(default = "empty_object")]
    pub metadata: Value,
}

fn empty_object() -> Value {
    json!({})
}

pub(super) enum Body {
    Unchanged,
    Inline,
    Binary { id: Uuid, bytes: Vec<u8> },
}

pub(super) struct Fields {
    pub content_type: String,
    pub media_type: String,
    pub metadata: Value,
    pub title: Option<String>,
    pub read_only: Option<bool>,
    pub valid_from: Option<chrono::DateTime<chrono::Utc>>,
    pub valid_until: Option<chrono::DateTime<chrono::Utc>>,
    pub source: Option<Source>,
    pub body: Body,
}

impl Default for Fields {
    fn default() -> Self {
        Self {
            content_type: "text".to_owned(),
            media_type: "text/html".to_owned(),
            metadata: empty_object(),
            title: None,
            read_only: None,
            valid_from: None,
            valid_until: None,
            source: None,
            body: Body::Inline,
        }
    }
}

impl Fields {
    pub fn editorial(&self) -> bool {
        self.content_type == "text" && self.media_type == "text/html"
    }

    fn profile(&self) -> Option<i32> {
        self.editorial().then_some(1)
    }
}

#[derive(Default)]
pub(super) struct Draft {
    pub html: String,
    pub visible: String,
    pub keywords: Option<Vec<String>>,
    pub temporal: Option<Value>,
    pub fields: Fields,
}

impl Draft {
    pub fn hash(&self) -> String {
        match &self.fields.body {
            Body::Binary { bytes, .. } => {
                use sha2::{Digest, Sha256};
                hex::encode(Sha256::digest(bytes))
            }
            _ => digest(&self.html),
        }
    }

    fn resource(&self) -> (String, Option<&str>, i64) {
        match &self.fields.body {
            Body::Binary { id, bytes } => (id.to_string(), None, bytes.len() as i64),
            _ => (
                Uuid::new_v4().to_string(),
                Some(&self.html),
                self.html.len() as i64,
            ),
        }
    }

    fn title(&self) -> String {
        self.fields
            .title
            .as_deref()
            .or_else(|| (!self.visible.is_empty()).then_some(self.visible.as_str()))
            .or_else(|| self.fields.metadata["memory_filename"].as_str())
            .unwrap_or_default()
            .chars()
            .take(500)
            .collect()
    }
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
    pub title: String,
    pub content_type: String,
    pub media_type: String,
    pub metadata: Value,
    pub valid_from: Option<chrono::DateTime<chrono::Utc>>,
    pub valid_until: Option<chrono::DateTime<chrono::Utc>>,
    pub catalogue: bool,
    pub search_text: String,
    pub provider_code: String,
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
    select_head(db, item, agent, lock_write, INDEPENDENT).await
}

/// Interactive writes use the authorized owner and live source checks.
pub(super) async fn editable(
    db: &mut PgConnection,
    item: Uuid,
    agent: Option<i32>,
) -> Result<Option<Head>, sqlx::Error> {
    select_head(
        db,
        item,
        agent,
        true,
        "m.deleted_at IS NULL AND
        ((m.node_kind='memory' AND NOT m.source_managed)
        OR (m.node_kind IN ('file','directory') AND m.managed_source_kind='file_catalogue'))",
    )
    .await
}

async fn select_head(
    db: &mut PgConnection,
    item: Uuid,
    agent: Option<i32>,
    lock_write: bool,
    scope: &str,
) -> Result<Option<Head>, sqlx::Error> {
    let lock = if lock_write { "UPDATE" } else { "SHARE" };
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT m.id,m.revision,m.lock_version,m.read_only,m.content,
                m.keywords,m.content_hash,m.temporal,
                m.title,m.content_type,m.media_type,m.metadata,m.valid_from,m.valid_until,
                m.managed_source_kind IS NOT DISTINCT FROM 'file_catalogue' AS catalogue,
                m.search_text,m.provider_code,
                (NOT (m.metadata ? 'atomic_fact')) AS can_replace_content
         FROM public.memory_items m JOIN public.agents a ON a.id=m.owner_agent_id AND a.deleted_at IS NULL
         WHERE m.id=$1 AND ($2::integer IS NULL OR a.id=$2) AND {scope}
         FOR {lock} OF m FOR SHARE OF a"
    )))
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
    draft: &Draft,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT m.id FROM public.memory_items m
         WHERE m.owner_agent_id=$1 AND m.content_hash=$2 AND m.deleted_at IS NULL
           AND m.node_kind='memory' AND NOT m.source_managed AND m.temporal IS NOT DISTINCT FROM $3::jsonb
           AND m.valid_from IS NOT DISTINCT FROM $4::timestamptz AND m.valid_until IS NOT DISTINCT FROM $5::timestamptz
          AND m.content_type=$6 AND m.media_type=$7 AND m.provider_code='native'
          AND NOT m.metadata ?| ARRAY['evidence_validator','source_evidence']
          AND NOT EXISTS (SELECT FROM public.memory_sources s WHERE s.item_id=m.id
                          AND s.metadata ?| ARRAY['evidence_validator','source_evidence'])
         ORDER BY m.created_at,m.id LIMIT 1 FOR UPDATE",
    )
    .bind(agent)
    .bind(hash)
    .bind(draft.temporal.as_ref())
    .bind(draft.fields.valid_from)
    .bind(draft.fields.valid_until)
    .bind(&draft.fields.content_type)
    .bind(&draft.fields.media_type)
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
    let f = &draft.fields;
    let title = draft.title();
    let hash = draft.hash();
    let keywords = draft.keywords.as_deref().unwrap_or_default();
    let semantic = fingerprint(&hash, &title, keywords, &f.content_type, &f.media_type, "");
    let (resource, content, size) = draft.resource();
    sqlx::query(
        "INSERT INTO public.memory_items
         (id,owner_agent_id,resource_id,content,title,content_type,media_type,
          content_profile_version,content_hash,semantic_fingerprint,search_text,
          size_bytes,keywords,read_only,created_by,updated_by,temporal,metadata,valid_from,valid_until)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$15,$16,$17,$18,$19)",
    )
    .bind(id)
    .bind(agent)
    .bind(resource)
    .bind(content)
    .bind(title)
    .bind(&f.content_type)
    .bind(&f.media_type)
    .bind(f.profile())
    .bind(&hash)
    .bind(&semantic)
    .bind(&draft.visible)
    .bind(size)
    .bind(json!(keywords))
    .bind(read_only)
    .bind(user)
    .bind(draft.temporal.as_ref())
    .bind(&f.metadata)
    .bind(f.valid_from)
    .bind(f.valid_until)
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
    let f = &draft.fields;
    let source = f.source.as_ref();
    let source_kind = source.map_or("manual", |s| s.source_kind.as_str());
    let source_ref = source
        .map(|s| s.source_ref.clone())
        .unwrap_or_else(|| format!("memory-admin:{}", Uuid::new_v4()));
    let mut source_metadata = json!({
        "visibility":"private","read_only":read_only,"valid_from":f.valid_from,"valid_until":f.valid_until,
        "provider_code":"native","content_type":f.content_type,"media_type":f.media_type,
        "filename":f.metadata["memory_filename"],"item_metadata":f.metadata,
        "requested_by":"memory_admin","temporal":draft.temporal,
    });
    if let Some(source) = source {
        source_metadata["source_metadata"] = source.metadata.clone();
    }
    if let Some(language) = f.metadata["language"].as_str() {
        source_metadata["language"] = json!(language);
    }
    use super::deduplication::Provenance;
    let provenance = decision
        .map(|(decision, target)| decision.record(&mut source_metadata, target))
        .unwrap_or_default();
    let mut acquisition_metadata = source_metadata.clone();
    acquisition_metadata["resolution"] = json!("automatic");
    acquisition_metadata["result_memory_id"] = json!(item);
    acquisition_metadata["result_source_backed"] = json!(provenance != Provenance::Personal);
    let mut key = format!(
        "{agent}\x1fcreate\x1f\x1f{source_kind}\x1f{source_ref}\x1f{}",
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
         VALUES($1,$2,'create',$3,$4,$5,$6,$11,$7,$8,$9,$10,statement_timestamp())
         ON CONFLICT (idempotency_key) DO NOTHING",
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
    .bind(source_kind)
    .execute(&mut *db)
    .await?;
    // Every reader of a public Topic sees its source_refs. Keep even the
    // opaque manual reference in the private receipt, as for Documents.
    if provenance == Provenance::Shared {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref,excerpt,content_hash,metadata)
         SELECT $1,id,$7,$3,$4,content_hash,$5 FROM public.memory_items
         WHERE id=$2 AND node_kind='memory' AND owner_agent_id=$6 AND deleted_at IS NULL
         ON CONFLICT (item_id,source_kind,source_ref) DO NOTHING",
    )
    .bind(Uuid::new_v4())
    .bind(item)
    .bind(source_ref)
    .bind(source.map(|s| s.excerpt.as_str()).filter(|s| !s.is_empty()).unwrap_or(&draft.html))
    .bind(source_metadata)
    .bind(agent)
    .bind(source_kind)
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
) -> Result<bool, sqlx::Error> {
    let f = &draft.fields;
    let has_payload = !matches!(&f.body, Body::Unchanged);
    let hash = if has_payload {
        draft.hash()
    } else {
        head.content_hash.clone()
    };
    let changed = hash != head.content_hash;
    let keywords: Vec<String> = match &draft.keywords {
        Some(keywords) => keywords.clone(),
        None => serde_json::from_value(head.keywords.clone())
            .map_err(|error| sqlx::Error::Decode(error.into()))?,
    };
    let format_changed = f.content_type != head.content_type || f.media_type != head.media_type;
    let title = if f.title.is_some() || ((changed || format_changed) && !head.catalogue) {
        draft.title()
    } else {
        head.title.clone()
    };
    let mut metadata = f.metadata.clone();
    if head.catalogue {
        if changed {
            metadata["catalogue_manual_content"] = json!(true);
        }
        if title != head.title {
            metadata["catalogue_manual_title"] = json!(true);
        }
    }
    if changed && !head.can_replace_content {
        metadata
            .as_object_mut()
            .expect("checked Memory metadata")
            .remove("atomic_fact");
        sqlx::query("DELETE FROM public.memory_links WHERE source_item_id=$1 AND projection_key='atomic_fact'")
            .bind(head.id).execute(&mut *db).await?;
    }
    let reindex =
        changed || format_changed || title != head.title || json!(keywords) != head.keywords;
    let read_only = f.read_only.unwrap_or(head.read_only);
    if !reindex
        && draft.temporal == head.temporal
        && f.valid_from == head.valid_from
        && f.valid_until == head.valid_until
        && read_only == head.read_only
        && metadata == head.metadata
    {
        return Ok(false);
    }
    let semantic = fingerprint(&hash, &title, &keywords, &f.content_type, &f.media_type, "");
    let (resource, content, size) = draft.resource();
    sqlx::query(
        "UPDATE public.memory_items SET
            revision=revision+1,lock_version=lock_version+1,resource_id=CASE WHEN $13 THEN $2 ELSE resource_id END,
            content=CASE WHEN $13 THEN $3 ELSE content END,title=$4,
            search_text=$5,content_hash=$6,semantic_fingerprint=CASE WHEN $12 THEN $7 ELSE semantic_fingerprint END,
            size_bytes=CASE WHEN $13 THEN $8 ELSE size_bytes END,keywords=$9,updated_by=$10,temporal=$11,
            updated_at=statement_timestamp(),old_at=NULL,old_reason=NULL,metadata=$14,
            valid_from=$15,valid_until=$16,read_only=$17,content_type=$18,media_type=$19,
            content_profile_version=CASE WHEN $20 THEN $21 ELSE content_profile_version END
         WHERE id=$1",
    )
    .bind(head.id)
    .bind(resource)
    .bind(content)
    .bind(title)
    .bind(if has_payload { &draft.visible } else { &head.search_text })
    .bind(hash)
    .bind(&semantic)
    .bind(size)
    .bind(json!(keywords))
    .bind(user)
    .bind(draft.temporal.as_ref())
    .bind(reindex)
    .bind(has_payload && (changed || format_changed))
    .bind(metadata)
    .bind(f.valid_from)
    .bind(f.valid_until)
    .bind(read_only)
    .bind(&f.content_type)
    .bind(&f.media_type)
    .bind(has_payload)
    .bind(f.profile())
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
    let rows = sqlx::query_as::<_, (Uuid, bool)>(DOCUMENTS.as_str())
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
                    'metadata',metadata,'filename',filename,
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
