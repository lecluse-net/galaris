//! Save a human-authored summary as independent rich text.

use axum::{
    body::to_bytes,
    extract::{Request, rejection::QueryRejection},
};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use serde::{Deserializer, Serialize};

use crate::core::{
    editorial::fragment::{Profile, normalize_fragment},
    params::stored_value,
};

use super::*;
use crate::app::document::data_lifecycle::{
    native_edit::{Payload, normalize_keywords},
    refresh_pending, request_limit, summary_min_chars,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    expected_revision: Option<i32>,
    expected_lock_version: Option<i32>,
    payload: Option<Payload>,
    keywords: Option<Vec<String>>,
    media_type: Option<String>,
    content_type: Option<String>,
    #[serde(default, deserialize_with = "present")]
    valid_from: Option<Option<DateTime<Utc>>>,
    #[serde(default, deserialize_with = "present")]
    valid_until: Option<Option<DateTime<Utc>>>,
    #[serde(default, deserialize_with = "present")]
    temporal: Option<Option<Temporal>>,
}

pub(in crate::app::document) fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    data: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(data).map(Some)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::app::document) struct Temporal {
    year: Option<i32>,
    month: Option<u32>,
    day: Option<u32>,
    weekday: Option<u32>,
    hour: Option<u32>,
    minute: Option<u32>,
}

impl Temporal {
    pub(in crate::app::document) fn valid(&self) -> bool {
        if self.year.is_some_and(|n| !(1..=9999).contains(&n))
            || self.month.is_some_and(|n| !(1..=12).contains(&n))
            || self.day.is_some_and(|n| !(1..=31).contains(&n))
            || self.weekday.is_some_and(|n| !(1..=7).contains(&n))
            || self.hour.is_some_and(|n| n > 23)
            || self.minute.is_some_and(|n| n > 59)
            || (self.year.is_none()
                && [self.month, self.day, self.weekday, self.hour, self.minute]
                    .iter()
                    .all(Option::is_none))
        {
            return false;
        }
        let years = self.year.map_or(2000..=2399, |year| year..=year);
        let months = self.month.map_or(1..=12, |month| month..=month);
        let days = self.day.map_or(1..=7, |day| day..=day);
        years.into_iter().any(|year| {
            months.clone().any(|month| {
                days.clone().any(|day| {
                    NaiveDate::from_ymd_opt(year, month, day).is_some_and(|date| {
                        self.weekday
                            .is_none_or(|n| date.weekday().number_from_monday() == n)
                    })
                })
            })
        })
    }
}

pub(super) async fn edit(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    query: Result<Query<EditQuery>, QueryRejection>,
    request: Request,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, EDIT).await?;
    let Query(query) = query.map_err(|_| invalid("Invalid agent identity"))?;
    let limit = request_limit(&state.pool).await?;
    let bytes = to_bytes(request.into_body(), limit)
        .await
        .map_err(|_| invalid("Document summary request exceeds its byte limit"))?;
    let raw: Value =
        serde_json::from_slice(&bytes).map_err(|_| invalid("Invalid document summary edit"))?;
    drop(bytes);
    if raw.get("payload").is_some()
        && headers
            .get("x-editorial-profile-version")
            .is_none_or(|value| value != "1")
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Editorial HTML profile 1 is required. Reload the application and preserve your draft before retrying.",
        ));
    }
    if ["title", "filename", "metadata", "visibility", "read_only"]
        .iter()
        .any(|field| raw.get(*field).is_some())
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Edit document metadata and sharing through its document.",
        ));
    }
    let mut input: Edit =
        serde_json::from_value(raw).map_err(|_| invalid("Invalid document summary edit"))?;
    if input.expected_revision.is_some_and(|version| version < 1)
        || input.media_type.as_ref().is_some_and(|value| value.chars().count() > 255)
        || input.content_type.as_ref().is_some_and(|value| value.chars().count() > 50)
        || input
            .expected_lock_version
            .is_some_and(|version| version < 1)
        || query.actor_agent_id.is_some_and(|agent| agent < 1)
        || input
            .temporal
            .as_ref()
            .and_then(Option::as_ref)
            .is_some_and(|value| !value.valid())
    {
        return Err(invalid("Invalid document summary edit"));
    }
    if !matches!(input.media_type.as_deref(), None | Some("text/html"))
        || !matches!(input.content_type.as_deref(), None | Some("text"))
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "A document synthesis must use rich text.",
        ));
    }
    let html = if let Some(payload) = input.payload.take() {
        let source = payload.into_source("summary")?;
        let quota = stored_value(&state.pool, "MEMORY_RESOURCE_MAX_BYTES").await?
            .and_then(|value| value.parse().ok()).unwrap_or(100_000_000);
        Some(
            tokio::task::spawn_blocking(move || prepare(source, quota))
                .await
                .map_err(|_| ApiError::internal())??,
        )
    } else {
        None
    };
    input.keywords = input.keywords.take().map(normalize_keywords).transpose()?;
    let agent = query.actor_agent_id;
    let mut tx = lock_summary_write(&state, &actor, &headers, id).await?;
    let changed = input.apply(&mut tx, &actor, id, agent, html).await?;
    finish_summary_write(&state, tx, &actor, id, agent, changed).await
}

impl Edit {
    async fn apply(
        self,
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
        id: Uuid,
        agent: Option<i32>,
        html: Option<String>,
    ) -> Result<Option<i32>, ApiError> {
        let keywords = self.keywords.map(sqlx::types::Json);
        let temporal = self
            .temporal
            .map(|value| value.map(|value| sqlx::types::Json(json!(value))));
        let mut current = load(tx, actor, id, agent, true).await?;
        if !current.can_write {
            return Err(denied());
        }
        if self
            .expected_revision
            .is_some_and(|revision| revision != current.revision)
        {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Document summary changed; reload and retry",
            ));
        }
        require_write_version(
            &current,
            self.expected_lock_version.unwrap_or(current.lock_version),
        )?;

        let summary = if let Some(html) = html {
            let (baseline, mut search) = project_source(tx, &mut current).await?;
            let visible = editorial_text(&html).map_err(invalid)?;
            let minimum = summary_min_chars(tx).await?;
            let pending = visible.is_empty() && baseline.chars().count() > minimum;
            if !html.is_empty() {
                search.push('\n');
                search.push_str(&visible);
            }
            let digest = hex::encode(Sha256::digest(html.as_bytes()));
            Some((html, digest, baseline, search, pending))
        } else {
            None
        };
        let changed = sqlx::query_scalar::<_, i32>(
            "UPDATE public.documents SET
               summary_content=COALESCE($2,summary_content),
               summary_resource_id=CASE WHEN $2='' THEN ''
                 WHEN $2 IS NOT NULL AND summary_content_hash IS DISTINCT FROM $3 THEN $4
                 ELSE summary_resource_id END,
               summary_content_hash=COALESCE($3,summary_content_hash),
               summary_media_type=CASE WHEN $2 IS NULL THEN summary_media_type ELSE 'text/html' END,
               summary_size_bytes=COALESCE(octet_length($2::text),summary_size_bytes),
               summary_generated=CASE WHEN $2 IS NULL THEN summary_generated ELSE false END,
               summary_source_text=COALESCE($5,summary_source_text),
               search_text=COALESCE($6,search_text),
               summary_pending=COALESCE($7,summary_pending),
               keywords=COALESCE($8,keywords),
               valid_from=CASE WHEN $9 THEN $10 ELSE valid_from END,
               valid_until=CASE WHEN $11 THEN $12 ELSE valid_until END,
               temporal=CASE WHEN $13 THEN $14 ELSE temporal END,
               lock_version=lock_version+1,updated_at=clock_timestamp(),updated_by=$15
             WHERE id=$1 AND (
               ($2 IS NOT NULL AND (summary_content IS DISTINCT FROM $2 OR summary_generated
                 OR summary_content_hash IS DISTINCT FROM $3 OR summary_media_type<>'text/html'
                 OR summary_source_text IS DISTINCT FROM $5 OR summary_pending IS DISTINCT FROM $7))
               OR ($8 IS NOT NULL AND keywords IS DISTINCT FROM $8)
               OR ($9 AND valid_from IS DISTINCT FROM $10)
               OR ($11 AND valid_until IS DISTINCT FROM $12)
               OR ($13 AND temporal IS DISTINCT FROM $14)
             ) RETURNING lock_version",
        )
        .bind(id)
        .bind(summary.as_ref().map(|value| value.0.as_str()))
        .bind(summary.as_ref().map(|value| value.1.as_str()))
        .bind(Uuid::new_v4().to_string())
        .bind(summary.as_ref().map(|value| value.2.as_str()))
        .bind(summary.as_ref().map(|value| value.3.as_str()))
        .bind(summary.as_ref().map(|value| value.4))
        .bind(keywords)
        .bind(self.valid_from.is_some())
        .bind(self.valid_from.flatten())
        .bind(self.valid_until.is_some())
        .bind(self.valid_until.flatten())
        .bind(temporal.is_some())
        .bind(temporal.flatten())
        .bind(actor.user.id)
        .fetch_optional(&mut **tx)
        .await?;
        // Reassess generated summaries against the current source and thresholds
        // without replacing the baseline when only metadata changed.
        if changed.is_some() && summary.is_none() {
            let (baseline, mut search) = project_source(tx, &mut current).await?;
            if !current.summary_resource_id.is_empty() {
                let content = current
                    .summary_content
                    .as_deref()
                    .ok_or_else(ApiError::internal)?;
                let visible = editorial_text(content).map_err(invalid)?;
                search.push('\n');
                search.push_str(&visible);
            }
            let pending = refresh_pending(
                tx,
                id,
                current.summary_content.as_deref(),
                &current.summary_media_type,
                baseline,
            ).await?;
            sqlx::query(
                "UPDATE public.documents SET search_text=$2,summary_pending=$3 WHERE id=$1
                   AND (search_text,summary_pending) IS DISTINCT FROM ($2,$3)",
            )
            .bind(id)
            .bind(search)
            .bind(pending)
            .execute(&mut **tx)
            .await?;
        }
        Ok(changed)
    }
}

fn prepare(source: String, quota: usize) -> Result<String, ApiError> {
    if source.len() > quota {
        return Err(invalid("Document summary exceeds its byte limit"));
    }
    let html = normalize_fragment(&source, Profile::RichText)
        .map_err(|_| invalid("Invalid editorial summary fragment"))?;
    if html.len() > quota || html.contains('\0') || !safe_text(&html) {
        return Err(invalid(
            "The document summary contains unsupported text or exceeds its byte limit",
        ));
    }
    Ok(html)
}
