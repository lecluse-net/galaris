use super::*;
use crate::app::skill::ownership as catalogue;
use uuid::Uuid;

pub(super) fn routes() -> Router<AppState> {
    use axum::routing::post;
    Router::new()
        .route("/api/skills/{id}/release-ownership", post(release))
        .route("/api/skills/{id}/assign-ownership", post(assign))
        .route("/api/skills/personal/{id}/owner", post(transfer))
}

#[derive(Deserialize)]
struct Release {
    operation_id: Uuid,
    expected_revision: i32,
    new_code: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assign {
    owner_agent_id: i32,
    operation_id: Uuid,
    expected_revision: i32,
    new_code: Option<String>,
}

pub(super) fn failure(error: catalogue::Error) -> ApiError {
    match error {
        catalogue::Error::Missing => missing(),
        catalogue::Error::WrongKind => {
            invalid("Seule une compétence non système peut changer de type de propriétaire")
        }
        catalogue::Error::Storage(error) => storage_error(error),
        catalogue::Error::Invalid(reason) => invalid(reason),
        catalogue::Error::Conflict(reason) => conflict(reason),
        catalogue::Error::Database(error) => ApiError::from(error),
        catalogue::Error::Worker => ApiError::internal(),
    }
}

async fn cleanup(state: &AppState, library: &Library, id: Uuid) -> Result<(), ApiError> {
    let mut db = state.pool.begin().await?;
    service::lock_catalogue(&mut db).await?;
    catalogue::recover_pending(&mut db, library, Some(id))
        .await
        .map_err(failure)?;
    db.commit().await?;
    Ok(())
}

async fn run(
    state: AppState,
    library: Library,
    actor: Actor,
    headers: HeaderMap,
    mut data: catalogue::Request,
) -> Result<Json<catalogue::Result>, ApiError> {
    if data.expected_revision <= 0 {
        return Err(invalid("Révision de compétence invalide"));
    }
    if matches!(data.operation, catalogue::Operation::Assign(id) | catalogue::Operation::Transfer(id) if id <= 0)
    {
        return Err(invalid("Propriétaire de compétence invalide"));
    }
    if data
        .new_code
        .as_ref()
        .is_some_and(|code| code.is_empty() || code.chars().count() > 100)
    {
        return Err(invalid("Code de compétence invalide"));
    }
    // Let the admitted operation settle even if the request disconnects while
    // a filesystem rename is in progress. This task owns the database lock.
    tokio::spawn(async move {
        let mut db = if matches!(data.operation, catalogue::Operation::Transfer(_)) {
            let mut db = transaction(&state, &actor, &headers, EDIT).await?;
            data.global = authorize::lock_any(&mut db, actor.user.id, actor.role_id, MANAGE_ALL).await?;
            service::lock_catalogue(&mut db).await?;
            db
        } else {
            let db = global_edit(&state, &actor, &headers).await?;
            data.global = true;
            db
        };
        let old = match catalogue::stage(&mut db, &library, &data).await {
            Ok(staged) => staged,
            Err(error) => {
                let may_have_journal = matches!(error, catalogue::Error::Storage(_));
                if let Err(rollback) = db.rollback().await {
                    tracing::error!(operation = %data.id, ?rollback, "Skill ownership database rollback failed");
                } else if may_have_journal && cleanup(&state, &library, data.id).await.is_err() {
                    tracing::warn!(operation = %data.id, "Skill ownership rollback journal remains pending");
                }
                return Err(failure(error));
            }
        };
        let fact = match data.operation {
            catalogue::Operation::Assign(_) => Fact::SkillOwnershipAssigned,
            catalogue::Operation::Release => Fact::SkillOwnershipReleased,
            catalogue::Operation::Transfer(_) => Fact::SkillOwnershipTransferred,
        };
        fact.commit_if(db, !old.replay).await?;
        let mut result = old.result;
        if cleanup(&state, &library, data.id).await.is_err() {
            result.cleanup_pending = true;
            tracing::warn!(operation = %data.id, replay = old.replay, "Skill ownership cleanup remains pending");
        }
        Ok(Json(result))
    }).await.map_err(|_| ApiError::internal())?
}

async fn release(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path(skill): Path<i32>,
    Json(data): Json<Release>,
) -> Result<Json<catalogue::Result>, ApiError> {
    let request = catalogue::Request {
        id: data.operation_id,
        skill,
        actor: actor.user.id,
        actor_agent: None,
        global: false,
        expected_revision: data.expected_revision,
        new_code: data.new_code,
        operation: catalogue::Operation::Release,
    };
    run(state, library, actor, headers, request).await
}

async fn assign(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path(skill): Path<i32>,
    Json(data): Json<Assign>,
) -> Result<Json<catalogue::Result>, ApiError> {
    let request = catalogue::Request {
        id: data.operation_id,
        skill,
        actor: actor.user.id,
        actor_agent: None,
        global: false,
        expected_revision: data.expected_revision,
        new_code: data.new_code,
        operation: catalogue::Operation::Assign(data.owner_agent_id),
    };
    run(state, library, actor, headers, request).await
}

async fn transfer(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path(skill): Path<i32>,
    Json(data): Json<Assign>,
) -> Result<Json<catalogue::Result>, ApiError> {
    let request = catalogue::Request {
        id: data.operation_id,
        skill,
        actor: actor.user.id,
        actor_agent: None,
        global: false,
        expected_revision: data.expected_revision,
        new_code: data.new_code,
        operation: catalogue::Operation::Transfer(data.owner_agent_id),
    };
    run(state, library, actor, headers, request).await
}
