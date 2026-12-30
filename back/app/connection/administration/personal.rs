//! Personal accounts never inherit agent-management authority.
use super::*;

const ALL: &[&str] = &["CONNECTION_MANAGE_ALL"];
const TEAM: &[&str] = &["CONNECTION_MANAGE_TEAM"];

// Both the user selector and the management table use this scope. Personal
// workspaces never opt into it, even for an administrator.
const COMMON_TEAM: &str = "SELECT 1 FROM team_users mine
    JOIN agent_groups team ON team.id=mine.team_id AND team.deleted_at IS NULL
    JOIN team_users member ON member.team_id=team.id
    WHERE mine.user_id=$1 AND member.user_id=u.id";

async fn scope(
    db: &mut PgConnection,
    actor: &Actor,
    headers: &HeaderMap,
    managed: bool,
) -> Result<(bool, bool), ApiError> {
    let grants = authorize::granted_codes_in(db, actor, &[READ, ALL, TEAM].concat()).await?;
    if !READ.iter().any(|code| grants.contains(*code)) {
        return Err(denied(headers));
    }
    if !managed || !EDIT.iter().any(|code| grants.contains(*code)) {
        return Ok((false, false));
    }
    let all = ALL.iter().any(|code| grants.contains(*code));
    let team = !all && TEAM.iter().any(|code| grants.contains(*code));
    Ok((all, team))
}

// begin_write has already locked CONNECTION_EDIT. Keep the extra grant and
// both memberships stable until the account mutation commits.
pub(super) async fn lock_owner(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    user: i32,
) -> Result<bool, ApiError> {
    if user == actor.user.id {
        return Ok(true);
    }
    let grants = authorize::lock_granted_codes_in(
        tx, actor.user.id, actor.role_id, &[ALL, TEAM].concat(),
    )
    .await?;
    let all = ALL.iter().any(|code| grants.contains(*code));
    if !all && !TEAM.iter().any(|code| grants.contains(*code)) {
        return Ok(false);
    }
    Ok(sqlx::query_scalar::<_, i32>(sqlx::AssertSqlSafe(format!(
        "SELECT u.id FROM users u WHERE u.id=$2 AND ($3 OR EXISTS (
            {COMMON_TEAM} FOR SHARE OF mine,team,member)) FOR SHARE OF u"
    )))
    .bind(actor.user.id)
    .bind(user)
    .bind(all)
    .fetch_optional(&mut **tx)
    .await?
    .is_some())
}

pub(super) async fn users(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let page = page.checked()?;
    let mut tx = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?;
    let (all, team) = scope(&mut tx, &actor, &headers, true).await?;
    let rows = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(format!(
        "SELECT jsonb_build_object('id',u.id,'label',coalesce(nullif(u.display_name,''),u.email))
         FROM users u WHERE u.id=$1 OR $2 OR ($3 AND EXISTS ({COMMON_TEAM}))
         ORDER BY u.id OFFSET $4 LIMIT $5"
    )))
    .bind(actor.user.id)
    .bind(all)
    .bind(team)
    .bind(page.skip)
    .bind(page.limit)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(rows))
}

pub(super) async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let managed = query_flag(page.managed.as_deref())?.unwrap_or(false);
    let page = page.checked()?;
    if page.agent_id.is_some() {
        return Err(invalid("Personal accounts have no agent"));
    }
    let mut tx = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?;
    let (all, team) = scope(&mut tx, &actor, &headers, managed).await?;
    let rows = sqlx::query_as::<_, (i32, i32, bool, String, String, i32)>(sqlx::AssertSqlSafe(format!(
        "SELECT c.id,c.service_id,c.active,s.code,s.label,u.id
         FROM connections c JOIN services s ON s.id=c.service_id JOIN users u ON u.id=c.user_id
         WHERE (u.id=$1 OR $2 OR ($3 AND EXISTS ({COMMON_TEAM})))
           AND ($4::bigint IS NULL OR c.service_id=$4)
           AND (NOT $5 OR c.active) ORDER BY c.id OFFSET $6 LIMIT $7"
    )))
    .bind(actor.user.id)
    .bind(all)
    .bind(team)
    .bind(page.service_id)
    .bind(page.active_only)
    .bind(page.skip)
    .bind(page.limit)
    .fetch_all(&mut *tx)
    .await?;
    let mut params = read::projected_parameters(
        &mut tx,
        rows.iter().map(|r| r.0).collect(),
        rows.iter().map(|r| r.1).collect(),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(
        rows.into_iter()
            .map(|(id, service, active, code, label, user)| {
                let local = params.remove(&id).unwrap_or_default();
                json!({"id":id,"user_id":user,"service_id":service,"active":active,
               "service_code":code,"service_label":label,"params":local.values,
               "configured_params":local.configured})
            })
            .collect(),
    ))
}

pub(super) async fn create(
    mut tx: Transaction<'_, Postgres>,
    state: &AppState,
    body: Create,
    user: i32,
    cfg: services::ConnectionConfiguration,
    headers: &HeaderMap,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    editable(&cfg, None, headers)?;
    let id = Owner::User(user)
        .create(&mut tx, body.service_id, body.active, &cfg)
        .await?;
    if let Some(params) = body.params {
        store_params(&mut tx, state, id, &cfg, params, false).await?;
    }
    Invalidation::listeners(&["connections", "connection_params"]).commit(tx).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"id":id,"service_id":body.service_id,
        "user_id":user,"active":body.active})),
    ))
}

async fn lock(
    tx: &mut Transaction<'_, Postgres>,
    id: i32,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(services::ConnectionConfiguration, i32, bool), ApiError> {
    let (service, user): (i32, i32) =
        sqlx::query_as("SELECT service_id,user_id FROM connections WHERE id=$1 AND user_id IS NOT NULL")
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| missing(headers))?;
    if !lock_owner(tx, actor, user).await? {
        return Err(missing(headers));
    }
    let cfg = lock_configuration(tx, service, headers).await?;
    let active = management_write::lock_personal(tx, id, user, service, headers).await?;
    editable(&cfg, None, headers)?;
    Ok((cfg, user, active))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Changes {
    active: Option<bool>,
    params: Option<LocalParams>,
}

pub(super) async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(body): Json<Changes>,
) -> Result<StatusCode, ApiError> {
    let (mut tx, _) = begin_write(&state, &actor, &headers).await?;
    let (cfg, _, active) = lock(&mut tx, id, &actor, &headers).await?;
    let saved = if let Some(params) = body.params {
        store_params(&mut tx, &state, id, &cfg, params, false).await?
    } else {
        StoredParams::default()
    };
    let changed = management_write::update_personal(&mut tx, id, active, body.active, saved.changed).await?;
    commit_parameters(tx, &state, changed, saved.written).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let (mut tx, _) = begin_write(&state, &actor, &headers).await?;
    let (_, user, _) = lock(&mut tx, id, &actor, &headers).await?;
    Owner::User(user).remove(&mut tx, id).await?;
    Invalidation::listeners(&["connections", "connection_params"]).commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}
