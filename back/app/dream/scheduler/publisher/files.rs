//! Global queue coverage only. No crawling, model calls or receipt mutations.
use sqlx::PgConnection;
mod discovery;
#[cfg(test)]
#[path = "../../tests/scheduler/publisher/files/mod.rs"]
mod tests;

#[cfg(test)]
async fn counts(db: &mut PgConnection) -> Result<[i64; 3], sqlx::Error> {
    let settings = super::settings(db).await?;
    pending(db, &settings).await
}

pub(super) async fn pending(
    db: &mut PgConnection,
    settings: &super::Coverage,
) -> Result<[i64; 3], sqlx::Error> {
    let enabled = ["text", "document", "image", "video"]
        .into_iter()
        .zip(settings.enabled)
        .filter_map(|(kind, active)| active.then_some(kind))
        .collect::<Vec<_>>();
    let zone = std::env::var("TZ")
        .ok()
        .and_then(|s| s.trim().parse::<chrono_tz::Tz>().ok())
        .unwrap_or(chrono_tz::UTC);
    let (catalogue, index, thumbnails): (i64, i64, i64) =
        sqlx::query_as(include_str!("files/counts.sql"))
            .bind(&settings.schedule)
            .bind(zone.name())
            .bind(&enabled)
            .bind(&settings.model)
            .fetch_one(&mut *db)
            .await?;
    let directories = discovery::pending(db).await?;
    Ok([catalogue + directories, index, thumbnails])
}
