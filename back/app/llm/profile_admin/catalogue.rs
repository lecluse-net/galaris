//! Discovery only. Reading model metadata does not admit a paid inference.
//! Keep managed principal, assignment and run locks through the catalogue read.
use super::*;
use crate::core::store::Store;
use crate::app::{
    llm::api_access::{require_llm_api, runtime_required},
    services::runtime_grants,
};
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};

type Authenticate = for<'a, 'db> fn(
    &'a mut Transaction<'db, Postgres>, &'a str,
) -> crate::core::events::Reply<'a, Result<Option<(i32, i32)>, sqlx::Error>>;

pub(crate) static AUTHENTICATE: std::sync::OnceLock<Authenticate> = std::sync::OnceLock::new();

pub(crate) enum Scope<'a> {
    User(&'a PgPool),
    Managed(Transaction<'static, Postgres>),
}

pub(crate) async fn scope<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
    key: Option<&str>,
) -> Result<Scope<'a>, ApiError> {
    let invalid_token = || crate::app::llm::api_access::invalid_token(headers);
    let bearer = key
        .or_else(|| {
            headers
                .get(axum::http::header::AUTHORIZATION)?
                .to_str()
                .ok()?
                .strip_prefix("Bearer ")
        })
        .filter(|value| !value.is_empty())
        .ok_or_else(invalid_token)?;
    let deep = headers.contains_key("x-galaris-deep-context");
    if deep && headers.contains_key("x-galaris-run-context") {
        return Err(runtime_required(headers));
    }
    let name = if deep {
        "x-galaris-deep-context"
    } else {
        "x-galaris-run-context"
    };
    let mut contexts = headers.get_all(name).iter();
    let context = contexts.next();
    if !bearer.starts_with("mcp_") {
        if context.is_some() {
            return Err(runtime_required(headers));
        }
        let actor = Actor::authenticate(state, headers, bearer)
            .await
            .map_err(|error| {
                if error.status() == StatusCode::UNAUTHORIZED {
                    invalid_token()
                } else {
                    error
                }
            })?;
        require_llm_api(state, &actor, headers).await?;
        return Ok(Scope::User(&state.pool));
    }
    let unavailable = || runtime_required(headers);
    let credential = context
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty() && s.len() <= 1024)
        .ok_or_else(unavailable)?;
    if contexts.next().is_some()
        || headers.get_all("authorization").iter().count()
            + headers.get_all("x-api-key").iter().count()
            != 1
    {
        return Err(unavailable());
    }
    let encryption = state.encryption.as_deref().ok_or_else(unavailable)?;
    let mut tx = state.pool.begin().await?;
    #[cfg(test)]
    crate::bind_domain_adapters();
    let authenticate = AUTHENTICATE.get().expect("Managed catalogue authentication binding");
    let (agent, token) = authenticate(&mut tx, bearer)
        .await?
        .ok_or_else(unavailable)?;
    if deep {
        runtime_grants::runtime_gateway(&mut tx, encryption, credential, agent, token, true)
            .await?
            .ok_or_else(unavailable)?;
    } else {
        runtime_grants::resolve(&mut tx, encryption, credential, agent, token)
            .await?
            .ok_or_else(unavailable)?;
    }
    Ok(Scope::Managed(tx))
}

type Selector = (String, Option<i32>, String);

static SELECTORS: Store<(), Vec<Selector>> = Store::new(
    &["llm_profiles", "llms", "llm_providers"],
    1,
    256 * 1024,
    |_, rows| {
        if rows.is_empty() || rows.len() > 7 * 256 {
            return usize::MAX;
        }
        let bytes = size_of::<Vec<Selector>>().saturating_add(rows.capacity().saturating_mul(size_of::<Selector>()));
        rows.iter().fold(bytes, |n, (id, _, capability)| {
            n.saturating_add(id.capacity()).saturating_add(capability.capacity())
        })
    },
);

async fn selector_rows(db: impl PgExecutor<'_>) -> Result<Vec<Selector>, sqlx::Error> {
    sqlx::query_as(
        "SELECT p.code || '/' || x.usage,l.context_length,x.capability FROM public.llm_profiles p
        CROSS JOIN LATERAL (VALUES (1,'text/ultra-low','chat',p.text_ultra_low_llm_id),
            (2,'text/low','chat',p.text_low_llm_id),(3,'text/standard','chat',p.text_standard_llm_id),
            (4,'text/default','chat',p.text_standard_llm_id),(5,'text/high','chat',p.text_high_llm_id),
            (6,'embedding/default','embedding',p.vector_llm_id),(7,'decision/default','decision',p.decision_llm_id))
        AS x(position,usage,capability,model_id)
        JOIN public.llms l ON l.id=x.model_id AND l.deleted_at IS NULL
        JOIN public.llm_providers c ON c.id=l.llm_provider_id AND c.deleted_at IS NULL
            AND (c.is_active OR (x.capability='chat' AND c.catalog_code=$1))
        WHERE l.primary_capability=x.capability OR l.service_capabilities ? x.capability
        ORDER BY p.code,x.position",
    )
    .bind(crate::modules::SUBSCRIPTION.code)
    .fetch_all(db)
    .await
}

impl Scope<'_> {
    pub(super) async fn selectors(
        self,
        capabilities: &[&str],
    ) -> Result<Vec<(String, Option<i32>)>, ApiError> {
        let rows = match self {
            Self::User(pool) => SELECTORS.get_or_try_init(pool, (), || selector_rows(pool)).await?,
            Self::Managed(mut tx) => {
                let rows = selector_rows(&mut *tx).await?;
                tx.commit().await?;
                rows.into()
            }
        };
        Ok(rows.iter().filter(|(_, _, cap)| capabilities.contains(&cap.as_str()))
            .map(|(id, length, _)| (id.clone(), *length))
            .collect())
    }

    pub(crate) async fn models(
        self,
    ) -> Result<Vec<(String, String, Option<i32>, String)>, ApiError> {
        let rows = match self {
            Self::User(pool) => discovery::models(pool).await?,
            Self::Managed(mut tx) => {
                let rows = discovery::models_in(&mut *tx).await?;
                tx.commit().await?;
                rows.into()
            }
        };
        Ok(rows.iter().filter(|m| m.chat).filter_map(|m| {
            Some((m.code.clone(), m.label.clone(), m.context_length, m.provider.clone()?))
        }).collect())
    }
}
