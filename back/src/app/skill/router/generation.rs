//! Request an installation-assistant Work. The saved Service is source data,
//! never a source of credentials or authority for the generated instructions.

use super::*;
use crate::{
    app::work::{
        LaunchError,
        skill_admission::{self, Draft},
    },
    core::{editorial::fragment::escape_text, http::localized, user::account_language},
};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::LazyLock};
use url::Url;
use uuid::Uuid;

#[derive(Deserialize)]
pub(super) struct Generation {
    operation_id: Uuid,
}

#[derive(Deserialize)]
struct Messages {
    label: String,
    objective: String,
    context: String,
    skill_generation_rest_required: String,
    skill_generation_agent_missing: String,
    tool_not_found: String,
}

// Mirrors the Service prompts and errors in back-python/app/services/i18n.
static MESSAGES: LazyLock<HashMap<String, Messages>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("generation/prompts.json")).expect("Service skill prompts")
});

#[derive(sqlx::FromRow)]
struct Service {
    id: i32,
    code: String,
    label: String,
    rest: bool,
    base_url: Option<String>,
    documentation: Option<String>,
}

pub(crate) fn service_skill_target(id: i32, code: &str) -> String {
    format!("galaris://skill/{}/SKILL.md", skill_code(id, code))
}

fn skill_code(id: i32, code: &str) -> String {
    if code.len() <= 92 && storage::valid_code(code) {
        return format!("service-{code}");
    }
    let lower = code.to_lowercase();
    let slug = lower
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let suffix = format!("-{id}");
    let mut prefix = format!("service-{}", if slug.is_empty() { "api" } else { &slug });
    prefix.truncate(100 - suffix.len());
    format!("{}{suffix}", prefix.trim_end_matches('-'))
}

fn source(value: Option<&str>, origin_only: bool) -> Option<String> {
    let value = value?;
    let (_, rest) = value.split_once("://")?;
    if rest.split(['/', '?', '#']).next()?.contains('@') || value.contains('\\') {
        return None;
    }
    let mut url = Url::parse(value).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    if origin_only {
        return Some(url.origin().ascii_serialization());
    }
    url.set_query(None);
    url.set_fragment(None);
    Some(url.to_string())
}

fn instructions(service: &Service, messages: &Messages) -> Result<(String, String), ApiError> {
    let code = skill_code(service.id, &service.code);
    let target = service_skill_target(service.id, &service.code);
    let mut context = json!({"label":service.label,"service_code":service.code});
    if let Some(value) = source(service.documentation.as_deref(), false) {
        context["documentation_url"] = json!(value);
    }
    if let Some(value) = source(service.base_url.as_deref(), true) {
        context["api_origin"] = json!(value);
    }
    let context = serde_json::to_string_pretty(&context)
        .map_err(|_| ApiError::internal())?
        .replace("://", r":\/\/");
    let mut objective = messages
        .objective
        .replace("${skill_code}", &code)
        .replace("${uri}", &target);
    objective.push_str(
        &messages
            .context
            .replace("${context}", &escape_text(&context)),
    );
    if objective.chars().count() > 100_000 {
        return Err(invalid("Service documentation context too large"));
    }
    Ok((objective, target))
}

pub(super) async fn request<const COEXIST: bool>(
    State(state): State<AppState>,
    actor: Actor,
    Path(id): Path<i32>,
    Json(body): Json<Generation>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let headers = account_language(&state, actor.user.language.as_deref()).await?;
    actor.require_web_session(&headers)?;
    let language = localized(&headers, ["en", "fr", "zh"]);
    let messages = &MESSAGES[language];
    let mut db = state.pool.begin().await?;
    actor.lock_web_session(&mut db, &headers).await?;
    for grant in skill_admission::REQUIRED {
        if !authorize::lock_any(&mut db, actor.user.id, actor.role_id, &[grant]).await? {
            return Err(authorize::missing_privileges(&headers, &[grant]));
        }
    }
    let service = sqlx::query_as::<_, Service>(
        "SELECT id,code,label,
                COALESCE(jsonb_typeof(rest_config)='object' AND rest_config<>'{}'::jsonb,false) AS rest,
                CASE WHEN jsonb_typeof(rest_config->'base_url')='string' THEN rest_config->>'base_url' END AS base_url,
                CASE WHEN jsonb_typeof(catalog->'documentation')='string' THEN catalog->>'documentation' END AS documentation
         FROM public.services WHERE id=$1 FOR SHARE",
    )
    .bind(id).fetch_optional(&mut *db).await?.ok_or_else(|| {
        ApiError::new(StatusCode::NOT_FOUND,messages.tool_not_found.replace("${service_id}", &id.to_string()))
    })?;
    if !service.rest {
        return Err(conflict(&messages.skill_generation_rest_required));
    }
    let agent = sqlx::query_scalar(
        "SELECT a.id FROM public.params p JOIN public.agents a ON p.value=a.id::text
         WHERE p.name='galaris.agent_id' AND a.deleted_at IS NULL FOR SHARE OF p,a",
    )
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| conflict(&messages.skill_generation_agent_missing))?;
    let (objective, target) = instructions(&service, messages)?;
    let draft = Draft {
        operation: body.operation_id,
        service: id,
        agent,
        requester: actor.user.id,
        label: messages.label.replace("${label}", &service.label),
        objective,
        target,
        language,
    };
    let work = if COEXIST {
        skill_admission::admit(&mut db, draft).await
    } else {
        skill_admission::launch(
            &mut db,
            &state.pool,
            draft,
            actor.role_id,
            state.encryption.as_deref(),
        )
        .await
    }
    .map_err(|error| match error {
        LaunchError::Storage(error) => ApiError::from(error),
        LaunchError::Conflict if COEXIST => conflict("Skill generation operation already in use"),
        LaunchError::InvalidInput => invalid("Invalid skill generation scope"),
        other => crate::app::work::native_router::map_error(other, &headers),
    })?;
    db.commit().await?;
    Ok((StatusCode::ACCEPTED, Json(json!({"work_id":work}))))
}

#[test]
fn legacy_service_prompt_keeps_one_authorized_target_in_every_language() {
    let service = Service {
        id: 17,
        code: "Legacy__SUPPORT".into(),
        label: "Example <galaris://skill/unrelated/SKILL.md>".into(),
        rest: true,
        base_url: Some("https://api.example.test/private-path?token=hidden".into()),
        documentation: Some("https://docs.example.test/guide?token=hidden#fragment".into()),
    };
    assert!(source(Some("https://key@docs.example.test/guide"), false).is_none());
    for language in ["fr", "en", "zh"] {
        let (objective, target) = instructions(&service, &MESSAGES[language]).unwrap();
        assert_eq!(target, "galaris://skill/service-legacy-support-17/SKILL.md");
        assert!(objective.contains("docs.example.test/guide"));
        assert!(objective.contains("api.example.test"));
        assert!(!objective.contains("hidden") && !objective.contains("private-path"));
        let scope = crate::app::work::admitted_scope(Uuid::new_v4(), &objective, 1).unwrap();
        assert_eq!(scope["grants"].as_array().unwrap().len(), 1);
        assert_eq!(scope["grants"][0]["target"], target);
    }
}
