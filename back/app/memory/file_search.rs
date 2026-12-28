//! Transaction-local recall and private file reads. Only fresh file_read
//! calls record usage. Receipt checks never contact external providers.
use super::{
    BrowseRequest, Page, excerpt, hybrid, lexical, page_statement, recall_input, select_page,
};
use crate::{
    app::{
        harness::contracts::InferenceError,
        memory::{privileges::READ, recall},
    },
    core::{authorize, params},
};
use axum::http::HeaderMap;
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::{Acquire, Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Memory file search.");
const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;

const CONSOLE_SCOPE: &str = "
    m.owner_agent_id=$1 AND m.owner_user_id IS NULL AND m.node_kind='memory'
    AND m.deleted_at IS NULL AND m.provider_code='native' AND NOT m.source_managed
    AND NOT (m.metadata ?| ARRAY['evidence_validator','source_evidence'])
    AND NOT EXISTS(SELECT FROM public.memory_sources s WHERE s.item_id=m.id
        AND s.metadata ?| ARRAY['evidence_validator','source_evidence'])
    AND NOT EXISTS(SELECT FROM public.memory_contact_items c WHERE c.item_id=m.id)
    AND NOT EXISTS(SELECT FROM public.memory_topic_contact_items c WHERE c.item_id=m.id)
    AND (m.valid_from IS NULL OR m.valid_from<=statement_timestamp())
    AND (m.valid_until IS NULL OR m.valid_until>statement_timestamp())";

/// Private, independent notes only. The directory never contains bodies or locators.
pub(crate) async fn browse_files(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Option<&str>,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<Vec<Value>, sqlx::Error> {
    let sql = format!(
        "SELECT jsonb_build_object('id',m.id,'name',coalesce(nullif(m.metadata->>'memory_filename',''),m.title),
            'media_type',m.media_type,'size',m.size_bytes,'revision',m.revision,
            'updated_at',m.updated_at,'checksum',m.content_hash,
            'metadata',jsonb_build_object('temporal',m.temporal,'node_kind',m.node_kind,
                'document_format',m.content_type,'folder',coalesce(m.metadata->>'document_path',''),
                'content_profile','rich-text','content_profile_version',m.content_profile_version,
                'offset_unit',CASE WHEN m.media_type='text/html' AND m.content_profile_version=1 THEN 'block'
                    WHEN m.content_type='text' OR lower(m.media_type) LIKE 'text/%' THEN 'character' ELSE 'byte' END),
            'content',CASE WHEN $2::text IS NOT NULL THEN m.content END)
         FROM public.memory_items m
         WHERE {CONSOLE_SCOPE}
           AND (m.content IS NOT NULL OR nullif(m.resource_id,'') IS NOT NULL)
           AND ($2::text IS NULL OR m.id=$2::text::uuid)
           AND ($3='' OR strpos(lower(m.title),lower($3))>0 OR strpos(lower(m.metadata->>'memory_filename'),lower($3))>0)
         ORDER BY m.updated_at DESC NULLS LAST,m.created_at DESC,m.id OFFSET $4 LIMIT $5"
    );
    sqlx::query_scalar(&sql)
    .bind(agent)
    .bind(id)
    .bind(query)
    .bind(i64::try_from(offset).unwrap_or(i64::MAX))
    .bind(i64::try_from(limit).unwrap_or(i64::MAX))
    .fetch_all(&mut **tx)
    .await
}

async fn stored_bytes(
    tx: &mut Tx<'_>,
    resource_id: &str,
    hash: &str,
) -> Result<Vec<u8>, InferenceError> {
    #[cfg(target_os = "linux")]
    {
        let id = Uuid::parse_str(resource_id).map_err(|_| STORAGE)?;
        crate::core::storage::read_memory_resource(tx, id, hash)
            .await
            .map_err(|_| STORAGE)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (tx, resource_id, hash);
        Err(STORAGE)
    }
}

// Recheck the item, owner and immutable version without exposing a storage ID.
pub(crate) async fn console_file_bytes(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Uuid,
    hash: &str,
) -> Result<Vec<u8>, crate::core::http::ApiError> {
    use crate::core::http::ApiError;
    let sql = format!("SELECT m.resource_id FROM public.memory_items m
        WHERE {CONSOLE_SCOPE} AND m.id=$2 AND m.content IS NULL AND m.content_hash=$3 FOR SHARE OF m");
    let resource = sqlx::query_scalar::<_, String>(&sql)
        .bind(agent)
        .bind(id)
        .bind(hash)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| ApiError::new(axum::http::StatusCode::NOT_FOUND, "Memory not found."))?;
    stored_bytes(tx, &resource, hash)
        .await
        .map_err(|_| ApiError::internal())
}

/// The caller also checks the live File Sharing account and tool permissions.
/// An administrator or a delegating agent cannot borrow a different agent's memories.
pub(crate) async fn file_search_allowed(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    work: Option<Uuid>,
) -> Result<bool, InferenceError> {
    let own = crate::app::agent::lock_managed(tx, agent, user, false)
        .await
        .map_err(|_| STORAGE)?;
    if !own
        || !authorize::lock_any(tx, user, None, READ)
            .await
            .map_err(|_| STORAGE)?
    {
        return Ok(false);
    }
    if let Some(id) = work {
        return crate::app::work::file_memory_allowed(tx, agent, id, user)
            .await
            .map_err(|_| STORAGE);
    }
    Ok(true)
}

/// The native caller supplies the authorized run, never an argument from a tool.
#[derive(Clone, Copy)]
pub(crate) enum FileOrigin {
    Personal,
    Work(Uuid),
    Round(Uuid),
    RoundContext(Uuid),
    Deep(Uuid),
}

impl From<Option<Uuid>> for FileOrigin {
    fn from(work: Option<Uuid>) -> Self {
        work.map_or(Self::Personal, Self::Work)
    }
}

impl FileOrigin {
    fn work(self) -> Option<Uuid> {
        match self {
            Self::Work(id) => Some(id),
            _ => None,
        }
    }

    pub(crate) async fn contact(
        self,
        tx: &mut Tx<'_>,
        agent: i32,
        user: i32,
    ) -> Result<Option<Uuid>, InferenceError> {
        crate::app::services::service_reads::require_owner(tx, agent, Some(user)).await?;
        self.scope(tx, agent, user, false).await.map(|scope| scope.0)
    }

    async fn scope(
        self,
        tx: &mut Tx<'_>,
        agent: i32,
        user: i32,
        private_file: bool,
    ) -> Result<(Option<Uuid>, Option<Uuid>), InferenceError> {
        let (contact, topic) = match self {
            Self::Personal => return Ok((None, None)),
            Self::Work(id) => {
                crate::app::work::file_memory_scope(tx, agent, id, user, private_file).await
            }
            Self::Deep(id) | Self::Round(id) | Self::RoundContext(id) => {
                crate::app::conversation::memory_scope(
                    tx,
                    agent,
                    id,
                    user,
                    matches!(self, Self::Deep(_)),
                )
                .await
            }
        }
        .map_err(|_| STORAGE)?
        .ok_or(DENIED)?;
        // Ordinary Chat inputs do not pin a contact. Resolve it only for
        // this recall, without changing the message or the scope of a Work.
        if contact.is_none() && matches!(self, Self::RoundContext(_)) {
            use crate::app::contact::reference::{ChatIdentity, chat_identity};
            let linked = match chat_identity(tx, agent, user).await.map_err(|_| STORAGE)? {
                ChatIdentity::Linked(id) => Some(id),
                ChatIdentity::Unlinked | ChatIdentity::Conflict => None,
            };
            return Ok((linked, topic));
        }
        if let Some(id) = contact
            && !crate::app::contact::reference::matches_chat_identity(tx, agent, user, id)
                .await
                .map_err(|_| STORAGE)?
        {
            return Err(DENIED);
        }
        Ok((contact, topic))
    }
}

// Exclude conflicting current and historical contact memberships before
// ranking, counting, hydration and direct file access.
const PRIVATE: &str = "
    AND m.owner_agent_id=$1 AND m.owner_user_id IS NULL AND m.node_kind='memory'
    AND NOT m.source_managed AND m.managed_source_kind IS NULL
    AND NOT (m.metadata ?| ARRAY['evidence_validator','source_evidence'])
    AND NOT EXISTS (SELECT FROM public.memory_sources s WHERE s.item_id=m.id
                    AND s.metadata ?| ARRAY['evidence_validator','source_evidence'])
    AND NOT EXISTS (SELECT FROM public.memory_contact_items d WHERE d.item_id=m.id
        AND (d.owner_agent_id<>$1 OR d.contact_item_id IS DISTINCT FROM search.contact_context))
    AND NOT EXISTS (SELECT FROM public.memory_topic_contact_items d
        JOIN public.memory_topic_contact_scopes s ON s.id=d.scope_id WHERE d.item_id=m.id
        AND (s.owner_agent_id<>$1 OR s.contact_item_id IS DISTINCT FROM search.contact_context))
";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FileRequest {
    uri: String,
    include_checksum: Option<bool>,
    offset: Option<usize>,
    max_chars: Option<usize>,
}

/// File Sharing has authorized the exact tool. Resolve ownership again for
/// every page, including calls made with a URI from a previous search.
pub(crate) async fn read_file(
    tx: &mut Tx<'_>,
    user: i32,
    agent: i32,
    origin: impl Into<FileOrigin>,
    name: &str,
    args: Value,
    record_access: bool,
) -> Result<Value, InferenceError> {
    let invalid = InferenceError::InvalidRequest("Invalid Memory file request.");
    let request: FileRequest = serde_json::from_value(args).map_err(|_| invalid)?;
    let info = match name {
        "file_info" if request.offset.is_none() && request.max_chars.is_none() => true,
        "file_read" if request.include_checksum.is_none() => false,
        _ => return Err(invalid),
    };
    let raw = request.uri.strip_prefix("memory://").ok_or(invalid)?;
    let id = Uuid::parse_str(raw).map_err(|_| invalid)?;
    if id.to_string() != raw {
        return Err(invalid);
    }
    let origin = origin.into();
    let work = origin.work();
    if !file_search_allowed(tx, agent, user, None).await? {
        return Err(DENIED);
    }
    let (contact, _) = origin.scope(tx, agent, user, true).await?;
    let lock = if record_access && !info {
        "UPDATE"
    } else {
        "SHARE"
    };
    let sql = format!(
        "SELECT coalesce(nullif(m.metadata->>'memory_filename',''),m.title) AS title,
                m.media_type,m.revision,m.content_hash,to_jsonb(m.updated_at) AS modified,
                m.temporal,m.content,m.content_profile_version,m.content_type,m.resource_id
         FROM public.memory_items m
         CROSS JOIN (SELECT $3::uuid AS contact_context) search
         WHERE m.id=$2 AND m.deleted_at IS NULL {PRIVATE}
           AND m.provider_code='native'
           AND (m.valid_from IS NULL OR m.valid_from<=statement_timestamp())
           AND (m.valid_until IS NULL OR m.valid_until>statement_timestamp())
           FOR {lock} OF m"
    );
    #[derive(sqlx::FromRow)]
    struct File {
        title: String,
        media_type: String,
        revision: i32,
        content_hash: String,
        modified: Option<Value>,
        temporal: Option<Value>,
        content: Option<String>,
        content_profile_version: Option<i32>,
        content_type: String,
        resource_id: String,
    }
    let file = sqlx::query_as::<_, File>(&sql)
        .bind(agent)
        .bind(id)
        .bind(contact)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| STORAGE)?
        .ok_or(DENIED)?;
    let bytes = if let Some(content) = file.content {
        if crate::app::memory::projection::digest(&content) != file.content_hash {
            return Err(DENIED);
        }
        content.into_bytes()
    } else {
        stored_bytes(tx, &file.resource_id, &file.content_hash).await?
    };
    let html = file.media_type == "text/html" && file.content_profile_version == Some(1);
    let text =
        file.content_type == "text" || file.media_type.to_ascii_lowercase().starts_with("text/");
    if info {
        use crate::app::services::native_capabilities as caps;
        let mut operations = vec!["info"];
        match caps::file_delivery_access(tx, agent).await {
            Ok(_) => operations.push("read"),
            Err(InferenceError::Forbidden) => {}
            Err(error) => return Err(error),
        }
        return Ok(
            json!({"uri":request.uri,"name":file.title,"media_type":file.media_type,"size":bytes.len(),
                "modified_at":file.modified,"revision":file.revision,"is_collection":false,
                "checksum":request.include_checksum.unwrap_or(false).then_some(file.content_hash),
                "capabilities":operations,"indexing_status":"excluded",
                "metadata":{"node_kind":"memory","temporal":file.temporal,"document_format":file.content_type,
                    "content_profile_version":file.content_profile_version,
                    "offset_unit":if html {"block"} else if text {"character"} else {"byte"}}}),
        );
    }
    let offset = request.offset.unwrap_or_default();
    let limit = request.max_chars.unwrap_or(usize::MAX).max(1);
    let mut result = if text && let Ok(body) = std::str::from_utf8(&bytes) {
        crate::app::document::work_files::page_with_profile(
            body,
            &file.media_type,
            html.then_some("rich-text"),
            offset,
            limit,
        )?
    } else {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let start = offset.min(bytes.len());
        let end = start.saturating_add(limit).min(bytes.len());
        json!({"media_type":file.media_type, "encoding":"base64",
            "content":STANDARD.encode(&bytes[start..end]),"start":start,"end":end,
            "total":bytes.len(),"offset_unit":"byte","next_offset":(end < bytes.len()).then_some(end),
            "indexing_status":"excluded"})
    };
    result["uri"] = json!(request.uri);
    result["revision"] = json!(file.revision);
    if record_access {
        sqlx::query(
            "WITH accessed AS (
                UPDATE public.memory_items SET access_count=access_count+1,last_accessed_at=clock_timestamp()
                WHERE id=$1 RETURNING id
             )
             INSERT INTO public.memory_usages(id,item_id,agent_id,work_id,access_kind)
             SELECT gen_random_uuid(),id,$2,$3,'read' FROM accessed
             ON CONFLICT ON CONSTRAINT uq_memory_usage_work_item DO NOTHING",
        )
        .bind(id).bind(agent).bind(work)
        .execute(&mut **tx).await.map_err(|_| STORAGE)?;
    }
    Ok(result)
}

pub(super) fn private_template(template: &str) -> String {
    static SELECTION: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| super::selection(PRIVATE));
    let (prefix, suffix) = template
        .split_once("/* browse selection */")
        .expect("Memory query must contain its selection scope");
    format!("{prefix}{}{suffix}", SELECTION.as_str())
}

async fn page(
    tx: &mut Tx<'_>,
    input: &BrowseRequest,
    criteria: &Value,
) -> Result<Page, InferenceError> {
    let template = private_template(include_str!("browse/read.sql"));
    let sql = page_statement(input, false, &template);
    let mut page = select_page(tx, &sql, input, criteria, false, None, None)
        .await
        .map_err(|_| STORAGE)?;
    // hydrate() reads long search_text separately. Pin the same, still eligible
    // versions before fetching bytes in a READ COMMITTED caller transaction.
    let mut versions = Vec::new();
    for hit in page.hits.iter() {
        let item = &hit.hit["item"];
        if item["node_kind"] != "memory"
            || item["owner_agent_id"] != input.agent_id
            || item["source_managed"] != false
            || hit.media_decision != 1
        {
            return Err(DENIED);
        }
        if hit.long_text {
            versions.push(
                json!({"id":hit.id,"revision":item["revision"],"lock_version":item["lock_version"],
                "content_hash":item["content_hash"]}),
            );
        }
    }
    if !versions.is_empty() {
        let sql = format!("SELECT m.id FROM public.memory_items m
            JOIN jsonb_to_recordset($2::jsonb) v(id uuid,revision integer,lock_version integer,content_hash text)
            USING (id,revision,lock_version,content_hash)
            CROSS JOIN (SELECT $3::uuid AS contact_context) search
            WHERE m.deleted_at IS NULL {PRIVATE} ORDER BY m.id FOR SHARE OF m");
        let locked = sqlx::query_scalar::<_, Uuid>(&sql)
            .bind(input.agent_id)
            .bind(json!(versions))
            .bind(input.contact_item_id)
            .fetch_all(&mut **tx)
            .await
            .map_err(|_| STORAGE)?;
        if locked.len() != versions.len() {
            return Err(DENIED);
        }
        excerpt::hydrate(tx, &mut page.hits, &input.query)
            .await
            .map_err(|_| STORAGE)?;
    }
    Ok(page)
}

fn descriptor(hit: &Value, capabilities: &[&str]) -> Value {
    let public = recall::public_item(hit);
    let item = &hit["item"];
    let name = item["filename"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| item["title"].as_str().unwrap_or_default());
    let available: Vec<_> = capabilities
        .iter()
        .filter(|op| **op == "search" || (**op != "list" && item["content_type"] == "text"))
        .collect();
    json!({"resource":{"uri":public["uri"],"name":name,"media_type":item["media_type"],
        "size":item["size_bytes"],"modified_at":item["updated_at"],"revision":item["revision"],
        "checksum":item["content_hash"],"capabilities":available,"is_collection":false,
        "metadata":{"document_format":item["document_format"],"temporal":item["temporal"],"chronology":public["chronology"]}},
        "excerpt":hit["excerpt"],"score":hit["score"],"chronology":public["chronology"],
        "retrieval_sources":["lexical"],"source_refs":hit["source_refs"],"conflicts":[],"passages":[]})
}

pub(crate) async fn file_search(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    origin: impl Into<FileOrigin>,
    input: &Value,
    capabilities: &[&str],
) -> Result<String, InferenceError> {
    ranked_files(tx, agent, user, origin, input, capabilities, None).await
}

fn criteria(query: &str, contact: Option<Uuid>) -> Value {
    let exact = lexical::identity(query);
    let folded = lexical::fold(query);
    let personal = lexical::personal_subject(&folded);
    json!({"private_files":true,"literal":query,"folded":folded,"exact_id":exact,"reference_ids":lexical::references(query),
        "hybrid_identity":exact.is_some(),"now":Utc::now(),"kinds":["memory"],"strict_contact":personal,"contact_context":contact,
        "direct_contact":false,"contact_self":false,"personal_subject":personal,"exclude_temporal":false,
        "exclude_topic":true,"exclude_agent":true,"exclude_managed":true,"recall_only":true,"archive_accounts":[]})
}

/// Recheck the disclosed sources under the live contact scope. Do not rank
/// the query again or require a page to retain its old order and scores.
pub(crate) async fn authorize_files(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    origin: FileOrigin,
    uri: &str,
    page: &Value,
) -> Result<(), InferenceError> {
    if page["uri"] != uri || !file_search_allowed(tx, agent, user, None).await? {
        return Err(DENIED);
    }
    let (contact, _) = origin.scope(tx, agent, user, true).await?;
    let parse = |value: &Value| {
        let path = value.as_str().and_then(|s| s.strip_prefix("memory://")).ok_or(DENIED)?;
        Uuid::parse_str(path).map_err(|_| DENIED)
    };
    if uri != "memory://" {
        let id = parse(&page["uri"])?;
        let sql = format!("SELECT m.id FROM public.memory_items m
            CROSS JOIN (SELECT $3::uuid AS contact_context) search
            WHERE m.id=$2 AND m.deleted_at IS NULL {PRIVATE}
              AND m.provider_code='native'
              AND (m.valid_from IS NULL OR m.valid_from<=statement_timestamp())
              AND (m.valid_until IS NULL OR m.valid_until>statement_timestamp())
            FOR SHARE OF m");
        return sqlx::query_scalar::<_, Uuid>(&sql)
            .bind(agent).bind(id).bind(contact)
            .fetch_optional(&mut **tx).await.map_err(|_| STORAGE)?
            .map(drop).ok_or(DENIED);
    }
    let ids = page["hits"].as_array().ok_or(DENIED)?.iter()
        .map(|hit| parse(&hit["resource"]["uri"]))
        .collect::<Result<Vec<_>, _>>()?;
    if ids.is_empty() {
        return Ok(());
    }
    let mut scope = criteria(page["query"].as_str().ok_or(DENIED)?, contact);
    scope["literal"] = Value::Null;
    scope["folded"] = Value::Null;
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        super::selection_statement(&private_template("/* browse selection */
            SELECT DISTINCT p.id FROM potential p
            CROSS JOIN LATERAL (/* media analysis admission */) media
            WHERE media.decision=1 OFFSET $3 LIMIT $4"))
    });
    sqlx::query("SET LOCAL jit = off").execute(&mut **tx).await.map_err(|_| STORAGE)?;
    let visible: Vec<Uuid> = sqlx::query_scalar(&SQL)
        .bind(agent).bind(scope).bind(0_i64).bind(ids.len() as i64)
        .bind(false).bind(&ids).bind(json!([])).bind(json!([]))
        .fetch_all(&mut **tx).await.map_err(|_| STORAGE)?;
    (visible.len() == ids.len()).then_some(()).ok_or(DENIED)
}

pub(crate) async fn admit_file_search(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    origin: FileOrigin,
    input: &Value,
) -> Result<(), InferenceError> {
    if !file_search_allowed(tx, agent, user, None).await? {
        return Err(DENIED);
    }
    origin.scope(tx, agent, user, true).await?;
    search_options(input).map(drop)
}

/// Only prepare a remote query after the local search has authorized and
/// validated the request. Exact references never need provider inference.
pub(crate) async fn indexed_query(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    origin: FileOrigin,
    query: &str,
) -> Option<(String, String)> {
    let (contact, _) = origin.scope(tx, agent, user, false).await.ok()?;
    let mut scope = criteria(query.trim(), contact);
    scope["exclude_temporal"] = json!(matches!(origin, FileOrigin::RoundContext(_)));
    if scope["personal_subject"] == true || !scope["exact_id"].is_null() {
        return None;
    }
    super::semantic::prepare(tx, agent, &scope, false, query)
        .await
        .ok()
        .map(super::semantic::Prepared::into_query)
}

fn search_options(input: &Value) -> Result<(&str, &str, i64, i64), InferenceError> {
    let mode = input["mode"].as_str().unwrap_or("name");
    if !matches!(mode, "name" | "text" | "semantic") {
        return Err(INVALID);
    }
    let query = input["query"]
        .as_str()
        .map(str::trim)
        .filter(|q| !q.is_empty() && !q.contains('\0'))
        .ok_or(INVALID)?;
    let offset = match input["cursor"].as_str().unwrap_or_default() {
        "" => 0,
        raw => raw
            .strip_prefix("index:")
            .unwrap_or(raw)
            .parse::<i64>()
            .ok()
            .filter(|n| *n >= 0)
            .ok_or(INVALID)?,
    };
    let limit =
        i64::try_from(input["max_results"].as_u64().unwrap_or(50).max(1)).unwrap_or(i64::MAX);
    Ok((mode, query, offset, limit))
}

pub(crate) async fn ranked_files(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    origin: impl Into<FileOrigin>,
    input: &Value,
    capabilities: &[&str],
    embedding: Option<(String, Vec<Vec<f64>>)>,
) -> Result<String, InferenceError> {
    ranked_page(tx, agent, user, origin.into(), input, capabilities, embedding)
        .await.map(|page| page.to_string())
}

pub(in crate::app::memory) async fn ranked_page(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    origin: FileOrigin,
    input: &Value,
    capabilities: &[&str],
    embedding: Option<(String, Vec<Vec<f64>>)>,
) -> Result<Value, InferenceError> {
    if input["uri"] != "memory://" {
        return Err(INVALID);
    }
    // Even name mode performs ranked recall with excerpts.
    let work = origin.work();
    let options = search_options(input);
    // For a valid request the Work owner checks delegation and scope in
    // one locked read. A malformed query must still deny a foreign Work
    // before returning its validation error.
    let check = if options.is_err() { work } else { None };
    if !capabilities.contains(&"read")
        || !capabilities.contains(&"search")
        || !file_search_allowed(tx, agent, user, check).await?
    {
        return Err(DENIED);
    }
    let (mode, query, offset, limit) = options?;
    let (contact, topic) = origin.scope(tx, agent, user, true).await?;
    let request = recall_input(
        json!({"agent_id":agent,"query":query,"limit":limit,"offset":offset,
        "work_id":work,"contact_item_id":contact,"node_kinds":["memory"],"exclude_source_managed":true}),
    )
    .ok_or(INVALID)?;
    // Match the Memory browser's transaction-local policy for bounded pages.
    sqlx::query("SET LOCAL jit = off")
        .execute(&mut **tx)
        .await
        .map_err(|_| STORAGE)?;
    let mut criteria = criteria(query, contact);
    criteria["exclude_temporal"] = json!(matches!(origin, FileOrigin::RoundContext(_)));
    let mut exhausted = false;
    let mut degradation = None;
    let mut passages = std::collections::BTreeMap::new();
    let mut hybrid = false;
    if criteria["personal_subject"] == true && contact.is_none() {
        criteria["ranked"] = json!([]);
    } else if criteria["exact_id"].is_null() {
        let setting = "MEMORY_RECALL_CANDIDATE_LIMIT";
        let stored = params::stored_value_in(&mut **tx, setting)
            .await
            .map_err(|_| STORAGE)?;
        let candidates = params::normalized_runtime_value(setting, stored.as_deref())
            .and_then(|v| v.parse::<i64>().ok())
            .ok_or(STORAGE)?;
        criteria["candidate_limit"] = json!(candidates);
        let (search, mut scope) = hybrid::lexical_request(&request, &criteria);
        let seeds = page(tx, &search, &scope).await?;
        exhausted = seeds.total > candidates;
        let probe = embedding
            .ok_or("semantic_unavailable")
            .and_then(|(key, rows)| super::semantic::Probe::from_query(key, rows));
        let current = crate::app::memory::topic_projection::current_item(tx, topic)
            .await
            .map_err(|_| STORAGE)?;
        let topic = match (current, &probe) {
            (Some(id), _) => Some((id, 1.0)),
            (None, Ok(probe)) => {
                let mut savepoint = tx.begin().await.map_err(|_| STORAGE)?;
                let inferred = probe
                    .inferred_topic(&mut savepoint, agent, &criteria, false)
                    .await;
                savepoint.rollback().await.map_err(|_| STORAGE)?;
                inferred.unwrap_or_default()
            }
            _ => None,
        };
        // A Topic supplies additional candidates, never permission to bypass
        // contact isolation or a mandatory filter on the final result page.
        let thematic = if let Some((id, affinity)) = topic {
            scope["topic_context"] = json!(id);
            let related = page(tx, &search, &scope).await?;
            exhausted |= related.total > candidates;
            Some((id, affinity, related))
        } else {
            None
        };
        let recall = hybrid::recall(
            tx,
            &request,
            &mut criteria,
            false,
            seeds,
            thematic,
            probe,
            &HeaderMap::new(),
        )
        .await
        .map_err(|_| STORAGE)?;
        exhausted |= recall.truncated;
        degradation = recall.degradation;
        hybrid = matches!(degradation, None | Some("semantic_index_partial"));
        passages = recall.passages;
    }
    criteria["now"] = json!(Utc::now());
    let result = page(tx, &request, &criteria).await?;
    let hits: Vec<_> = result
        .hits
        .iter()
        .map(|candidate| {
            let mut item = descriptor(&candidate.hit, capabilities);
            if candidate.hit["score"]
                .as_f64()
                .is_some_and(|score| score > 0.0)
                && let Some(text) = passages.get(&candidate.id)
            {
                item["excerpt"] = json!(text);
                item["retrieval_sources"] = json!(["semantic"]);
            }
            item
        })
        .collect();
    let next = offset.saturating_add(hits.len() as i64);
    let remaining = next < result.total;
    let more = remaining && !hits.is_empty();
    exhausted |= remaining && !more;
    let cursor = more.then(|| {
        if mode == "name" {
            next.to_string()
        } else {
            format!("index:{next}")
        }
    });
    Ok(json!({"uri":"memory://","query":query,"mode":mode,"hits":hits,"truncated":more,"next_cursor":cursor,
        "retrieval_mode":if hybrid {"hybrid"} else {"lexical"},"degraded":degradation.is_some(),"degradation_reason":degradation,
        "relevance_status":if hits.is_empty(){"no_sufficient_evidence"}else{"matched"},
        "candidate_window_exhausted":exhausted && !more}))
}

#[cfg(test)]
pub(crate) async fn seed_indexed_text(
    db: &mut sqlx::PgConnection,
    agent: i32,
) -> Result<Uuid, sqlx::Error> {
    let id = seed_private_text(db, agent, "<p>Quartzpetal</p>").await?;
    let key = crate::app::llm::configured_embeddings::current(db)
        .await?
        .unwrap()
        .key();
    sqlx::query("WITH item AS (
        UPDATE public.memory_items SET semantic_fingerprint=repeat('a',64)
        WHERE id=$1 RETURNING id,semantic_fingerprint
    ), manifest AS (
        INSERT INTO public.memory_embedding_manifests
            (item_id,source_fingerprint,model_key,index_version,dimensions,chunk_count,source_word_count,indexed_word_count)
        SELECT id,semantic_fingerprint,$2,$3,2,1,1,1 FROM item RETURNING *
    )
    INSERT INTO public.memory_embedding_chunks
        (item_id,source_fingerprint,model_key,model_code,dimensions,chunk_index,locator,text,embedding)
    SELECT item_id,source_fingerprint,model_key,'fixture',2,0,'{}','Quartzpetal','[1,0]'::public.vector FROM manifest")
        .bind(id).bind(key).bind(i32::from(crate::app::memory::projection::INDEX_VERSION))
        .execute(db).await?;
    Ok(id)
}

#[cfg(test)]
pub(crate) async fn seed_private_text(
    db: &mut sqlx::PgConnection,
    agent: i32,
    html: &str,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content,
             search_text,content_hash,size_bytes,media_type,content_profile_version)
         VALUES(gen_random_uuid(),$1,gen_random_uuid()::text,'Quartzpetal',$2,
             'Quartzpetal',encode(sha256(convert_to($2,'UTF8')),'hex'),octet_length($2::text),
             'text/html',1) RETURNING id",
    )
    .bind(agent)
    .bind(html)
    .fetch_one(db)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::memory::router::tests::seed_agent,
        core::{database, settings::Settings},
    };

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL"]
    async fn postgres_memory_file_search_limits_recall_to_owned_independent_items()
    -> Result<(), Box<dyn std::error::Error>> {
        let settings = Settings::from_env()?;
        assert_eq!(settings.app_env, "test");
        assert_eq!(settings.database.name, "rust_test");
        let pool = database::pool(&settings.database);
        let mut tx = pool.begin().await?;
        let (agent, user, _) = seed_agent(&mut tx).await?;
        let (other, peer, _) = seed_agent(&mut tx).await?;
        let role: i32 =
            sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
                .bind(format!("memory-{}", Uuid::new_v4().simple()))
                .fetch_one(&mut *tx)
                .await?;
        sqlx::query(
            "INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)",
        )
        .bind(user)
        .bind(role)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='MEMORY_ACCESS'")
            .bind(role).execute(&mut *tx).await?;
        let own = Uuid::new_v4();
        let scoped = Uuid::new_v4();
        let managed = Uuid::new_v4();
        let foreign = Uuid::new_v4();
        for id in [own, scoped, managed, foreign] {
            sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,search_text,content_hash,
                source_managed,read_only,managed_source_kind,managed_source_ref)
                VALUES($1,$2,$1::uuid::text,'Sample note',repeat('sample ',180)||'quartzpetal',repeat('0',64),
                $3,$3,CASE WHEN $3 THEN 'messenger_contact' END,CASE WHEN $3 THEN $1::uuid::text END)")
                .bind(id).bind(if id==foreign {other}else{agent}).bind(id==managed).execute(&mut *tx).await?;
        }
        sqlx::query("INSERT INTO public.memory_contact_items(id,owner_agent_id,contact_item_id,item_id,source_kind,source_ref)
            VALUES(gen_random_uuid(),$1,$2,$3,'synthetic','test')")
            .bind(agent).bind(managed).bind(scoped).execute(&mut *tx).await?;
        let mut console = tx.begin().await?;
        sqlx::query("UPDATE public.memory_items SET content='Private body' WHERE id=ANY($1)")
            .bind(&[own, scoped, managed, foreign][..])
            .execute(&mut *console)
            .await?;
        let page = browse_files(&mut console, agent, None, "sample", 0, 10).await?;
        assert_eq!(page.len(), 1);
        assert_eq!(page[0]["id"], json!(own));
        assert!(page[0]["content"].is_null());
        for id in [own, scoped, managed, foreign] {
            let detail = browse_files(&mut console, agent, Some(&id.to_string()), "", 0, 1).await?;
            if id == own {
                assert_eq!(detail[0]["content"], "Private body");
            } else {
                assert!(detail.is_empty());
            }
        }
        console.rollback().await?;
        let request = json!({"uri":"memory://","query":"quartzpetal","mode":"name"});
        let caps = &["search", "read"];
        assert_eq!(
            file_search(&mut tx, agent, user, None, &request, &["search"]).await,
            Err(DENIED)
        );
        assert_eq!(
            file_search(&mut tx, agent, peer, None, &request, caps).await,
            Err(DENIED)
        );
        assert!(!file_search_allowed(&mut tx, other, user, None).await?);
        let result: Value =
            serde_json::from_str(&file_search(&mut tx, agent, user, None, &request, caps).await?)?;
        assert_eq!(result["hits"].as_array().unwrap().len(), 1);
        assert_eq!(
            result["hits"][0]["resource"]["uri"],
            format!("memory://{own}")
        );
        assert!(
            result["hits"][0]["excerpt"]
                .as_str()
                .unwrap()
                .contains("quartzpetal")
        );
        assert_eq!(result["truncated"], false);
        assert_eq!(result["degraded"], true);
        let mut changed = tx.begin().await?;
        sqlx::query("UPDATE public.memory_items SET search_text='Updated' WHERE id=$1")
            .bind(own).execute(&mut *changed).await?;
        authorize_files(&mut changed, agent, user, FileOrigin::Personal, "memory://", &result).await?;
        sqlx::query("UPDATE public.memory_items SET deleted_at=now() WHERE id=$1")
            .bind(own).execute(&mut *changed).await?;
        assert_eq!(authorize_files(&mut changed, agent, user, FileOrigin::Personal, "memory://", &result).await, Err(DENIED));
        changed.rollback().await?;
        for id in [scoped, managed, foreign] {
            let request = json!({"uri":"memory://","query":format!("memory://{id}")});
            let result: Value = serde_json::from_str(
                &file_search(&mut tx, agent, user, None, &request, caps).await?,
            )?;
            assert_eq!(result["hits"], json!([]));
        }
        let work = Uuid::new_v4();
        sqlx::query("INSERT INTO public.work(id,label,agent_id,requester_user_id,ai,cost) VALUES($1,'Synthetic search',$2,$3,false,0)")
            .bind(work).bind(agent).bind(user).execute(&mut *tx).await?;
        assert!(file_search_allowed(&mut tx, agent, user, Some(work)).await?);
        let invalid = json!({"uri":"memory://","query":""});
        assert_eq!(
            file_search(&mut tx, agent, user, Some(work), &invalid, caps).await,
            Err(INVALID)
        );
        let mut delegated = tx.begin().await?;
        sqlx::query("UPDATE public.work SET requester_user_id=NULL,requester_agent_id=$2 WHERE id=$1")
            .bind(work)
            .bind(other)
            .execute(&mut *delegated)
            .await?;
        for input in [&invalid, &request] {
            assert_eq!(
                file_search(&mut delegated, agent, user, Some(work), input, caps).await,
                Err(DENIED)
            );
        }
        delegated.rollback().await?;
        let mut probe = tx.begin().await?;
        let twin = Uuid::new_v4();
        sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,search_text,content_hash)
            SELECT $2,owner_agent_id,$2::uuid::text,title,search_text,repeat('1',64)
            FROM public.memory_items WHERE id=$1")
            .bind(own).bind(twin).execute(&mut *probe).await?;
        let before: Value = serde_json::from_str(
            &file_search(&mut probe, agent, user, Some(work), &request, caps).await?,
        )?;
        let first = &before["hits"][0]["resource"]["uri"];
        let second = &before["hits"][1]["resource"]["uri"];
        let promote = if *first == format!("memory://{own}") {
            twin
        } else {
            own
        };
        assert_eq!(*second, format!("memory://{promote}"));
        let topic = Uuid::new_v4();
        sqlx::query("INSERT INTO public.topics(id,title,created_by) VALUES($1,'Botany',$2)")
            .bind(topic)
            .bind(user)
            .execute(&mut *probe)
            .await?;
        use crate::app::memory::topic_projection::{TopicProjection, sync_topic_projection};
        let projection = sync_topic_projection(
            &mut probe,
            TopicProjection {
                author: user,
                topic,
                current: None,
                title: "Botany",
                html: "<p>Botany</p>",
                search_text: "Botany",
                keywords: &[],
                language: "en",
            },
        )
        .await
        .ok()
        .unwrap();
        sqlx::query("UPDATE public.topics SET memory_item_id=$2 WHERE id=$1")
            .bind(topic)
            .bind(projection)
            .execute(&mut *probe)
            .await?;
        sqlx::query("UPDATE public.work SET topic_id=$2 WHERE id=$1")
            .bind(work)
            .bind(topic)
            .execute(&mut *probe)
            .await?;
        sqlx::query("INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,suggested)
            VALUES(gen_random_uuid(),$1,$2,'topic_contains',false)")
            .bind(projection).bind(promote).execute(&mut *probe).await?;
        let after: Value = serde_json::from_str(
            &file_search(&mut probe, agent, user, Some(work), &request, caps).await?,
        )?;
        assert_eq!(&after["hits"][0]["resource"]["uri"], second);
        assert_eq!(&after["hits"][1]["resource"]["uri"], first);
        sqlx::query("UPDATE public.topics SET deleted_at=now() WHERE id=$1")
            .bind(topic)
            .execute(&mut *probe)
            .await?;
        let reverted: Value = serde_json::from_str(
            &file_search(&mut probe, agent, user, Some(work), &request, caps).await?,
        )?;
        assert_eq!(&reverted["hits"][0]["resource"]["uri"], first);
        probe.rollback().await?;
        sqlx::query(
            "INSERT INTO public.memory_contact_identities
            (id,owner_agent_id,contact_item_id,identity_kind,namespace,external_id,galaris_user_id)
            VALUES(gen_random_uuid(),$1,$2,'galaris_user','galaris',$3::integer::text,$3)",
        )
        .bind(agent)
        .bind(managed)
        .bind(user)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE public.work SET contact_memory_item_id=$2 WHERE id=$1")
            .bind(work)
            .bind(managed)
            .execute(&mut *tx)
            .await?;
        let body = "<p>A private preference.</p>";
        sqlx::query(
            "UPDATE public.memory_items SET media_type='text/html',content_profile_version=1,
            content=$2,content_hash=encode(sha256(convert_to($2,'UTF8')),'hex') WHERE id=$1",
        )
        .bind(scoped)
        .bind(body)
        .execute(&mut *tx)
        .await?;
        let matched: Value = serde_json::from_str(
            &file_search(&mut tx, agent, user, Some(work), &request, caps).await?,
        )?;
        assert_eq!(matched["hits"].as_array().unwrap().len(), 2);
        let uri = json!({"uri":format!("memory://{scoped}")});
        assert_eq!(
            read_file(&mut tx, user, agent, None, "file_read", uri.clone(), false).await,
            Err(DENIED)
        );
        let read = read_file(
            &mut tx,
            user,
            agent,
            Some(work),
            "file_read",
            uri.clone(),
            false,
        )
        .await?;
        assert!(read.to_string().contains("A private preference."));
        // Historical notes can carry HTML without an editorial block profile.
        // The ACL remains the same for metadata, character pages and receipt checks.
        let mut legacy = tx.begin().await?;
        let old_body = format!("{}💬end", "x".repeat(8_000_001));
        sqlx::query("UPDATE public.memory_items SET media_type='text/html',content_profile_version=NULL,
                content=$2,content_hash=encode(sha256(convert_to($2,'UTF8')),'hex'),
                content_type='binary',metadata=metadata||'{\"memory_role\":\"topic\"}'::jsonb WHERE id=$1")
            .bind(scoped).bind(&old_body).execute(&mut *legacy).await?;
        let info = read_file(
            &mut legacy,
            user,
            agent,
            Some(work),
            "file_info",
            uri.clone(),
            false,
        )
        .await?;
        assert_eq!(info["size"], old_body.len());
        assert_eq!(info["metadata"]["offset_unit"], "character");
        let page = read_file(
            &mut legacy,
            user,
            agent,
            Some(work),
            "file_read",
            json!({"uri":uri["uri"],"offset":8_000_001,"max_chars":2}),
            false,
        )
        .await?;
        assert_eq!(page["content"], "💬e");
        assert_eq!(page["next_offset"], 8_000_003);
        authorize_files(
            &mut legacy,
            agent,
            user,
            FileOrigin::from(Some(work)),
            uri["uri"].as_str().unwrap(),
            &page,
        )
        .await?;
        assert_eq!(
            read_file(
                &mut legacy,
                user,
                agent,
                None,
                "file_read",
                uri.clone(),
                false
            )
            .await,
            Err(DENIED)
        );
        legacy.rollback().await?;
        assert_eq!(
            search_options(&json!({
                "query":"term","cursor":"index:100001","max_results":501
            }))?,
            ("name", "term", 100001, 501)
        );
        sqlx::query("DELETE FROM public.memory_contact_identities WHERE contact_item_id=$1")
            .bind(managed)
            .execute(&mut *tx)
            .await?;
        assert_eq!(
            read_file(&mut tx, user, agent, Some(work), "file_read", uri, false).await,
            Err(DENIED)
        );
        assert_eq!(
            file_search(&mut tx, agent, user, Some(work), &request, caps).await,
            Err(DENIED)
        );
        sqlx::query("UPDATE public.work SET requester_user_id=$2 WHERE id=$1")
            .bind(work)
            .bind(peer)
            .execute(&mut *tx)
            .await?;
        assert!(!file_search_allowed(&mut tx, agent, user, Some(work)).await?);
        for input in [&invalid, &request] {
            assert_eq!(
                file_search(&mut tx, agent, user, Some(work), input, caps).await,
                Err(DENIED)
            );
        }
        sqlx::query(
            "UPDATE public.memory_items SET valid_until=now()-interval '1 hour' WHERE id=$1",
        )
        .bind(own)
        .execute(&mut *tx)
        .await?;
        let exact = json!({"uri":"memory://","query":format!("memory://{own}")});
        let result: Value =
            serde_json::from_str(&file_search(&mut tx, agent, user, None, &exact, caps).await?)?;
        assert_eq!(result["hits"], json!([]));
        assert!(sqlx::query_scalar::<_,bool>("SELECT access_count=0 AND last_accessed_at IS NULL
            AND NOT EXISTS(SELECT FROM public.memory_usages WHERE item_id=$1) FROM public.memory_items WHERE id=$1")
            .bind(own).fetch_one(&mut *tx).await?);
        sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
            .bind(role)
            .execute(&mut *tx)
            .await?;
        assert_eq!(
            file_search(&mut tx, agent, user, None, &request, caps).await,
            Err(DENIED)
        );
        tx.rollback().await?;
        Ok(())
    }
}
