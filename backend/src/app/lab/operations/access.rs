//! Rebuild authority from the current manager, connection and tool policy.
//! An operation can only spend the original requester's budget. Never turn
//! a Work, Messenger or runtime-grant identity into a direct MCP principal.
use super::{Execution, Operation, Tx};
use crate::{
    app::{
        connection::capabilities::{self, Capability, Kind, State},
        harness::contracts::InferenceError,
        lab::{datasets::runs, privileges::read_privileges},
        services::{
            deferred,
            native_capabilities::{LabRead, lock_internal_execute},
        },
    },
    core::{authorize, params::crypto::Encryption},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

fn action(row: &Operation) -> Option<&str> {
    row.input["action"].as_str().filter(|v| {
        matches!(
            *v,
            "lab_dataset_generate"
                | "lab_expected_generate"
                | "lab_work_analyze"
                | "lab_run_analyze"
        )
    })
}

fn permit(row: &Operation) -> Option<Uuid> {
    row.dispatch["authorization_permit"].as_str()?.parse().ok()
}

fn function(name: &str) -> deferred::Function<'_> {
    deferred::Function {
        service: "lab",
        name,
        default_mode: "ask",
    }
}

fn checked(result: Result<(), deferred::Error>) -> Result<bool, sqlx::Error> {
    match result {
        Ok(()) => Ok(true),
        Err(deferred::Error::Storage(error)) => Err(error),
        Err(_) => Ok(false),
    }
}

// Settling an existing authorization is independent from permission to perform
// a new effect. Invalid evidence never marks the local receipt as settled.
pub(super) async fn settle(
    tx: &mut Tx<'_>,
    key: &Encryption,
    row: &Operation,
) -> Result<bool, sqlx::Error> {
    if row.dispatch["authorization_permit"].is_null() {
        return Ok(true);
    }
    let (Some(id), Some(name), Some(runtime)) =
        (permit(row), action(row), row.input["runtime"].as_str())
    else {
        return Ok(false);
    };
    let Some(context_key) = sqlx::query_scalar::<_, String>(
        "SELECT context_key FROM public.service_action_authorizations WHERE id=$1 AND agent_id=$2
          AND capability_name=$3 FOR UPDATE",
    )
    .bind(id)
    .bind(row.agent_id)
    .bind(name)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(false);
    };
    let context = deferred::Context {
        context_key: &context_key,
        runtime,
        runtime_grant: None,
        configuration: &Value::Null,
    };
    let scope = deferred::Scope {
        agent: row.agent_id,
        function: function(name),
        context: &context,
    };
    let receipt =
        json!({"status":row.status,"operation_id":row.id,"error":row.error,"output":row.output});
    let outcome = if row.status == "success" {
        deferred::Outcome::Completed
    } else {
        deferred::Outcome::Failed
    };
    checked(
        deferred::finish_in(
            tx,
            key,
            id,
            scope,
            &json!({"input":row.input}),
            &receipt,
            outcome,
        )
        .await,
    )
}

fn granted(result: Result<(), InferenceError>) -> Result<bool, sqlx::Error> {
    match result {
        Ok(()) => Ok(true),
        Err(InferenceError::Storage) => Err(sqlx::Error::Protocol("Lab policy unavailable".into())),
        Err(_) => Ok(false),
    }
}

async fn principal(
    tx: &mut Tx<'_>,
    row: &Operation,
    id: Uuid,
    name: &str,
    connection: i32,
    service: i32,
    user: i32,
    mode: State,
    source: &str,
    starting: bool,
) -> Result<Option<(String, Value)>, sqlx::Error> {
    let principal = sqlx::query_as::<_, (String, i32, String, bool)>(
        "SELECT p.context_key,t.id,t.token_hash,s.can_disable
         FROM public.service_action_authorizations p
         JOIN public.agents a ON a.id=p.agent_id AND a.authorization_version=p.policy_version
         JOIN public.services s ON s.id=p.service_id AND s.code='lab'
          AND s.connection_schema IN ('{}'::jsonb,'{\"params\":{}}'::jsonb)
          AND coalesce(s.global_params,'null'::jsonb) IN ('null'::jsonb,'{}'::jsonb)
          AND coalesce(s.mcp_config,s.rest_config,s.mail_config,s.calendar_config,
                   s.file_share_config,s.messenger_config,s.work_config,s.listener_config) IS NULL
         JOIN public.agent_mcp_tokens t ON t.agent_id=p.agent_id AND t.enabled AND NOT t.hidden
          AND p.context_key='principal:'||t.id::text
         WHERE p.id=$1 AND p.agent_id=$2 AND p.capability_name=$3 AND p.approver_user_id=$4
           AND p.service_id=$5 AND p.connection_id=$6 AND p.mode=$7 AND p.policy_source=$8
           AND p.status='executing' AND p.dispatch_expected AND p.claimed_at IS NOT NULL
           AND (p.dispatch_claimed_at IS NULL)=$9 AND p.runtime_grant_id IS NULL
           AND p.runtime_grant_ref IS NULL AND p.runtime='internal' AND p.source='mcp'
           AND p.capability_kind='tool' AND p.decision_source IN ('human','runtime_policy')
           AND (p.mode!='ask' OR p.decision_source='human')
           AND (p.expires_at IS NULL OR p.expires_at>clock_timestamp())
           AND NOT EXISTS(SELECT FROM public.connection_params
               WHERE connection_id=$6 AND param_value IS NOT NULL AND param_value<>'')
         FOR SHARE OF p,t,a,s",
    )
    .bind(id)
    .bind(row.agent_id)
    .bind(name)
    .bind(user)
    .bind(service)
    .bind(connection)
    .bind(mode)
    .bind(source)
    .bind(starting)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((context, token, hash, can_disable)) = principal else {
        return Ok(None);
    };
    let configuration = json!({
        "tool":{"code":"lab","can_disable":can_disable,"mcp":null,"rest":null,
            "file_share":null,"messenger":null,"listener":null,"mail":null,"calendar":null,
            "work":null,"connection":{"params":{}},"has_api":false,"has_mail":false,"has_calendar":false},
        "params":{},"classification":"ask",
        "reason":"Mutation, disclosure, paid processing or execution requires one-action approval",
        "context_snapshot":{"token_id":token,"token_hash":hash},"runtime_grant":null
    });
    Ok(Some((context, configuration)))
}

async fn proof(
    tx: &mut Tx<'_>,
    key: Option<&Encryption>,
    row: &Operation,
    user: i32,
    starting: bool,
) -> Result<Option<String>, sqlx::Error> {
    let (Some(name), Some(mechanism)) = (action(row), row.input["mechanism"].as_str()) else {
        return Ok(None);
    };
    let Some([_, edit]) = read_privileges(mechanism) else {
        return Ok(None);
    };
    if row.input["runtime"] != "internal"
        || row.work_id.is_some()
        || row.authority["requester_user_id"] != user
        || !row.authority["source_kind"].is_null()
        || !row.authority["source_id"].is_null()
        || row.authority["messenger_origin"] == true
        || !row.authority["api_token_label"].is_null()
        || row.dispatch["input"] != row.input
        || (name == "lab_work_analyze") != (mechanism == "work_analysis")
        || !authorize::lock_any(tx, user, None, &[edit]).await?
        || !granted(lock_internal_execute(tx).await)?
    {
        return Ok(None);
    }
    if name == "lab_work_analyze" && !granted(LabRead::inspect(tx, row.agent_id).await)? {
        return Ok(None);
    }
    let Some(service) =
        sqlx::query_scalar::<_, i32>("SELECT id FROM public.services WHERE code='lab'")
            .fetch_optional(&mut **tx)
            .await?
    else {
        return Ok(None);
    };
    capabilities::lock_service_policy_read(tx, service).await?;
    let accounts=sqlx::query_as::<_,(i32,i32)>(
        "SELECT c.id,a.authorization_version FROM public.connections c
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL AND a.agent_driver='internal'
         WHERE c.agent_id=$1 AND a.user_id=$2 AND c.service_id=$3 AND c.active
         LIMIT 2 FOR SHARE OF a,c")
        .bind(row.agent_id).bind(user).bind(service).fetch_all(&mut **tx).await?;
    let [(connection, version)] = accounts.as_slice() else {
        return Ok(None);
    };
    let cap = Capability {
        name,
        kind: Kind::Tool,
        native: true,
        default: State::Ask,
    };
    let policy = match capabilities::resolve(tx, *connection, service, cap).await {
        Ok(v) => v,
        Err(capabilities::Error::Storage(e)) => return Err(e),
        Err(_) => return Ok(None),
    };
    let mode = policy.effective_state;
    let source = policy.policy_source();
    let config = if row.dispatch["authorization_permit"].is_null() {
        if mode != State::Enabled {
            return Ok(None);
        }
        Value::Null
    } else {
        let Some(id) = permit(row) else {
            return Ok(None);
        };
        let Some((context_key, configuration)) = principal(
            tx,
            row,
            id,
            name,
            *connection,
            service,
            user,
            mode,
            source,
            starting,
        )
        .await?
        else {
            return Ok(None);
        };
        if let Some(key) = key {
            let context = deferred::Context {
                context_key: &context_key,
                runtime: "internal",
                runtime_grant: None,
                configuration: &configuration,
            };
            let scope = deferred::Scope {
                agent: row.agent_id,
                function: function(name),
                context: &context,
            };
            let phase = if starting {
                deferred::Phase::Dispatch
            } else {
                deferred::Phase::Continue
            };
            if !checked(
                deferred::check_in(tx, key, id, scope, &json!({"input":row.input}), phase).await,
            )? {
                return Ok(None);
            }
        }
        configuration
    };
    // Persist only a digest, never the token from the principal snapshot.
    let identity = json!([
        row.input,
        row.authority,
        row.agent_id,
        user,
        version,
        connection,
        service,
        mode,
        source,
        config,
        row.dispatch["authorization_permit"]
    ]);
    Ok(Some(hex::encode(Sha256::digest(identity.to_string()))))
}

pub(super) async fn current(
    tx: &mut Tx<'_>,
    key: Option<&Encryption>,
    row: &Operation,
    user: i32,
) -> Result<bool, sqlx::Error> {
    if !proof(tx, key, row, user, false)
        .await?
        .is_some_and(|p| row.checkpoint["admission"] == p)
    {
        return Ok(false);
    }
    let Ok(id) = serde_json::from_value::<i32>(row.input["llm_id"].clone()) else {
        return Ok(false);
    };
    Ok(runs::binding_model(tx, id, "judge")
        .await
        .map_err(|_| sqlx::Error::Protocol("Lab model lookup failed".into()))?
        .is_some_and(|(model, _)| model["binding"] == row.input["binding"]))
}

pub(in crate::app::lab) async fn authorized(
    db: &mut PgConnection,
    id: Uuid,
    lease: Uuid,
    user: i32,
    model: i32,
    mechanism: &str,
) -> Result<bool, sqlx::Error> {
    let mut tx = db.begin().await?;
    let Some(row)=sqlx::query_as::<_,Operation>("SELECT * FROM public.lab_operations
        WHERE id=$1 AND lease_token=$2 AND status='running' AND lease_expires_at>clock_timestamp()
          AND checkpoint->>'execution'='started' AND checkpoint->>'cancel_requested' IS DISTINCT FROM 'true'
          AND input->>'mechanism'=$3 AND input->'llm_id'=to_jsonb($4::integer) FOR SHARE")
        .bind(id).bind(lease).bind(mechanism).bind(model).fetch_optional(&mut *tx).await?
        else{return Ok(false);};
    if !current(&mut tx, None, &row, user).await? {
        return Ok(false);
    }
    tx.commit().await?;
    Ok(true)
}

pub(super) async fn start(
    tx: &mut Tx<'_>,
    key: &Encryption,
    row: &mut Operation,
) -> Result<Option<Execution>, sqlx::Error> {
    let Ok(user) = serde_json::from_value::<i32>(row.authority["requester_user_id"].clone()) else {
        row.revoked();
        return Ok(None);
    };
    let Some(digest) = proof(tx, Some(key), row, user, true).await? else {
        row.revoked();
        return Ok(None);
    };
    if permit(row).is_some() {
        row.dispatch["claimed"] = json!(true);
    }
    let Ok(id) = serde_json::from_value::<i32>(row.input["llm_id"].clone()) else {
        row.failure();
        return Ok(None);
    };
    let Some((model, _)) = runs::binding_model(tx, id, "judge")
        .await
        .map_err(|_| sqlx::Error::Protocol("Lab model lookup failed".into()))?
        .filter(|(model, _)| model["binding"] == row.input["binding"])
    else {
        row.failure();
        return Ok(None);
    };
    row.checkpoint["admission"] = json!(digest);
    Ok(Some(Execution {
        id: row.id,
        lease: row.lease_token,
        agent: row.agent_id,
        user,
        input: row.input.clone(),
        model,
    }))
}
