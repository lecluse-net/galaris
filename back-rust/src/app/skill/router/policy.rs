use std::collections::BTreeMap;

use super::*;
use crate::app::skill::authorization as policy;

const ASSIGN: &[&str] = &["SKILL_ASSIGN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/skills/authorizations", get(matrix))
        .route(
            "/api/skills/{id}/authorization/global",
            axum::routing::put(set_global),
        )
        .route(
            "/api/skills/{id}/authorization/agents/{agent}",
            axum::routing::put(set_agent),
        )
        .route(
            "/api/skills/categories",
            get(categories).post(create_category),
        )
        .route(
            "/api/skills/categories/{id}",
            axum::routing::put(rename_category).delete(delete_category),
        )
        .route(
            "/api/skills/categories/{id}/authorization/agents/{agent}",
            axum::routing::put(set_category_for_agent),
        )
        .route(
            "/api/skills/{id}/category",
            axum::routing::put(assign_category),
        )
}

fn missing_category() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Catégorie introuvable")
}

async fn require_category(
    db: &mut Transaction<'_, Postgres>,
    id: i32,
) -> Result<Category, ApiError> {
    service::categories(db, Some(id))
        .await?
        .into_iter()
        .next()
        .ok_or_else(missing_category)
}

async fn require_agent(
    db: &mut Transaction<'_, Postgres>,
    agent: i32,
    actor: &Actor,
    global: bool,
) -> Result<(), ApiError> {
    let driver = policy::agent_in_scope(db, agent, actor.user.id, global)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Agent introuvable"))?;
    if !service::REGISTERED_DRIVERS.contains(&driver.as_str()) {
        return Err(invalid("Agent compatible avec les compétences introuvable"));
    }
    Ok(())
}

#[derive(Serialize)]
struct Matrix {
    authorizations: Vec<policy::Public>,
}

async fn matrix(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Query(filters): Query<policy::Filters>,
) -> Result<Json<Matrix>, ApiError> {
    if [filters.agent_id, filters.skill_id, filters.category_id]
        .into_iter()
        .flatten()
        .any(|id| id <= 0)
    {
        return Err(invalid("Filtre d’autorisation invalide"));
    }
    let mut db = transaction(&state, &actor, &headers, ASSIGN).await?;
    let global = authorize::lock_any(&mut db, actor.user.id, actor.role_id, MANAGE_ALL).await?;
    if let Some(agent) = filters.agent_id {
        require_agent(&mut db, agent, &actor, global).await?;
    }
    if let Some(skill) = filters.skill_id {
        record(&mut db, skill).await?;
    }
    if let Some(category) = filters.category_id {
        require_category(&mut db, category).await?;
    }
    let rows = policy::matrix(&mut db, &filters, actor.user.id, global).await?;
    let authorizations = io(move || {
        let mut inspection: BTreeMap<i32, storage::Inspection> = BTreeMap::new();
        Ok(rows
            .into_iter()
            .map(|row| {
                let metadata = inspection
                    .entry(row.skill_id)
                    .or_insert_with(|| library.inspect(&row.code, None));
                row.describe(metadata)
            })
            .collect())
    })
    .await?;
    db.commit().await?;
    Ok(Json(Matrix { authorizations }))
}

#[derive(Deserialize)]
struct StateChange {
    state: policy::State,
}

#[derive(Deserialize)]
struct AgentQuery {
    agent_id: i32,
}

#[derive(Serialize)]
struct AuthorizationResult {
    #[serde(flatten)]
    authorization: policy::Public,
    affected_agent_ids: Vec<i32>,
}

async fn assigned_authorization(
    library: Library,
    rows: Vec<policy::Row>,
    agent: i32,
    affected: Vec<i32>,
) -> Result<Json<AuthorizationResult>, ApiError> {
    let selected = rows
        .into_iter()
        .find(|row| row.agent_id == agent)
        .ok_or_else(missing)?;
    let authorization = io(move || {
        let observed = library.inspect(&selected.code, None);
        Ok(selected.describe(&observed))
    })
    .await?;
    Ok(Json(AuthorizationResult {
        authorization,
        affected_agent_ids: affected,
    }))
}

async fn set_global(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(query): Query<AgentQuery>,
    Json(payload): Json<StateChange>,
) -> Result<Json<AuthorizationResult>, ApiError> {
    let value = payload
        .state
        .value()
        .ok_or_else(|| invalid("Un réglage global ne peut pas hériter d’un autre"))?;
    if query.agent_id <= 0 {
        return Err(invalid("Agent invalide"));
    }
    let mut db = transaction(&state, &actor, &headers, ASSIGN).await?;
    if !authorize::lock_any(&mut db, actor.user.id, actor.role_id, MANAGE_ALL).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Le management global des agents est requis",
        ));
    }
    service::lock_catalogue(&mut db).await?;
    require_agent(&mut db, query.agent_id, &actor, true).await?;
    record(&mut db, id).await?;
    let filters = policy::Filters {
        skill_id: Some(id),
        ..policy::Filters::default()
    };
    let before = policy::touched(&policy::matrix(&mut db, &filters, actor.user.id, true).await?);
    policy::change_global(&mut db, id, value).await?;
    let after = policy::matrix(&mut db, &filters, actor.user.id, true).await?;
    let affected = policy::changed(before, &after);
    let response = assigned_authorization(library, after, query.agent_id, affected).await?;
    db.commit().await?;
    Ok(response)
}

async fn set_agent(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, agent)): Path<(i32, i32)>,
    Json(payload): Json<StateChange>,
) -> Result<Json<AuthorizationResult>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, ASSIGN).await?;
    let global = authorize::lock_any(&mut db, actor.user.id, actor.role_id, MANAGE_ALL).await?;
    service::lock_catalogue(&mut db).await?;
    require_agent(&mut db, agent, &actor, global).await?;
    record(&mut db, id).await?;
    policy::assign(&mut db, policy::Assignment::Skill(id), agent, payload.state).await?;
    let filters = policy::Filters {
        agent_id: Some(agent),
        skill_id: Some(id),
        category_id: None,
    };
    let rows = policy::matrix(&mut db, &filters, actor.user.id, global).await?;
    let affected = if policy::touched(&rows).is_empty() {
        vec![]
    } else {
        vec![agent]
    };
    let response = assigned_authorization(library, rows, agent, affected).await?;
    db.commit().await?;
    Ok(response)
}

#[derive(Deserialize)]
struct CategoryLabel {
    label: String,
}

#[derive(Serialize)]
struct CategoryResult {
    category: Category,
    affected_agent_ids: Vec<i32>,
}

async fn create_category(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(payload): Json<CategoryLabel>,
) -> Result<(StatusCode, Json<CategoryResult>), ApiError> {
    let mut db = global_edit(&state, &actor, &headers).await?;
    let label = label(&payload.label)?;
    let previous = policy::existing_category(&mut db, label).await?;
    if previous.is_some_and(|(_, active)| active) {
        return Err(conflict("Une catégorie utilise déjà ce libellé"));
    }
    let category =
        policy::change_category(&mut db, previous.map(|(id, _)| id), label, actor.user.id).await?;
    db.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(CategoryResult {
            category,
            affected_agent_ids: vec![],
        }),
    ))
}

async fn rename_category(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(payload): Json<CategoryLabel>,
) -> Result<Json<CategoryResult>, ApiError> {
    let mut db = global_edit(&state, &actor, &headers).await?;
    require_category(&mut db, id).await?;
    let label = label(&payload.label)?;
    if policy::existing_category(&mut db, label)
        .await?
        .is_some_and(|(previous, _)| previous != id)
    {
        return Err(conflict("Une catégorie utilise déjà ce libellé"));
    }
    let category = policy::change_category(&mut db, Some(id), label, actor.user.id).await?;
    db.commit().await?;
    Ok(Json(CategoryResult {
        category,
        affected_agent_ids: vec![],
    }))
}

#[derive(Serialize)]
struct CategoryDeleted {
    affected_skill_ids: Vec<i32>,
    affected_agent_ids: Vec<i32>,
}

async fn delete_category(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<CategoryDeleted>, ApiError> {
    let mut db = global_edit(&state, &actor, &headers).await?;
    require_category(&mut db, id).await?;
    let filters = policy::Filters {
        category_id: Some(id),
        ..policy::Filters::default()
    };
    let before = policy::touched(&policy::matrix(&mut db, &filters, actor.user.id, true).await?);
    let affected_skill_ids = policy::remove_category(&mut db, id, actor.user.id).await?;
    let after = policy::matrix(&mut db, &policy::Filters::default(), actor.user.id, true).await?;
    let affected_agent_ids = policy::changed(before, &after);
    db.commit().await?;
    Ok(Json(CategoryDeleted {
        affected_skill_ids,
        affected_agent_ids,
    }))
}

#[derive(Serialize)]
struct CategoryAuthorization {
    category_id: i32,
    agent_id: i32,
    state: policy::State,
    affected_agent_ids: Vec<i32>,
}

async fn set_category_for_agent(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, agent)): Path<(i32, i32)>,
    Json(payload): Json<StateChange>,
) -> Result<Json<CategoryAuthorization>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, ASSIGN).await?;
    service::lock_catalogue(&mut db).await?;
    let global = authorize::lock_any(&mut db, actor.user.id, actor.role_id, MANAGE_ALL).await?;
    require_agent(&mut db, agent, &actor, global).await?;
    require_category(&mut db, id).await?;
    let filters = policy::Filters {
        category_id: Some(id),
        agent_id: Some(agent),
        skill_id: None,
    };
    let before = policy::touched(&policy::matrix(&mut db, &filters, actor.user.id, global).await?);
    policy::assign(
        &mut db,
        policy::Assignment::Category(id),
        agent,
        payload.state,
    )
    .await?;
    let after = policy::matrix(&mut db, &filters, actor.user.id, global).await?;
    let affected_agent_ids = policy::changed(before, &after);
    db.commit().await?;
    Ok(Json(CategoryAuthorization {
        category_id: id,
        agent_id: agent,
        state: payload.state,
        affected_agent_ids,
    }))
}

#[derive(Deserialize)]
struct CategoryId {
    category_id: Option<i32>,
}

#[derive(Serialize)]
struct CategoryAssignment {
    skill: SharedSkill,
    affected_agent_ids: Vec<i32>,
}

async fn assign_category(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(payload): Json<CategoryId>,
) -> Result<Json<CategoryAssignment>, ApiError> {
    let mut db = global_edit(&state, &actor, &headers).await?;
    record(&mut db, id).await?;
    if let Some(category) = payload.category_id {
        require_category(&mut db, category).await?;
    }
    let filters = policy::Filters {
        skill_id: Some(id),
        ..policy::Filters::default()
    };
    let before = policy::touched(&policy::matrix(&mut db, &filters, actor.user.id, true).await?);
    policy::set_category(&mut db, id, payload.category_id).await?;
    let after = policy::matrix(&mut db, &filters, actor.user.id, true).await?;
    let affected_agent_ids = policy::changed(before, &after);
    let row = record(&mut db, id).await?;
    let skill = io(move || Ok(row.inspect(&library))).await?;
    db.commit().await?;
    Ok(Json(CategoryAssignment {
        skill,
        affected_agent_ids,
    }))
}
