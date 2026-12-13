//! Global queue coverage only. No crawling, model calls or receipt mutations.
use crate::{app::llm::configured_embeddings, core::params};
use sqlx::PgConnection;
mod discovery;
#[cfg(test)]
mod tests;

pub(super) async fn counts(db: &mut PgConnection) -> Result<[i64; 3], sqlx::Error> {
    let kinds = ["text", "document", "image", "video"];
    let stored = params::stored_values_in(
        &mut *db,
        &[
            "DREAM_FILE_RESCAN_SCHEDULE",
            "DREAM_ATTACHMENT_TEXT_ENABLED",
            "DREAM_ATTACHMENT_DOCUMENT_ENABLED",
            "DREAM_ATTACHMENT_IMAGE_ENABLED",
            "DREAM_ATTACHMENT_VIDEO_ENABLED",
        ],
    )
    .await?;
    let read = |name: &str| {
        params::normalized_runtime_value(name, stored.get(name).and_then(|v| v.as_deref()))
    };
    let enabled = kinds
        .into_iter()
        .filter(|kind| {
            read(&format!(
                "DREAM_ATTACHMENT_{}_ENABLED",
                kind.to_ascii_uppercase()
            ))
            .as_deref()
                == Some("true")
        })
        .collect::<Vec<_>>();
    let zone = std::env::var("TZ")
        .ok()
        .and_then(|s| s.trim().parse::<chrono_tz::Tz>().ok())
        .unwrap_or(chrono_tz::UTC);
    let model = configured_embeddings::current(&mut *db)
        .await?
        .map(|m| m.key());
    let (catalogue, index, thumbnails): (i64, i64, i64) =
        sqlx::query_as(include_str!("files/counts.sql"))
            .bind(read("DREAM_FILE_RESCAN_SCHEDULE"))
            .bind(zone.name())
            .bind(&enabled)
            .bind(model)
            .fetch_one(&mut *db)
            .await?;
    let directories = discovery::pending(db).await?;
    Ok([catalogue + directories, index, thumbnails])
}
