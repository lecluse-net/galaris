//! Account identities for an already checked native Services delegation.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, Row, types::Json};

use crate::app::services::management_read::{
    effective_parameter_schema, is_sealed_connection_value,
};

use super::parameters::{GlobalParam, definition, effective, is_password};

pub(crate) const DEFAULT_LIMIT: i64 = 50;

pub(crate) fn list_schema() -> Value {
    serde_json::json!({
        "type":"object", "additionalProperties":false,
        "properties":{
            "service_code":{"type":["string","null"]},
            "agent_id":{"type":["integer","null"],"minimum":1},
            "active":{"type":["boolean","null"]},
            "offset":{"type":"integer","minimum":0,"default":0},
            "limit":{"type":"integer","minimum":1,"default":DEFAULT_LIMIT},
        },
    })
}

/// Executable schemas have different inputs from the administrative inventory.
pub(crate) fn tool_schema(name: &str) -> Value {
    static INPUTS: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("delegated_inputs.json"))
            .expect("delegated connection tool schemas")
    });
    INPUTS[name].clone()
}

pub(crate) struct Filters<'a> {
    pub(crate) service_code: Option<&'a str>,
    pub(crate) agent_id: Option<i32>,
    pub(crate) active: Option<bool>,
    pub(crate) offset: i64,
    pub(crate) limit: i64,
}

#[derive(Serialize)]
pub(crate) struct Page {
    pub(crate) total: i64,
    pub(crate) offset: i64,
    pub(crate) limit: i64,
    pub(crate) items: Vec<Account>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Account {
    service_code: String,
    agent_id: i32,
    active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    account_email: Option<String>,
}

#[derive(Deserialize)]
struct ScopedAccount {
    id: i32,
    service_code: String,
    agent_id: i32,
    active: bool,
    has_mail: bool,
}

/// `None` is reserved for the signed-in caller's live global delegation.
/// The count and pagination use the same scope and the same SQL snapshot.
pub(crate) async fn list(
    db: &mut PgConnection,
    scoped_agent_ids: Option<&[i32]>,
    filters: Filters<'_>,
) -> Result<Option<Page>, sqlx::Error> {
    let (known_service, total, Json(records)): (bool, i64, Json<Vec<ScopedAccount>>) = sqlx::query_as(
        "WITH scoped AS NOT MATERIALIZED (
            SELECT c.id,s.code AS service_code,c.agent_id,c.active,jsonb_typeof(s.mail_config)='object' AS mail
            FROM public.connections c JOIN public.services s ON s.id=c.service_id
            JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
            WHERE ($1::integer[] IS NULL OR c.agent_id=ANY($1))
              AND ($2::text IS NULL OR s.code=$2) AND ($3::integer IS NULL OR c.agent_id=$3)
              AND ($4::boolean IS NULL OR c.active=$4)
        ), page AS (
            SELECT id,service_code,agent_id,active,coalesce(mail,false) AS has_mail
            FROM scoped ORDER BY id OFFSET $5 LIMIT $6
        )
        SELECT $2::text IS NULL OR EXISTS(SELECT FROM public.services WHERE code=$2),
            (SELECT count(*) FROM scoped), coalesce((SELECT jsonb_agg(page ORDER BY id) FROM page),'[]'::jsonb)",
    ).bind(scoped_agent_ids).bind(filters.service_code).bind(filters.agent_id).bind(filters.active)
        .bind(filters.offset).bind(filters.limit).fetch_one(&mut *db).await?;
    if !known_service {
        return Ok(None);
    }
    let mail: Vec<_> = records
        .iter()
        .filter(|account| account.has_mail)
        .map(|account| account.id)
        .collect();
    let mut addresses = mail_addresses(db, &mail).await?;
    Ok(Some(Page {
        total,
        offset: filters.offset,
        limit: filters.limit,
        items: records
            .into_iter()
            .map(|account| Account {
                service_code: account.service_code,
                agent_id: account.agent_id,
                active: account.active,
                account_email: addresses.remove(&account.id),
            })
            .collect(),
    }))
}

/// Check only the identities disclosed in a sealed page. A changed filter,
/// activation flag or order does not invalidate a previously authorized read.
pub(crate) async fn visible_accounts(
    db: &mut PgConnection,
    members: Option<&[i32]>,
    items: &Value,
) -> Result<bool, sqlx::Error> {
    let Ok(items) = serde_json::from_value::<Vec<Account>>(items.clone()) else {
        return Ok(false);
    };
    if items.is_empty() {
        return Ok(true);
    }
    let agents: Vec<_> = items.iter().map(|item| item.agent_id).collect();
    let codes: Vec<_> = items.iter().map(|item| item.service_code.as_str()).collect();
    let accounts: Vec<(i32, i32, String)> = sqlx::query_as(
        "SELECT c.id,c.agent_id,s.code FROM public.connections c
          JOIN public.services s ON s.id=c.service_id
          JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
          WHERE ($1::integer[] IS NULL OR c.agent_id=ANY($1))
            AND (c.agent_id,s.code) IN (SELECT * FROM unnest($2::integer[],$3::text[]))
          ORDER BY c.id FOR SHARE OF c,s,a"
    ).bind(members).bind(agents).bind(codes).fetch_all(&mut *db).await?;
    let ids = accounts.iter().map(|row| row.0).collect::<Vec<_>>();
    let mut addresses = mail_addresses(db, &ids).await?;
    let mut visible = BTreeMap::<_, usize>::new();
    for (id, agent, code) in accounts {
        *visible.entry((agent, code, addresses.remove(&id))).or_default() += 1;
    }
    for item in items {
        let Some(count) = visible.get_mut(&(item.agent_id, item.service_code, item.account_email)) else {
            return Ok(false);
        };
        if *count == 0 {
            return Ok(false);
        }
        *count -= 1;
    }
    Ok(true)
}

/// Read only the alias for each Mail connection already admitted to the page.
/// Keep its protocol declarations and candidate values in one SQL snapshot so
/// a concurrent change cannot classify a password as a public mailbox address.
pub(crate) async fn mail_addresses(
    db: &mut PgConnection,
    ids: &[i32],
) -> Result<BTreeMap<i32, String>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = sqlx::query(
        "SELECT c.id,s.code,s.connection_schema,s.mcp_config,s.rest_config,s.file_share_config,
                s.messenger_config,s.mail_config,s.calendar_config,s.listener_config,
                alias.name, p.param_value AS local, s.global_params->alias.name AS inherited
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         LEFT JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         CROSS JOIN LATERAL (
            SELECT coalesce(s.mail_config->'param_map'->>'email_address','email_address') AS name
         ) alias
         LEFT JOIN public.connection_params p ON p.connection_id=c.id AND p.param_name=alias.name
         WHERE (a.id IS NOT NULL OR EXISTS (SELECT FROM users WHERE id=c.user_id AND is_active)) AND c.id=ANY($1) AND jsonb_typeof(s.mail_config)='object'
           AND s.connection_schema->'params'->alias.name->>'type' IS DISTINCT FROM 'password'",
    )
    .bind(ids)
    .fetch_all(db)
    .await?;
    let mut addresses = BTreeMap::new();
    for row in rows {
        let name: &str = row.try_get("name")?;
        // Malformed settings must hide the optional alias without returning
        // the malformed row or making the scoped account catalogue unusable.
        let Ok(schema) = effective_parameter_schema(&row) else {
            continue;
        };
        let Some(declaration) = definition(&schema, name).filter(|entry| !is_password(entry))
        else {
            continue;
        };
        let inherited: Option<Value> = row.try_get("inherited")?;
        let Ok(inherited) = inherited
            .filter(|value| !value.is_null())
            .map(serde_json::from_value::<GlobalParam>)
            .transpose()
        else {
            continue;
        };
        let local: Option<&str> = row.try_get("local")?;
        let address =
            effective(local, inherited.as_ref()).or_else(|| declaration["default"].as_str());
        if let Some(address) = address.filter(|value| valid_email(value)) {
            addresses.insert(row.try_get("id")?, address.to_owned());
        }
    }
    Ok(addresses)
}

fn valid_email(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && !value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
        && !is_sealed_connection_value(value)
}

/// Account lookup after AgentAdmin has locked the target's management scope.
/// An inactive account still participates in disambiguation.
pub(crate) async fn selected(
    db: &mut PgConnection,
    agent: i32,
    service: i32,
    email: Option<&str>,
) -> Result<Option<(i32, bool, Option<String>)>, sqlx::Error> {
    let accounts:Vec<(i32,bool)>=sqlx::query_as(
        "SELECT id,active FROM public.connections WHERE service_id=$1 AND agent_id=$2 ORDER BY id FOR SHARE")
        .bind(service).bind(agent).fetch_all(&mut *db).await?;
    let ids: Vec<i32> = accounts.iter().map(|(id, _)| *id).collect();
    let mut addresses = mail_addresses(db, &ids).await?;
    let mut eligible = accounts.into_iter().filter_map(|(id, active)| {
        let address = addresses.remove(&id);
        email
            .is_none_or(|email| {
                address
                    .as_deref()
                    .is_some_and(|value| value.to_lowercase() == email.trim().to_lowercase())
            })
            .then_some((id, active, address))
    });
    let candidate = eligible.next();
    Ok(if eligible.next().is_none() {
        candidate
    } else {
        None
    })
}

pub(crate) async fn masked_locals(
    db: &mut PgConnection,
    agent: i32,
    service: i32,
    id: i32,
    active: bool,
) -> Result<(BTreeMap<String, Option<String>>, Vec<String>), sqlx::Error> {
    use super::management_read::{Metadata, local_parameters};
    let row = Metadata {
        id,
        service_id: service,
        agent_id: agent,
        active,
        managed: true,
    };
    let locals = local_parameters(db, &[row])
        .await?
        .remove(&id)
        .unwrap_or_default();
    Ok((locals.values, locals.configured))
}
