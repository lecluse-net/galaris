//! Metadata-only browse of the native Document library.

use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use caseless::Caseless;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::types::Json as DbJson;
use uuid::Uuid;

use crate::core::{
    http::{ApiError, AppState, localized},
    user::Actor,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/api/documents/library", post(browse))
}

#[derive(Clone, Copy, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Classification {
    #[default]
    All,
    Classified,
    Unclassified,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Placement {
    #[default]
    All,
    Classified,
    Unclassified,
    Root,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum OwnerKind {
    User,
    Agent,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Sort {
    Position,
    #[default]
    Title,
    CreatedAt,
    UpdatedAt,
    DocumentFormat,
}

impl Sort {
    fn ordering(self, descending: bool) -> String {
        let column = match self {
            Self::Position => "position",
            Self::Title => "folded_title",
            Self::CreatedAt => "created_at",
            Self::UpdatedAt => "effective_update",
            Self::DocumentFormat => "document_format",
        };
        let direction = if descending { "DESC" } else { "ASC" };
        format!("f.{column} {direction}, f.folded_title, f.id")
    }
}

#[derive(Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Filters {
    query: String,
    keyword: Option<String>,
    document_ids: Option<Vec<Uuid>>,
    topic_id: Option<Uuid>,
    topic_classification: Classification,
    agent_classification: Classification,
    without_keywords: bool,
    document_format: Option<String>,
    limit: i64,
    offset: i64,
    tag_id: Option<Uuid>,
    parent_document_id: Option<Uuid>,
    include_descendants: bool,
    include_owners: bool,
    include_keywords: bool,
    include_tree_ranges: bool,
    tree_range_size: Option<i64>,
    classification: Placement,
    owner_kind: Option<OwnerKind>,
    owner: Option<i32>,
    created_from: Option<DateTime<Utc>>,
    created_until: Option<DateTime<Utc>>,
    updated_from: Option<DateTime<Utc>>,
    updated_until: Option<DateTime<Utc>>,
    #[serde(skip_serializing)]
    sort_by: Sort,
    #[serde(skip_serializing)]
    sort_desc: bool,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            query: String::new(),
            keyword: None,
            document_ids: None,
            topic_id: None,
            topic_classification: Classification::All,
            agent_classification: Classification::All,
            without_keywords: false,
            document_format: None,
            limit: 50,
            offset: 0,
            tag_id: None,
            parent_document_id: None,
            include_descendants: true,
            include_owners: false,
            include_keywords: true,
            include_tree_ranges: false,
            tree_range_size: None,
            classification: Placement::All,
            owner_kind: None,
            owner: None,
            created_from: None,
            created_until: None,
            updated_from: None,
            updated_until: None,
            sort_by: Sort::Title,
            sort_desc: false,
        }
    }
}

impl Filters {
    fn validate(&mut self, headers: &HeaderMap) -> Result<(), ApiError> {
        let bad_dates = self
            .created_from
            .zip(self.created_until)
            .is_some_and(|(lo, hi)| lo >= hi)
            || self
                .updated_from
                .zip(self.updated_until)
                .is_some_and(|(lo, hi)| lo >= hi);
        if !(1..=500).contains(&self.limit)
            || self.offset < 0
            || self.tree_range_size.is_some_and(|size| size < 100)
            || self
                .document_ids
                .as_ref()
                .is_some_and(|ids| ids.len() > 500)
            || self.query.chars().count() > 4_000
            || self.query.contains('\0')
            || self
                .keyword
                .as_ref()
                .is_some_and(|word| word.chars().count() > 100 || word.contains('\0'))
            || self
                .document_format
                .as_ref()
                .is_some_and(|format| format.contains('\0'))
            || self
                .owner
                .is_some_and(|owner| owner < 1 || self.owner_kind.is_none())
            || (self.tag_id.is_some() && self.parent_document_id.is_some())
            || bad_dates
        {
            return Err(invalid(headers));
        }
        self.query = self.query.trim().to_owned();
        self.keyword = self
            .keyword
            .take()
            .map(|word| word.trim().into())
            .filter(|word: &String| !word.is_empty());
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
struct Owner {
    kind: String,
    id: i32,
    label: String,
    subtitle: String,
    avatar_url: Option<String>,
    has_avatar: bool,
    is_current_user: bool,
}

#[derive(sqlx::FromRow)]
struct Projection {
    branch_allowed: bool,
    entries: DbJson<Vec<Value>>,
    keywords: Vec<String>,
    owners: DbJson<Vec<Owner>>,
    tree_ranges: DbJson<Vec<Value>>,
    total: i64,
}

#[derive(Serialize)]
struct Page {
    query: String,
    entries: Vec<Value>,
    keywords: Vec<String>,
    owners: Vec<Owner>,
    tree_ranges: Vec<Value>,
    total: i64,
    has_more: bool,
}

async fn browse(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Filters>, JsonRejection>,
) -> Result<Json<Page>, ApiError> {
    let (mut tx, reader) = super::agent_library::read_scope(&state, &actor, &headers).await?;
    let Json(mut filters) = body.map_err(|_| invalid(&headers))?;
    filters.validate(&headers)?;
    // Closed sort enums and existing SQL fragments form the query. Every
    // request-supplied value is bound in the typed filter record.
    let sql = include_str!("library.sql")
        .replace(
            "/* catalogue rights */",
            &super::live_acl::catalogue_rights(),
        )
        .replace(
            "/* page actor ACL */",
            &super::live_acl::candidate_rights_subquery(),
        )
        .replace("/* public fields */", include_str!("public-fields.sql"))
        .replace(
            "/* ordering */",
            &filters.sort_by.ordering(filters.sort_desc),
        );
    let mut result: Projection = sqlx::query_as(&sql)
        .bind(Utc::now())
        .bind(actor.user.id)
        .bind(None::<i32>)
        .bind(false)
        .bind(reader.global)
        .bind(true)
        .bind(DbJson(&filters))
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    if !result.branch_allowed {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                &headers,
                [
                    "Document or folder not found.",
                    "Document ou dossier introuvable.",
                    "未找到文档或文件夹。",
                ],
            ),
        ));
    }
    let fold = |word: &str| word.chars().default_case_fold().collect::<String>();
    result
        .keywords
        .sort_by_cached_key(|word| (fold(word), word.clone()));
    result
        .owners
        .0
        .sort_by_cached_key(|owner| (fold(&owner.label), owner.kind.clone(), owner.id));
    for entry in &mut result.entries.0 {
        super::source::normalize_dates(&mut entry["item"])?;
    }
    let has_more = filters.offset.saturating_add(result.entries.0.len() as i64) < result.total;
    Ok(Json(Page {
        query: filters.query,
        entries: result.entries.0,
        keywords: result.keywords,
        owners: result.owners.0,
        tree_ranges: result.tree_ranges.0,
        total: result.total,
        has_more,
    }))
}

fn invalid(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid document library filters.",
                "Filtres de bibliothèque documentaire invalides.",
                "文档库的筛选条件无效。",
            ],
        ),
    )
}

#[cfg(test)]
mod tests;
