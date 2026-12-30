//! Upgrade retired built-in Service names without replacing account identities or authority.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;

use crate::core::dbadmin::DbAdminError;

#[cfg(test)]
#[path = "tests/legacy_service_names/mod.rs"]
mod tests;

const SCOPE: &str = "services.management_scope";
const LEGACY_SCOPE: &str = "tools.management_scope";
const PARAMETER_NAMES: &[(&str, &str)] = &[
    (LEGACY_SCOPE, SCOPE),
    ("tools.fileindexing", "services.fileindexing"),
    ("tools.file_indexing_mode", "services.file_indexing_mode"),
];
const DOMAINS: &[(&str, &str, &str)] = &[
    ("agent_admin", "agent", "Agent"),
    ("goal_management", "goal", "Goals"),
    ("process_admin", "process", "Processes"),
    ("service_admin", "service", "Services"),
    ("tool_admin", "service", "Services"),
];

// Match the Python relocation precisely. Administrative operations whose public name
// still includes process_admin are not aliases and must not be rewritten.
const GALARIS_TRANSFERS: &[(&str, &[&str])] = &[
    ("agent", &["agent_list", "agent_get", "team_list", "team_members"]),
    ("service", &["services_list"]),
    ("goal", &["goal_update_suivi", "goal_run_now", "goal_ask_referrer",
        "goal_retrospective_evidence", "goal_retrospective_learn", "goal_retrospective_record"]),
    ("process", &["process_start", "process_analyze_run", "process_activity_complete",
        "process_activity_question", "process_create", "process_update", "process_validate",
        "process_history", "process_restore", "process_archive", "process_share",
        "process_run_occurrence", "process_run_children", "process_run_metrics",
        "process_run_control", "process_run_cancel", "process_run_retry", "process_run_signal"]),
    ("contact", &["contact_list", "contact_get", "contact_create", "contact_update"]),
    ("work", &["work_run", "work_get", "work_update", "work_cancel", "work_stop", "work_progress_update"]),
    ("document", &["document_analyze", "document_analysis_get", "document_analysis_cancel"]),
];
const CONVERSATION_TRANSFERS: &[(&str, &[&str])] = &[
    ("document", &["document_show"]),
    ("work", &[
        "work_list", "work_pause", "work_resume", "work_run", "work_get", "work_cancel",
        "work_retry", "work_submit", "work_status", "work_stop_conversation",
        "conversation_work_submit", "conversation_work_list", "conversation_work_status",
        "conversation_work_pause", "conversation_work_resume", "conversation_work_retry",
        "conversation_work_stop", "work_progress_update",
        // The structural Task migration renames policies, but keeps the names in audit history.
        "conversation_task_submit", "conversation_task_list", "conversation_task_status",
        "conversation_task_pause", "conversation_task_resume", "conversation_task_retry",
        "conversation_task_stop",
    ]),
    ("process", &[
        "process_start_conversation", "process_prepare", "process_pending", "process_respond",
        "conversation_process_start", "conversation_process_prepare",
        "conversation_process_pending", "conversation_process_respond",
    ]),
];

#[derive(Deserialize)]
struct RenameCatalogue {
    domains: Vec<DomainAliases>,
}

#[derive(Deserialize)]
struct DomainAliases {
    service: String,
    names: BTreeMap<String, String>,
}

fn scope_definition(code: &str) -> Value {
    let default = if matches!(code, "agent" | "service") { "usage" } else { "personal" };
    let options = ["usage", "personal", "team", "all"]
        .into_iter()
        .filter(|value| code != "agent" || *value != "personal")
        .map(|value| json!({"value":value,"label":format!("services.connectionParamOptions.managementScope.{value}")}))
        .collect::<Vec<_>>();
    json!({
        "type":"string","required":false,"default":default,"order":0,"builtin":true,
        "label":"services.connectionParamLabels.managementScope",
        "description":"services.connectionParamDescriptions.managementScope","options":options,
    })
}

/// In the caller's upgrade transaction after expansion, before any replacement definitions are seeded.
pub(super) async fn synchronize(db: &mut PgConnection) -> Result<(), DbAdminError> {
    let row_security = require_unfiltered(db).await?;
    rename_services(db).await?;
    restore_row_security(db, &row_security).await
}

async fn require_unfiltered(db: &mut PgConnection) -> Result<String, DbAdminError> {
    let setting = sqlx::query_scalar("SELECT current_setting('row_security')")
        .fetch_one(&mut *db).await?;
    // Error if RLS would hide rows from the migration role. This does not bypass a policy.
    sqlx::query("SET LOCAL row_security=off").execute(db).await?;
    Ok(setting)
}

async fn restore_row_security(db: &mut PgConnection, setting: &str) -> Result<(), DbAdminError> {
    sqlx::query("SELECT set_config('row_security',$1,true)").bind(setting).execute(db).await?;
    Ok(())
}

async fn rename_services(db: &mut PgConnection) -> Result<(), DbAdminError> {
    let codes = DOMAINS.iter().flat_map(|(old, new, _)| [*old, *new]).collect::<Vec<_>>();
    let rows = sqlx::query_as::<_, (String, i32, Value, Option<Value>)>(
        "SELECT code,id,connection_schema,global_params FROM public.services WHERE code=ANY($1) ORDER BY id FOR UPDATE",
    ).bind(&codes).fetch_all(&mut *db).await?;
    let mut existing = rows.into_iter().map(|(code, id, schema, globals)| (code, (id, schema, globals))).collect::<BTreeMap<_, _>>();
    for (old, new, _) in DOMAINS {
        if existing.contains_key(*old)
            && (existing.contains_key(*new)
                || *old == "tool_admin" && existing.contains_key("service_admin"))
        {
            return Err(DbAdminError::Plan(format!("Cannot rename the {old} Service: conflicting {new} identity")));
        }
    }
    let catalogue: RenameCatalogue = serde_json::from_str(include_str!("tool_rename_catalog.json"))
        .map_err(|error| DbAdminError::Plan(format!("Invalid Service tool rename catalogue: {error}")))?;
    for (old, new, label) in DOMAINS {
        let Some((id, mut schema, mut globals)) = existing.remove(*old) else { continue };
        rename_configuration_keys(&mut schema)?;
        if let Some(globals) = &mut globals {
            rename_configuration_keys(globals)?;
        }
        migrate_connection_keys(db, id).await?;
        let Some(object) = schema.as_object_mut() else {
            return Err(DbAdminError::Plan(format!("Cannot rename the {old} Service: invalid connection schema")));
        };
        let params = object.entry("params").or_insert_with(|| json!({}));
        let Some(params) = params.as_object_mut() else {
            return Err(DbAdminError::Plan(format!("Cannot rename the {old} Service: invalid connection parameters")));
        };
        params.insert(SCOPE.to_owned(), scope_definition(new));
        sqlx::query(
            "UPDATE public.connections c SET active=true FROM public.agents a
             WHERE c.service_id=$1 AND c.agent_id=a.id AND a.deleted_at IS NULL AND NOT c.active
               AND NOT EXISTS (SELECT FROM public.connection_params p WHERE p.connection_id=c.id
                 AND p.param_name=$2 AND p.param_value IS NOT NULL)",
        ).bind(id).bind(SCOPE).execute(&mut *db).await?;
        sqlx::query("UPDATE public.services SET code=$2,label=$3,connection_schema=$4,global_params=$5 WHERE id=$1")
            .bind(id).bind(new).bind(label).bind(&schema).bind(&globals).execute(&mut *db).await?;
        if *old == "tool_admin" {
            normalize_tool_prefix(db, id, &catalogue).await?;
        }
        existing.insert((*new).to_owned(), (id, schema, globals));
    }
    for domain in catalogue.domains.iter().filter(|domain| matches!(domain.service.as_str(), "service" | "process")) {
        if let Some((id, ..)) = existing.get(&domain.service) {
            normalize_names(db, *id, &domain.names).await?;
        }
    }
    Ok(())
}

fn rename_configuration_keys(value: &mut Value) -> Result<(), DbAdminError> {
    match value {
        Value::Object(object) => {
            for (old, new) in PARAMETER_NAMES {
                if let Some(previous) = object.remove(*old)
                    && object.insert((*new).to_owned(), previous).is_some()
                {
                    return Err(DbAdminError::Message("Conflicting historical and current Service configuration keys"));
                }
            }
            for value in object.values_mut() {
                rename_configuration_keys(value)?;
            }
        }
        Value::Array(values) => {
            for value in values {
                rename_configuration_keys(value)?;
            }
        }
        _ => {}
    }
    Ok(())
}

async fn migrate_connection_keys(db: &mut PgConnection, service: i32) -> Result<(), DbAdminError> {
    for (old, new) in PARAMETER_NAMES {
        let collision: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.connections c JOIN public.connection_params old ON old.connection_id=c.id
              JOIN public.connection_params new ON new.connection_id=c.id WHERE c.service_id=$1
              AND old.param_name=$2 AND new.param_name=$3)",
        ).bind(service).bind(old).bind(new).fetch_one(&mut *db).await?;
        if collision {
            return Err(DbAdminError::Message("Conflicting historical and current Service connection parameters"));
        }
        sqlx::query("UPDATE public.connection_params p SET param_name=$3 FROM public.connections c
            WHERE c.id=p.connection_id AND c.service_id=$1 AND p.param_name=$2")
            .bind(service).bind(old).bind(new).execute(&mut *db).await?;
    }
    Ok(())
}

async fn normalize_tool_prefix(db: &mut PgConnection, service: i32, catalogue: &RenameCatalogue) -> Result<(), DbAdminError> {
    let stored = sqlx::query_scalar::<_, String>(
        "SELECT name FROM (
           SELECT function_name AS name FROM public.service_function_state WHERE service_id=$1 AND capability_kind='tool'
           UNION SELECT f.function_name FROM public.connection_function_state f JOIN public.connections c ON c.id=f.connection_id
             WHERE c.service_id=$1 AND f.capability_kind='tool'
           UNION SELECT a.capability_name FROM public.service_action_authorizations a LEFT JOIN public.connections c ON c.id=a.connection_id
             WHERE (a.service_id=$1 OR c.service_id=$1) AND a.capability_kind='tool' AND a.status IN ('pending','approved')
         ) AS previous WHERE name IN ('tools_list','agent_tool_list') OR starts_with(name,'tool_admin_')",
    ).bind(service).fetch_all(&mut *db).await?;
    let service_names = catalogue.domains.iter().find(|domain| domain.service == "service");
    let names = stored.into_iter().map(|old| {
        let intermediate = match old.as_str() {
            "tools_list" => "services_list".to_owned(),
            "agent_tool_list" => "agent_service_list".to_owned(),
            name => format!("service_admin_{}", name.strip_prefix("tool_admin_").unwrap_or(name)),
        };
        let current = service_names.and_then(|domain| domain.names.get(&intermediate)).cloned().unwrap_or(intermediate);
        (old, current)
    }).collect();
    normalize_names(db, service, &names).await
}

async fn normalize_names(db: &mut PgConnection, service: i32, names: &BTreeMap<String, String>) -> Result<(), DbAdminError> {
    if names.is_empty() { return Ok(()) }
    let previous_names = names.keys().cloned().collect::<Vec<_>>();
    move_policies(db, service, service, names, &previous_names).await?;
    // The old capability name and fingerprint remain immutable evidence. An outstanding
    // approval must not become authority for a differently named function.
    sqlx::query("UPDATE public.service_action_authorizations a SET status='invalidated', encrypted_arguments=NULL,
           notification_due_at=NULL, wake_due_at=statement_timestamp(), finished_at=statement_timestamp()
         WHERE (a.service_id=$1 OR EXISTS(SELECT FROM public.connections c WHERE c.id=a.connection_id AND c.service_id=$1))
           AND a.capability_kind='tool' AND a.capability_name=ANY($2) AND a.status IN ('pending','approved')")
        .bind(service).bind(&previous_names).execute(db).await?;
    Ok(())
}

/// Run after catalogue seeding, so the destination Service exists even without a predecessor.
pub(super) async fn move_galaris_policies(db: &mut PgConnection) -> Result<(), DbAdminError> {
    let row_security = require_unfiltered(db).await?;
    move_galaris_policies_unfiltered(db).await?;
    restore_row_security(db, &row_security).await
}

async fn move_galaris_policies_unfiltered(db: &mut PgConnection) -> Result<(), DbAdminError> {
    let codes = std::iter::once("galaris").chain(GALARIS_TRANSFERS.iter().map(|(code, _)| *code)).collect::<Vec<_>>();
    let ids = service_ids(db, &codes).await?;
    for code in ["agent", "goal", "process", "service"] {
        if let Some(id) = ids.get(code) {
            // Existing activation decisions are administrator-owned. The Python catalogue
            // creates default-active accounts only for live agents without any account here.
            sqlx::query("INSERT INTO public.connections (service_id,agent_id,active,singleton_key)
                 SELECT $1,a.id,true,0 FROM public.agents a WHERE a.deleted_at IS NULL
                   AND NOT EXISTS(SELECT FROM public.connections c WHERE c.service_id=$1 AND c.agent_id=a.id)
                 ON CONFLICT (service_id,agent_id,singleton_key) DO NOTHING")
                .bind(id).execute(&mut *db).await?;
        }
    }
    let Some(origin) = ids.get("galaris").copied() else { return Ok(()) };
    for (code, names) in GALARIS_TRANSFERS {
        let Some(destination) = ids.get(*code).copied() else { continue };
        transfer_authority(db, ("Galaris", origin), (code, destination), names, false).await?;
    }
    Ok(())
}

/// Move domain-owned functions before Conversation is retired into Chat.
pub(crate) async fn move_conversation_policies(db: &mut PgConnection) -> Result<(), DbAdminError> {
    let row_security = require_unfiltered(db).await?;
    let ids = service_ids(db, &["conversation", "document", "process", "task", "work"]).await?;
    if let Some(origin) = ids.get("conversation").copied() {
        for (code, names) in CONVERSATION_TRANSFERS {
            let destination = if *code == "work" && !ids.contains_key("work") && ids.contains_key("task") {
                // A mandatory historical Task account remains the same identity when renamed to Work.
                sqlx::query_scalar("SELECT id FROM public.services WHERE code='task' AND NOT can_disable")
                    .fetch_optional(&mut *db).await?
            } else {
                ids.get(*code).copied()
            };
            if let Some(destination) = destination {
                transfer_authority(db, ("Conversation", origin), (code, destination), names, true).await?;
            } else if has_authority_to_move(db, origin, names).await? {
                return Err(DbAdminError::Plan(format!("Cannot move Conversation policies to {code}: destination Service is missing")));
            }
        }
    }
    restore_row_security(db, &row_security).await
}

async fn service_ids(db: &mut PgConnection, codes: &[&str]) -> Result<BTreeMap<String, i32>, DbAdminError> {
    Ok(sqlx::query_as::<_, (String, i32)>(
        "SELECT code,id FROM public.services WHERE code=ANY($1) ORDER BY id FOR UPDATE",
    ).bind(codes).fetch_all(db).await?.into_iter().collect())
}

async fn has_authority_to_move(db: &mut PgConnection, origin: i32, names: &[&str]) -> Result<bool, DbAdminError> {
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.service_function_state f WHERE f.service_id=$1
        AND f.capability_kind='tool' AND f.function_name=ANY($2)) OR EXISTS(
        SELECT FROM public.connection_function_state f JOIN public.connections c ON c.id=f.connection_id
            WHERE c.service_id=$1 AND f.capability_kind='tool' AND f.function_name=ANY($2)) OR EXISTS(
        SELECT FROM public.service_action_authorizations a WHERE a.service_id=$1
            AND a.capability_kind='tool' AND a.capability_name=ANY($2))")
        .bind(origin).bind(names).fetch_one(db).await?)
}

async fn transfer_authority(db: &mut PgConnection, (source, origin): (&str, i32),
    (code, destination): (&str, i32), names: &[&str], provision_live: bool,
) -> Result<(), DbAdminError> {
    let active: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.service_action_authorizations a WHERE a.service_id=$1
         AND a.capability_kind='tool' AND a.capability_name=ANY($2)
         AND (a.status='executing' OR (a.status IN ('pending','approved')
           AND (a.expires_at IS NULL OR a.expires_at > statement_timestamp()))))",
    ).bind(origin).bind(names).fetch_one(&mut *db).await?;
    if active {
        return Err(DbAdminError::Plan(format!("Cannot move {source} policies to {code}: an action authorization is still in progress")));
    }
    // Conversation is retired before catalogue seeding. A missing destination account takes
    // the default for live agents, but an existing activation decision remains untouched.
    sqlx::query("INSERT INTO public.connections (service_id,agent_id,active,singleton_key)
         SELECT $2, relevant.agent_id,$4 AND a.deleted_at IS NULL,0 FROM (
           SELECT c.agent_id FROM public.connections c JOIN public.connection_function_state f ON f.connection_id=c.id
               WHERE c.service_id=$1 AND f.capability_kind='tool' AND f.function_name=ANY($3)
           UNION SELECT a.agent_id FROM public.service_action_authorizations a
               WHERE a.service_id=$1 AND a.capability_kind='tool' AND a.capability_name=ANY($3)
         ) AS relevant JOIN public.agents a ON a.id=relevant.agent_id
         ON CONFLICT (service_id,agent_id,singleton_key) DO NOTHING")
        .bind(origin).bind(destination).bind(names).bind(provision_live).execute(&mut *db).await?;
    let names_to_move = names.iter().map(|name| {
        let current = name.strip_prefix("conversation_task_")
            .map_or_else(|| (*name).to_owned(), |suffix| format!("conversation_work_{suffix}"));
        ((*name).to_owned(), current)
    }).collect();
    let previous_names = names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
    move_policies(db, origin, destination, &names_to_move, &previous_names).await?;
    sqlx::query("UPDATE public.service_action_authorizations a SET service_id=$2,connection_id=c.id
         FROM public.connections c WHERE a.service_id=$1 AND c.service_id=$2 AND c.agent_id=a.agent_id AND c.singleton_key=0
           AND a.capability_kind='tool' AND a.capability_name=ANY($3)")
        .bind(origin).bind(destination).bind(names).execute(&mut *db).await?;
    Ok(())
}

async fn move_policies(db: &mut PgConnection, source: i32, target: i32,
    names: &BTreeMap<String, String>, previous_names: &[String],
) -> Result<(), DbAdminError> {
    for (table, owner, select) in [
        ("service_function_state", "service_id", "SELECT p.id,$2::integer,p.function_name,
            coalesce(p.state,CASE WHEN p.enabled THEN 'enabled' ELSE 'disabled' END)
            FROM public.service_function_state p WHERE p.service_id=$1 AND p.capability_kind='tool' AND p.function_name=ANY($3)
            ORDER BY p.id FOR UPDATE OF p"),
        ("connection_function_state", "connection_id", "SELECT p.id,CASE WHEN $1::integer=$2::integer THEN origin.id ELSE target.id END,p.function_name,
            coalesce(p.state,CASE WHEN p.enabled THEN 'enabled' ELSE 'disabled' END)
            FROM public.connection_function_state p JOIN public.connections origin ON origin.id=p.connection_id
            LEFT JOIN public.connections target ON $1<>$2 AND target.service_id=$2 AND target.agent_id=origin.agent_id AND target.singleton_key=0
            WHERE origin.service_id=$1 AND p.capability_kind='tool' AND p.function_name=ANY($3)
            ORDER BY p.id FOR UPDATE OF p"),
    ] {
        let policies = sqlx::query_as::<_, (i32, i32, String, String)>(select)
            .bind(source).bind(target).bind(previous_names).fetch_all(&mut *db).await?;
        let lookup = format!("SELECT id,coalesce(state,CASE WHEN enabled THEN 'enabled' ELSE 'disabled' END)
            FROM public.{table} WHERE {owner}=$1 AND function_name=$2 AND capability_kind='tool' AND id<>$3 FOR UPDATE");
        let update = format!("UPDATE public.{table} SET {owner}=$2,function_name=$3 WHERE id=$1");
        let delete = format!("DELETE FROM public.{table} WHERE id=$1");
        for (id, recipient, old, state) in policies {
            let current = &names[&old];
            let existing = sqlx::query_as::<_, (i32, String)>(sqlx::AssertSqlSafe(lookup.as_str()))
                .bind(recipient).bind(current).bind(id).fetch_optional(&mut *db).await?;
            if let Some((_, existing_state)) = existing {
                if existing_state != state {
                    return Err(DbAdminError::Plan(format!("Conflicting {table} policies for {old} and {current}")));
                }
                sqlx::query(sqlx::AssertSqlSafe(delete.as_str())).bind(id).execute(&mut *db).await?;
            } else {
                sqlx::query(sqlx::AssertSqlSafe(update.as_str())).bind(id).bind(recipient).bind(current).execute(&mut *db).await?;
            }
        }
    }
    Ok(())
}
