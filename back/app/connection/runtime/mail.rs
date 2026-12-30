//! Personal mailbox selection is independent of permission to administer
//! another human's connections. Audience and scope are checked on each read.

use super::{ConnectionValues, ManagedMailAccount, parameters};
use crate::{
    app::{
        connection::{management_read::Metadata, management_write},
        services::management_read::{
            CONNECTION_COLUMNS, is_sealed_connection_value, mail_configuration_from_row,
        },
    },
    core::{http::ApiError, user::Actor},
};
use axum::http::HeaderMap;
use serde_json::Value;
use sqlx::{FromRow, PgConnection, Postgres, Row, Transaction, types::Json};

/// Determine which authorization path must run before loading settings.
/// A personal account has no agent. A missing or inactive account has no path.
pub(crate) async fn active_mail_agent(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<Option<i32>>, sqlx::Error> {
    // Pin personal settings before the subsequent statement reads parameters.
    // Managed accounts use the stronger Service → account → agent write path.
    sqlx::query_scalar(
        "SELECT c.agent_id FROM public.connections c WHERE c.id=$1 AND c.active
         AND (c.agent_id IS NOT NULL OR EXISTS (
             SELECT FROM public.connections own JOIN public.services s ON s.id=own.service_id
             WHERE own.id=c.id AND own.user_id IS NOT NULL AND own.active FOR SHARE OF own,s
         ))",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

enum Source<'a> {
    Personal,
    Managed(&'a Metadata),
    Agent {
        agent: i32,
        shared: bool,
        service: i32,
        code: &'a str,
        consent: bool,
    },
    Diagnostic {
        agent: i32,
        service: i32,
    },
    Indexed {
        agent: i32,
        code: &'a str,
    },
}

struct Mailbox {
    service: i32,
    user: Option<i32>,
    code: String,
    protocol: Value,
    multiple: bool,
    values: ConnectionValues,
    consent: Option<Value>,
}

impl Source<'_> {
    /// Normalize options, consent metadata and credentials from one exact
    /// account in the caller's snapshot. Only live provider reads need locks.
    async fn load(self, db: &mut PgConnection, id: i32) -> Result<Option<Mailbox>, sqlx::Error> {
        let allow_inactive = matches!(&self, Self::Managed(_));
        let (agent, service, code, consent, guard, lock) = match self {
            Self::Managed(account) => (
                Some(account.agent_id),
                Some(account.service_id),
                None,
                false,
                "c.agent_id=$2",
                false,
            ),
            Self::Personal => (
                None,
                None,
                None,
                false,
                "EXISTS(SELECT FROM public.users u WHERE u.id=c.user_id AND u.is_active)",
                true,
            ),
            Self::Agent {
                agent,
                shared,
                service,
                code,
                consent,
            } => (
                (!shared).then_some(agent),
                Some(service),
                Some(code),
                consent,
                if shared {
                    "c.user_id IS NOT NULL"
                } else {
                    "c.agent_id=$2"
                },
                true,
            ),
            Self::Diagnostic { agent, service } => (
                Some(agent),
                Some(service),
                None,
                false,
                "EXISTS(SELECT FROM public.agents a WHERE c.agent_id=a.id AND a.deleted_at IS NULL)",
                false,
            ),
            Self::Indexed { agent, code } => {
                (Some(agent), None, Some(code), true, "c.agent_id=$2", false)
            }
        };
        let locks = if lock { "FOR SHARE OF c,s" } else { "" };
        let Some(row) = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT c.service_id,c.user_id,{CONNECTION_COLUMNS},can_disable,global_params,
                    CASE WHEN $5 THEN work_config END AS work_config,
                    coalesce((SELECT jsonb_object_agg(p.param_name,p.param_value)
                              FROM public.connection_params p WHERE p.connection_id=c.id),'{{}}') AS locals
             FROM public.connections c JOIN public.services s ON s.id=c.service_id
             WHERE c.id=$1 AND (c.active OR $6) AND jsonb_typeof(s.mail_config)='object'
               AND ($2::int IS NULL OR c.agent_id=$2) AND ($3::int IS NULL OR c.service_id=$3)
               AND ($4::text IS NULL OR s.code=$4) AND {guard} {locks}"
        )))
        .bind(id)
        .bind(agent)
        .bind(service)
        .bind(code)
        .bind(consent)
        .bind(allow_inactive)
        .fetch_optional(db)
        .await?
        else {
            return Ok(None);
        };
        let (settings, consent) = mail_configuration_from_row(&row, consent)?;
        let Json(locals) = row.try_get("locals")?;
        let values = ConnectionValues::configured(settings.schema, settings.globals, locals)?;
        Ok(Some(Mailbox {
            service: row.try_get("service_id")?,
            user: row.try_get("user_id")?,
            code: settings.code,
            protocol: settings.mail,
            multiple: settings.multiple,
            values,
            consent,
        }))
    }
}

/// Read the exact locked account, including an inactive one being configured.
/// A malformed persisted protocol is never a usable mailbox.
pub(crate) async fn managed_mail_account(
    tx: &mut Transaction<'_, Postgres>,
    id: i32,
    actor: &Actor,
    global: bool,
    headers: &HeaderMap,
) -> Result<Option<ManagedMailAccount>, ApiError> {
    let (account, _) = management_write::lock_account(tx, id, actor, global, headers).await?;
    let saved = match Source::Managed(&account).load(tx, id).await {
        Ok(Some(saved)) => saved,
        Ok(None) | Err(sqlx::Error::Protocol(_)) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    Ok(Some(ManagedMailAccount {
        agent_id: account.agent_id,
        service_id: account.service_id,
        code: saved.code,
        multiple: saved.multiple,
        active: account.active,
        protocol: saved.protocol,
        values: saved.values,
    }))
}

/// Call after active_mail_agent has pinned the active personal binding.
/// The caller checks the resource grant before using it.
pub(crate) async fn personal_mail_account(
    db: &mut PgConnection,
    id: i32,
) -> Result<Option<(i32, i32, Value, ConnectionValues)>, sqlx::Error> {
    Ok(Source::Personal
        .load(db, id)
        .await?
        .and_then(|row| Some((row.service, row.user?, row.protocol, row.values))))
}

/// Reload the active binding for a previously approved delayed submission.
/// The caller pins the original author's live role and Mail privilege.
pub(crate) async fn scheduled_mail_account(
    db: &mut PgConnection, id: i32, user: i32, agent: Option<i32>, global: bool,
) -> Result<Option<(i32, Value, ConnectionValues)>, sqlx::Error> {
    let source = if let Some(agent) = agent {
        let binding = sqlx::query_as::<_, (i32, String)>(
            "SELECT c.service_id,s.code FROM public.connections c JOIN public.services s ON s.id=c.service_id
             WHERE c.id=$1 AND c.agent_id=$2 AND c.active FOR SHARE OF c,s")
            .bind(id).bind(agent).fetch_optional(&mut *db).await?;
        let Some((service, code)) = binding else { return Ok(None) };
        if !crate::app::agent::lock_managed(db, agent, user, global).await? { return Ok(None); }
        Source::Agent { agent, shared:false, service, code:&code, consent:false }.load(db, id).await?
    } else {
        Source::Personal.load(db, id).await?.filter(|row| row.user == Some(user))
    };
    Ok(source.map(|row| (row.service, row.protocol, row.values)))
}

/// The caller has already locked this exact agent or shared account.
pub(crate) async fn mail_values(
    db: &mut PgConnection,
    id: i32,
    agent: i32,
    shared: bool,
    service: i32,
    code: &str,
    consent: bool,
) -> Result<Option<(ConnectionValues, Value, Option<Value>)>, sqlx::Error> {
    let source = Source::Agent {
        agent,
        shared,
        service,
        code,
        consent,
    };
    Ok(source
        .load(db, id)
        .await?
        .map(|row| (row.values, row.protocol, row.consent)))
}

/// Diagnostics use a read-only repeatable snapshot.
pub(crate) async fn active_agent_mail_values(
    db: &mut PgConnection,
    id: i32,
    agent: i32,
    service: i32,
) -> Result<Option<(ConnectionValues, Value, String)>, sqlx::Error> {
    let source = Source::Diagnostic { agent, service };
    Ok(source
        .load(db, id)
        .await?
        .map(|row| (row.values, row.protocol, row.code)))
}

/// A mixed protocol Service cannot supply the Mail-only consent projection.
pub(crate) async fn indexed_mail_account(
    db: &mut PgConnection,
    id: i32,
    agent: i32,
    code: &str,
) -> Result<Option<(ConnectionValues, Value)>, sqlx::Error> {
    let source = Source::Indexed { agent, code };
    Ok(source
        .load(db, id)
        .await?
        .and_then(|row| Some((row.values, row.consent?))))
}

#[derive(FromRow)]
pub(crate) struct MailAccountEntry {
    pub(crate) id: i32,
    pub(crate) agent_id: Option<i32>,
    pub(crate) user_id: Option<i32>,
    pub(crate) avatar_url: Option<String>,
    pub(crate) has_avatar: bool,
    pub(crate) label: String,
    pub(crate) service: String,
    #[sqlx(skip)]
    pub(crate) email: Option<String>,
}

/// A grant on a folder or message is not a mailbox. Delegated resources
/// are discovered through the standard connection shares endpoint.
pub(crate) async fn mail_accounts(
    db: &mut PgConnection,
    viewer: i32,
    global: bool,
    skip: i64,
    limit: i64,
) -> Result<Vec<MailAccountEntry>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT c.id,c.agent_id,c.user_id,
           CASE WHEN u.avatar_key IS NOT NULL AND u.avatar_mime_type IS NOT NULL
             THEN '/api/auth/avatars/' || u.avatar_key::text END AS avatar_url,
           a.avatar IS NOT NULL OR (u.avatar_key IS NOT NULL AND u.avatar_mime_type IS NOT NULL) AS has_avatar,
           CASE WHEN a.id IS NOT NULL THEN trim(concat_ws(' ',a.first_name,a.last_name))
             ELSE coalesce(nullif(u.display_name,''),u.email) END AS label,
           s.label AS service,alias.name,p.param_value,s.global_params->alias.name AS inherited
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         LEFT JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         LEFT JOIN public.users u ON u.id=c.user_id AND u.is_active
         LEFT JOIN LATERAL (
            SELECT coalesce(s.mail_config#>>'{param_map,email_address}', 'email_address') AS name
         ) alias ON (a.id IS NOT NULL OR c.user_id=$1)
           AND jsonb_typeof(s.connection_schema->'params'->alias.name)='object'
           AND s.connection_schema->'params'->alias.name->>'type' IS DISTINCT FROM 'password'
         LEFT JOIN public.connection_params p ON p.connection_id=c.id AND p.param_name=alias.name
         WHERE c.active AND jsonb_typeof(s.mail_config)='object' AND
         ((a.id IS NOT NULL AND ($2 OR a.user_id=$1)) OR u.id=$1)
         ORDER BY c.agent_id NULLS FIRST, c.id OFFSET $3 LIMIT $4",
    )
    .bind(viewer)
    .bind(global)
    .bind(skip)
    .bind(limit)
    .fetch_all(db)
    .await?;
    rows.iter()
        .map(|row| {
            let mut item = MailAccountEntry::from_row(row)?;
            if row
                .try_get::<Option<&str>, _>("name")?
                .is_some_and(|field| !parameters::is_local_scope(field))
            {
                let local = row.try_get::<Option<&str>, _>("param_value")?;
                let global =
                    row.try_get::<Option<Json<Option<parameters::GlobalParam>>>, _>("inherited")?;
                item.email =
                    parameters::effective(local, global.as_ref().and_then(|v| v.0.as_ref()))
                        .filter(|value| !is_sealed_connection_value(value))
                        .and_then(crate::core::user::normalized_email);
            }
            Ok(item)
        })
        .collect()
}
