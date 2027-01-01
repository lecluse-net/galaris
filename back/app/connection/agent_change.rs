//! One delegated decision for one optional connection of the authorized
//! target agent. Never accepts an internal account ID from the model.
use super::{
    account_params,
    capabilities::{self, Level, State},
    delegated_catalogue::selected,
    parameters,
};
use crate::{
    app::{
        agent::directory::DirectoryError,
        services::{
            agent_connections,
            management_read::connection_configuration,
            native_capabilities::{self as caps, Reference},
            service_detail::HUMAN_ONLY,
        },
    },
    core::crypto::Encryption,
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};

type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: DirectoryError = DirectoryError::Forbidden;
const INVALID: DirectoryError = DirectoryError::InvalidRequest("Invalid account change.");
fn storage(_: sqlx::Error) -> DirectoryError {
    DirectoryError::Storage
}

pub(crate) fn validate(op: Reference, args: &Value) -> Result<(), DirectoryError> {
    let code = args["service_code"].as_str().ok_or(INVALID)?;
    if code.is_empty() || code.contains('\0') || HUMAN_ONLY.contains(&code) {
        return Err(DENIED);
    }
    if op == Reference::AccountParams {
        let params = args["params"].as_object().ok_or(INVALID)?;
        if params.iter().any(|(name, v)| {
                parameters::is_local_scope(name)
                    || name.contains('\0')
                    || v.as_str()
                        .is_some_and(|s| s.contains('\0'))
            })
        {
            return Err(INVALID);
        }
    }
    if op == Reference::AccountRemoveParam
        && args["param_name"]
            .as_str()
            .is_none_or(|n| parameters::is_local_scope(n) || n.contains('\0'))
    {
        return Err(INVALID);
    }
    Ok(())
}

pub(crate) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    op: Reference,
    args: &Value,
) -> Result<Value, DirectoryError> {
    validate(op, args)?;
    let code = args["service_code"].as_str().ok_or(INVALID)?;
    let service = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM public.services
         WHERE code=$1 AND can_disable",
    )
    .bind(code)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?
    .ok_or(DENIED)?;
    capabilities::lock_service_policy_write(tx, service)
        .await
        .map_err(storage)?;
    // Hash in PostgreSQL so that no password, URI credential or OAuth grant
    // becomes part of the approval preview or the receipt.
    let digest: String = sqlx::query_scalar(
        "SELECT encode(sha256(convert_to(to_jsonb(s)::text,'UTF8')),'hex')
         FROM public.services s WHERE s.id=$1 AND s.code=$2 AND can_disable
            AND coalesce(s.mcp_config->>'type','')<>'stdio' FOR UPDATE",
    )
    .bind(service)
    .bind(code)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?
    .ok_or(DENIED)?;
    let selected = selected(tx, agent, service, args["account_email"].as_str())
        .await
        .map_err(storage)?;
    let account = selected.map(|row| row.0);
    let account_state = if let Some(id) = account {
        Some(sqlx::query_scalar::<_,String>(
        "SELECT encode(sha256(convert_to(jsonb_build_array(to_jsonb(c),
             (SELECT jsonb_agg(p ORDER BY p.id) FROM public.connection_params p WHERE p.connection_id=c.id),
             (SELECT jsonb_agg(f ORDER BY f.id) FROM public.connection_function_state f WHERE f.connection_id=c.id),
             (SELECT jsonb_agg(s ORDER BY s.id) FROM public.service_function_state s WHERE s.service_id=c.service_id),
             (SELECT jsonb_agg(o ORDER BY o.connection_id) FROM public.connection_oauth o WHERE o.connection_id=c.id)
             )::text,'UTF8')),'hex') FROM public.connections c WHERE c.id=$1 AND c.agent_id=$2 AND c.service_id=$3 FOR UPDATE")
             .bind(id).bind(agent).bind(service).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?)
    } else {
        None
    };
    let eligible = if op == Reference::AccountCreate {
        sqlx::query_scalar::<_, bool>(
            "SELECT coalesce(jsonb_typeof(mail_config)='object',false)
                    OR NOT EXISTS(SELECT FROM public.connections WHERE service_id=$1 AND agent_id=$2)
             FROM public.services WHERE id=$1",
        )
        .bind(service)
        .bind(agent)
        .fetch_one(&mut **tx)
        .await
        .map_err(storage)?
    } else {
        account.is_some()
    };
    if op == Reference::AccountFunction {
        let config = connection_configuration(tx, service)
            .await
            .map_err(storage)?
            .ok_or(DENIED)?;
        if !caps::for_service(code, config.calendar.is_object())
            .any(|t| t.name == args["function_name"])
        {
            return Err(DENIED);
        }
    }
    Ok(
        json!({"service":service,"digest":digest,"account":account,"state":account_state,"eligible":eligible}),
    )
}

pub(crate) async fn apply(
    tx: &mut Tx<'_>,
    agent: i32,
    op: Reference,
    args: &Value,
    before: &Value,
    encryption: &Encryption,
) -> Result<Value, DirectoryError> {
    if before["eligible"] != true {
        return Err(DENIED);
    }
    let service: i32 = serde_json::from_value(before["service"].clone()).map_err(|_| DENIED)?;
    let account = || serde_json::from_value::<i32>(before["account"].clone()).map_err(|_| DENIED);
    let config = connection_configuration(tx, service)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    let active = args["active"].as_bool().unwrap_or(false);
    match op {
        Reference::AccountCreate => {
            let id = sqlx::query_scalar::<_, i32>("INSERT INTO public.connections(service_id,agent_id,active,singleton_key) VALUES($1,$2,$3,$4) RETURNING id")
                .bind(service).bind(agent).bind(active).bind((!config.mail.is_object()).then_some(0i32)).fetch_one(&mut **tx).await.map_err(storage)?;
            crate::core::store::stage(tx, &["connections"]).await.map_err(storage)?;
            return agent_connections::details_by_id(tx, agent, &config.code, id).await;
        }
        Reference::AccountDelete => {
            sqlx::query("DELETE FROM public.connections WHERE id=$1")
                .bind(account()?)
                .execute(&mut **tx)
                .await
                .map_err(storage)?;
            crate::core::store::stage(tx, &["connections", "connection_params"]).await.map_err(storage)?;
            return Ok(json!({"agent_id":agent,"deleted":true}));
        }
        Reference::AccountUpdate => {
            let updated = sqlx::query("UPDATE public.connections SET active=$2 WHERE id=$1 AND active<>$2")
                .bind(account()?)
                .bind(active)
                .execute(&mut **tx)
                .await
                .map_err(storage)?;
            if updated.rows_affected() != 0 {
                super::availability::changed(tx, account()?, active).await.map_err(storage)?;
                crate::core::store::stage(tx, &["connections"]).await.map_err(storage)?;
            }
        }
        Reference::AccountParams => {
            let params = serde_json::from_value(args["params"].clone()).map_err(|_| INVALID)?;
            let saved = account_params::save(tx, Some(encryption), account()?, &config, params, false, None)
                .await
                .map_err(|err| {
                    if err.status().is_client_error() {
                        INVALID
                    } else {
                        DirectoryError::Storage
                    }
                })?;
            if saved.written {
                crate::core::store::stage(tx, &["connection_params"]).await.map_err(storage)?;
            }
        }
        Reference::AccountRemoveParam => {
            let name = args["param_name"].as_str().ok_or(INVALID)?;
            if sqlx::query(
                "DELETE FROM public.connection_params WHERE connection_id=$1 AND param_name=$2",
            )
            .bind(account()?)
            .bind(name)
            .execute(&mut **tx)
            .await
            .map_err(storage)?
            .rows_affected()
                != 1
            {
                return Err(INVALID);
            }
            crate::core::store::stage(tx, &["connection_params"]).await.map_err(storage)?;
        }
        Reference::AccountFunction => {
            let tool = caps::for_service(&config.code, config.calendar.is_object())
                .find(|t| t.name == args["function_name"])
                .ok_or(INVALID)?;
            let state: State =
                serde_json::from_value(args["state"].clone()).map_err(|_| INVALID)?;
            let policy = capabilities::write(
                tx,
                account()?,
                service,
                tool.capability(),
                Level::Connection,
                state,
            )
            .await
            .map_err(|_| DENIED)?;
            let mut value = serde_json::to_value(policy).map_err(|_| DirectoryError::Storage)?;
            value["agent_id"] = json!(agent);
            return Ok(value);
        }
        _ => return Err(DENIED),
    }
    // A successful parameter edit can change the address used for selection.
    // The target remains the locked account, never the new holder of the old address.
    agent_connections::details_by_id(tx, agent, &config.code, account()?).await
}
