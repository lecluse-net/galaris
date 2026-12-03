//! Personal model selection for the editor microphone, never an Agent route.

use std::time::Duration;

use galaris_database::{Error, PgConnection, Postgres, Transaction, query, query_scalar};
use tokio::sync::{Semaphore, SemaphorePermit};

use crate::{
    dbadmin::CURRENT_PARAM,
    standalone_transcription::{self as stt, Admission, Audio, Model},
};

static BUFFERS: Semaphore = Semaphore::const_new(4);

/// Bound the full media buffers before parsing, including snapshots waiting for
/// provider capacity. An OpenRouter request temporarily encodes one in base64.
pub async fn buffer() -> Option<SemaphorePermit<'static>> {
    tokio::time::timeout(Duration::from_secs(30), BUFFERS.acquire()).await.ok()?.ok()
}

pub enum Selection {
    Missing,
    Unsupported,
    Ready { profile: i32, model: Model },
}

async fn select(db: &mut PgConnection, user: i32, reserve: bool) -> Result<Selection, Error> {
    let update = if reserve { " FOR SHARE" } else { "" };
    let personal = query_scalar::<_, Option<i32>>(&format!(
        "SELECT profile_id FROM public.user_llm_preferences WHERE user_id=$1{update}"
    )).bind(user).fetch_optional(&mut *db).await?.flatten();
    let profile = if let Some(personal) = personal {
        personal
    } else {
        let current = query_scalar::<_, Option<String>>(&format!("SELECT value FROM public.params WHERE name=$1{update}"))
            .bind(CURRENT_PARAM).fetch_optional(&mut *db).await?.flatten();
        let Some(profile) = current.as_deref().and_then(|value| value.trim().parse::<i32>().ok()) else {
            return Ok(Selection::Missing);
        };
        profile
    };
    let locks = if reserve { " FOR NO KEY UPDATE OF p FOR SHARE OF f,l" } else { "" };
    let sql = format!(
        r#"SELECT l.id, l.llm_name, l.resource_type, l.is_subscription,
                  l.cost_per_input_token, l.cost_per_cached_input_token, l.cost_per_output_token,
                  p.id AS provider, p.name, p.base_url, p.api_key, p.catalog_code, p.provider_type,
                  p.user_id, p.oauth_credentials, p.configuration
           FROM public.llm_profiles f JOIN public.llms l ON l.id=f.transcription_llm_id
           JOIN public.llm_providers p ON p.id=l.llm_provider_id
           WHERE f.id=$1 AND l.deleted_at IS NULL AND p.deleted_at IS NULL AND p.is_active
               AND l.service_capabilities @> '["transcription"]'::jsonb{locks}"#
    );
    let Some(row) = query(&sql).bind(profile).fetch_optional(db).await? else { return Ok(Selection::Missing) };
    Ok(match stt::model_from_row(&row, true)? {
        stt::Selection::Model(model) => Selection::Ready { profile, model },
        stt::Selection::Missing => Selection::Missing,
        stt::Selection::Unsupported => Selection::Unsupported,
    })
}

/// Already authenticated user's current exact selection, without authorizing a call.
pub async fn selected(db: &mut PgConnection, user: i32) -> Result<Selection, Error> {
    select(db, user, false).await
}

/// Freeze the selected resource in the same writer transaction as the call permit.
pub async fn lock_selected(tx: &mut Transaction<'_, Postgres>, user: i32) -> Result<Selection, Error> {
    select(tx, user, true).await
}

pub async fn reserve(
    tx: &mut Transaction<'_, Postgres>, model: Model, key: String, user: i32, audio: &Audio,
) -> Result<Admission, Error> {
    stt::reserve_for(tx, model, key, None, user, audio).await
}
