//! Content-only PDF derivatives. A receipt does not authorize either publication
//! or retrieval. Text and pixels stay in the local managed-file domain.
use super::ManagedDownload;
use crate::app::image::pdf;
use crate::core::{http::ApiError, storage};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const CLASSIFY: &str = "classify_pdf";
const SUMMARIZE: &str = "summarize_pdf";
const THUMBNAIL: &str = "thumbnail_pdf";
pub(crate) const ACTIONS: [&str; 3] = [CLASSIFY, SUMMARIZE, THUMBNAIL];
const LIMIT: i64 = 64_000_000;
const MAX_EXCERPTS: usize = 3;
const EXCERPT_CHARS: usize = 400;
type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) fn is_action(action: &str) -> bool {
    ACTIONS.contains(&action)
}

pub(crate) fn is_pdf(media: &str) -> bool {
    media.split(';').next().is_some_and(|s| s.trim().eq_ignore_ascii_case("application/pdf"))
}

fn namespace(action: &str) -> String {
    format!("pdf.v1.{action}")
}

pub(crate) enum Prepared {
    Skip(&'static str),
    Cached,
    Write(Value),
}

// Resolve the recipient's normal role like a fresh session. Never inherit
// privileges from the rule publisher, project owner or an associated agent.
async fn unavailable(tx: &mut Tx<'_>, file: Uuid, user: i32, hash: &str) -> Result<Option<&'static str>, ApiError> {
    let role: Option<i32> = sqlx::query_scalar(
        "SELECT role_id FROM assignments WHERE user_id=$1 AND deleted_at IS NULL
         ORDER BY is_default DESC,id LIMIT 1 FOR SHARE"
    ).bind(user).fetch_optional(&mut **tx).await?;
    if role.is_none() || !super::can_reshare(tx, file, Some(user), role, None).await? {
        return Ok(Some("access_lost"));
    }
    let (digest, media, size): (String, String, i64) = sqlx::query_as(
        "SELECT sha256,media_type,size_bytes FROM files WHERE id=$1"
    ).bind(file).fetch_one(&mut **tx).await?;
    Ok(if digest != hash || !is_pdf(&media) {
        Some("source_changed")
    } else if !(1..=LIMIT).contains(&size) {
        Some("unsupported_size")
    } else {
        None
    })
}

async fn cached(db: &mut PgConnection, file: Uuid, hash: &str, action: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT FROM file_derivatives
        WHERE file_id=$1 AND fingerprint=$2 AND namespace=$3)")
        .bind(file).bind(hash).bind(namespace(action)).fetch_one(db).await
}

pub(crate) async fn prepare(pool: &PgPool, file: Uuid, user: i32, hash: &str, action: &str) -> Result<Prepared, ApiError> {
    let mut tx = pool.begin().await?;
    if let Some(reason) = unavailable(&mut tx, file, user, hash).await? {
        return Ok(Prepared::Skip(reason));
    }
    if cached(&mut tx, file, hash, action).await? {
        return Ok(Prepared::Cached);
    }
    let root = storage::configured_file_root().ok_or_else(ApiError::internal)?;
    let bytes = storage::read_immutable_file(&mut tx, &root, file).await.map_err(|_| ApiError::internal())?;
    tx.commit().await?;
    if !bytes.starts_with(b"%PDF-") {
        return Ok(Prepared::Skip("invalid_pdf"));
    }
    // CPU work and rendering run without a transaction, file lock or lease lock.
    if action == THUMBNAIL {
        let size = bytes.len() as u64;
        let source = tokio::task::spawn_blocking(move || storage::sealed_file(&bytes))
            .await.map_err(|_| ApiError::internal())?.map_err(|_| ApiError::internal())?;
        let image = super::render_thumbnail(ManagedDownload {
            file: tokio::fs::File::from_std(source),
            name: "source.pdf".to_owned(),
            media_type: "application/pdf".to_owned(),
            size,
            sha256: hash.to_owned(),
        }).await.ok_or_else(ApiError::internal)?;
        return Ok(Prepared::Write(json!({"media_type":"image/webp","base64":STANDARD.encode(image)})));
    }
    let pages = match pdf::extract_text(bytes, &CancellationToken::new()).await {
        Ok(pages) => pages,
        Err(pdf::Error::InvalidPdf) => return Ok(Prepared::Skip("invalid_pdf")),
        Err(pdf::Error::OutputTooLarge) => return Ok(Prepared::Skip("unsupported_size")),
        Err(_) => return Err(ApiError::internal()),
    };
    let classify = action == CLASSIFY;
    tokio::task::spawn_blocking(move || analyze(pages, classify)).await.map_err(|_| ApiError::internal())
}

// Suggest descriptive tags and extract representative sentences in original
// page order. Bound vocabulary and sentence count even for pathological input.
fn analyze(pages: Vec<String>, classify: bool) -> Prepared {
    let mut terms = BTreeMap::<String, usize>::new();
    let mut sentences = Vec::new();
    let mut seen = BTreeSet::new();
    for (page, text) in pages.iter().enumerate() {
        for sentence in text.split_inclusive(['.', '!', '?', '。', '！', '？']) {
            // A scanned page can produce a single uninterrupted token. Bound
            // stored candidates before splitting them, including on such PDFs.
            let prefix: String = sentence.trim().chars().take(EXCERPT_CHARS).collect();
            let text = prefix.split_whitespace().collect::<Vec<_>>().join(" ");
            if text.is_empty() || !seen.insert(text.clone()) {
                continue;
            }
            for word in text.split(|c: char| !c.is_alphabetic()) {
                if !(4..=48).contains(&word.len()) {
                    continue;
                }
                let key = word.to_lowercase();
                if terms.len() >= 16_384 && !terms.contains_key(&key) { continue; }
                if matches!(key.as_str(), "with"|"that"|"this"|"from"|"have"|"into"|"will"|"their"
                    |"pour"|"dans"|"avec"|"cette"|"sont"|"comme"|"plus"|"nous"|"vous"|"être"|"entre"|"aussi") {
                    continue;
                }
                *terms.entry(key).or_default() += 1;
            }
            sentences.push((page + 1, text));
            if sentences.len() >= 4096 { break; }
        }
        if sentences.len() >= 4096 { break; }
    }
    if sentences.is_empty() { return Prepared::Skip("no_text"); }
    let mut ranked = terms.into_iter().collect::<Vec<_>>();
    ranked.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let tags: Vec<_> = ranked.into_iter().take(6).map(|(key, _)| key).collect();
    if classify {
        if tags.is_empty() { return Prepared::Skip("no_keywords"); }
        return Prepared::Write(json!({"keywords":tags}));
    }
    let mut best: Vec<_> = (0..sentences.len()).collect();
    best.sort_by_cached_key(|&i| {
        let lower = sentences[i].1.to_lowercase();
        let words = lower.split(|c: char| !c.is_alphabetic()).collect::<BTreeSet<_>>();
        std::cmp::Reverse(tags.iter().filter(|t| words.contains(t.as_str())).count())
    });
    best.truncate(MAX_EXCERPTS);
    best.sort_unstable();
    let excerpts = best.iter().map(|&i| json!({
        "page":sentences[i].0, "text":sentences[i].1
    })).collect::<Vec<_>>();
    Prepared::Write(json!({"method":"extractive","pages":pages.len(),"excerpts":excerpts}))
}

#[test]
fn event_launch_pdf_excerpts_preserve_page_numbers_and_skip_empty_scans() {
    let pages = vec!["Preface. Preface.".into(), String::new(), "Water conservation. Water irrigation. Irrigation conserves water.".into()];
    let Prepared::Write(summary) = analyze(pages, false) else { panic!("missing summary") };
    assert_eq!(summary["pages"], 3);
    assert_eq!(summary["excerpts"], json!([
        {"page":3,"text":"Water conservation."},
        {"page":3,"text":"Water irrigation."},
        {"page":3,"text":"Irrigation conserves water."}
    ]));
    assert!(matches!(analyze(vec!["   ".into()], false), Prepared::Skip("no_text")));
}

pub(crate) enum Publication {
    Skipped(&'static str),
    Cached,
    Written(Uuid),
}

// A publication is scoped to the precise derivative, its version and the
// original reader. A replacement of that row cannot refresh the old result.
pub(crate) async fn revalidate(
    tx: &mut Tx<'_>, derivative: Uuid, user: i32, hash: &str,
) -> Result<Option<&'static str>, ApiError> {
    let file: Option<Uuid> = sqlx::query_scalar(
        "SELECT file_id FROM file_derivatives WHERE id=$1 AND fingerprint=$2
           AND namespace IN ($3,$4,$5) FOR SHARE",
    )
    .bind(derivative).bind(hash)
    .bind(namespace(CLASSIFY)).bind(namespace(SUMMARIZE)).bind(namespace(THUMBNAIL))
    .fetch_optional(&mut **tx).await?;
    match file {
        Some(file) => unavailable(tx, file, user, hash).await,
        None => Ok(Some("source_changed")),
    }
}

impl Prepared {
    pub(crate) async fn publish(&self, tx: &mut Tx<'_>, file: Uuid, user: i32, hash: &str, action: &str)
        -> Result<Publication, ApiError>
    {
        if let Some(reason) = unavailable(tx, file, user, hash).await? {
            return Ok(Publication::Skipped(reason));
        }
        match self {
            Self::Skip(reason) => return Ok(Publication::Skipped(reason)),
            Self::Cached => {
                if !cached(tx, file, hash, action).await? {
                    return Err(ApiError::internal());
                }
            }
            Self::Write(payload) => {
                let written = sqlx::query_scalar("INSERT INTO file_derivatives(id,file_id,namespace,fingerprint,payload)
                    VALUES(gen_random_uuid(),$1,$2,$3,$4) ON CONFLICT(file_id,namespace)
                    DO UPDATE SET fingerprint=excluded.fingerprint,payload=excluded.payload
                    WHERE file_derivatives.fingerprint<>excluded.fingerprint RETURNING id")
                    .bind(file).bind(namespace(action)).bind(hash).bind(payload).fetch_optional(&mut **tx).await?;
                if let Some(id) = written {
                    return Ok(Publication::Written(id));
                }
            }
        }
        Ok(Publication::Cached)
    }
}

/// Called only after opening the exact file through the normal download path.
/// A missing or malformed derivative leaves the existing renderer available.
pub(super) async fn thumbnail(pool: &PgPool, file: Uuid, hash: &str) -> Result<Option<Vec<u8>>, sqlx::Error> {
    let encoded: Option<String> = sqlx::query_scalar(
        "SELECT payload->>'base64' FROM file_derivatives
         WHERE file_id=$1 AND fingerprint=$2 AND namespace=$3 AND payload->>'media_type'='image/webp'
           AND octet_length(payload->>'base64') BETWEEN 16 AND 7000000"
    ).bind(file).bind(hash).bind(namespace(THUMBNAIL)).fetch_optional(pool).await?;
    Ok(encoded.and_then(|data| STANDARD.decode(data).ok()).filter(|data|
        data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP")))
}

/// The calling domain must authorize the exact attachment under its normal
/// read policy. A deleted file or a derivative of a different hash is absent.
pub(crate) async fn for_attachment(db: &mut PgConnection, file: Uuid) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar("SELECT coalesce(jsonb_object_agg(
        CASE d.namespace WHEN $2 THEN 'classification' WHEN $3 THEN 'summary' ELSE 'thumbnail' END,
        d.payload),'{}'::jsonb)
        FROM file_derivatives d JOIN files f ON f.id=d.file_id AND f.sha256=d.fingerprint
        WHERE f.id=$1 AND f.deleted_at IS NULL AND f.purged_at IS NULL AND d.namespace IN ($2,$3,$4)")
        .bind(file).bind(namespace(CLASSIFY)).bind(namespace(SUMMARIZE)).bind(namespace(THUMBNAIL))
        .fetch_one(db).await
}
