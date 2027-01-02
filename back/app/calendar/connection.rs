//! Select a Calendar protocol connection within the caller's authorized account scope.

use std::{collections::BTreeMap, fmt};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, PgConnection};

use crate::{app::connection::{catalogue::CalendarSettings, runtime}, core::crypto::Encryption};

#[derive(Debug)]
pub(crate) enum CalendarConnectionError {
    Unavailable,
    Ambiguous,
    InvalidConfiguration,
    InvalidSecret,
    Database(sqlx::Error),
}

impl fmt::Display for CalendarConnectionError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Unavailable => "No matching active Calendar connection is available",
            Self::Ambiguous => "Select one exact active Calendar connection",
            Self::InvalidConfiguration => "Invalid Calendar Service configuration",
            Self::InvalidSecret => "The Calendar connection secret could not be resolved",
            Self::Database(_) => "The Calendar connection could not be read",
        })
    }
}

impl std::error::Error for CalendarConnectionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            _ => None,
        }
    }
}

impl From<sqlx::Error> for CalendarConnectionError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ManagementScope {
    Personal,
    Team,
    All,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ProviderConfig {
    settings: BTreeMap<String, String>,
    param_map: BTreeMap<String, String>,
}

#[derive(FromRow)]
struct Candidate {
    id: i32,
    code: String,
    native: bool,
    config: Option<Value>,
}

pub(crate) struct CalendarConnection {
    pub(crate) id: i32,
    pub(crate) agent_id: Option<i32>,
    user_id: Option<i32>,
    pub(crate) service_code: String,
    stored_config: Option<Value>,
    provider: Option<ProviderConfig>,
}

impl CalendarConnection {
    pub(crate) fn is_native(&self) -> bool {
        self.provider.is_none()
    }

    pub(crate) fn setting(&self, name: &str) -> Option<&str> {
        self.provider
            .as_ref()?
            .settings
            .get(name)
            .map(String::as_str)
    }

    pub(crate) fn maps(&self, role: &str) -> bool {
        self.provider
            .as_ref()
            .is_some_and(|provider| provider.param_map.contains_key(role))
    }

    /// Settings are fixed by the Service. A role reads only its mapped ordinary
    /// connection parameter, after rechecking the live account binding.
    #[cfg(test)]
    pub(crate) async fn parameter(
        &self,
        db: &mut PgConnection,
        role: &str,
        encryption: Option<&Encryption>,
    ) -> Result<Option<String>, CalendarConnectionError> {
        Ok(self.parameters(db, &[role], encryption).await?.remove(role))
    }

    pub(crate) async fn parameters<'a>(
        &self,
        db: &mut PgConnection,
        roles: &[&'a str],
        encryption: Option<&Encryption>,
    ) -> Result<BTreeMap<&'a str, String>, CalendarConnectionError> {
        let values = self.live_values(db).await?;
        let mut result = BTreeMap::new();
        let Some(provider) = &self.provider else {
            return Ok(result);
        };
        for &role in roles {
            let Some(name) = provider.param_map.get(role) else {
                continue;
            };
            if matches!(role, "url" | "password" | "client_secret")
                && values.schema["params"][name]["type"].as_str() != Some("password")
            {
                return Err(CalendarConnectionError::InvalidConfiguration);
            }
            if let Some(value) = values
                .effective_value(name, encryption)
                .map_err(|_| CalendarConnectionError::InvalidSecret)?
            {
                result.insert(role, value);
            }
        }
        Ok(result)
    }

    /// This is a local delegation value, not a permission grant. The caller
    /// still resolves Agent teams and checks function or resource permissions.
    pub(crate) async fn management_scope(
        &self,
        db: &mut PgConnection,
    ) -> Result<Option<ManagementScope>, CalendarConnectionError> {
        if !self.is_native() {
            return Ok(None);
        }
        let values = self.live_values(db).await?;
        Ok(match values.management_scope().unwrap_or("personal") {
            "personal" => Some(ManagementScope::Personal),
            "team" => Some(ManagementScope::Team),
            "all" => Some(ManagementScope::All),
            _ => None,
        })
    }

    async fn live_values(
        &self,
        db: &mut PgConnection,
    ) -> Result<runtime::ConnectionValues, CalendarConnectionError> {
        runtime::account_values(
            db,
            self.id,
            self.agent_id,
            self.user_id,
            &self.service_code,
            self.is_native(),
            self.stored_config.as_ref(),
        )
        .await?
        .ok_or(CalendarConnectionError::Unavailable)
    }
}

/// A pre-bound resource connection must be supplied as `requested`. No fallback
/// to the system Agenda is allowed when an account was explicitly chosen.
pub(crate) async fn resolve(
    db: &mut PgConnection,
    agent_id: i32,
    requested: Option<i32>,
    service_code: Option<&str>,
    native_only: bool,
) -> Result<CalendarConnection, CalendarConnectionError> {
    resolve_owner(
        db,
        Some(agent_id),
        None,
        requested,
        service_code,
        native_only,
    )
    .await
}

pub(crate) async fn resolve_owner(
    db: &mut PgConnection,
    agent_id: Option<i32>,
    user_id: Option<i32>,
    requested: Option<i32>,
    service_code: Option<&str>,
    native_only: bool,
) -> Result<CalendarConnection, CalendarConnectionError> {
    let rows = sqlx::query_as::<_, Candidate>(
        "SELECT c.id, s.code, (s.code='calendar' AND NOT s.can_disable) AS native, s.calendar_config AS config
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         LEFT JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE ((a.id=$1 AND $5::integer IS NULL) OR (c.user_id=$5 AND $1 IS NULL AND c.id=$2)) AND c.active AND ($2::integer IS NULL OR c.id=$2)
           AND ($3::text IS NULL OR s.code=$3)
           AND ((s.code='calendar' AND NOT s.can_disable)
                OR (NOT $4 AND s.calendar_config IS DISTINCT FROM 'null'::jsonb AND s.calendar_config IS NOT NULL))
         ORDER BY (s.code='calendar' AND NOT s.can_disable) DESC, c.id LIMIT 2",
    )
    .bind(agent_id)
    .bind(requested)
    .bind(service_code)
    .bind(native_only).bind(user_id)
    .fetch_all(db)
    .await?;
    let candidate = match rows.as_slice() {
        [] => return Err(CalendarConnectionError::Unavailable),
        [only] => only,
        [first, second]
            if requested.is_none() && service_code.is_none() && first.native && !second.native =>
        {
            first
        }
        _ => return Err(CalendarConnectionError::Ambiguous),
    };
    let provider = if candidate.native {
        None
    } else {
        let config = candidate
            .config
            .clone()
            .ok_or(CalendarConnectionError::InvalidConfiguration)?;
        Some(
            serde_json::from_value(config)
                .map_err(|_| CalendarConnectionError::InvalidConfiguration)?,
        )
    };
    Ok(CalendarConnection {
        id: candidate.id,
        agent_id,
        user_id,
        service_code: candidate.code.clone(),
        stored_config: candidate.config.clone(),
        provider,
    })
}

#[derive(FromRow, Serialize)]
pub(crate) struct CalendarConnectionOption {
    pub(crate) id: i32,
    pub(crate) agent_id: Option<i32>,
    pub(crate) label: String,
}

/// Keep inactive agent accounts available for repair. The signed-in user's
/// built-in calendar is provisioned separately from their active providers.
pub(crate) async fn options_for_manager(
    db: &mut PgConnection,
    user: i32,
    global: bool,
) -> Result<Vec<CalendarConnectionOption>, sqlx::Error> {
    sqlx::query_as(
        "SELECT c.id,c.agent_id,
                CASE WHEN c.user_id=$1 THEN s.label ELSE a.first_name || ' ' || a.last_name || kind.suffix END AS label
         FROM public.connections c LEFT JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         JOIN public.services s ON s.id=c.service_id
         CROSS JOIN LATERAL (VALUES (0, s.code='calendar', ''),
                                    (1, s.calendar_config <> 'null'::jsonb, ' · ' || s.label))
                    AS kind(rank, supported, suffix)
         WHERE kind.supported AND (
           (a.id IS NOT NULL AND (a.user_id=$1 OR $2)) OR
           (c.user_id=$1 AND c.active AND kind.rank=1 AND s.code<>'calendar'))
         ORDER BY kind.rank,c.id",
    )
    .bind(user)
    .bind(global)
    .fetch_all(db)
    .await
}

pub(crate) async fn probe_owner(
    db: &sqlx::PgPool,
    id: i32,
) -> Result<Option<(Option<i32>, Option<i32>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT c.agent_id,c.user_id FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.id=$1 AND jsonb_typeof(s.calendar_config)='object'",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// The Agent domain supplies the human's management scope. `None` represents
/// an explicitly global scope. This projection never reads credentials.
#[cfg(test)]
pub(crate) async fn options(
    db: &mut PgConnection,
    managed_agents: Option<&[i32]>,
) -> Result<Vec<CalendarConnectionOption>, sqlx::Error> {
    sqlx::query_as(
        "SELECT c.id, c.agent_id, a.first_name || ' ' || a.last_name ||
                CASE WHEN s.code='calendar' THEN '' ELSE ' · ' || s.label END AS label
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         WHERE ($1::integer[] IS NULL OR c.agent_id=ANY($1))
           AND ((s.code='calendar' AND NOT s.can_disable) OR jsonb_typeof(s.calendar_config)='object')
         ORDER BY (s.code <> 'calendar'), c.id",
    )
    .bind(managed_agents)
    .fetch_all(db)
    .await
}

pub(crate) async fn calendar_settings(
    db: &mut sqlx::PgConnection,
    id: i32,
    agent: Option<i32>,
    user: Option<i32>,
    key: &Encryption,
) -> Option<CalendarSettings> {
    let source = resolve_owner(db, agent, user, Some(id), None, false).await.ok()?;
    let roles = ["url", "username", "client_id", "client_secret"];
    let values = source.parameters(db, &roles, Some(key)).await.ok()?;
    let mapped = roles.into_iter().filter(|name| source.maps(name)).collect();
    let settings = [
        "source_kind", "auth_type", "tenant", "issuer", "authorization_endpoint",
        "token_endpoint", "scope",
    ].into_iter().filter_map(|name| Some((name, source.setting(name)?.to_owned()))).collect();
    Some(CalendarSettings { settings, mapped, values })
}
