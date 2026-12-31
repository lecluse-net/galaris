//! Authorize the Data document and each referring domain independently.
//! Counts and pages observe the same live policy snapshot.
use super::*;
use crate::app::{inference, process};
use serde::Deserialize;

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    #[default]
    Documents,
    Processes,
    Agents,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Filters {
    kind: Kind,
    page: Option<i64>,
    page_size: Option<i64>,
}

pub(crate) async fn list(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: Uuid,
    filters: Filters,
) -> Result<Value, ApiError> {
    let size = filters.page_size.unwrap_or(50);
    let offset = checked_page(filters.page.unwrap_or(1), size)
        .map_err(|_| invalid("Invalid Dataset usage filter"))?;
    let mut tx = transaction(state, actor, headers, false).await?;
    let user = actor.user.id;
    let privileges: &[&str] = match filters.kind {
        Kind::Documents => &["MEMORY_ACCESS", "MEMORY_EDIT", "MEMORY_ADMIN"],
        Kind::Processes => &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"],
        Kind::Agents => &["AGENT_ACCESS"],
    };
    let mut codes = privileges.to_vec();
    codes.push("AGENT_MANAGE_ALL");
    let grants = authorize::granted_codes_in(&mut *tx, actor, &codes).await?;
    let global = grants.contains("AGENT_MANAGE_ALL");
    let uris: Vec<String> = sqlx::query_scalar(concat!(
        include_str!("../access.sql"),
        "SELECT ARRAY['data://' || a.id] || ARRAY(
             SELECT 'document://' || legacy_document_id
             FROM public.dataset_aliases WHERE dataset_id=a.id)
         FROM access a JOIN public.documents d ON d.id=a.id
         WHERE a.allowed AND a.document_format='data' AND d.content IS NOT NULL"
    ))
    .bind(id)
    .bind(user)
    .bind(None::<i32>)
    .bind(false)
    .bind(global)
    .bind(true)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(unavailable)?;

    let (total, items): (i64, Value) = if privileges.iter().any(|code| grants.contains(*code)) {
        match filters.kind {
            Kind::Documents => {
                let sql = include_str!("usage.sql").replace(
                    "/* access */",
                    &super::super::live_acl::candidate_subquery(),
                );
                sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(&uris)
                    .bind(user)
                    .bind(None::<i32>)
                    .bind(false)
                    .bind(global)
                    .bind(true)
                    .bind(size)
                    .bind(offset)
                    .fetch_one(&mut *tx)
                    .await?
            }
            Kind::Processes => {
                let admin = grants.contains("PROCESS_ADMIN");
                let runs = admin || grants.contains("PROCESS_READ");
                process::data_usages(&mut tx, &uris, user, global, admin, runs, size, offset)
                    .await?
            }
            Kind::Agents => inference::agent_data_usages(&mut tx, &uris, user, global, size, offset).await?,
        }
    } else {
        (0, json!([]))
    };
    tx.commit().await?;
    Ok(json!({"items":items, "total":total, "kind":filters.kind}))
}
