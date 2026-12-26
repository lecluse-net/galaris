//! Public professional details for an active directory entry. Deliberately
//! separate from management views, credentials and binary photo contents.

use super::{FromRow, InferenceError, Postgres, Transaction, Value, json};
use crate::app::{dispatch::DriverPolicy, harnesses::configuration, llm::profile_selection};

#[derive(FromRow)]
struct Profile {
    code: String,
    name: String,
    title: String,
    male: bool,
    has_avatar: bool,
    job_title: Option<String>,
    job_description: Option<String>,
    personality: Option<String>,
    driver: String,
    profile_id: Option<i32>,
}

pub(crate) async fn read(
    tx: &mut Transaction<'_, Postgres>,
    id: i32,
    french: bool,
) -> Result<Option<Value>, InferenceError> {
    let Some(p) = sqlx::query_as::<_, Profile>(
        "SELECT a.code, a.first_name || ' ' || a.last_name AS name,
                t.label AS title, t.gender='M' AS male, a.avatar IS NOT NULL AS has_avatar,
                a.job_title, a.job_description, a.personality, lower(btrim(a.agent_driver)) AS driver, a.profile_id
         FROM public.agents a JOIN public.titles t ON t.id=a.title_id
         WHERE a.id=$1 AND a.deleted_at IS NULL FOR SHARE OF a,t",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)? else {return Ok(None)};
    let model = profile_selection::executor_label(tx, p.profile_id)
        .await
        .map_err(|_| InferenceError::Storage)?;
    let policy =
        DriverPolicy::for_driver(Some(&p.driver)).map_err(|_| InferenceError::Forbidden)?;
    let capabilities = configuration::native_capabilities(tx, &p.driver)
        .await
        .map_err(|_| InferenceError::Storage)?;
    let label = |fr: &'static str, en: &'static str| if french { fr } else { en };
    let flag = |enabled| {
        if enabled {
            label("oui", "yes")
        } else {
            label("non", "no")
        }
    };
    let mut lines = vec![if french {
        format!("Profil complet de l’agent (ID : {id}) :\n")
    } else {
        format!("Complete agent profile (ID: {id}):\n")
    }];
    let mut field = |fr, en, value: &str| {
        if !value.is_empty() {
            lines.push(format!("{}{}{}", label(fr, en), label(" : ", ": "), value));
        }
    };
    field("Code", "Code", &p.code);
    field(
        "URI du profil",
        "Profile URI",
        &format!("galaris://agent/{id}"),
    );
    if p.has_avatar {
        field(
            "URI de la photo (lecture avec image_read)",
            "Photo URI (read with image_read)",
            &format!("galaris://agent/{id}/avatar"),
        );
    }
    field("Nom", "Name", &p.name);
    let gender = if p.male {
        label("Homme", "Male")
    } else {
        label("Femme", "Female")
    };
    field("Fonction", "Title", &format!("{} ({gender})", p.title));
    field(
        "Intitulé du poste",
        "Job title",
        p.job_title.as_deref().unwrap_or_default(),
    );
    field(
        "Description",
        "Description",
        &p.job_description.unwrap_or_default().replace('\n', " "),
    );
    field(
        "Personnalité",
        "Personality",
        &p.personality.unwrap_or_default().replace('\n', " "),
    );
    if let Some((name, model)) = model {
        field("LLM attribué", "Assigned LLM", &format!("{name} ({model})"));
    }
    field("Driver de l’agent", "Agent driver", &p.driver);
    field(
        "Planner activé",
        "Planner enabled",
        flag(policy.use_planner),
    );
    field(
        "Appels vocaux",
        "Voice calling",
        flag(capabilities.contains("voice_calling")),
    );
    field(
        "Outils de fichiers",
        "File tools",
        flag(capabilities.contains("file_tools")),
    );
    field(
        "Exécution par console SSH",
        "SSH console execution",
        flag(capabilities.contains("console_execution")),
    );
    Ok(Some(json!({"agent_id":id,"profile":lines.join("\n")})))
}

/// A File Share URI addresses this live professional projection only. Keep the
/// field order stable because offsets apply to the indented JSON characters.
#[derive(serde::Serialize, FromRow)]
pub(crate) struct Resource {
    id: i32,
    pub(crate) title: String,
    job_title: Option<String>,
    job_description: Option<String>,
    personality: Option<String>,
    media_type: String,
    content_profile: String,
    content_profile_version: i32,
    resource_uri: String,
    avatar_uri: Option<String>,
}

pub(crate) async fn resource(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    id: i32,
) -> Result<Resource, InferenceError> {
    sqlx::query_as(concat!(
        "SELECT a.id, a.first_name || ' ' || a.last_name AS title, a.job_title, a.job_description,
            a.personality, 'text/html' AS media_type, 'rich-text' AS content_profile, 1 AS content_profile_version,
            'galaris://agent/'||a.id AS resource_uri,
            CASE WHEN a.avatar IS NOT NULL THEN 'galaris://agent/'||a.id||'/avatar' END AS avatar_uri ",
        include_str!("resource_scope.sql"),
        " FOR SHARE OF a,actor",
    ))
    .bind(id).bind(actor)
    .fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)
}

/// Pin the source of a delegated portrait without reading its professional
/// text or transferring any of the image across the database connection.
pub(super) async fn avatar_digest(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    id: i32,
    max_bytes: i32,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(concat!(
        "SELECT encode(sha256(a.avatar),'hex') ",
        include_str!("resource_scope.sql"),
        " AND octet_length(a.avatar) BETWEEN 1 AND $3 FOR SHARE OF a,actor",
    ))
    .bind(id)
    .bind(actor)
    .bind(max_bytes)
    .fetch_optional(&mut **tx)
    .await
}

/// A single read applies the same live scope and locks as a resource read.
pub(crate) async fn avatar(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    id: i32,
) -> Result<(&'static str, &'static str, Vec<u8>), InferenceError> {
    let bytes = sqlx::query_scalar::<_, Vec<u8>>(concat!(
        "SELECT a.avatar ",
        include_str!("resource_scope.sql"),
        " AND a.avatar IS NOT NULL FOR SHARE OF a,actor",
    ))
    .bind(id)
    .bind(actor)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    let media = crate::app::agent::management_read::avatar_mime(&bytes);
    let extension = match media {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => return Err(InferenceError::Storage),
    };
    Ok((media, extension, bytes))
}

pub(crate) async fn authorize_observation(
    tx: &mut Transaction<'_, Postgres>, actor: i32, ids: &[i32], avatar: bool,
) -> Result<(), InferenceError> {
    let rows = sqlx::query_scalar::<_, i32>(
        "SELECT a.id FROM public.agents a
         JOIN public.agents actor ON actor.id=$1 AND actor.deleted_at IS NULL
         WHERE a.deleted_at IS NULL AND a.id=ANY($2) AND (NOT $3 OR a.avatar IS NOT NULL)
         ORDER BY a.id FOR SHARE OF a,actor"
    )
    .bind(actor).bind(ids).bind(avatar)
    .fetch_all(&mut **tx).await.map_err(|_| InferenceError::Storage)?;
    (rows.len() == ids.len()).then_some(()).ok_or(InferenceError::Forbidden)
}

pub(crate) async fn resources(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<(i32, String, Option<String>)>, InferenceError> {
    // Search only the professional display name. strpos keeps '%' and '_'
    // literal and applies the same live directory scope before pagination.
    sqlx::query_as(
        "SELECT a.id, a.first_name || ' ' || a.last_name,
                CASE WHEN $4 <> '' THEN left(a.job_title,240) END
         FROM public.agents a JOIN public.agents actor ON actor.id=$1 AND actor.deleted_at IS NULL
         WHERE a.deleted_at IS NULL
           AND ($4 = '' OR strpos(lower(a.first_name || ' ' || a.last_name),lower($4)) > 0)
         ORDER BY a.id OFFSET $2 LIMIT $3 FOR SHARE OF a,actor",
    )
    .bind(actor)
    .bind(offset.max(0))
    .bind(limit.clamp(0, 501))
    .bind(query)
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)
}

/// The console browser runs in a read snapshot and selects just the title.
pub(crate) async fn browse(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    id: Option<&str>,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('id',a.id,'title',a.first_name||' '||a.last_name)
         FROM public.agents a JOIN public.agents actor ON actor.id=$1 AND actor.deleted_at IS NULL
         WHERE a.deleted_at IS NULL AND ($2::text IS NULL OR a.id=$2::text::integer)
         AND ($3='' OR strpos(lower(a.first_name||' '||a.last_name),lower($3))>0)
         ORDER BY a.id OFFSET $4 LIMIT $5",
    )
    .bind(actor)
    .bind(id)
    .bind(query)
    .bind(offset as i64)
    .bind(limit as i64)
    .fetch_all(&mut **tx)
    .await
}
