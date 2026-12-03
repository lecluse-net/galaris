//! Refresh lexical projections without rewriting Memory bodies or revisions.

use galaris_database::{Acquire, Postgres, Row, Settings, Transaction, query};
use galaris_dbadmin::{
    native_action::sql_diagnostic,
    native_data::{Catalogue, ReconcileContext, ReconcileEvent},
};
use galaris_editorial::visible_text;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::text_source::read_body;

const KEY: &str = "app.memory.editorial_text";

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_reconciler(
        "app.memory", KEY, &["app.memory.source_projections", "app.memory.live_contacts"], true, reconcile,
    )
}

fn strip(value: &str) -> &str {
    value.trim_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch))
}

fn fingerprint(content_hash: &str, title: &str, keywords: &[String]) -> String {
    // Same representation as semantic_fingerprint_values. Retained Document
    // references are excluded, so there is no document summary to include.
    let payload = json!({
        "content_hash": content_hash,
        "content_type": "text",
        "keywords": keywords.iter().map(|word| strip(word)).collect::<Vec<_>>(),
        "media_type": "text/html",
        "summary_hash": "",
        "title": strip(title),
        "version": 6,
    });
    format!("{:x}", Sha256::digest(payload.to_string().as_bytes()))
}

async fn reconcile(context: ReconcileContext<'_>) -> Result<(), String> {
    let db = context.database;
    let mut connection = db.connect_for_write("galaris-dbadmin-memory-editorial-text").await?;
    let mut tx = connection.begin().await
        .map_err(|error| sql_diagnostic(db, "begin Memory text projection repair", &error))?;
    let result = apply(&mut tx, db, context.report).await;
    match result {
        Ok(()) => tx.commit().await
            .map_err(|error| sql_diagnostic(db, "commit Memory text projection repair", &error)),
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\n{}", sql_diagnostic(db, "roll back Memory text projection repair", &error))),
        },
    }
}

async fn apply(
    tx: &mut Transaction<'_, Postgres>, db: &Settings,
    report: &mut dyn FnMut(ReconcileEvent) -> Result<(), String>,
) -> Result<(), String> {
    let mut cursor: Option<String> = None;
    loop {
        let rows = query(
            "SELECT id::text, provider_code, resource_id, content, content_hash, title, keywords::text
             FROM public.memory_items
             WHERE deleted_at IS NULL AND node_kind<>'document' AND content_type='text' AND media_type='text/html'
               AND content_profile_version=1 AND (metadata->>'html_text_version')::integer IS DISTINCT FROM 1
               AND ($1::text IS NULL OR id > $1::text::uuid)
             ORDER BY id LIMIT 250 FOR UPDATE",
        ).bind(cursor.as_deref()).fetch_all(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "read the next Memory text projection batch", &error))?;
        if rows.is_empty() { return Ok(()); }
        for row in rows {
            let id: String = row.get("id");
            let source = read_body(tx, db, &id, &row).await?;
            let content_hash: &str = row.get("content_hash");
            // A bare UUID is not proof of ownership. Even an old file found
            // by a valid pointer must be the exact bytes recorded on this row
            // before any of its visible text is copied into the search index.
            if format!("{:x}", Sha256::digest(source.as_bytes())) != content_hash {
                return Err("The retained Memory text does not match the recorded content hash".into());
            }
            let text = visible_text(&source, false)
                .map_err(|_| "Cannot extract visible text from a retained Memory body")?;
            let keywords: Vec<String> = serde_json::from_str(row.get("keywords"))
                .map_err(|_| "Invalid Memory keywords for the editorial text projection")?;
            let digest = fingerprint(content_hash, row.get("title"), &keywords);
            query(
                "UPDATE public.memory_items SET search_text=$2, semantic_fingerprint=$3,
                    metadata=metadata || '{\"html_text_version\":1}'::jsonb, lock_version=lock_version+1
                 WHERE id=$1::text::uuid",
            ).bind(&id).bind(text).bind(digest).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(db, "publish the recovered Memory text projection", &error))?;
            cursor = Some(id);
        }
        report(ReconcileEvent::Progress)?;
    }
}
