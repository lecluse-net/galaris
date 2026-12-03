//! Read the original revision of a private native Data document produced by
//! an exact PLAN discovery Task. The coordinator owns Task and WorkSet checks.

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use sha2::{Digest, Sha256};

const DATASET_MAX_BYTES: i64 = 2_000_000;

pub struct ProducedInventory {
    pub content: String,
    pub revision: i32,
    pub sha256: String,
    pub operation: String,
}

fn canonical_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, ch)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                ch == b'-'
            } else {
                ch.is_ascii_digit() || matches!(ch, b'a'..=b'f')
            }
        })
}

/// Create exactly one private Data revision for the already authorized
/// discovery slot. The Task owner joins its Working Set in this transaction.
pub async fn create_produced(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    discovery: &str,
    operation: &str,
    title: &str,
    content: &str,
) -> Result<Option<String>, Error> {
    let title = title.trim();
    if !canonical_uuid(discovery)
        || !canonical_uuid(operation)
        || title.is_empty()
        || title.chars().count() > 500
        || title.contains('\0')
        || content.is_empty()
        || content.len() > DATASET_MAX_BYTES as usize
        || content.contains('\0')
        || serde_json::from_str::<serde_json::Value>(content).is_err()
    {
        return Ok(None);
    }
    let key = format!("task-file-create:v1:{agent}:{discovery}:{operation}");
    // Same signed leading SHA-256 octets as creation_keys.lock_creation_key.
    let hash = Sha256::digest(key.as_bytes());
    let lock = i64::from_be_bytes(hash[..8].try_into().expect("eight SHA-256 octets"));
    if !query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock($1)")
        .bind(lock)
        .fetch_one(&mut **tx)
        .await?
    {
        return Ok(None);
    }
    // Use the canonical Python Dataset creation fingerprint (sorted fields,
    // exact UTF-8 content, no supplied keywords and no human owner).
    let quoted = |value: &str| serde_json::to_string(value).expect("serializable string");
    let fingerprint: String = query_scalar("SELECT encode(sha256(convert_to($1,'UTF8')),'hex')")
        .bind(format!("{{\"content\":{},\"metadata\":{{}},\"owner_agent\":{agent},\"owner_user\":null,\"title\":{}}}", quoted(content), quoted(title)))
        .fetch_one(&mut **tx).await?;
    if let Some(row) = query("SELECT id::text, creation_fingerprint FROM public.documents WHERE creation_key=$1 FOR SHARE")
        .bind(&key).fetch_optional(&mut **tx).await? {
        let id: String = row.try_get("id")?;
        let uri = format!("data://{id}");
        if row.try_get::<Option<&str>, _>("creation_fingerprint")? != Some(fingerprint.as_str())
            || read_produced(tx, agent, discovery, &uri, 1).await?.is_none_or(|found| found.operation != operation || found.content != content)
        { return Ok(None); }
        return Ok(Some(uri));
    }
    let pending = crate::dbadmin::new_data_summary_pending(tx, content).await?;
    let document: String = query_scalar("WITH policy AS (
           INSERT INTO public.share_configs(id,resource_kind) VALUES (gen_random_uuid(),'document') RETURNING id
        ), doc AS (
           INSERT INTO public.documents(id,title,provider_code,resource_id,content,content_hash,size_bytes,owner_agent_id,
               creation_key,creation_fingerprint,document_format,media_type,search_text,summary_pending,
               summary_resource_id,summary_media_type,share_id,share_kind)
           SELECT gen_random_uuid(),$1,'native',gen_random_uuid()::text,$2,encode(sha256(convert_to($2,'UTF8')),'hex'),
               octet_length($2),$3,$4,$5,'data','application/json',$2,$6,gen_random_uuid()::text,'text/plain',id,'document'
             FROM policy RETURNING id,share_id,owner_agent_id,title,content,content_hash
        ), rev AS (
           INSERT INTO public.document_revisions(id,document_id,revision,provider_code,resource_id,content,content_hash,
               document_content_version,content_type,media_type,title,author_agent_id)
           SELECT gen_random_uuid(),id,1,'native',gen_random_uuid()::text,content,content_hash,true,'text','application/json',title,owner_agent_id FROM doc
        ), access AS (
           INSERT INTO public.share_effective_access(share_id,agent_id,can_write) SELECT share_id,owner_agent_id,true FROM doc
        ) SELECT id::text FROM doc")
        .bind(title).bind(content).bind(agent).bind(key).bind(fingerprint).bind(pending).fetch_one(&mut **tx).await?;
    // The existing private Data socket projection is not part of this port.
    // An anonymous invalidation exposes no identifier; clients reread under ACL.
    query("SELECT pg_notify('galaris_document_update','')")
        .execute(&mut **tx)
        .await?;
    Ok(Some(format!("data://{document}")))
}

/// This first profile never imports an alias, shared dataset, or edited
/// revision. Lock live ownership and the exact native revision through the
/// caller's collection commit. Missing and unauthorized are indistinguishable.
pub async fn read_produced(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    discovery: &str,
    uri: &str,
    expected_revision: i32,
) -> Result<Option<ProducedInventory>, Error> {
    let Some(dataset) = uri
        .strip_prefix("data://")
        .filter(|value| canonical_uuid(value))
    else {
        return Ok(None);
    };
    if expected_revision != 1 || !canonical_uuid(discovery) {
        return Ok(None);
    }
    let key = format!("task-file-create:v1:{agent}:{discovery}:");
    let row = query(
        "SELECT d.content, d.revision, d.content_hash, substring(d.creation_key FROM length($4::text)+1) AS operation
         FROM public.documents d
         JOIN public.agents a ON a.id=d.owner_agent_id AND a.deleted_at IS NULL
         JOIN public.share_configs s ON s.id=d.share_id AND s.resource_kind='document' AND s.deleted_at IS NULL
         JOIN public.document_revisions r ON r.document_id=d.id AND r.revision=d.revision
         WHERE d.id=$1::text::uuid AND d.owner_agent_id=$2 AND d.owner_user_id IS NULL
           AND d.deleted_at IS NULL AND d.document_format='data' AND d.provider_code='native'
           AND d.visibility='private' AND s.global_access=0 AND s.group_access=0
           AND NOT EXISTS (SELECT FROM public.share_grants g WHERE g.share_id=s.id)
           AND d.content_type='text' AND d.media_type='application/json' AND d.storage_kind='text'
           AND d.revision=$3 AND starts_with(d.creation_key,$4::text) AND d.creation_fingerprint IS NOT NULL
           AND r.author_agent_id=$2 AND r.author_user_id IS NULL AND r.provider_code='native'
           AND r.storage_kind='text' AND r.content=d.content AND r.content_hash=d.content_hash
           AND d.size_bytes=octet_length(d.content) AND d.size_bytes<=$5
           AND d.content_hash=encode(sha256(convert_to(d.content,'UTF8')),'hex')
         FOR SHARE OF d,r,s,a",
    )
    .bind(dataset)
    .bind(agent)
    .bind(expected_revision)
    .bind(key)
    .bind(DATASET_MAX_BYTES)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let operation: String = row.try_get("operation")?;
    if !canonical_uuid(&operation) {
        return Ok(None);
    }
    Ok(Some(ProducedInventory {
        content: row.try_get("content")?,
        revision: row.try_get("revision")?,
        sha256: row.try_get("content_hash")?,
        operation,
    }))
}
