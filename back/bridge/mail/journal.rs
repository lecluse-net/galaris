//! Human access to existing Mail receipts. Reads never advance admission.

use std::collections::{BTreeMap, BTreeSet};

use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, PgConnection, Postgres, Transaction, types::Json as SqlJson};
use uuid::Uuid;

use crate::{
    app::{
        agent::dialogue,
        connection::runtime::has_active_mail_account_for_owner,
        messenger::inbound_work::{InboundRoom, live_work_for_inbound_rooms},
        services::authorization_views::{AuthorizationReview, authorization_reviews},
    },
    core::{
        authorize,
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};

const ACCESS: &[&str] = &["MAIL_ACCESS", "MAIL_EDIT"];
const GLOBAL: &str = "AGENT_MANAGE_ALL";
const WORK: &[&str] = &["WORK_ACCESS", "WORK_EDIT"];
const COLUMNS: &str =
    " r.id,r.connection_id,r.agent_id,r.agent_label,r.sender_address,r.subject,r.message_ref,
    COALESCE(r.summary->'to_addresses','[]'::jsonb) AS to_addresses,r.known_contact,r.status,
    r.authorization_id,r.created_at,r.authorized_at,r.admitted_at,r.read_at,r.error,
    (SELECT w.id FROM work w JOIN agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
     WHERE w.id=r.work_id AND w.agent_id=r.agent_id AND w.deleted_at IS NULL) AS direct_work ";
const SCOPE: &str = "FROM public.mail_inbound_receipts r WHERE ($1 OR EXISTS (
    SELECT FROM public.agents a WHERE a.id=r.agent_id AND a.user_id=$2 AND a.deleted_at IS NULL))";
const FILTERS: &str = "AND ($3::int IS NULL OR r.agent_id=$3) AND ($4::text IS NULL OR (
    r.sender_address ILIKE $4 OR r.subject ILIKE $4 OR r.agent_label ILIKE $4))";

mod operations;
mod outbound;
#[cfg(test)]
#[path = "tests/journal/mod.rs"]
mod tests;
pub(crate) use outbound::answer_approval;

pub(crate) fn journal_status() -> axum::routing::MethodRouter<AppState> {
    get(status)
}

pub(crate) fn operations_list() -> axum::routing::MethodRouter<AppState> {
    get(operations::list)
}

pub(crate) fn inbound_list() -> axum::routing::MethodRouter<AppState> {
    get(list)
}

pub(crate) fn inbound_detail() -> axum::routing::MethodRouter<AppState> {
    get(detail)
}

#[derive(Deserialize)]
#[serde(default)]
struct Filters {
    scope: Option<String>,
    agent_id: Option<i32>,
    search: String,
    offset: i64,
    limit: i64,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            scope: None,
            agent_id: None,
            search: String::new(),
            offset: 0,
            limit: 50,
        }
    }
}

impl Filters {
    fn pattern(&self) -> Option<String> {
        (!self.search.is_empty()).then(|| {
            let term = self
                .search
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            format!("%{term}%")
        })
    }
}

#[derive(FromRow, Serialize)]
struct Receipt {
    id: Uuid,
    #[serde(skip)]
    direct_work: Option<Uuid>,
    connection_id: Option<i32>,
    agent_id: Option<i32>,
    agent_label: String,
    sender_address: String,
    subject: String,
    message_ref: String,
    to_addresses: SqlJson<Vec<String>>,
    known_contact: bool,
    status: String,
    authorization_id: Option<Uuid>,
    created_at: DateTime<Utc>,
    authorized_at: Option<DateTime<Utc>>,
    admitted_at: Option<DateTime<Utc>>,
    read_at: Option<DateTime<Utc>>,
    error: Option<String>,
}

#[derive(Serialize)]
struct Item {
    #[serde(flatten)]
    receipt: Receipt,
    authorization_status: Option<String>,
    can_review: bool,
    work_uri: Option<String>,
}

#[derive(Serialize)]
struct Page {
    items: Vec<Item>,
    total: i64,
    offset: i64,
    limit: i64,
}

#[derive(Serialize)]
struct MailStatus {
    enabled: bool,
}

#[derive(FromRow)]
struct StoredDetail {
    #[sqlx(flatten)]
    receipt: Receipt,
    content: Option<SqlJson<Value>>,
}

#[derive(Serialize)]
struct Detail {
    #[serde(flatten)]
    item: Item,
    content: Option<SqlJson<Value>>,
}

fn invalid(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid Mail journal query",
                "Requête de journal mail invalide",
                "邮件日志查询无效",
            ],
        ),
    )
}

fn missing(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "Mail receipt not found",
                "Courrier reçu introuvable",
                "找不到邮件接收记录",
            ],
        ),
    )
}

struct Scope {
    global: bool,
    viewer: i32,
    include_work: bool,
}

impl Scope {
    /// An operations lookup needs the receipt's exact identity, never its body.
    async fn receipt(
        &self,
        db: &mut PgConnection,
        id: Uuid,
        with_content: bool,
    ) -> Result<Option<StoredDetail>, sqlx::Error> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS},CASE WHEN $4 THEN r.content END AS content {SCOPE} AND r.id=$3"
        )))
        .bind(self.global)
        .bind(self.viewer)
        .bind(id)
        .bind(with_content)
        .fetch_optional(db)
        .await
    }
}

async fn scoped<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    project_work: bool,
) -> Result<(Transaction<'a, Postgres>, Scope), ApiError> {
    let mut tx = state.pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await?;
    let mut codes = ACCESS.to_vec();
    codes.push(GLOBAL);
    if project_work {
        codes.extend_from_slice(WORK);
    }
    let grants = authorize::lock_granted_codes_in(&mut tx, actor.user.id, actor.role_id, &codes)
        .await?;
    if !ACCESS.iter().any(|code| grants.contains(*code)) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(
                headers,
                [
                    "Mail access required",
                    "Accès à la messagerie requis",
                    "需要邮件访问权限",
                ],
            ),
        ));
    }
    let global = grants.contains(GLOBAL);
    let include_work = project_work && WORK.iter().any(|code| grants.contains(*code));
    Ok((
        tx,
        Scope {
            global,
            include_work,
            viewer: actor.user.id,
        },
    ))
}

async fn status(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<MailStatus>, ApiError> {
    let (mut tx, scope) = scoped(&state, &actor, &headers, false).await?;
    let enabled = has_active_mail_account_for_owner(
        &mut tx,
        (!scope.global).then_some(scope.viewer),
        scope.viewer,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(MailStatus { enabled }))
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Page>, ApiError> {
    let Query(filters) = query.map_err(|_| invalid(&headers))?;
    let (tx, scope) = filtered(&state, &actor, &headers, &filters, true).await?;
    list_inbound(tx, scope, filters).await
}

async fn filtered<'a>(
    state: &'a AppState,
    actor: &Actor,
    headers: &HeaderMap,
    filters: &Filters,
    project_work: bool,
) -> Result<(Transaction<'a, Postgres>, Scope), ApiError> {
    if filters.agent_id.is_some_and(|id| id <= 0)
        || filters.offset < 0
        || filters.limit < 1
    {
        return Err(invalid(headers));
    }
    let (mut tx, scope) = scoped(state, actor, headers, project_work).await?;
    if let Some(agent) = filters.agent_id
        && !scope.global
        && !dialogue::lock_human_dialogue_for_role(&mut tx, agent, scope.viewer, actor.role_id)
            .await?
    {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                ["Agent not found", "Agent introuvable", "找不到智能体"],
            ),
        ));
    }
    Ok((tx, scope))
}

async fn list_inbound(
    mut tx: Transaction<'_, Postgres>,
    scope: Scope,
    filters: Filters,
) -> Result<Json<Page>, ApiError> {
    // Both the page and its count share one database snapshot. Dialogue can
    // allow targeting an agent in a filter, but never expands receipt scope.
    let pattern = filters.pattern();
    let receipts: Vec<Receipt> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} {SCOPE} {FILTERS} ORDER BY r.created_at DESC,r.id DESC OFFSET $5 LIMIT $6",
    )))
    .bind(scope.global).bind(scope.viewer).bind(filters.agent_id).bind(&pattern)
    .bind(filters.offset).bind(filters.limit).fetch_all(&mut *tx).await?;
    // A short populated page proves the total. An empty page beyond the
    // first may be past the end, so its offset is not a valid count.
    let count = receipts.len() as i64;
    let total = if count < filters.limit && (count > 0 || filters.offset == 0) {
        filters.offset + count
    } else {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) {SCOPE} {FILTERS}")))
            .bind(scope.global)
            .bind(scope.viewer)
            .bind(filters.agent_id)
            .bind(&pattern)
            .fetch_one(&mut *tx)
            .await?
    };
    let items = items_for(&mut tx, &scope, receipts).await?;
    tx.commit().await?;
    Ok(Json(Page {
        items,
        total,
        offset: filters.offset,
        limit: filters.limit,
    }))
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(identifier): Path<String>,
) -> Result<Json<Detail>, ApiError> {
    let id = Uuid::parse_str(&identifier).map_err(|_| invalid(&headers))?;
    let (mut tx, scope) = scoped(&state, &actor, &headers, true).await?;
    let stored = scope.receipt(&mut tx, id, true).await?.ok_or_else(|| missing(&headers))?;
    let item = items_for(&mut tx, &scope, vec![stored.receipt])
        .await?
        .pop()
        .ok_or_else(ApiError::internal)?;
    tx.commit().await?;
    Ok(Json(Detail {
        item,
        content: stored.content,
    }))
}

async fn items_for(
    db: &mut PgConnection,
    scope: &Scope,
    receipts: Vec<Receipt>,
) -> Result<Vec<Item>, sqlx::Error> {
    let ids = receipts
        .iter()
        .filter_map(|row| row.authorization_id)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let reviews = authorization_reviews(db, &ids).await?;
    let mut links = vec![None; receipts.len()];
    if scope.include_work {
        let mut indexes = Vec::new();
        let mut rooms = Vec::new();
        for (index, row) in receipts.iter().enumerate() {
            if row.direct_work.is_some() {
                links[index] = row.direct_work;
                continue;
            }
            if let (Some(connection_id), Some(agent_id)) = (row.connection_id, row.agent_id) {
                indexes.push(index);
                rooms.push(InboundRoom {
                    connection_id,
                    room: &row.message_ref,
                    agent_id,
                });
            }
        }
        let found = live_work_for_inbound_rooms(db, "mail", &rooms).await?;
        for (index, link) in indexes.into_iter().zip(found) {
            links[index] = link;
        }
    }
    Ok(receipts
        .into_iter()
        .zip(links)
        .map(|(row, link)| item(row, link, &reviews, scope.viewer))
        .collect())
}

fn item(
    mut receipt: Receipt,
    work: Option<Uuid>,
    reviews: &BTreeMap<Uuid, AuthorizationReview>,
    viewer: i32,
) -> Item {
    let review = receipt
        .authorization_id
        .and_then(|id| reviews.get(&id))
        .filter(|review| {
            Some(review.agent_id) == receipt.agent_id
                && review.connection_id == receipt.connection_id
        });
    if receipt.status == "pending_approval"
        && review.is_some_and(|review| {
            matches!(
                review.status.as_str(),
                "denied" | "expired" | "invalidated" | "failed"
            )
        })
    {
        receipt.status = "rejected".into();
    }
    Item {
        receipt,
        authorization_status: review.map(|review| review.status.clone()),
        can_review: review
            .is_some_and(|review| review.status == "pending" && review.approver_user_id == viewer),
        work_uri: work.map(|work| format!("galaris://work/{work}")),
    }
}

pub(crate) use outbound::{outbound_list, outbound_agents, outbound_detail, approval_users};

pub(crate) use outbound::{approve_delivery, reject_delivery};
