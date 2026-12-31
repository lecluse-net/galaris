//! Personal ChatGPT assignments share the legacy assignment lock. A former
//! transport identity must never resolve to its successor's OAuth credential.

use crate::core::authorize::ActorGrants as _;
use super::*;

type Tx<'a> = Transaction<'a, Postgres>;

pub(super) async fn lock_editor(
    tx: &mut Tx<'_>,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    sqlx::query("SELECT pg_advisory_xact_lock(5497933, 2)")
        .execute(&mut **tx)
        .await?;
    actor.lock_grant(tx, headers, EDIT).await
}

async fn require_present(tx: &mut Tx<'_>, id: i32) -> Result<(), ApiError> {
    let present: bool = sqlx::query_scalar(
        "SELECT chatgpt_configured OR is_active OR subscription_acknowledged
        OR NULLIF(oauth_credentials,'') IS NOT NULL FROM public.llm_providers WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await?;
    if present { Ok(()) } else { Err(not_found(id)) }
}

pub(super) async fn retire(tx: &mut Tx<'_>, actor: i32, id: i32) -> Result<(), ApiError> {
    require_present(tx, id).await?;
    sqlx::query("UPDATE public.llm_providers SET user_id=NULL,is_active=false,
        subscription_acknowledged=false,oauth_credentials=NULL,oauth_device_challenge=NULL,
        chatgpt_configured=false,updated_at=now(),updated_by=$2 WHERE id=$1 AND catalog_code=$3")
        .bind(id).bind(actor).bind(crate::modules::SUBSCRIPTION.code).execute(&mut **tx).await?;
    Ok(())
}

async fn reserve(tx: &mut Tx<'_>, user: Option<i32>) -> Result<(), ApiError> {
    let Some(user) = user else { return Ok(()) };
    if crate::core::user::lock_active(tx, user).await?.is_none() {
        return Err(invalid("The subscription owner must be an active user"));
    }
    let previous: Option<(i32,bool)> = sqlx::query_as("SELECT id,chatgpt_configured OR is_active OR subscription_acknowledged
        OR NULLIF(oauth_credentials,'') IS NOT NULL FROM public.llm_providers WHERE catalog_code=$2
        AND user_id=$1 AND deleted_at IS NULL FOR UPDATE").bind(user).bind(crate::modules::SUBSCRIPTION.code).fetch_optional(&mut **tx).await?;
    match previous {
        Some((_, true)) => return Err(invalid("This user already has a ChatGPT connection")),
        Some((id, false)) => {
            sqlx::query("UPDATE public.llm_providers SET user_id=NULL, oauth_device_challenge=NULL WHERE id=$1")
                .bind(id).execute(&mut **tx).await?;
        }
        None => (),
    }
    Ok(())
}

async fn fresh(tx: &mut Tx<'_>, name: &str) -> Result<Provider, ApiError> {
    let used = sqlx::query_scalar("SELECT name FROM public.llm_providers WHERE deleted_at IS NULL")
        .fetch_all(&mut **tx)
        .await?;
    let profile = crate::modules::SUBSCRIPTION;
    let mut provider = new_provider(
        &available_name(&used, name),
        profile.provider_type,
        profile.base_url,
        Some(CHATGPT),
    )?;
    // Only an explicitly administered card survives without consent or
    // credentials. A user who withdraws a personal opt-in must see no card.
    provider.chatgpt_configured = true;
    Ok(provider)
}

fn set_label(provider: &mut Provider, label: &str) -> Result<(), ApiError> {
    let label = label.trim();
    if label.chars().count() > 100 {
        return Err(invalid("Connection labels cannot exceed 100 characters"));
    }
    let settings = provider
        .configuration
        .as_object_mut()
        .ok_or_else(ApiError::internal)?;
    if label.is_empty() {
        settings.remove("connection_label");
    } else {
        settings.insert("connection_label".into(), json!(label));
    }
    Ok(())
}

pub(super) async fn create(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    data: Configuration,
) -> Result<Provider, ApiError> {
    let mut tx = state.pool.begin().await?;
    lock_editor(&mut tx, actor, headers).await?;
    let owner = data.user_id.flatten();
    reserve(&mut tx, owner).await?;
    let mut provider = fresh(&mut tx, crate::modules::SUBSCRIPTION.display_name).await?;
    if let Some(label) = data.connection_label {
        set_label(&mut provider, &label)?;
    }
    provider.user_id = owner;
    provider.subscription_acknowledged =
        data.subscription_acknowledged == Some(true) && owner.is_none_or(|id| id == actor.user.id);
    provider.is_active =
        provider.subscription_acknowledged && owner.is_some() && data.is_active.unwrap_or(true);
    let result = insert(&mut tx, &provider, actor.user.id).await?;
    crate::core::store::commit(tx, &state.pool, &["llm_providers"]).await?;
    Ok(result)
}

pub(super) async fn update(
    tx: &mut Tx<'_>,
    state: &AppState,
    actor: i32,
    mut provider: Provider,
    data: Update,
) -> Result<Provider, ApiError> {
    require_present(tx, provider.id).await?;
    let mut config = data.configuration;
    let narrow = data.name.is_none()
        && data.base_url.is_none()
        && data.transcription_base_url.is_none()
        && data.provider_type.is_none()
        && config.api_key.is_none()
        && config.management_api_key.is_none()
        && config.configuration.is_none()
        && config.max_concurrent_calls.is_none();
    if let Some(label) = &config.connection_label {
        set_label(&mut provider, label)?;
        if narrow
            && config.user_id.is_none()
            && config.is_active.is_none()
            && config.subscription_acknowledged.is_none()
        {
            return persist(tx, &provider, actor).await;
        }
    }
    if let Some(owner) = config.user_id
        && owner != provider.user_id
    {
        if !narrow || config.is_active.is_some() || config.subscription_acknowledged.is_some() {
            return Err(invalid("Assign a ChatGPT connection separately"));
        }
        reserve(tx, owner).await?;
        provider.subscription_acknowledged &= present(provider.oauth_credentials.as_deref());
        if provider.user_id.is_some() {
            let mut successor = fresh(tx, &provider.name).await?;
            successor.user_id = owner;
            successor.configuration = provider.configuration;
            successor.oauth_credentials = provider.oauth_credentials;
            successor.is_active = provider.is_active;
            successor.subscription_acknowledged = provider.subscription_acknowledged;
            retire(tx, actor, provider.id).await?;
            return insert(tx, &successor, actor).await;
        }
        provider.user_id = owner;
    } else if narrow
        && config.user_id.is_none()
        && config.subscription_acknowledged.is_none()
        && config.is_active.is_some()
    {
        provider.is_active = config.is_active == Some(true);
    } else if narrow
        && provider.user_id.is_none()
        && config.user_id.is_none()
        && config.is_active.is_none()
        && config.subscription_acknowledged.is_some()
    {
        provider.subscription_acknowledged = config.subscription_acknowledged == Some(true);
        if !provider.subscription_acknowledged {
            provider.is_active = false;
            provider.oauth_credentials = None;
        }
    } else {
        if provider.user_id != Some(actor) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "Only the owner can configure this subscription",
            ));
        }
        let limit = config.max_concurrent_calls.take();
        apply_configuration(tx, state, &mut provider, config).await?;
        if let Some(limit) = limit {
            super::super::provider_capacity::configure(tx, limit).await?;
        }
    }
    persist(tx, &provider, actor).await
}
