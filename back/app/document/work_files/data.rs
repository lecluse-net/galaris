//! Read jointly accessible Data and private Data created by this Work.
use super::super::{create::{InitialSource, agent_document}, data_lifecycle, formats::Format, text_edit};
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

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_document_work_exports_keep_order_and_recheck_grants_and_digest()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::document::agent_library::tests::{agent, user};
    let pool = sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()").fetch_one(&pool).await?,
        "rust_test",
    );
    let mut tx = pool.begin().await?;
    let (reader, _) = user(&mut tx, &["DOCUMENT_ACCESS"]).await;
    let (unlicensed, _) = user(&mut tx, &["FILE_ACCESS"]).await;
    let producer = agent(&mut tx, reader, "Synthetic export producer", false).await;
    let work = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work(id,label,agent_id,requester_user_id,ai,cost,objective,status,paused,data)
         VALUES($1,'Export',$2,$3,false,0,'Read','ERROR',false,'{}')",
    )
    .bind(work).bind(producer).bind(reader).execute(&mut *tx).await?;
    let mut uris = Vec::new();
    for (name, body) in [("First", "[1]"), ("Second.JSON", "[2]")] {
        let (receipt, _) = create(
            &mut tx, producer, work, Uuid::new_v4(),
            json!({"path":"data://","name":name,"content":body}),
        ).await.unwrap();
        uris.push(receipt["uri"].as_str().unwrap().to_owned());
    }
    let request = [uris[1].clone(), uris[0].clone(), uris[1].clone()];
    let result = export_data_batch(&mut tx, producer, reader, work, &request).await.unwrap();
    assert_eq!(result, [
        ("Second.JSON".to_owned(), b"[2]".to_vec()),
        ("First.json".to_owned(), b"[1]".to_vec()),
        ("Second.JSON".to_owned(), b"[2]".to_vec()),
    ]);
    assert!(matches!(
        export_data_batch(&mut tx, producer, reader, Uuid::new_v4(), &request).await,
        Err(InferenceError::Forbidden)
    ));
    assert!(matches!(
        export_data_batch(&mut tx, producer, unlicensed, work, &request).await,
        Err(InferenceError::Forbidden)
    ));
    sqlx::query("UPDATE public.documents SET content_hash=repeat('0',64) WHERE id=$1")
        .bind(Uuid::parse_str(uris[0].strip_prefix("data://").unwrap())?)
        .execute(&mut *tx).await?;
    assert!(matches!(
        export_data_batch(&mut tx, producer, reader, work, &request).await,
        Err(InferenceError::InvalidRequest(_))
    ));
    tx.rollback().await?;
    Ok(())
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

/// A namespaced creation key belongs to a single agent. A collision with
/// another request must never be treated as an unused destination.
pub(crate) async fn lock_synthetic_destination(
    tx: &mut Tx<'_>,
    agent: i32,
    key: &str,
) -> Result<Option<(Uuid, i32)>, InferenceError> {
    let existing = sqlx::query_as::<_, (Uuid, i32, bool)>(
        "SELECT id,revision,coalesce(owner_agent_id=$2 AND owner_user_id IS NULL
            AND deleted_at IS NULL AND document_format='data',false)
         FROM public.documents WHERE creation_key=$1 FOR SHARE",
    )
    .bind(key)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    match existing {
        Some((_, _, false)) => Err(InferenceError::Forbidden),
        Some((id, revision, true)) => Ok(Some((id, revision))),
        None => Ok(None),
    }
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
        ("document://", None | Some("text")) => Format::Text,
        ("document://", Some("mindmap")) => Format::Mindmap,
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
        if !matches!(format, Format::Data) {
            "Document"
        } else {
            "Dataset"
        }
    } else {
        &input.name
    })
    .map_err(invalid)?;
    if title.contains('\0') || !crate::core::editorial::safe_text(title) {
        return Err(INVALID);
    }
    if matches!(format, Format::Mindmap) {
        let (source, search) =
            super::super::mindmap_summary::selections::prepare(tx, source, None).await?;
        return Ok((title.to_owned(), source, search, format));
    }
    if matches!(format, Format::Text) {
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

fn deep_key(agent: i32, submission: Uuid, operation: Uuid) -> String {
    format!("deep-file-create:v1:{agent}:{submission}:{operation}")
}

pub(crate) async fn create_deep(
    tx: &mut Tx<'_>,
    agent: i32,
    submission: Uuid,
    operation: Uuid,
    args: Value,
) -> Result<(Value, String), InferenceError> {
    create_as(
        tx,
        agent,
        None,
        deep_key(agent, submission, operation),
        args,
    )
    .await
}

pub(in crate::app::document) async fn create_as(
    tx: &mut Tx<'_>,
    agent: i32,
    work: Option<Uuid>,
    key: String,
    args: Value,
) -> Result<(Value, String), InferenceError> {
    let (title, source, normalized, format) = prepare_creation(tx, args).await?;
    let kind = format.initial().0;
    let scheme = if matches!(format, Format::Data) {
        "data"
    } else {
        "document"
    };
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
            let minimum = data_lifecycle::summary_min_chars(tx).await.map_err(invalid)?;
            let initial = InitialSource {
                content: &source,
                search: if matches!(format, Format::Data) {
                    &source
                } else {
                    &normalized
                },
                pending: normalized.chars().count() > minimum,
                key: Some(&key),
                fingerprint: Some(&fingerprint),
                work,
            };
            agent_document(tx, agent, &title, initial, format)
                .await.map_err(|_| InferenceError::Storage)?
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
    verify_creation(tx, agent, key(agent, work, operation), uri).await
}

pub(crate) async fn verify_deep(
    tx: &mut Tx<'_>,
    agent: i32,
    submission: Uuid,
    operation: Uuid,
    uri: &str,
) -> Result<(), InferenceError> {
    verify_creation(tx, agent, deep_key(agent, submission, operation), uri).await
}

async fn verify_creation(
    tx: &mut Tx<'_>,
    agent: i32,
    creation_key: String,
    uri: &str,
) -> Result<(), InferenceError> {
    let (kind, path) = match uri.split_once("://") {
        Some(("data", path)) => ("data", path),
        Some(("document", path)) => ("text", path),
        _ => return Err(INVALID),
    };
    let id = uuid(path)?;
    sqlx::query_scalar::<_,Uuid>("SELECT id FROM public.documents WHERE id=$1 AND owner_agent_id=$2 AND creation_key=$3 AND deleted_at IS NULL AND (document_format=$4 OR ($4='text' AND document_format='mindmap')) FOR SHARE")
 .bind(id).bind(agent).bind(creation_key).bind(kind).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
    Ok(())
}

#[derive(sqlx::FromRow)]
pub(super) struct Resource {
    pub id: Uuid,
    pub title: String,
    revision: i32,
    lock_version: i32,
    size_bytes: i64,
    content_hash: String,
    content: Option<String>,
}

impl Resource {
    pub(super) fn verified_content(self) -> Result<String, InferenceError> {
        let body = self.content.ok_or(INVALID)?;
        if hex::encode(Sha256::digest(&body)) != self.content_hash {
            return Err(INVALID);
        }
        Ok(body)
    }
}

pub(super) enum Projection {
    Info,
    Read,
    Export,
}

/// Read each distinct resource once under the same live Work policy. Export
/// further requires private creation by this Work, even for shared resources.
pub(super) async fn resources(
    tx: &mut Tx<'_>,
    agent: i32,
    requester: i32,
    work: Option<Uuid>,
    ids: &[Uuid],
    projection: Projection,
) -> Result<Vec<Resource>, InferenceError> {
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| format!(
        "SELECT candidate.id,candidate.title,candidate.revision,candidate.lock_version,
                candidate.size_bytes,candidate.content_hash,
                CASE WHEN $5 THEN candidate.content END AS content
         FROM (
            SELECT d.*,s.global_access,s.group_access,false AS orphan_process
            FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
              AND s.deleted_at IS NULL AND s.resource_kind='document'
            WHERE d.id=ANY($1) AND d.document_format='data' AND d.deleted_at IS NULL
              AND d.provider_code='native' AND d.storage_kind='text'
              AND (NOT $6::boolean OR (d.owner_agent_id=$3 AND d.owner_user_id IS NULL
                   AND starts_with(d.creation_key,$4)))
            ORDER BY d.id FOR SHARE OF d,s
         ) candidate CROSS JOIN LATERAL ({}) acl
         WHERE acl.allowed OR (candidate.owner_agent_id=$3 AND $4::text IS NOT NULL
               AND starts_with(candidate.creation_key,$4))",
        super::super::live_acl::work_read_subquery()
    ));
    sqlx::query_as(&SQL)
        .bind(ids)
        .bind(requester)
        .bind(agent)
        .bind(work.map(|w| format!("work-file-create:v1:{agent}:{w}:")))
        .bind(!matches!(projection, Projection::Info))
        .bind(matches!(projection, Projection::Export))
        .fetch_all(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)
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
    let projection = if name == "file_read" { Projection::Read } else { Projection::Info };
    let row = resources(tx, agent, requester, work, &[id], projection)
        .await?
        .pop()
        .ok_or(InferenceError::Forbidden)?;
    let revision = row.revision;
    if name == "file_info" {
        return Ok(descriptor(
            json!({"uri":input.uri,"name":row.title,"is_collection":false,"media_type":"application/json","size":row.size_bytes,"revision":revision,"lock_version":row.lock_version,"checksum":input.include_checksum.then_some(row.content_hash),"capabilities":["info","read"],"metadata":{"resource_type":"dataset","document_format":"data"}}),
        ));
    }
    if input.revision.is_some_and(|v| v != revision) {
        return Err(INVALID);
    }
    let content = row.verified_content()?;
    let mut result = page(
        &content,
        "application/json",
        "data",
        input.offset,
        input.max_chars.unwrap_or(content.len()).max(1),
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
