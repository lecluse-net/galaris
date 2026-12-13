//! Read jointly accessible Data and private Data created by this Work.
use super::super::{create::agent_document, data_lifecycle, formats::Format, text_edit};
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Creation {
    path: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    content: String,
    document_format: Option<String>,
    encoding: Option<String>,
}

fn invalid(error: crate::core::http::ApiError) -> InferenceError {
    if error.status().is_client_error() {
        INVALID
    } else {
        InferenceError::Storage
    }
}

fn key(agent: i32, work: Uuid, operation: Uuid) -> String {
    format!("work-file-create:v1:{agent}:{work}:{operation}")
}

/// Resolve a native Data document under the exact Agent's live grants.
pub(crate) async fn agent_source(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Uuid,
) -> Result<Option<(i32, String)>, sqlx::Error> {
    let sql = format!(
        "SELECT candidate.revision,candidate.content
         FROM (SELECT d.*,s.global_access,s.group_access,false AS orphan_process
           FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
           WHERE d.id=$2 AND d.provider_code='native' AND d.deleted_at IS NULL
             AND d.document_format='data' AND d.storage_kind='text'
             AND s.deleted_at IS NULL AND s.resource_kind='document' FOR SHARE OF d,s) candidate
         CROSS JOIN LATERAL ({}) acl WHERE acl.allowed",
        super::super::live_acl::agent_access()
    );
    sqlx::query_as(&sql).bind(agent).bind(id).fetch_optional(&mut **tx).await
}

/// Recover only the original receipt under the producing Agent's current ACL.
pub(crate) async fn recover_creation(
    tx: &mut Tx<'_>,
    agent: i32,
    work: Uuid,
    operation: Uuid,
) -> Result<Option<(String, String)>, sqlx::Error> {
    let sql = format!(
        "SELECT (CASE WHEN candidate.document_format='data' THEN 'data://' ELSE 'document://' END)
                || candidate.id::text, r.title
         FROM (SELECT d.*,s.global_access,s.group_access,false AS orphan_process
           FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
           WHERE d.creation_key=$2 AND d.provider_code='native' AND d.deleted_at IS NULL
             AND s.deleted_at IS NULL AND s.resource_kind='document' FOR SHARE OF d,s) candidate
         JOIN public.document_revisions r ON r.document_id=candidate.id AND r.revision=1
         CROSS JOIN LATERAL ({}) acl WHERE acl.allowed",
        super::super::live_acl::agent_access()
    );
    sqlx::query_as(&sql)
        .bind(agent)
        .bind(key(agent, work, operation))
        .fetch_optional(&mut **tx)
        .await
}

pub(crate) async fn validate_creation(tx: &mut Tx<'_>, args: Value) -> Result<(), InferenceError> {
    prepare_creation(tx, args).await.map(|_| ())
}

async fn prepare_creation(
    tx: &mut Tx<'_>,
    args: Value,
) -> Result<(String, String, String, Format), InferenceError> {
    let input: Creation = serde_json::from_value(args).map_err(|_| INVALID)?;
    let format = match (input.path.as_str(), input.document_format.as_deref()) {
        ("data://", None | Some("data")) | ("document://", Some("data" | "dataset")) => {
            Format::Data
        }
        ("document://", None | Some("text"))
            if input.encoding.as_deref().is_none_or(|v| v == "utf-8") =>
        {
            Format::Text
        }
        _ => return Err(INVALID),
    };
    let source = match input.encoding.as_deref() {
        None | Some("utf-8") => input.content,
        Some("base64") => String::from_utf8(STANDARD.decode(input.content).map_err(|_| INVALID)?)
            .map_err(|_| INVALID)?,
        _ => return Err(INVALID),
    };
    if omitted(&source) {
        return Err(INVALID);
    }
    let title = data_lifecycle::validated_title(if input.name.is_empty() {
        if matches!(format, Format::Text) {
            "Document"
        } else {
            "Dataset"
        }
    } else {
        &input.name
    })
    .map_err(invalid)?;
    if title.contains('\0') {
        return Err(INVALID);
    }
    if matches!(format, Format::Text) {
        if !crate::core::editorial::safe_text(title) {
            return Err(INVALID);
        }
        let (source, search) = text_edit::prepare_creation(tx, source)
            .await
            .map_err(invalid)?;
        return Ok((title.to_owned(), source, search, format));
    }
    let normalized = data_lifecycle::validate_source(tx, &source)
        .await
        .map_err(invalid)?;
    Ok((title.to_owned(), source, normalized, format))
}

pub(crate) async fn create(
    tx: &mut Tx<'_>,
    agent: i32,
    work: Uuid,
    operation: Uuid,
    args: Value,
) -> Result<(Value, String), InferenceError> {
    create_as(tx, agent, Some(work), key(agent, work, operation), args).await
}

pub(in crate::app::document) async fn create_as(
    tx: &mut Tx<'_>,
    agent: i32,
    work: Option<Uuid>,
    key: String,
    args: Value,
) -> Result<(Value, String), InferenceError> {
    let (title, source, normalized, format) = prepare_creation(tx, args).await?;
    let (kind, scheme) = if matches!(format, Format::Text) {
        ("text", "document")
    } else {
        ("data", "data")
    };
    let min_chars = data_lifecycle::summary_min_chars(tx)
        .await
        .map_err(invalid)?;
    let lock = i64::from_be_bytes(
        Sha256::digest(&key)[..8]
            .try_into()
            .map_err(|_| InferenceError::Storage)?,
    );
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock)
        .execute(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?;
    let fingerprint = hex::encode(Sha256::digest(
        json!({"content":source,"metadata":{},"owner_agent":agent,"owner_user":null,"title":title})
            .to_string(),
    ));
    let existing=sqlx::query_as::<_,(Uuid,bool)>("SELECT id,coalesce(creation_fingerprint=$2 AND owner_agent_id=$3 AND owner_user_id IS NULL AND deleted_at IS NULL AND document_format=$4,false) FROM public.documents WHERE creation_key=$1 FOR UPDATE")
 .bind(&key).bind(&fingerprint).bind(agent).bind(kind).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    let id = match existing {
        Some((_, false)) => return Err(InferenceError::Forbidden),
        Some((id, true)) => id,
        None => {
            let id = agent_document(tx, agent, &title, &source, format)
                .await
                .map_err(|_| InferenceError::Storage)?;
            sqlx::query("UPDATE public.documents SET creation_key=$2,creation_fingerprint=$3,summary_pending=$4,search_text=CASE WHEN document_format='text' THEN $5 ELSE search_text END WHERE id=$1")
 .bind(id).bind(key).bind(fingerprint).bind(normalized.chars().count()>min_chars).bind(&normalized).execute(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
            sqlx::query("UPDATE public.document_revisions SET work_id=$2 WHERE document_id=$1 AND revision=1 AND author_agent_id=$3").bind(id).bind(work).bind(agent).execute(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
            id
        }
    };
    Ok((
        json!({"indexing_status":"excluded","uri":format!("{scheme}://{id}"),"operation":"create","state":"created","revision":1,"size":source.len(),"source_uri":null,"lock_version":null,"name":null}),
        title.to_owned(),
    ))
}

pub(crate) async fn verify(
    tx: &mut Tx<'_>,
    agent: i32,
    work: Uuid,
    operation: Uuid,
    uri: &str,
) -> Result<(), InferenceError> {
    let (kind, path) = match uri.split_once("://") {
        Some(("data", path)) => ("data", path),
        Some(("document", path)) => ("text", path),
        _ => return Err(INVALID),
    };
    let id = uuid(path)?;
    sqlx::query_scalar::<_,Uuid>("SELECT id FROM public.documents WHERE id=$1 AND owner_agent_id=$2 AND creation_key=$3 AND deleted_at IS NULL AND document_format=$4 FOR SHARE")
 .bind(id).bind(agent).bind(key(agent,work,operation)).bind(kind).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
    Ok(())
}

pub(super) async fn read(
    tx: &mut Tx<'_>,
    agent: i32,
    requester: i32,
    work: Option<Uuid>,
    name: &str,
    input: &Request,
    path: &str,
) -> Result<Value, InferenceError> {
    if path.is_empty() && input.selector.is_none() {
        return super::super::file_search::data_collection(
            tx,
            agent,
            requester,
            work,
            name,
            &input.cursor,
            input.max_entries,
        )
        .await;
    }
    if !matches!(name, "file_info" | "file_read") || input.selector.is_some() {
        return Err(INVALID);
    }
    let id = uuid(path)?;
    let sql=format!("SELECT candidate.title,candidate.revision,candidate.lock_version,candidate.size_bytes,candidate.content_hash,
        CASE WHEN $5 AND octet_length(candidate.content)<=8000000 THEN candidate.content END
        FROM (SELECT d.*,s.global_access,s.group_access,false AS orphan_process FROM public.documents d
          JOIN public.share_configs s ON s.id=d.share_id AND s.deleted_at IS NULL AND s.resource_kind='document'
          WHERE d.id=$1 AND d.document_format='data' AND d.deleted_at IS NULL AND d.provider_code='native'
          AND d.storage_kind='text' FOR SHARE OF d,s) candidate CROSS JOIN LATERAL ({}) acl
        WHERE acl.allowed OR (candidate.owner_agent_id=$3 AND $4::text IS NOT NULL AND starts_with(candidate.creation_key,$4))",
        super::super::live_acl::work_read_subquery());
    let (title, revision, lock, size, hash, content) =
        sqlx::query_as::<_, (String, i32, i32, i64, String, Option<String>)>(&sql)
            .bind(id)
            .bind(requester)
            .bind(agent)
            .bind(work.map(|w| format!("work-file-create:v1:{agent}:{w}:")))
            .bind(name == "file_read")
            .fetch_optional(&mut **tx)
            .await
            .map_err(|_| InferenceError::Storage)?
            .ok_or(InferenceError::Forbidden)?;
    if name == "file_info" {
        return Ok(descriptor(
            json!({"uri":input.uri,"name":title,"is_collection":false,"media_type":"application/json","size":size,"revision":revision,"lock_version":lock,"checksum":input.include_checksum.then_some(hash),"capabilities":["info","read"],"metadata":{"resource_type":"dataset","document_format":"data"}}),
        ));
    }
    let content = content.ok_or(INVALID)?;
    if input.revision.is_some_and(|v| v != revision)
        || hex::encode(Sha256::digest(&content)) != hash
    {
        return Err(INVALID);
    }
    let mut result = page(
        &content,
        "application/json",
        "data",
        input.offset,
        input.max_chars.unwrap_or(20000).clamp(1, 2_000_000),
    )?;
    let start = result["start"].as_u64().ok_or(INVALID)? as usize;
    let end = result["end"].as_u64().ok_or(INVALID)? as usize;
    let mut previous = 0;
    let mut line = 0;
    result["start_line"] = Value::Null;
    result["end_line"] = Value::Null;
    result["start_line_complete"] = json!(false);
    result["end_line_complete"] = json!(false);
    for (_, cut) in line_ends(&content) {
        line += 1;
        if start < end && previous <= start && start < cut {
            result["start_line"] = json!(line);
            result["start_line_complete"] = json!(start == previous);
        }
        if start < end && previous < end && end <= cut {
            result["end_line"] = json!(line);
            result["end_line_complete"] = json!(end == cut);
        }
        previous = cut;
    }
    result["total_lines"] = json!(line);
    result["uri"] = json!(input.uri);
    result["revision"] = json!(revision);
    Ok(result)
}

pub(in crate::app::document) fn omitted(source: &str) -> bool {
    static OMITTED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"\[content omitted after execution: [0-9]+ characters, sha256=[0-9a-f]{16,64}\]",
        )
        .expect("omission marker")
    });
    OMITTED.is_match(source)
}

/// Byte boundaries for edits and character positions for file_read pagination.
pub(in crate::app::document) fn line_ends(text: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    text.char_indices().enumerate().filter_map(|(i, (pos, c))| {
        let end = pos + c.len_utf8();
        let boundary = match c {
            '\r' => text.as_bytes().get(end) != Some(&b'\n'),
            '\n' | '\x0b' | '\x0c' | '\x1c'..='\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}' => true,
            _ => end == text.len(),
        };
        boundary.then_some((end, i + 1))
    })
}

pub(crate) async fn create_synthetic(
    tx: &mut Tx<'_>,
    agent: i32,
    work: Option<Uuid>,
    key: String,
    title: &Value,
    content: String,
) -> Result<Value, InferenceError> {
    create_as(
        tx,
        agent,
        work,
        key,
        json!({"path":"data://","name":title,"content":content}),
    )
    .await
    .map(|(result, _)| result)
}
