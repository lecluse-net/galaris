//! One hit per visible anchor. Receipt checks keep the original lookahead
//! instant but always reapply current validity, ownership and source checks.
use super::{calendar_match, request::timezone_name, selection_with_catalogue};
use crate::{
    app::{file_share, harness::contracts::InferenceError, messenger},
    core::params::{self, crypto::Encryption},
};
use chrono::{DateTime, Datelike, TimeDelta, Utc};
use chrono_tz::Tz;
use futures_util::TryStreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(sqlx::FromRow)]
struct Item {
    id: Uuid,
    temporal: Value,
    item: Value,
    excerpt: String,
    refs: Vec<String>,
    conflicts: Vec<Value>,
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Page {
    limit: Option<usize>,
    offset: Option<usize>,
}

pub(crate) fn schema() -> Value {
    json!({"type":"object","properties":{
        "limit":{"type":"integer","minimum":1,"default":50},
        "offset":{"type":"integer","minimum":0,"default":0}
    },"additionalProperties":false})
}

const SETTING: &str = "MEMORY_TEMPORAL_LOOKAHEAD_HOURS";
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

/// Authorize the anchors and every disclosed conflict in one snapshot.
/// Later changes to recurrence, lookahead and page order are immaterial.
pub(crate) async fn authorize_observation(
    db: &mut PgConnection,
    key: &Encryption,
    agent: i32,
    contact: Option<Uuid>,
    receipt: &Value,
) -> Result<(), InferenceError> {
    let denied = InferenceError::Forbidden;
    let page: Value = serde_json::from_str(receipt.as_str().ok_or(denied)?).map_err(|_| denied)?;
    let mut ids = std::collections::BTreeSet::new();
    for hit in page["items"].as_array().ok_or(denied)? {
        ids.insert(Uuid::parse_str(hit["item"]["id"].as_str().ok_or(denied)?).map_err(|_| denied)?);
        for conflict in hit["conflicts"].as_array().ok_or(denied)? {
            let path = conflict["uri"].as_str().and_then(|v| v.strip_prefix("memory://")).ok_or(denied)?;
            ids.insert(Uuid::parse_str(path).map_err(|_| denied)?);
        }
    }
    if ids.is_empty() {
        return Ok(());
    }
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        let (scope, _) = include_str!("upcoming.sql").split_once("SELECT p.id,p.temporal,")
            .expect("upcoming admission");
        selection_with_catalogue(
            &format!("{scope}SELECT DISTINCT id FROM admitted OFFSET $3 LIMIT $4"),
            file_share::journal_entries_sql(),
        )
    });
    let accounts = messenger::archived_accounts(db, agent, Some(key), &[]).await.map_err(storage)?;
    sqlx::query("SET LOCAL jit = off").execute(&mut *db).await.map_err(storage)?;
    let visible: Vec<Uuid> = sqlx::query_scalar(SQL.as_str())
        .bind(agent)
        .bind(json!({"now":Utc::now(),"contact_context":contact,"strict_contact":false,"kinds":[],
            "personal_subject":false,"archive_accounts":accounts,"graph_ids":ids,
            "exclude_temporal":false,"exclude_topic":true,"exclude_agent":true,"exclude_managed":false}))
        .bind(0_i64).bind(ids.len() as i64)
        .bind(false).bind(None::<&[Uuid]>).bind(json!([])).bind(json!([]))
        .fetch_all(db).await.map_err(storage)?;
    (visible.len() == ids.len()).then_some(()).ok_or(denied)
}

pub(crate) async fn call(
    db: &mut PgConnection,
    key: &Encryption,
    agent: i32,
    contact: Option<Uuid>,
    args: Value,
    receipt: Option<&Value>,
) -> Result<Value, InferenceError> {
    let page: Page = serde_json::from_value(args)
        .map_err(|_| InferenceError::InvalidRequest("Invalid Memory page"))?;
    let limit = page.limit.unwrap_or(50);
    let offset = page.offset.unwrap_or(0);
    if limit == 0 {
        return Ok(Value::String(
            json!({"error":"Use a positive limit."}).to_string(),
        ));
    }
    let now = Utc::now();
    let start = match receipt {
        None => now,
        Some(value) => value
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .and_then(|v| v["calculated_at"].as_str()?.parse::<DateTime<Utc>>().ok())
            .filter(|t| *t <= now)
            .ok_or(InferenceError::Forbidden)?,
    };
    let defaults = params::stored_value_in(&mut *db, SETTING)
        .await
        .map_err(storage)?;
    let hours = params::normalized_runtime_value(SETTING, defaults.as_deref())
        .and_then(|v| v.parse::<i64>().ok())
        .ok_or(InferenceError::Storage)?;
    let end = start
        .checked_add_signed(TimeDelta::hours(hours))
        .ok_or(InferenceError::Forbidden)?;
    let zone = timezone_name().parse::<Tz>().unwrap_or(chrono_tz::UTC);
    let sql = selection_with_catalogue(
        include_str!("upcoming.sql"),
        file_share::journal_entries_sql(),
    );
    let accounts = messenger::archived_accounts(db, agent, Some(key), &[])
        .await
        .map_err(storage)?;
    sqlx::query("SET LOCAL jit = off")
        .execute(&mut *db)
        .await
        .map_err(storage)?;
    let mut rows = sqlx::query_as::<_, Item>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(agent)
        .bind(json!({"now":now,"contact_context":contact,"strict_contact":false,"kinds":[],"personal_subject":false,
          "archive_accounts":accounts,"exclude_temporal":false,"exclude_topic":true,
          "exclude_agent":true,"exclude_managed":false}))
        .bind(start.with_timezone(&zone).year())
        .bind(end.with_timezone(&zone).year())
        .bind(false)
        .bind(None::<&[Uuid]>)
        .bind(json!([]))
        .bind(json!([]))
        .fetch(db);
    let mut selected = BTreeMap::new();
    let page_end = offset.saturating_add(limit);
    while let Some(row) = rows.try_next().await.map_err(storage)? {
        if let Some(at) = calendar_match::next_match(&row.temporal, start, end, zone) {
            selected.insert((at, row.id), row);
            if selected.len() > page_end.saturating_add(1) {
                selected.pop_last();
            }
        }
    }
    let more = selected.len() > page_end;
    let items = selected
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|((at, _), row)| {
            let mut excerpt = row.excerpt;
            if excerpt.chars().count() > 800 {
                excerpt = format!(
                    "{}…",
                    excerpt.chars().take(799).collect::<String>().trim_end()
                );
            }
            json!({"item":row.item,"temporal_match_at":at,"excerpt":excerpt,
           "score":1.0,"semantic_similarity":null,"passages":[],"structural_path":[],
           "retrieval_sources":[],"source_refs":row.refs,"conflicts":row.conflicts})
        })
        .collect::<Vec<_>>();
    Ok(Value::String(json!({"items":items,"has_more":more,"next_offset":more.then_some(page_end),"calculated_at":start}).to_string()))
}
