//! Native File Sharing adapter for a Work turn.
mod observation;
mod content;
pub(super) use content::Revision;
pub(crate) use observation::authorize_observation;
pub(crate) mod data;
use crate::{
    app::inference::contracts::InferenceError,
    core::{
        authorize,
        editorial::fragment::{Profile, parse_fragment},
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Document request.");
const TOO_SMALL: InferenceError =
    InferenceError::InvalidRequest("Increase max_chars to read the next complete HTML block.");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    uri: String,
    #[serde(default)]
    include_checksum: bool,
    #[serde(default)]
    cursor: String,
    #[serde(default)]
    recursive: bool,
    max_entries: Option<u32>,
    #[serde(default)]
    offset: usize,
    max_chars: Option<usize>,
    revision: Option<i32>,
    selector: Option<String>,
}

pub(super) fn uuid(text: &str) -> Result<Uuid, InferenceError> {
    let id = Uuid::parse_str(text).map_err(|_| INVALID)?;
    if id.to_string() != text {
        return Err(INVALID);
    }
    Ok(id)
}

/// A pinned analysis may outlive edits to its source. Use the same sealed
/// versions as the history API and the live Work ACL for both principals.
pub(crate) async fn sealed_text(
    tx: &mut Tx<'_>,
    requester: i32,
    agent: i32,
    document: Uuid,
    revision: i32,
) -> Result<(String, String, String), InferenceError> {
    let sql = format!(
        "WITH access AS (
            SELECT candidate.id,candidate.document_format,acl.allowed FROM (
                SELECT d.*,s.global_access,s.group_access,false AS orphan_process
                FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
                WHERE d.id=$1 AND d.deleted_at IS NULL AND s.deleted_at IS NULL
                  AND s.resource_kind='document' AND d.document_format='text'
                  AND d.provider_code='native' AND d.storage_kind='text' AND d.revision>$4
            ) candidate CROSS JOIN LATERAL ({}) acl
        ), sealed AS ({})
        SELECT metadata->>'content_hash',content,media_type FROM sealed WHERE allowed AND provider_code='native'
            AND file_id IS NULL AND content_type='text'
            AND encode(sha256(convert_to(content,'UTF8')),'hex')=metadata->>'content_hash'",
        super::live_acl::work_read_subquery(),
        include_str!("history-detail.sql").replace("$7", "$4")
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(document)
        .bind(requester)
        .bind(agent)
        .bind(revision)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)
}

/// Confirm a current native text source without recording a content access.
/// Pin both principals' sharing evidence before evaluating the ordinary
/// file_info policy. Evidence-backed documents require a separate provider.
async fn source_manager(
    tx: &mut Tx<'_>,
    agent: i32,
    uri: &str,
) -> Result<i32, InferenceError> {
    let id = uuid(uri.strip_prefix("document://").ok_or(INVALID)?)?;
    let manager: i32 = sqlx::query_scalar(
        "WITH selected AS MATERIALIZED (
            SELECT d.share_id,d.owner_user_id,d.owner_agent_id,a.user_id
            FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
            JOIN public.agents a ON a.id=$2 AND a.deleted_at IS NULL
            JOIN public.users u ON u.id=a.user_id AND u.is_active AND NOT u.invitation_pending
            WHERE d.id=$1 AND d.deleted_at IS NULL AND s.deleted_at IS NULL
              AND s.resource_kind='document' AND d.document_format='text'
              AND d.provider_code='native' AND d.storage_kind='text'

              AND d.content_hash=encode(sha256(convert_to(d.content,'UTF8')),'hex')
              AND NOT (d.metadata ?| ARRAY['evidence_validator','source_evidence'])
              AND NOT EXISTS (SELECT FROM public.document_sources r WHERE r.document_id=d.id
                              AND r.metadata ?| ARRAY['evidence_validator','source_evidence'])
              AND NOT EXISTS (SELECT FROM public.memory_items m WHERE m.id=d.id
                              AND m.metadata ?| ARRAY['evidence_validator','source_evidence'])
            FOR SHARE OF d,s,a,u
         ), rights AS MATERIALIZED (
            SELECT e.id FROM public.share_effective_access e JOIN selected d ON e.share_id=d.share_id
            WHERE e.agent_id=$2 OR e.user_id=d.user_id ORDER BY e.id FOR SHARE OF e
         )
         SELECT user_id FROM selected CROSS JOIN (SELECT count(*) FROM rights) locked",
    )
    .bind(id)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    Ok(manager)
}

pub(crate) async fn authorize_source(
    tx: &mut Tx<'_>, agent: i32, uri: &str,
) -> Result<(), InferenceError> {
    let manager = source_manager(tx, agent, uri).await?;
    authorize_observation(tx, manager, agent, None, uri, "file_info", &json!({"uri":uri})).await
}

pub(crate) async fn source_info(
    tx: &mut Tx<'_>, agent: i32, uri: &str,
) -> Result<Value, InferenceError> {
    let manager = source_manager(tx, agent, uri).await?;
    read(
        tx,
        manager,
        agent,
        None,
        "file_info",
        json!({"uri":uri,"include_checksum":true}),
        false,
    )
    .await
}

pub(super) async fn require_document_access(tx: &mut Tx<'_>, requester: i32) -> Result<(), InferenceError> {
    if !authorize::lock_any(
        tx,
        requester,
        None,
        &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"],
    )
    .await
    .map_err(|_| InferenceError::Storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}

/// A Process reference is never itself a grant. Resolve the current
/// identifier under the requesting role and both live resource ACLs.
pub(crate) async fn process_metadata(
    tx: &mut Tx<'_>,
    user: i32,
    role: Option<i32>,
    agent: i32,
    uri: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let Some((scheme, path)) = uri.split_once("://") else {
        return Ok(None);
    };
    let Ok(id) = uuid(path) else { return Ok(None) };
    let required = match scheme {
        "document" => &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"],
        "data" => &["DATASET_READ", "DATASET_EDIT", "DATASET_ADMIN"],
        _ => return Ok(None),
    };
    if !authorize::lock_any(tx, user, role, required).await? {
        return Ok(None);
    }
    let sql = format!("SELECT jsonb_build_object('media_type',candidate.media_type,
        'document_format',candidate.document_format,'checksum',candidate.content_hash,'revision',candidate.revision)
        FROM (SELECT d.*,s.global_access,s.group_access,false AS orphan_process FROM public.documents d
          JOIN public.share_configs s ON s.id=d.share_id AND s.deleted_at IS NULL AND s.resource_kind='document'
          WHERE d.id=$1 AND d.deleted_at IS NULL AND (d.document_format='data')=$4
          FOR SHARE OF d,s) candidate CROSS JOIN LATERAL ({}) acl WHERE acl.allowed",super::live_acl::work_read_subquery());
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(user)
        .bind(agent)
        .bind(scheme == "data")
        .fetch_optional(&mut **tx)
        .await
}

pub(crate) async fn read(
    tx: &mut Tx<'_>,
    requester: i32,
    agent: i32,
    work: impl Into<Option<Uuid>>,
    name: &str,
    args: Value,
    record_access: bool,
) -> Result<Value, InferenceError> {
    let input: Request = serde_json::from_value(args).map_err(|_| INVALID)?;
    require_document_access(tx, requester).await?;
    if let Some(path) = input.uri.strip_prefix("data://") {
        return data::read(tx, agent, requester, work.into(), name, &input, path).await;
    }
    let path = input.uri.strip_prefix("document://").ok_or(INVALID)?;
    if let Some(folder) = path.strip_prefix("folders/") {
        let id = if folder.is_empty() {
            None
        } else {
            Some(uuid(folder.strip_suffix('/').unwrap_or(folder))?)
        };
        return listing(tx, requester, agent, name, &input, id).await;
    }
    if !matches!(name, "file_info" | "file_read") || name == "file_info" && input.selector.is_some()
    {
        return Err(INVALID);
    }
    let id = uuid(path)?;
    if input.selector.is_some() {
        super::mindmap_summary::selections::scope(tx, agent, id).await?;
    }
    let sql=format!("SELECT candidate.title,candidate.media_type,candidate.revision,candidate.lock_version,
      candidate.content_hash,candidate.size_bytes,candidate.deletion_protected,to_jsonb(candidate.updated_at),candidate.temporal,
      CASE WHEN $4 THEN candidate.content END, candidate.document_format, candidate.file_id,
      candidate.resource_id, candidate.content_profile_version
      FROM (SELECT d.*,s.global_access,s.group_access,false AS orphan_process FROM public.documents d
        JOIN public.share_configs s ON s.id=d.share_id AND s.deleted_at IS NULL AND s.resource_kind='document'
        WHERE d.id=$1 AND d.deleted_at IS NULL
          AND (d.document_format IN ('text','mindmap') OR position('.' in d.document_format)>0)
          AND d.provider_code='native' AND d.storage_kind IN ('text','file') FOR SHARE OF d,s) candidate
      CROSS JOIN LATERAL ({}) acl WHERE acl.allowed OR (candidate.owner_agent_id=$3 AND $5::text IS NOT NULL AND starts_with(candidate.creation_key,$5))",super::live_acl::work_read_subquery());
    type Row = (
        String,
        String,
        i32,
        i32,
        String,
        i64,
        bool,
        Option<Value>, // An unedited Document has no updated_at.
        Option<Value>,
        Option<String>,
        String,
        Option<Uuid>,
        Option<String>,
        Option<i32>,
    );
    let (title, media, revision, lock_version, hash, size, protected, updated_at, temporal, body, format, file, resource, profile_version) =
        sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(requester)
            .bind(agent)
            .bind(name == "file_read")
            .bind(
                work.into()
                    .map(|w| format!("work-file-create:v1:{agent}:{w}:")),
            )
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| InferenceError::Storage)?
            .ok_or(InferenceError::Forbidden)?;
    let profile = (format=="text" && profile_version == Some(1))
        .then_some(if protected { "rich-text" } else { "document" });
    if name == "file_info" {
        if input.revision.is_some_and(|number| number != revision) {
            return Err(INVALID);
        }
        return Ok(descriptor(
            json!({"uri":input.uri,"name":title,"is_collection":false,"media_type":media,"size":size,
            "modified_at":updated_at,"revision":revision,"lock_version":lock_version,"checksum":input.include_checksum.then_some(hash),
            "capabilities":["info","read"],"metadata":{"document_format":format,"temporal":temporal,"content_profile":profile}}),
        ));
    }
    let selected = input.revision.unwrap_or(revision);
    let version = if selected == revision {
        Revision {
            metadata: json!({"content_hash":hash,"document_format":format,"content_profile_version":profile_version}),
            content: body,
            file_id: file,
            resource_id: resource,
            media_type: media,
        }
    } else {
        if selected < 1 || selected > revision {
            return Err(INVALID);
        }
        // The current resource and share are locked and authorized above.
        let query = format!(
            "WITH access AS (
              SELECT id,document_format,true AS allowed FROM public.documents WHERE id=$1
           ), sealed AS ({})
           SELECT metadata,content,file_id,resource_id,media_type FROM sealed
           WHERE metadata IS NOT NULL AND provider_code='native'",
            include_str!("history-detail.sql").replace("$7", "$2")
        );
        sqlx::query_as::<_, Revision>(sqlx::AssertSqlSafe(query.as_str()))
            .bind(id)
            .bind(selected)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| InferenceError::Storage)?
            .ok_or(InferenceError::Forbidden)?
    };
    let mut result = version.page(tx, &input, protected).await?;
    result["uri"] = json!(input.uri);
    result["revision"] = json!(selected);
    if record_access {
        let update=sqlx::query("UPDATE public.documents SET access_count=access_count+1,last_accessed_at=clock_timestamp()
            WHERE id=$1 AND deleted_at IS NULL AND revision=$2 AND content_hash=$3 AND lock_version=$4")
            .bind(id).bind(revision).bind(hash).bind(lock_version).execute(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
        if update.rows_affected() != 1 {
            return Err(InferenceError::Forbidden);
        }
    }
    Ok(result)
}

pub(crate) fn page(
    body: &str,
    media: &str,
    profile: &str,
    offset: usize,
    limit: usize,
) -> Result<Value, InferenceError> {
    page_with_profile(body, media, Some(profile), offset, limit)
}

/// Only a versioned editorial profile defines HTML block offsets.
/// Historical HTML is returned as UTF-8 data with character offsets.
pub(crate) fn page_with_profile(
    body: &str,
    media: &str,
    profile: Option<&str>,
    offset: usize,
    limit: usize,
) -> Result<Value, InferenceError> {
    let mut result = json!({"indexing_status":"excluded","encoding":"utf-8","etag":null,"selector":null,"media_type":media});
    let (start, end, total, content) = if media == "text/html"
        && let Some(profile) = profile
    {
        let parsed = parse_fragment(body, Profile::Document).map_err(|_| INVALID)?;
        let mut total = 0;
        let mut content = String::new();
        let mut blocks = Vec::new();
        let mut remaining = limit;
        for (i, html) in parsed.blocks().enumerate() {
            total += 1;
            if i < offset || i - offset != blocks.len() {
                continue;
            }
            let length = html.chars().count();
            if length > remaining {
                if blocks.is_empty() {
                    return Err(TOO_SMALL);
                }
                continue;
            }
            content.push_str(&html);
            blocks.push(json!({"number":i+1,"html":html}));
            remaining -= length;
        }
        let start = offset.min(total);
        result["offset_unit"] = json!("block");
        result["content_profile"] = json!(profile);
        result["content_profile_version"] = json!(1);
        let end = start + blocks.len();
        result["blocks"] = Value::Array(blocks);
        (start, end, total, content)
    } else {
        let total = body.chars().count();
        let start = offset.min(total);
        (
            start,
            start.saturating_add(limit).min(total),
            total,
            body.chars().skip(start).take(limit).collect(),
        )
    };
    result["start"] = json!(start);
    result["end"] = json!(end);
    result["total"] = json!(total);
    result["next_offset"] = json!((end < total).then_some(end));
    result["content"] = Value::String(content);
    Ok(result)
}

pub(super) fn descriptor(mut value: Value) -> Value {
    let entry = value["uri"]
        .as_str()
        .unwrap_or("")
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .trim_end_matches(':')
        .to_owned();
    value["entry_name"] = json!(entry);
    value["indexing_status"] = json!("excluded");
    for key in [
        "label_code",
        "modified_at",
        "revision",
        "lock_version",
        "checksum",
        "etag",
        "size",
    ] {
        if value.get(key).is_none() {
            value[key] = Value::Null;
        }
    }
    if value["is_collection"] == true {
        value["capabilities"] = json!(["info", "list"]);
        if let Some(metadata) = value["metadata"].as_object_mut() {
            metadata.remove("read_page_size");
            metadata.remove("offset_unit");
        }
    }
    value
}

async fn listing(
    tx: &mut Tx<'_>,
    requester: i32,
    agent: i32,
    name: &str,
    input: &Request,
    id: Option<Uuid>,
) -> Result<Value, InferenceError> {
    if input.recursive || !matches!(name, "file_info" | "file_list") {
        return Err(INVALID);
    }
    let start = if input.cursor.is_empty() {
        0
    } else {
        input.cursor.parse::<u32>().map_err(|_| INVALID)?
    };
    let limit = input.max_entries.unwrap_or(100).max(1);
    folder_page(
        tx,
        requester,
        agent,
        name,
        id,
        start,
        i64::from(limit),
        None,
    )
    .await
}

pub(super) async fn search_folder(
    tx: &mut Tx<'_>,
    permit: &super::mcp_reads::Permit,
    input: &Value,
    query: &str,
    offset: u32,
    limit: i64,
) -> Result<String, InferenceError> {
    let path = input["uri"].as_str().and_then(|u| u.strip_prefix("document://folders/")).ok_or(INVALID)?;
    let id = if path.is_empty() { None } else { Some(uuid(path.strip_suffix('/').unwrap_or(path))?) };
    let text = input["mode"] == "text";
    let recursive = input["recursive"].as_bool().unwrap_or(true);
    folder_page(tx, permit.user, permit.agent, "file_search", id, offset, limit,
        Some((query, recursive, text))).await.map(|page| page.to_string())
}

async fn folder_page(
    tx: &mut Tx<'_>,
    requester: i32,
    agent: i32,
    name: &str,
    id: Option<Uuid>,
    start: u32,
    limit: i64,
    search: Option<(&str, bool, bool)>,
) -> Result<Value, InferenceError> {
    let sql = observation::folder_scope(include_str!("work_files.sql"));
    let (info, entries, lineage) = sqlx::query_as::<_, (Value, Value, Value)>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(requester)
        .bind(agent)
        .bind(i64::from(start))
        .bind(limit.saturating_add(1))
        .bind(search.map(|s| s.0))
        .bind(search.is_some_and(|s| s.1))
        .bind(search.is_some_and(|s| s.2))
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
    if name == "file_info" {
        return Ok(descriptor(info));
    }
    let entries = entries.as_array().ok_or(InferenceError::Storage)?;
    let mut page = Vec::new();
    for row in entries.iter().take(limit as usize) {
        let item = if search.is_some() {
            json!({"resource":descriptor(row["resource"].clone()),"excerpt":row["excerpt"]})
        } else {
            descriptor(row.clone())
        };
        page.push(item);
    }
    let truncated = entries.len() > page.len();
    let next = truncated.then(|| (u64::from(start) + page.len() as u64).to_string());
    if let Some((query, _, text)) = search {
        return Ok(json!({"uri":info["uri"],"query":query,"mode":if text {"text"} else {"name"},
            "hits":page,"indexing_status":"excluded","retrieval_mode":"lexical",
            "next_cursor":next,"truncated":truncated}));
    }
    let mut ancestors = vec![descriptor(
        json!({"uri":"document://","name":"Documents","label_code":"scheme_document","is_collection":true,"media_type":"inode/directory","metadata":{}}),
    )];
    ancestors.extend(
        lineage
            .as_array()
            .ok_or(InferenceError::Storage)?
            .iter()
            .cloned()
            .map(descriptor),
    );
    Ok(
        json!({"uri":info["uri"],"indexing_status":"excluded","ancestors":ancestors,
        "entries":page,
        "next_cursor":next,"truncated":truncated}),
    )
}

/// Export the exact private JSON created by this Work. A read grant on
/// another Document does not authorize delivery of an independent copy.
pub(crate) async fn export_data(
    tx: &mut Tx<'_>,
    agent: i32,
    requester: i32,
    work: Uuid,
    uri: &str,
) -> Result<(String, Vec<u8>), InferenceError> {
    export_data_batch(tx, agent, requester, work, &[uri.to_owned()])
        .await?
        .pop()
        .ok_or(InferenceError::Forbidden)
}

/// Keep attachments in order, including repeated
/// URIs, without refetching or rehashing the same private source.
pub(crate) async fn export_data_batch(
    tx: &mut Tx<'_>,
    agent: i32,
    requester: i32,
    work: Uuid,
    uris: &[String],
) -> Result<Vec<(String, Vec<u8>)>, InferenceError> {
    if uris.is_empty() {
        return Ok(Vec::new());
    }
    let ids = uris.iter()
        .map(|uri| uuid(uri.strip_prefix("data://").ok_or(INVALID)?))
        .collect::<Result<Vec<_>, _>>()?;
    require_document_access(tx, requester).await?;
    let rows = data::resources(tx, agent, requester, Some(work), &ids, data::Projection::Export)
        .await?;
    let mut sources: std::collections::BTreeMap<_, _> =
        rows.into_iter().map(|row| (row.id, row)).collect();
    let mut result: Vec<(String, Vec<u8>)> = Vec::with_capacity(ids.len());
    for (index, id) in ids.iter().enumerate() {
        if let Some(first) = ids[..index].iter().position(|previous| previous == id) {
            result.push(result[first].clone());
            continue;
        }
        let row = sources.remove(id).ok_or(InferenceError::Forbidden)?;
        let mut name = crate::core::storage::display_component(&row.title).ok_or(INVALID)?;
        if !name.to_ascii_lowercase().ends_with(".json") {
            name.push_str(".json");
        }
        let name = crate::core::storage::display_component(&name).ok_or(INVALID)?;
        result.push((name, row.verified_content()?.into_bytes()));
    }
    Ok(result)
}
