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
    if !authorize::check_any_in(&mut *db, actor, READ).await? {
        return Err(denied(headers));
    }
    if !managed || !authorize::check_any_in(&mut *db, actor, EDIT).await? {
        return Ok((false, false));
    }
    let all = authorize::check_any_in(&mut *db, actor, ALL).await?;
    let team = !all && authorize::check_any_in(&mut *db, actor, TEAM).await?;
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
    let all = authorize::lock_any(tx, actor.user.id, actor.role_id, ALL).await?;
    if !all && !authorize::lock_any(tx, actor.user.id, actor.role_id, TEAM).await? {
        return Ok(false);
    }
    Ok(sqlx::query_scalar::<_, i32>(&format!(
        "SELECT u.id FROM users u WHERE u.id=$2 AND ($3 OR EXISTS (
            {COMMON_TEAM} FOR SHARE OF mine,team,member)) FOR SHARE OF u"
    ))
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
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let (all, team) = scope(&mut tx, &actor, &headers, true).await?;
    let rows = sqlx::query_scalar::<_, Value>(&format!(
        "SELECT jsonb_build_object('id',u.id,'label',coalesce(nullif(u.display_name,''),u.email))
         FROM users u WHERE u.id=$1 OR $2 OR ($3 AND EXISTS ({COMMON_TEAM}))
         ORDER BY u.id OFFSET $4 LIMIT $5"
    ))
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
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let (all, team) = scope(&mut tx, &actor, &headers, managed).await?;
    let rows = sqlx::query_as::<_, (i32, i32, bool, String, String, i32)>(&format!(
        "SELECT c.id,c.service_id,c.active,s.code,s.label,u.id
         FROM connections c JOIN services s ON s.id=c.service_id JOIN users u ON u.id=c.user_id
         WHERE (u.id=$1 OR $2 OR ($3 AND EXISTS ({COMMON_TEAM})))
           AND ($4::bigint IS NULL OR c.service_id=$4)
           AND (NOT $5 OR c.active) ORDER BY c.id OFFSET $6 LIMIT $7"
    ))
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
    headers: &HeaderMap,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let cfg = services::connection_configuration(&mut tx, body.service_id)
        .await?
        .ok_or_else(|| missing(headers))?;
    editable(&cfg, None, headers)?;
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,user_id,active,singleton_key) VALUES($1,$2,$3,NULL)
         RETURNING id",
    )
    .bind(body.service_id)
    .bind(user)
    .bind(body.active)
    .fetch_one(&mut *tx)
    .await?;
    if let Some(params) = body.params {
        store_params(&mut tx, state, id, &cfg, params, false).await?;
    }
    Fact::ConnectionCreated.commit(tx).await?;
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
) -> Result<(services::ConnectionConfiguration, i32), ApiError> {
    let (service, user): (i32, i32) =
        sqlx::query_as("SELECT service_id,user_id FROM connections WHERE id=$1 AND user_id IS NOT NULL")
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| missing(headers))?;
    if !lock_owner(tx, actor, user).await? || !lock_service(tx, service).await? {
        return Err(missing(headers));
    }
    sqlx::query(
        "SELECT id FROM connections WHERE id=$1 AND user_id=$2 AND service_id=$3 FOR UPDATE",
    )
    .bind(id)
    .bind(user)
    .bind(service)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| missing(headers))?;
    let cfg = services::connection_configuration(tx, service)
        .await?
        .ok_or_else(|| missing(headers))?;
    editable(&cfg, None, headers)?;
    Ok((cfg, user))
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
    let (cfg, _) = lock(&mut tx, id, &actor, &headers).await?;
    let mut facts = vec![];
    if let Some(params) = body.params {
        if store_params(&mut tx, &state, id, &cfg, params, false)
            .await?
            .changed
        {
            // A login or endpoint change can designate another account at the same service.
            if sqlx::query(
                "SELECT FROM connection_resource_shares r JOIN share_configs sc ON sc.id=r.share_id
                    WHERE r.connection_id=$1 AND (sc.global_access>0 OR sc.group_access>0
                    OR EXISTS (SELECT FROM share_grants g WHERE g.share_id=r.share_id))",
            )
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .is_some()
            {
                return Err(conflict(
                    "Revoke resource shares before changing the account",
                ));
            }
            facts.push(Fact::ConnectionParametersUpdated);
        }
    }
    if let Some(active) = body.active {
        if sqlx::query("UPDATE connections SET active=$2 WHERE id=$1 AND active<>$2")
            .bind(id)
            .bind(active)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            > 0
        {
            facts.push(if active {
                Fact::ConnectionEnabled
            } else {
                Fact::ConnectionDisabled
            });
        }
    }
    if !facts.is_empty() {
        facts.push(Fact::ConnectionUpdated);
    }
    events::commit(tx, facts).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<StatusCode, ApiError> {
    let (mut tx, _) = begin_write(&state, &actor, &headers).await?;
    let (_, user) = lock(&mut tx, id, &actor, &headers).await?;
    sqlx::query(
        "DELETE FROM share_configs sc USING connection_resource_shares r
        WHERE sc.id=r.share_id AND r.connection_id=$1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM connections WHERE id=$1 AND user_id=$2")
        .bind(id)
        .bind(user)
        .execute(&mut *tx)
        .await
        .map_err(|error| {
            if error
                .as_database_error()
                .is_some_and(|e| e.is_foreign_key_violation())
            {
                conflict("The connection is used by existing resources")
            } else {
                ApiError::from(error)
            }
        })?;
    Fact::ConnectionDeleted.commit(tx).await?;
    Ok(StatusCode::NO_CONTENT)
}
