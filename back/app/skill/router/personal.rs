use super::*;
use crate::app::{agent::dialogue, skill::personal as catalogue};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/skills/personal", get(list))
        .route(
            "/api/skills/personal/{id}",
            get(detail).put(rename).delete(remove),
        )
        .route("/api/skills/personal/{id}/content", get(read).put(write))
        .route(
            "/api/skills/personal/{id}/enabled",
            axum::routing::put(enable),
        )
}

async fn scoped(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
) -> Result<catalogue::Scope, ApiError> {
    let global = authorize::lock_any(db, actor.user.id, actor.role_id, MANAGE_ALL).await?;
    Ok(catalogue::Scope {
        global,
        user: actor.user.id,
    })
}

#[derive(Deserialize)]
#[serde(default)]
struct ListQuery {
    owner_agent_id: Option<i32>,
    search: String,
    page: i64,
    page_size: i64,
}

impl Default for ListQuery {
    fn default() -> Self {
        Self {
            owner_agent_id: None,
            search: String::new(),
            page: 1,
            page_size: 50,
        }
    }
}

async fn list(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Result<Json<catalogue::Page>, ApiError> {
    let offset = query
        .page
        .checked_sub(1)
        .filter(|page| *page >= 0)
        .and_then(|page| page.checked_mul(query.page_size))
        .ok_or_else(|| invalid("Pagination invalide"))?;
    if !(1..=500).contains(&query.page_size)
        || query.search.contains('\0')
        || query.search.chars().count() > 255
        || query.owner_agent_id.is_some_and(|id| id <= 0)
    {
        return Err(invalid("Filtre ou pagination invalide"));
    }
    let mut db = catalogue_read(&state, &actor, &headers, READ).await?;
    let scope = scoped(&mut db, &actor).await?;
    if let Some(owner) = query.owner_agent_id
        && !scope.global
        && !dialogue::lock_human_dialogue_for_role(&mut db, owner, actor.user.id, actor.role_id)
            .await?
    {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "Agent introuvable"));
    }
    let (rows, total) = catalogue::list(
        &mut db,
        &scope,
        query.owner_agent_id,
        &query.search.trim().to_lowercase(),
        query.page_size,
        offset,
    )
    .await?;
    let limits = catalogue::thresholds(&mut db).await?;
    let items = io(move || {
        Ok(rows
            .into_iter()
            .map(|row| row.inspect(&library, limits))
            .collect())
    })
    .await?;
    db.commit().await?;
    Ok(Json(catalogue::Page { items, total }))
}

async fn detail(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<catalogue::Detail>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, READ).await?;
    let scope = scoped(&mut db, &actor).await?;
    let row = catalogue::detail(&mut db, &scope, id, true)
        .await?
        .ok_or_else(missing)?;
    let limits = catalogue::thresholds(&mut db).await?;
    let learning_evidences = catalogue::evidence(&mut db, id).await?;
    let (skill, files) = io(move || {
        let files = match library.package(&row.code, Some(row.owner_agent_id)) {
            Ok(package) => package.list().map_err(|error| {
                if matches!(error, storage::Error::Invalid(_)) {
                    storage::Error::Missing
                } else {
                    error
                }
            })?,
            Err(storage::Error::Missing) => Vec::new(),
            Err(error) => return Err(error),
        };
        Ok((row.inspect(&library, limits), files))
    })
    .await?;
    db.commit().await?;
    Ok(Json(catalogue::Detail {
        skill,
        files,
        learning_evidences,
    }))
}

#[derive(Deserialize)]
struct FileQuery {
    path: Option<String>,
}

#[derive(Serialize)]
struct PersonalContent {
    #[serde(flatten)]
    file: Content,
    revision: i32,
}

async fn read(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(query): Query<FileQuery>,
) -> Result<Json<PersonalContent>, ApiError> {
    let path = query.path.unwrap_or_else(|| "SKILL.md".to_string());
    let mut db = transaction(&state, &actor, &headers, READ).await?;
    let scope = scoped(&mut db, &actor).await?;
    let row = catalogue::detail(&mut db, &scope, id, true)
        .await?
        .ok_or_else(missing)?;
    let result = io(move || {
        let mut file = library
            .package(&row.code, Some(row.owner_agent_id))?
            .read_text(&path)?;
        file.size = file.content.len();
        Ok(PersonalContent {
            file,
            revision: row.revision,
        })
    })
    .await?;
    db.commit().await?;
    Ok(Json(result))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    expected_revision: i32,
}

#[derive(Serialize)]
struct NewRevision {
    revision: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LabelChange {
    expected_revision: i32,
    label: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Enable {
    pub expected_revision: i32,
    pub enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileChange {
    expected_revision: i32,
    path: String,
    content: String,
    label: Option<String>,
}

pub(super) fn check_revision(actual: i32, expected: i32) -> Result<(), ApiError> {
    if expected < 1 {
        return Err(invalid("Révision de compétence invalide"));
    }
    if actual != expected {
        return Err(conflict("Skill package revision conflict"));
    }
    Ok(())
}

async fn mutation(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
    revision: i32,
) -> Result<(Transaction<'static, Postgres>, catalogue::Row), ApiError> {
    let mut db = transaction(state, actor, headers, EDIT).await?;
    let scope = scoped(&mut db, actor).await?;
    service::lock_catalogue(&mut db).await?;
    let row = catalogue::detail(&mut db, &scope, id, true)
        .await?
        .ok_or_else(missing)?;
    check_revision(row.revision, revision)?;
    Ok((db, row))
}

async fn rename(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(payload): Json<LabelChange>,
) -> Result<Json<catalogue::Reference>, ApiError> {
    let label = personal_label(&payload.label)?;
    let (mut db, row) = mutation(&state, &actor, &headers, id, payload.expected_revision).await?;
    let revision =
        catalogue::update(&mut db, &row, Some(label), None, false, actor.user.id).await?;
    db.commit().await?;
    Ok(Json(row.reference(revision)))
}

fn personal_label(value: &str) -> Result<&str, ApiError> {
    if value.chars().count() > 255 {
        return Err(invalid("Le libellé doit contenir de 1 à 255 caractères"));
    }
    label(value)
}

async fn enable(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(payload): Json<Enable>,
) -> Result<Json<catalogue::Reference>, ApiError> {
    let (mut db, row) = mutation(&state, &actor, &headers, id, payload.expected_revision).await?;
    let revision = catalogue::update(
        &mut db,
        &row,
        None,
        Some(payload.enabled),
        false,
        actor.user.id,
    )
    .await?;
    db.commit().await?;
    Ok(Json(row.reference(revision)))
}

async fn write(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(payload): Json<FileChange>,
) -> Result<Json<NewRevision>, ApiError> {
    settle(write_admitted(state, library, actor, headers, id, payload)).await
}

async fn write_admitted(
    state: AppState,
    library: Library,
    actor: Actor,
    headers: HeaderMap,
    id: i32,
    payload: FileChange,
) -> Result<Json<NewRevision>, ApiError> {
    if payload.content.chars().count() > 10_000_000 {
        return Err(invalid("Ce contenu est trop volumineux"));
    }
    storage::check_relative(&payload.path).map_err(storage_error)?;
    let (mut db, row) = mutation(&state, &actor, &headers, id, payload.expected_revision).await?;
    let siblings = catalogue::sibling_codes(&mut db, &row).await?;
    let label = payload.label.as_deref().map(personal_label).transpose()?;
    let revision = catalogue::update(&mut db, &row, label, None, false, actor.user.id).await?;
    let change = io(move || {
        if payload.path == "SKILL.md" {
            metadata::from_markdown(&payload.content, Some(&row.code))?;
        }
        let owner = Some(row.owner_agent_id);
        // HTTP edits replace an existing file. Only package management can
        // create files, including a missing SKILL.md.
        let mut files = library.package(&row.code, owner)?.snapshot()?;
        *files
            .get_mut(&payload.path)
            .ok_or(storage::Error::Missing)? = payload.content.into_bytes();
        let own_bytes = files
            .values()
            .fold(0_u64, |sum, data| sum.saturating_add(data.len() as u64));
        let total = siblings.iter().fold(own_bytes, |total, code| {
            total.saturating_add(library.inspect(code, owner).total_size)
        });
        if total > storage::MAX_EXPANDED {
            return Err(storage::Error::Invalid(
                "Personal skill storage budget exceeded",
            ));
        }
        library.publish(&row.code, owner, files, true)
    })
    .await?;
    finish_change(db, Some(change), Fact::SkillFileUpdated).await?;
    Ok(Json(NewRevision { revision }))
}

async fn remove(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(payload): Json<Revision>,
) -> Result<Json<catalogue::Reference>, ApiError> {
    settle(remove_admitted(state, library, actor, headers, id, payload)).await
}

async fn remove_admitted(
    state: AppState,
    library: Library,
    actor: Actor,
    headers: HeaderMap,
    id: i32,
    payload: Revision,
) -> Result<Json<catalogue::Reference>, ApiError> {
    let (mut db, row) = mutation(&state, &actor, &headers, id, payload.expected_revision).await?;
    let revision = catalogue::update(&mut db, &row, None, None, true, actor.user.id).await?;
    let code = row.code.clone();
    let owner = row.owner_agent_id;
    let change = io(move || library.remove(&code, Some(owner))).await?;
    finish_change(db, change, Fact::SkillDeleted).await?;
    Ok(Json(row.reference(revision)))
}
