//! Mandatory Service declarations and the complete Agent account invariant.

use serde_json::{Value, json};
use sqlx::PgConnection;

use crate::{
    app::connection::{parameters::WORK_DELEGATION_SCOPE, runtime},
    core::dbadmin::DbAdminError,
};

use super::{builtin_calendar, builtin_documentation};

#[cfg(test)]
#[path = "tests/mandatory/mod.rs"]
mod tests;

pub(super) const MANAGEMENT_SCOPE: &str = runtime::MANAGEMENT_SCOPE;
const CHAT_CHANNEL: &str = "chat.channel_enabled";
const CHAT: &str = "chat";
const CONTACT: &str = "contact";
const DOCUMENT: &str = "document";
const MEMORY: &str = "memory";
const WORK: &str = "work";
pub(super) const CODES: &[&str] = &[
    builtin_calendar::CODE,
    CHAT,
    CONTACT,
    DOCUMENT,
    builtin_documentation::FILE_SHARING,
    builtin_documentation::GALARIS,
    MEMORY,
    WORK,
];

#[derive(Clone, Copy)]
pub(super) enum Scope {
    Personal,
    Peers,
    WorkDelegation,
}

impl Scope {
    fn spec(self) -> (&'static str, &'static str, [&'static str; 3]) {
        match self {
            Self::Personal => ("managementScope", "personal", ["personal", "team", "all"]),
            Self::Peers => ("peerCommunication", "team", ["none", "team", "all"]),
            Self::WorkDelegation => ("workDelegationScope", "team", ["personal", "team", "all"]),
        }
    }

    pub(super) fn definition(self) -> Value {
        let (kind, default, values) = self.spec();
        json!({
            "type":"string", "required":false, "default":default, "order":0, "builtin":true,
            "label":format!("services.connectionParamLabels.{kind}"),
            "description":format!("services.connectionParamDescriptions.{kind}"),
            "options":values.map(|value| json!({
                "value":value,"label":format!("services.connectionParamOptions.{kind}.{value}"),
            })),
        })
    }

    fn declared_by(self, definition: &Value) -> bool {
        let (_, default, values) = self.spec();
        definition["type"] == "string"
            && definition["default"] == default
            && definition["options"].as_array().is_some_and(|options| {
                options.len() == values.len()
                    && values
                        .into_iter()
                        .all(|value| options.iter().any(|option| option["value"] == value))
            })
    }
}

const DEFINITIONS: &[(&str, &str, &str, Option<Scope>)] = &[
    (
        CHAT,
        "Chat",
        "Use the native channel to reach an agent when their channel is enabled.",
        Some(Scope::Peers),
    ),
    (
        CONTACT,
        "Contact",
        "Find and manage contacts within the authorized address book and delegated scope.",
        Some(Scope::Personal),
    ),
    (
        DOCUMENT,
        "Documents",
        "Manage authorized editorial documents. A link does not grant access, and personal memories cannot be shared.",
        Some(Scope::Personal),
    ),
    (
        MEMORY,
        "Memory",
        "Retain useful facts and decisions for an agent. Standalone agent memories remain private.",
        None,
    ),
    (
        WORK,
        "Work",
        "Track and control durable work within the authorized scope. Each function has its own permission.",
        Some(Scope::Personal),
    ),
];

pub(super) async fn synchronize(db: &mut PgConnection) -> Result<(), DbAdminError> {
    // Calendar owns its rename and locks the Service namespace for the dataset transaction.
    builtin_calendar::synchronize(db).await?;
    rename_legacy_work(db).await?;
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.services WHERE code='conversation')",
    )
    .fetch_one(&mut *db)
    .await?
    {
        // A historic Conversation holds policies which cannot safely be inferred on Chat.
        return Err(DbAdminError::Message(
            "Legacy Conversation policies must be migrated to Chat before provisioning",
        ));
    }
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM public.services WHERE code IN ('contact','work') AND can_disable)")
        .fetch_one(&mut *db).await?
    {
        return Err(DbAdminError::Message("A custom Service occupies a mandatory Contact or Work code"));
    }

    builtin_documentation::synchronize(db).await?;
    for (code, label, description, scope) in DEFINITIONS {
        let mut schema = json!({"params": {}});
        if let Some(scope) = scope {
            schema["params"][MANAGEMENT_SCOPE] = scope.definition();
        }
        if *code == WORK {
            schema["params"][WORK_DELEGATION_SCOPE] = Scope::WorkDelegation.definition();
        }
        let (globals, messenger, capabilities) = if *code == CHAT {
            schema["params"][CHAT_CHANNEL] = json!({
                "type":"boolean", "required":false, "default":"true", "order":0, "builtin":true,
                "label":"services.connectionParamLabels.chatChannel",
                "description":"services.connectionParamDescriptions.chatChannel",
            });
            (
                json!({(CHAT_CHANNEL): {"value":"true","forced":false}}),
                Some(json!({"service":"internal","settings":{},"param_map":{}})),
                json!(["internal.messenger"]),
            )
        } else {
            (json!({}), None, json!([]))
        };
        sqlx::query(include_str!("builtin_mandatory_v1.sql"))
            .bind(code)
            .bind(label)
            .bind(description)
            .bind(schema)
            .bind(globals)
            .bind(messenger)
            .bind(capabilities)
            .execute(&mut *db)
            .await?;
    }
    ensure_connections(db, None).await
}

async fn rename_legacy_work(db: &mut PgConnection) -> Result<(), DbAdminError> {
    // The full Work DbAdmin action covers schema upgrades. This is the residual
    // Service-only upgrade when the schema is already canonical.
    let rows: Vec<(i32, String, bool)> = sqlx::query_as(
        "SELECT id,code,can_disable FROM public.services WHERE code IN ('task','work') ORDER BY code",
    ).fetch_all(&mut *db).await?;
    let Some((id, _, can_disable)) = rows.iter().find(|row| row.1 == "task") else {
        return Ok(());
    };
    if *can_disable || rows.len() != 1 {
        return Err(DbAdminError::Message(
            "Cannot migrate legacy Task Service over an ambiguous Work identity",
        ));
    }
    sqlx::query("UPDATE public.services SET code='work',label='Work' WHERE id=$1")
        .bind(id)
        .execute(&mut *db)
        .await?;
    for sql in [
        r"UPDATE public.service_function_state f SET function_name=CASE
            WHEN function_name='task_work_update' THEN 'work_progress_update'
            ELSE regexp_replace(function_name,'(^|_)task_','\1work_') END
         WHERE f.service_id=$1 AND f.function_name ~ '(^|_)task_'",
        r"UPDATE public.connection_function_state f SET function_name=CASE
            WHEN function_name='task_work_update' THEN 'work_progress_update'
            ELSE regexp_replace(function_name,'(^|_)task_','\1work_') END
         FROM public.connections c WHERE c.id=f.connection_id AND c.service_id=$1 AND f.function_name ~ '(^|_)task_'",
    ] {
        sqlx::query(sql).bind(id).execute(&mut *db).await?;
    }
    Ok(())
}

pub(super) async fn ensure_connections(
    db: &mut PgConnection,
    agents: Option<&[i32]>,
) -> Result<(), DbAdminError> {
    let services: Vec<(i32, String, Value, Option<Value>)> = sqlx::query_as(
        "SELECT id,code,connection_schema,messenger_config FROM public.services
         WHERE code=ANY($1) AND NOT can_disable ORDER BY id FOR SHARE",
    )
    .bind(CODES)
    .fetch_all(&mut *db)
    .await?;
    if services.len() != CODES.len() {
        return Err(DbAdminError::Message(
            "The complete mandatory Service set is not installed",
        ));
    }
    for (_, code, schema, messenger) in &services {
        let scope = match code.as_str() {
            CHAT => Some(Scope::Peers),
            builtin_calendar::CODE | CONTACT | DOCUMENT | WORK => Some(Scope::Personal),
            _ => None,
        };
        if scope.is_some_and(|scope| !scope.declared_by(&schema["params"][MANAGEMENT_SCOPE])) {
            return Err(DbAdminError::Plan(format!(
                "Missing or invalid account scope on mandatory Service {code}"
            )));
        }
        if code == WORK && !Scope::WorkDelegation.declared_by(&schema["params"][WORK_DELEGATION_SCOPE])
        {
            return Err(DbAdminError::Message(
                "The mandatory Work delegation scope declaration is invalid",
            ));
        }
        if code == CHAT
            && (schema["params"][CHAT_CHANNEL]["type"] != "boolean"
                || messenger
                    .as_ref()
                    .and_then(|config| config["service"].as_str())
                    != Some("internal"))
        {
            return Err(DbAdminError::Message(
                "The mandatory Chat channel declaration is invalid",
            ));
        }
    }
    let ids = services.iter().map(|(id, ..)| *id).collect::<Vec<_>>();
    let chat_id = services
        .iter()
        .find(|(_, code, ..)| code == CHAT)
        .map(|(id, ..)| *id)
        .ok_or(DbAdminError::Message("The mandatory Chat Service is missing"))?;
    let (missing, ambiguous): (bool, bool) = sqlx::query_as(
        "SELECT EXISTS(SELECT FROM unnest($2::integer[]) selected(id)
                       WHERE NOT EXISTS(SELECT FROM public.agents a
                                        WHERE a.id=selected.id AND a.deleted_at IS NULL)),
                EXISTS(SELECT FROM public.connections c JOIN public.agents a ON a.id=c.agent_id
                       WHERE c.service_id=ANY($1) AND ($2 IS NULL OR c.agent_id=ANY($2))
                         AND a.deleted_at IS NULL AND c.singleton_key IS NULL)",
    )
    .bind(&ids)
    .bind(agents)
    .fetch_one(&mut *db)
    .await?;
    if missing {
        return Err(DbAdminError::Message(
            "Cannot provision mandatory accounts for an absent or archived agent",
        ));
    }
    if ambiguous {
        return Err(DbAdminError::Message(
            "A mandatory Service has a non-singleton connection",
        ));
    }
    runtime::ensure_system_connections(db, &ids, chat_id, agents).await?;
    Ok(())
}
