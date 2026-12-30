use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};

use super::{
    archives, metadata, seed,
    service::{self, Category, Shared, SharedSkill, SkillAgent},
    storage::{self, Content, Entry, Library},
};
use crate::core::{
    authorize,
    events::{self, Fact},
    http::{ApiError, AppState, file_response},
    user::Actor,
};

const READ: &[&str] = &["SKILL_ACCESS", "SKILL_EDIT", "SKILL_ASSIGN"];
const EDIT: &[&str] = &["SKILL_EDIT"];
const MANAGE_ALL: &[&str] = &["AGENT_MANAGE_ALL"];

mod generation;
pub(crate) use generation::service_skill_target;
mod ownership;
mod personal;
mod policy;

pub(crate) fn routes() -> Router<AppState> {
    with_library(Library::default()).route(
        "/api/services/{id}/generate-skill",
        axum::routing::post(generation::request),
    )
}

fn with_library(library: Library) -> Router<AppState> {
    Router::new()
        .route("/api/skills", get(list).post(create))
        .route("/api/skills/import", axum::routing::post(import))
        .route("/api/skills/rescan", axum::routing::post(rescan))
        .route("/api/skills/agents", get(agents))
        .route("/api/skills/{id}", get(detail).put(update).delete(remove))
        .route("/api/skills/{id}/files", get(files))
        .route("/api/skills/{id}/content", get(content))
        .route("/api/skills/{id}/file", get(download_file))
        .route("/api/skills/{id}/download", get(download))
        .route("/api/skills/{id}/enabled", axum::routing::put(enable))
        .merge(personal::routes())
        .merge(policy::routes())
        .merge(ownership::routes())
        .layer(DefaultBodyLimit::disable())
        .layer(Extension(library))
}

async fn rescan(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<seed::Result>, ApiError> {
    tokio::spawn(async move {
        let mut db = global_edit(&state, &actor, &headers).await?;
        super::ownership::recover_pending(&mut db, &library, None)
            .await
            .map_err(ownership::failure)?;
        let scan = io(move || seed::scan(library)).await?;
        let result = seed::apply(&mut db, scan).await?;
        Fact::SkillRescanCompleted.commit(db).await?;
        Ok(Json(result))
    })
    .await
    .map_err(|_| ApiError::internal())?
}

async fn transaction(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let mut db = state.pool.begin().await?;
    if !authorize::lock_any(&mut db, actor.user.id, actor.role_id, privileges).await? {
        return Err(authorize::missing_privileges(headers, privileges));
    }
    Ok(db)
}

/// Pin the required Skill privilege and optional management scope together,
/// before taking catalogue or agent locks. Global management alone grants
/// no access to Skills.
async fn scoped_transaction(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    required: &[&str],
) -> Result<(Transaction<'static, Postgres>, super::personal::Scope), ApiError> {
    let mut db = state.pool.begin().await?;
    let requested = [required, MANAGE_ALL].concat();
    let granted = authorize::lock_granted_codes_in(
        &mut db, actor.user.id, actor.role_id, &requested,
    ).await?;
    if !required.iter().any(|code| granted.contains(*code)) {
        return Err(authorize::missing_privileges(headers, required));
    }
    let scope = super::personal::Scope {
        user: actor.user.id,
        global: granted.contains("AGENT_MANAGE_ALL"),
    };
    Ok((db, scope))
}

/// Keep the catalogue identity stable while opening files. Ownership changes
/// swap directories under the same advisory lock as catalogue reads.
async fn catalogue_read(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let mut db = transaction(state, actor, headers, privileges).await?;
    service::read_catalogue(&mut db).await?;
    Ok(db)
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Compétence introuvable")
}

fn invalid(message: &str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn conflict(message: &str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, message)
}

async fn global_edit(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let (mut db, scope) = scoped_transaction(state, actor, headers, EDIT).await?;
    if !scope.global {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Le management global des agents est requis",
        ));
    }
    service::lock_catalogue(&mut db).await?;
    Ok(db)
}

fn label(value: &str) -> Result<&str, ApiError> {
    let value = value.trim();
    if !(1..=255).contains(&value.chars().count()) || value.contains('\0') {
        return Err(invalid("Le libellé doit contenir de 1 à 255 caractères"));
    }
    Ok(value)
}

fn storage_error(error: storage::Error) -> ApiError {
    match error {
        storage::Error::Missing => missing(),
        storage::Error::Conflict(reason) => ApiError::new(StatusCode::CONFLICT, reason),
        storage::Error::Invalid(reason) => ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, reason),
        storage::Error::Io(error) => {
            tracing::warn!(kind = ?error.kind(), "Skill package I/O operation failed");
            ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "La compétence ne peut pas être lue",
            )
        }
    }
}

async fn io<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, storage::Error> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(storage_error)
}

/// A client disconnect cannot release the database lock while a filesystem
/// worker is publishing or rolling back a package.
async fn settle<T: Send + 'static>(
    work: impl Future<Output = Result<T, ApiError>> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::spawn(work).await.map_err(|_| ApiError::internal())?
}

async fn finish_change(
    db: Transaction<'static, Postgres>,
    change: Option<storage::Change>,
    fact: Fact,
) -> Result<(), ApiError> {
    events::commit_with(db, vec![fact], move |db| finalize_package(db, change)).await?;
    Ok(())
}

async fn finalize_package(
    db: Transaction<'static, Postgres>,
    change: Option<storage::Change>,
) -> Result<(), sqlx::Error> {
    match db.commit().await {
        Ok(()) => {
            if let Some(change) = change {
                change.commit();
            }
            Ok(())
        }
        Err(error) => {
            // A server error confirms rollback. A lost connection can leave
            // COMMIT ambiguous: do not discard either version in that case.
            if !matches!(&error, sqlx::Error::Database(_))
                && let Some(change) = change
            {
                change.keep_for_recovery();
            }
            Err(error)
        }
    }
}

async fn record(db: &mut Transaction<'_, Postgres>, id: i32) -> Result<Shared, ApiError> {
    service::shared(db, Some(id))
        .await?
        .into_iter()
        .next()
        .ok_or_else(missing)
}

async fn list(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<SharedSkill>>, ApiError> {
    let mut db = catalogue_read(&state, &actor, &headers, READ).await?;
    let list = service::shared(&mut db, None).await?;
    let skills =
        io(move || Ok(list.into_iter().map(|row| row.inspect(&library)).collect())).await?;
    db.commit().await?;
    Ok(Json(skills))
}

async fn detail(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<SharedSkill>, ApiError> {
    let mut db = catalogue_read(&state, &actor, &headers, READ).await?;
    let row = record(&mut db, id).await?;
    let result = io(move || Ok(row.inspect(&library))).await?;
    db.commit().await?;
    Ok(Json(result))
}

async fn categories(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, READ).await?;
    let rows = service::category_catalogue(&state.pool).await?;
    // Recheck the role after any wait for a shared load. No connection is
    // held while waiting and no transaction reads from the shared catalogue.
    transaction(&state, &actor, &headers, READ).await?.commit().await?;
    Ok(Json(rows.as_ref()).into_response())
}

async fn files(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Vec<Entry>>, ApiError> {
    let mut db = catalogue_read(&state, &actor, &headers, READ).await?;
    let row = record(&mut db, id).await?;
    let files = io(move || match library.package(&row.code, None) {
        Ok(package) => package.list(),
        Err(storage::Error::Missing) => Ok(vec![]),
        Err(error) => Err(error),
    })
    .await?;
    db.commit().await?;
    Ok(Json(files))
}

#[derive(Deserialize)]
struct ContentQuery {
    path: String,
}

async fn content(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(query): Query<ContentQuery>,
) -> Result<Json<Content>, ApiError> {
    let mut db = catalogue_read(&state, &actor, &headers, READ).await?;
    let row = record(&mut db, id).await?;
    let content = io(move || library.package(&row.code, None)?.read_text(&query.path)).await?;
    db.commit().await?;
    Ok(Json(content))
}

async fn download(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Response, ApiError> {
    let mut db = catalogue_read(&state, &actor, &headers, READ).await?;
    let row = record(&mut db, id).await?;
    let (code, archive) = io(move || {
        let package = library.package(&row.code, None)?;
        let archive = archives::make_download(&row.code, &package)?;
        Ok((row.code, archive))
    })
    .await?;
    db.commit().await?;
    let attachment = HeaderValue::from_str(&format!("attachment; filename=\"{code}.zip\""))
        .map_err(|_| ApiError::internal())?;
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/zip"),
            ),
            (header::CONTENT_DISPOSITION, attachment),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ],
        archive,
    )
        .into_response())
}

async fn download_file(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(query): Query<ContentQuery>,
) -> Result<Response, ApiError> {
    let mut db = catalogue_read(&state, &actor, &headers, READ).await?;
    let row = record(&mut db, id).await?;
    let path = query.path;
    let (name, file, size) = io(move || {
        let file = library.package(&row.code, None)?.open_file(&path)?;
        let size = file.metadata()?.len();
        let name = path.rsplit('/').next().unwrap_or("skill-file").to_owned();
        Ok((name, file, size))
    })
    .await?;
    db.commit().await?;
    file_response::serve(
        tokio::fs::File::from_std(file),
        file_response::Representation {
            name: &name,
            media_type: mime_guess::from_path(&name)
                .first_raw()
                .unwrap_or("application/octet-stream"),
            size,
            sha256: "",
            disposition: file_response::Disposition::Attachment,
            content_security_policy: Some("sandbox; default-src 'none'"),
        },
        &headers,
    )
    .await
}

async fn agents(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<SkillAgent>>, ApiError> {
    let (mut db, scope) = scoped_transaction(&state, &actor, &headers, READ).await?;
    let result = service::agents(&mut db, scope.user, scope.global).await?;
    db.commit().await?;
    Ok(Json(result))
}

#[derive(Deserialize)]
struct Create {
    code: String,
    label: String,
    markdown: Option<String>,
    category_id: Option<i32>,
}

#[derive(Deserialize)]
struct Update {
    label: Option<String>,
    markdown: Option<String>,
}

#[derive(Serialize)]
struct ImportResult {
    skill: SharedSkill,
    created: bool,
}

struct Install {
    fact: Fact,
    code: String,
    label: String,
    category: Option<i32>,
    overwrite: bool,
    files: archives::Upload,
}

impl Install {
    async fn save(
        self,
        db: Transaction<'static, Postgres>,
        library: Library,
        actor: i32,
    ) -> Result<ImportResult, ApiError> {
        settle(self.save_admitted(db, library, actor)).await
    }

    async fn save_admitted(
        self,
        mut db: Transaction<'static, Postgres>,
        library: Library,
        actor: i32,
    ) -> Result<ImportResult, ApiError> {
        let Self {
            fact,
            code,
            label,
            category,
            overwrite,
            files,
        } = self;
        if !storage::valid_code(&code) || storage::system(&code) || code == "personnal" {
            return Err(invalid("Code de compétence invalide ou réservé"));
        }
        if let Some(category) = category {
            if category <= 0 {
                return Err(invalid("Identifiant de catégorie invalide"));
            }
            if service::category_label(&mut db, category).await?.is_none() {
                return Err(ApiError::new(
                    StatusCode::NOT_FOUND,
                    "Catégorie introuvable",
                ));
            }
        }
        let markdown = std::str::from_utf8(
            files
                .get("SKILL.md")
                .ok_or_else(|| invalid("SKILL.md absent"))?,
        )
        .map_err(|_| invalid("SKILL.md doit être encodé en UTF-8"))?;
        metadata::from_markdown(markdown, Some(&code)).map_err(storage_error)?;
        let previous = service::existing_code(&mut db, &code).await?;
        if previous.is_some_and(|(_, active, system)| system || active && !overwrite) {
            return Err(conflict("Une compétence utilise déjà ce code"));
        }
        let id = service::create_shared(
            &mut db,
            &code,
            &label,
            category,
            previous.map(|(id, _, _)| id),
            actor,
        )
        .await?;
        let row = record(&mut db, id).await?;
        let (change, skill) = io(move || {
            let archives::Upload { files, memory: _memory } = files;
            let change = library.publish(&code, None, files, overwrite)?;
            Ok((change, row.inspect(&library)))
        })
        .await?;
        finish_change(db, Some(change), fact).await?;
        Ok(ImportResult {
            skill,
            created: previous.is_none(),
        })
    }
}

async fn create(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Json(payload): Json<Create>,
) -> Result<(StatusCode, Json<SharedSkill>), ApiError> {
    let db = global_edit(&state, &actor, &headers).await?;
    let code = payload.code.trim().to_owned();
    let label = label(&payload.label)?.to_owned();
    let markdown = payload.markdown.filter(|markdown| !markdown.is_empty()).unwrap_or_else(|| format!(
        "---\nname: {code}\ndescription: Instructions réutilisables pour cette compétence.\n---\n\n# {label}\n\n## Quand utiliser cette compétence\n\nDécrivez ici les situations dans lesquelles cette compétence doit être chargée.\n\n## Procédure\n\n1. Décrivez la première étape.\n"
    ));
    let files = archives::Files::from([("SKILL.md".to_owned(), markdown.into_bytes())]);
    let result = Install {
        fact: Fact::SkillCreated,
        code,
        label,
        category: payload.category_id,
        overwrite: false,
        files: archives::Upload { files, memory: Default::default() },
    }
    .save(db, library, actor.user.id)
    .await?;
    Ok((StatusCode::CREATED, Json(result.skill)))
}

async fn import(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<Json<ImportResult>, ApiError> {
    // Check admission without holding a connection or the catalogue lock
    // while the request body arrives. Recheck both grants before extraction.
    authorize::require_all(&state.pool, &actor, &headers, &[EDIT, MANAGE_ALL].concat()).await?;
    let mut upload = None;
    let mut memory = crate::core::buffers::Reservation::default();
    let mut requested_code = None;
    let mut requested_label = None;
    let mut overwrite = None;
    fn assign<T: PartialEq>(field: &mut Option<T>, value: T) -> Result<(), ApiError> {
        if field.as_ref().is_some_and(|previous| *previous != value) {
            return Err(invalid("Conflicting fields in skill upload"));
        }
        *field = Some(value);
        Ok(())
    }
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|_| invalid("Formulaire invalide"))?
    {
        match field.name() {
            Some("file") => {
                let filename = field.file_name().unwrap_or("skill.zip").to_owned();
                let mut data = Vec::new();
                while let Some(chunk) = field
                    .chunk()
                    .await
                    .map_err(|_| invalid("Fichier téléversé invalide"))?
                {
                    if !memory.grow(chunk.len()) {
                        return Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Insufficient buffer memory"));
                    }
                    data.try_reserve(chunk.len())
                        .map_err(|_| invalid("Skill upload cannot fit in memory"))?;
                    data.extend_from_slice(&chunk);
                }
                if upload.is_some() {
                    memory.release(data.len());
                }
                assign(&mut upload, (filename, data))?;
            }
            Some("code") => {
                let value = field
                    .text()
                    .await
                    .map_err(|_| invalid("Le code doit être du texte"))?;
                assign(&mut requested_code, value)?;
            }
            Some("label") => {
                let value = field
                    .text()
                    .await
                    .map_err(|_| invalid("Le libellé doit être du texte"))?;
                assign(&mut requested_label, value)?;
            }
            Some("overwrite") => {
                let value = field
                    .text()
                    .await
                    .map_err(|_| invalid("overwrite doit être un booléen"))?;
                let flag = crate::core::http::query_flag(Some(&value))?
                    .ok_or_else(|| invalid("overwrite doit être un booléen"))?;
                assign(&mut overwrite, flag)?;
            }
            _ => continue,
        }
    }
    let (filename, data) = upload.ok_or_else(|| invalid("Fichier téléversé absent"))?;
    let db = global_edit(&state, &actor, &headers).await?;
    let (files, metadata_code) = io(move || {
        let files = archives::unpack(&filename, data, memory)?;
        let markdown = std::str::from_utf8(
            files
                .get("SKILL.md")
                .ok_or(storage::Error::Invalid("SKILL.md absent"))?,
        )
        .map_err(|_| storage::Error::Invalid("SKILL.md doit être encodé en UTF-8"))?;
        let (code, _) = metadata::from_markdown(markdown, None)?;
        Ok((files, code))
    })
    .await?;
    let code = requested_code
        .as_deref()
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .unwrap_or(&metadata_code)
        .to_owned();
    let label = label(
        requested_label
            .as_deref()
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .unwrap_or(&code),
    )?
    .to_owned();
    Ok(Json(
        Install {
            fact: Fact::SkillImported,
            code,
            label,
            category: None,
            overwrite: overwrite.unwrap_or(false),
            files,
        }
        .save(db, library, actor.user.id)
        .await?,
    ))
}

async fn update(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(payload): Json<Update>,
) -> Result<Json<SharedSkill>, ApiError> {
    settle(update_admitted(state, library, actor, headers, id, payload)).await
}

async fn update_admitted(
    state: AppState,
    library: Library,
    actor: Actor,
    headers: HeaderMap,
    id: i32,
    payload: Update,
) -> Result<Json<SharedSkill>, ApiError> {
    let mut db = global_edit(&state, &actor, &headers).await?;
    let row = record(&mut db, id).await?;
    if row.system || storage::system(&row.code) {
        return Err(invalid("Une compétence système ne peut pas être modifiée"));
    }
    let label = payload.label.as_deref().map(label).transpose()?;
    service::update_shared(&mut db, id, label, actor.user.id).await?;
    let row = record(&mut db, id).await?;
    let (change, skill) = io(move || {
        let change = if let Some(markdown) = payload.markdown {
            metadata::from_markdown(&markdown, Some(&row.code))?;
            let mut files = match library.package(&row.code, None) {
                Ok(package) => package.snapshot()?,
                Err(storage::Error::Missing) => archives::Files::new(),
                Err(error) => return Err(error),
            };
            files.insert("SKILL.md".to_owned(), markdown.into_bytes());
            Some(library.publish(&row.code, None, files, true)?)
        } else {
            None
        };
        Ok((change, row.inspect(&library)))
    })
    .await?;
    finish_change(db, change, Fact::SkillUpdated).await?;
    Ok(Json(skill))
}

#[derive(Serialize)]
struct DeleteResult {
    affected_agent_ids: Vec<i32>,
}

async fn remove(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<DeleteResult>, ApiError> {
    settle(remove_admitted(state, library, actor, headers, id)).await
}

async fn remove_admitted(
    state: AppState,
    library: Library,
    actor: Actor,
    headers: HeaderMap,
    id: i32,
) -> Result<Json<DeleteResult>, ApiError> {
    let mut db = global_edit(&state, &actor, &headers).await?;
    let row = record(&mut db, id).await?;
    if row.system || storage::system(&row.code) {
        return Err(invalid("Une compétence système ne peut pas être supprimée"));
    }
    let affected_agent_ids = service::delete_shared(&mut db, id, actor.user.id).await?;
    let change = io(move || library.remove(&row.code, None)).await?;
    finish_change(db, change, Fact::SkillDeleted).await?;
    Ok(Json(DeleteResult { affected_agent_ids }))
}

#[cfg(test)]
#[path = "tests/router/mod.rs"]
mod tests;

async fn enable(
    State(state): State<AppState>,
    Extension(library): Extension<Library>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(payload): Json<personal::Enable>,
) -> Result<Json<SharedSkill>, ApiError> {
    let mut db = global_edit(&state, &actor, &headers).await?;
    let row = record(&mut db, id).await?;
    personal::check_revision(row.revision, payload.expected_revision)?;
    let changed = row.enabled != payload.enabled;
    service::enable_shared(&mut db, id, payload.enabled, actor.user.id).await?;
    let row = record(&mut db, id).await?;
    let skill = io(move || Ok(row.inspect(&library))).await?;
    let fact = if payload.enabled { Fact::SkillEnabled } else { Fact::SkillDisabled };
    fact.commit_if(db, changed).await?;
    Ok(Json(skill))
}
