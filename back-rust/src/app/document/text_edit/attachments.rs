use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::core::http::ApiError;

pub(super) const FORBIDDEN: &str = "The image must belong to this document's attachments.";

#[derive(Deserialize)]
struct Attachment {
    id: Uuid,
    name: String,
    media_type: String,
    size_bytes: u64,
    created_at: DateTime<Utc>,
}

impl Attachment {
    fn public(&self) -> Value {
        json!({"id":self.id,"name":self.name,"media_type":self.media_type,
            "size_bytes":self.size_bytes,"created_at":self.created_at})
    }
}

pub(super) struct Manifest {
    pub(super) metadata: Value,
    active: BTreeSet<Uuid>,
    all: BTreeSet<Uuid>,
}

pub(super) fn reconcile(
    document: Uuid,
    original: &Value,
    images: &BTreeSet<String>,
) -> Result<Manifest, &'static str> {
    let Some(mut metadata) = original.as_object().cloned() else {
        return Err("Invalid Document metadata.");
    };
    let mut active = Vec::new();
    let mut retired = Vec::new();
    // Both manifests are server-owned. A malformed active manifest is not
    // usable evidence of membership, even if some retired entries are valid.
    if let Some(active_value) = metadata.get("document_attachments") {
        if let Some(items) = active_value.as_array() {
            active = attachments(items);
            retired = metadata
                .get("retained_document_attachments")
                .and_then(Value::as_array)
                .map_or_else(Vec::new, |items| attachments(items));
        }
    } else {
        retired = metadata
            .get("retained_document_attachments")
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |items| attachments(items));
    }
    let uri = |id| format!("document://{document}/attachments/{id}");
    let allowed: BTreeSet<_> = active
        .iter()
        .chain(&retired)
        .filter(|entry| {
            matches!(
                entry.media_type.as_str(),
                "image/png" | "image/jpeg" | "image/webp" | "image/gif" | "image/svg+xml"
            )
        })
        .map(|entry| uri(entry.id))
        .collect();
    if !images.is_subset(&allowed) {
        return Err(FORBIDDEN);
    }
    let active_ids: BTreeSet<_> = active
        .iter()
        .filter(|entry| !images.contains(&uri(entry.id)))
        .map(|entry| entry.id)
        .collect();
    let all: BTreeSet<_> = active
        .iter()
        .chain(&retired)
        .map(|entry| entry.id)
        .collect();
    if active.iter().any(|entry| !active_ids.contains(&entry.id)) {
        active.sort_by_key(|entry| (entry.created_at, entry.id));
        metadata.insert(
            "document_attachments".to_owned(),
            Value::Array(
                active
                    .iter()
                    .filter(|entry| active_ids.contains(&entry.id))
                    .map(Attachment::public)
                    .collect(),
            ),
        );
        active.extend(retired);
        active.sort_by_key(|entry| (entry.created_at, entry.id));
        metadata.insert(
            "retained_document_attachments".to_owned(),
            Value::Array(
                active
                    .iter()
                    .filter(|entry| !active_ids.contains(&entry.id))
                    .map(Attachment::public)
                    .collect(),
            ),
        );
    }
    metadata.insert("content_images".to_owned(), json!(images));
    Ok(Manifest {
        metadata: Value::Object(metadata),
        active: active_ids,
        all,
    })
}

fn attachments(items: &[Value]) -> Vec<Attachment> {
    items
        .iter()
        .filter_map(|item| serde_json::from_value(item.clone()).ok())
        .collect()
}

pub(super) async fn sync_rows(
    db: &mut PgConnection,
    document: Uuid,
    manifest: &Manifest,
) -> Result<(), ApiError> {
    let all: Vec<_> = manifest.all.iter().copied().collect();
    let active: Vec<_> = manifest.active.iter().copied().collect();
    let written = sqlx::query(
        "INSERT INTO public.document_attachments AS a(id,document_id,active)
         SELECT id,$1,id=ANY($3::uuid[]) FROM unnest($2::uuid[]) id ORDER BY id
         ON CONFLICT(id) DO UPDATE SET active=EXCLUDED.active WHERE a.document_id=EXCLUDED.document_id",
    )
    .bind(document)
    .bind(&all)
    .bind(&active)
    .execute(&mut *db)
    .await?
    .rows_affected();
    if written != all.len() as u64 {
        return Err(ApiError::new(axum::http::StatusCode::FORBIDDEN, FORBIDDEN));
    }
    sqlx::query(
        "UPDATE public.document_attachments SET active=false
         WHERE document_id=$1 AND active AND NOT(id=ANY($2::uuid[]))",
    )
    .bind(document)
    .bind(&all)
    .execute(db)
    .await?;
    Ok(())
}
