//! Outbound history and approval routes.

use super::*;
mod review;
pub(crate) use review::answer_approval;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .merge(review::routes())
        .route("/api/mail/outbound", get(list))
        .route("/api/mail/outbound/agents", get(agents))
        .route("/api/mail/outbound/{delivery_id}", get(detail))
        .route("/api/mail/approvers", get(approvers))
}

async fn agents(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Value>>, ApiError> {
    let (mut tx, scope) = scoped(&state, &actor, &headers, false).await?;
    let rows = sqlx::query_scalar(
        "SELECT jsonb_build_object('id',agent_id,'label',
            coalesce(nullif(max(agent_label),''),'Agent ' || agent_id))
         FROM (
            SELECT agent_id,agent_label FROM public.mail_outbound_deliveries
            UNION ALL
            SELECT agent_id,agent_label FROM public.mail_inbound_receipts
         ) j
         WHERE agent_id IS NOT NULL AND ($1 OR EXISTS (
             SELECT FROM public.agents a WHERE a.id=j.agent_id AND a.user_id=$2 AND a.deleted_at IS NULL
         ))
         GROUP BY agent_id ORDER BY max(agent_label),agent_id",
    )
    .bind(scope.global)
    .bind(scope.viewer)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

async fn approvers(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<Value>>, ApiError> {
    let mut tx = state.pool.begin().await?;
    if !authorize::lock_any(
        &mut tx,
        actor.user.id,
        actor.role_id,
        &["CONNECTION_ACCESS", "SERVICE_EDIT", "CONNECTION_EDIT"],
    )
    .await?
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            localized(&headers, ["Access denied", "Accès refusé", "访问被拒绝"]),
        ));
    }
    let rows = sqlx::query_scalar(
        "SELECT jsonb_build_object('id',id,'email',email,'label',coalesce(nullif(display_name,''),email))
         FROM public.users WHERE is_active ORDER BY display_name,email LIMIT 500",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(filters) = query.map_err(|_| invalid(&headers))?;
    let pending = match filters.scope.as_deref().unwrap_or("history") {
        "pending" => Some(true),
        "history" => Some(false),
        "all" => None,
        _ => return Err(invalid(&headers)),
    };
    let (mut tx, scope) = filtered(&state, &actor, &headers, &filters, false).await?;
    let page = deliveries(&mut tx, &scope, &filters, pending, None).await?;
    tx.commit().await?;
    Ok(Json(page))
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(identifier): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id = Uuid::parse_str(&identifier).map_err(|_| invalid(&headers))?;
    let (mut tx, scope) = scoped(&state, &actor, &headers, false).await?;
    let mut page = deliveries(&mut tx, &scope, &Filters::default(), None, Some(id)).await?;
    tx.commit().await?;
    let item = page["items"]
        .as_array_mut()
        .and_then(Vec::pop)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                localized(
                    &headers,
                    [
                        "Mail delivery not found",
                        "Envoi introuvable",
                        "找不到邮件投递记录",
                    ],
                ),
            )
        })?;
    Ok(Json(item))
}

async fn deliveries(
    db: &mut PgConnection,
    scope: &Scope,
    filters: &Filters,
    pending: Option<bool>,
    id: Option<Uuid>,
) -> Result<Value, sqlx::Error> {
    let term = filters.search.trim();
    sqlx::query_scalar(include_str!("outbound.sql"))
        .bind(scope.global)
        .bind(scope.viewer)
        .bind(filters.agent_id)
        .bind((!term.is_empty()).then(|| format!("%{term}%")))
        .bind(id)
        .bind(pending)
        .bind(filters.offset)
        .bind(filters.limit)
        .fetch_one(db)
        .await
}
