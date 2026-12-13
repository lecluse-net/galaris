use axum::http::{HeaderMap, StatusCode};
use sqlx::PgConnection;

use super::{AgentCreate, invalid_body};
use crate::core::http::{ApiError, localized};

pub(super) async fn validate(
    db: &mut PgConnection,
    manager: i32,
    data: &AgentCreate,
    headers: &HeaderMap,
) -> Result<Option<String>, ApiError> {
    let active = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.users WHERE id=$1 AND is_active FOR SHARE",
    )
    .bind(manager)
    .fetch_optional(&mut *db)
    .await?;
    if active.is_none() {
        return Err(bad_selection(
            headers,
            [
                "Choose an active human manager",
                "Choisissez un gestionnaire humain actif",
                "请选择当前有效的人工管理者",
            ],
        ));
    }
    validate_title(db, data.title_id, headers).await?;
    validate_profiles(db, [data.profile_id, data.fallback_profile_id], headers).await?;
    validate_teams(db, &data.team_ids, headers).await?;
    validate_voice(db, data.voice.as_deref(), headers).await
}

pub(in crate::app::agent) async fn validate_title(
    db: &mut PgConnection,
    title_id: i32,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let title = sqlx::query_scalar::<_, i32>("SELECT id FROM public.titles WHERE id=$1 FOR SHARE")
        .bind(title_id)
        .fetch_optional(&mut *db)
        .await?;
    if title.is_none() {
        return Err(bad_selection(
            headers,
            ["Unknown title", "Titre inconnu", "未知称谓"],
        ));
    }
    Ok(())
}

pub(in crate::app::agent) async fn validate_profiles(
    db: &mut PgConnection,
    profiles: [Option<i32>; 2],
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let mut profiles: Vec<_> = profiles.into_iter().flatten().collect();
    profiles.sort_unstable();
    profiles.dedup();
    if !profiles.is_empty() {
        let found = sqlx::query_scalar::<_, i32>(
            "SELECT id FROM public.llm_profiles WHERE id=ANY($1) ORDER BY id FOR SHARE",
        )
        .bind(&profiles)
        .fetch_all(&mut *db)
        .await?;
        if found != profiles {
            return Err(bad_selection(
                headers,
                [
                    "Unknown inference profile",
                    "Profil d’inférence inconnu",
                    "未知推理配置",
                ],
            ));
        }
    }
    Ok(())
}

pub(in crate::app::agent) async fn validate_teams(
    db: &mut PgConnection,
    team_ids: &[i32],
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    if !team_ids.is_empty() {
        let found = sqlx::query_scalar::<_, i32>(
            "SELECT id FROM public.agent_groups WHERE id=ANY($1) AND deleted_at IS NULL
             ORDER BY id FOR UPDATE",
        )
        .bind(team_ids)
        .fetch_all(&mut *db)
        .await?;
        if found != team_ids {
            return Err(bad_selection(
                headers,
                ["Unknown team", "Équipe inconnue", "未知团队"],
            ));
        }
    }
    Ok(())
}

pub(in crate::app::agent) async fn validate_voice(
    db: &mut PgConnection,
    voice: Option<&str>,
    headers: &HeaderMap,
) -> Result<Option<String>, ApiError> {
    let Some(value) = voice.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let (model, capability, canonical) =
        voice_selection(value).ok_or_else(|| invalid_body(headers))?;
    let found = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.llms WHERE id=$1 AND deleted_at IS NULL
           AND service_capabilities ? $2 FOR SHARE",
    )
    .bind(model)
    .bind(capability)
    .fetch_optional(db)
    .await?;
    if found.is_none() {
        return Err(bad_selection(
            headers,
            [
                "The selected model does not provide this voice mode",
                "Le modèle choisi ne fournit pas ce mode vocal",
                "所选模型不支持此语音模式",
            ],
        ));
    }
    Ok(Some(canonical))
}

pub(crate) fn voice_selection(raw: &str) -> Option<(i32, &'static str, String)> {
    let integer = |value: &str| {
        value
            .bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| value.parse::<i32>().ok().filter(|id| *id > 0))
            .flatten()
    };
    if let Some(model) = raw.strip_prefix("tts:") {
        let id = integer(model)?;
        return Some((id, "speech", format!("tts:{id}")));
    }
    let (model, value) = raw.strip_prefix("realtime:")?.split_once(':')?;
    let id = integer(model)?;
    // URL encoding here is not form encoding. Retain literal plus signs and
    // treat the whole suffix as one value rather than parsing its separators.
    let encoded = format!("v={}", value.replace('+', "%2B").replace('&', "%26"));
    let (_, value) = url::form_urlencoded::parse(encoded.as_bytes()).next()?;
    let value = value.trim();
    if value.is_empty() || value.contains('\0') {
        return None;
    }
    let canonical = realtime_selection(id, value);
    (canonical.len() <= 512).then_some((id, "realtime_conversation", canonical))
}

pub(in crate::app::agent) fn realtime_selection(id: i32, value: &str) -> String {
    let quoted = value
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect::<String>();
    format!("realtime:{id}:{quoted}")
}

fn bad_selection(headers: &HeaderMap, messages: [&str; 3]) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, localized(headers, messages))
}
