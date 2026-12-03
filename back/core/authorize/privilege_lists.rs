//! Bundled privilege categories are initialized once, then owned by administrators.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::dataset_merge::Dataset;
use galaris_dbadmin::native_action::sql_diagnostic;
use serde_json::{Map, Value};

struct Defaults {
    code: &'static str,
    legacy_name: &'static str,
    privileges: &'static [&'static str],
}

const DEFAULTS: &[Defaults] = &[
    Defaults { code: "functionalSettings", legacy_name: "Réglages par fonction", privileges: &[
            "LANGUAGE_CONFIG_ACCESS", "LANGUAGE_CONFIG_EDIT", "SEARCH_CONFIG_ACCESS", "SEARCH_CONFIG_EDIT",
            "INSTRUCTION_CONFIG_ACCESS", "INSTRUCTION_CONFIG_EDIT", "LOG_CONFIG_ACCESS", "LOG_CONFIG_EDIT",
            "MESSAGING_CONFIG_ACCESS", "MESSAGING_CONFIG_EDIT", "MEMORY_CONFIG_ACCESS", "MEMORY_CONFIG_EDIT",
            "VOICE_CONFIG_ACCESS", "VOICE_CONFIG_EDIT", "AUDIO_CONFIG_ACCESS", "AUDIO_CONFIG_EDIT",
            "PROCESS_CONFIG_ACCESS", "PROCESS_CONFIG_EDIT", "TASK_CONFIG_ACCESS", "TASK_CONFIG_EDIT",
            "JANUS_CONFIG_ACCESS", "JANUS_CONFIG_EDIT", "BROWSER_CONFIG_ACCESS", "BROWSER_CONFIG_EDIT",
            "GOAL_CONFIG_ACCESS", "GOAL_CONFIG_EDIT", "DREAM_CONFIG_ACCESS",
    ] },
    Defaults { code: "mailCalendars", legacy_name: "Mail & calendriers", privileges: &[
            "MAIL_ACCESS", "MAIL_EDIT", "CALENDAR_ACCESS", "CALENDAR_EDIT",
    ] },
    Defaults { code: "administration", legacy_name: "Administration", privileges: &[
            "CONSOLE_ACCESS", "CONSOLE_ADMIN", "HARNESS_CONFIG_ACCESS", "HARNESS_CONFIG_EDIT",
            "INCIDENT_ACCESS", "INCIDENT_EDIT", "INCIDENT_PURGE", "LLM_BUDGET_ADMIN",
            "LLM_BUDGET_EDIT_OWN", "LLM_MODEL_ACCESS", "LLM_MODEL_EDIT", "LLM_PROFILE_ACCESS",
            "LLM_PROFILE_EDIT", "LLM_PROVIDER_ACCESS", "LLM_PROVIDER_EDIT", "PARAMS_ACCESS", "PARAMS_EDIT",
    ] },
    Defaults { code: "plugins", legacy_name: "Plugins", privileges: &[
            "PLUGIN_ACCESS", "PLUGIN_EDIT",
    ] },
    Defaults { code: "agentsTeams", legacy_name: "Agents & équipes", privileges: &[
            "AGENT_ACCESS", "AGENT_EDIT", "AGENT_MANAGE_ALL", "LLM_API_ACCESS",
            "MCP_API_ACCESS", "TEAM_ACCESS", "TEAM_EDIT", "TEAM_MEMBERS_EDIT",
    ] },
    Defaults { code: "discussion", legacy_name: "Discussion", privileges: &[
            "CHAT_ACCESS", "CHAT_CALL", "CHAT_IMPERSONATE", "CHAT_MANAGE",
            "CHAT_SEND", "CONTACT_ACCESS", "CONTACT_EDIT",
    ] },
    Defaults { code: "documentsDatasets", legacy_name: "Documents & jeux de données", privileges: &[
            "DATASET_ADMIN", "DATASET_EDIT", "DATASET_READ", "DOCUMENT_ACCESS",
            "DOCUMENT_ADMIN", "DOCUMENT_ASSIGN_ALL_USERS", "DOCUMENT_EDIT",
    ] },
    Defaults { code: "filesDream", legacy_name: "Fichiers & Dream", privileges: &[
            "DREAM_ACCESS", "DREAM_EDIT", "FILE_ACCESS", "FILE_EDIT",
            "FILE_INDEX_ACCESS", "FILE_INDEX_RUN",
    ] },
    Defaults { code: "lab", legacy_name: "Lab", privileges: &[
            "CONVERSATION_EXECUTOR_EVALUATION_ACCESS", "CONVERSATION_EXECUTOR_EVALUATION_EDIT", "DISPATCHER_EVALUATION_ACCESS", "DISPATCHER_EVALUATION_EDIT",
            "EVALUATION_ACCESS", "EVALUATION_EDIT", "GOAL_TRACKING_EVALUATION_ACCESS", "GOAL_TRACKING_EVALUATION_EDIT",
            "MEMORY_EXTRACTION_EVALUATION_ACCESS", "MEMORY_EXTRACTION_EVALUATION_EDIT", "OUTCOME_REFLECTION_EVALUATION_ACCESS", "OUTCOME_REFLECTION_EVALUATION_EDIT",
            "PLANNER_EVALUATION_ACCESS", "PLANNER_EVALUATION_EDIT", "PROCESS_EVALUATION_ACCESS", "PROCESS_EVALUATION_EDIT",
            "TASK_EXECUTOR_EVALUATION_ACCESS", "TASK_EXECUTOR_EVALUATION_EDIT", "TOPIC_CLASSIFICATION_EVALUATION_ACCESS", "TOPIC_CLASSIFICATION_EVALUATION_EDIT",
            "VOICE_EXECUTOR_EVALUATION_ACCESS", "VOICE_EXECUTOR_EVALUATION_EDIT",
    ] },
    Defaults { code: "memoryTopics", legacy_name: "Mémoire & dossiers", privileges: &[
            "MEMORY_ACCESS", "MEMORY_ADMIN", "MEMORY_EDIT", "TOPIC_ACCESS",
            "TOPIC_EDIT",
    ] },
    Defaults { code: "goals", legacy_name: "Objectifs", privileges: &[
            "GOAL_ACCESS", "GOAL_EDIT",
    ] },
    Defaults { code: "servicesSkills", legacy_name: "Services & compétences", privileges: &[
            "CODE_ACCESS", "CONNECTION_ACCESS", "CONNECTION_EDIT", "PERMISSION_ACCESS",
            "SKILL_ACCESS", "SKILL_ASSIGN", "SKILL_EDIT", "SERVICE_ACCESS",
            "SERVICE_EDIT",
    ] },
    Defaults { code: "processes", legacy_name: "Processus", privileges: &[
            "PROCESS_ADMIN", "PROCESS_EDIT", "PROCESS_LAUNCH", "PROCESS_READ",
    ] },
    Defaults { code: "tasksExecution", legacy_name: "Tâches & exécution", privileges: &[
            "AGENT_API_ACCESS", "CONVERSATION_ACCESS", "CONVERSATION_CONTROL", "DASHBOARD_ACCESS",
            "LLM_CALL_ACCESS", "LLM_CALL_CONTROL", "LLM_CALL_PURGE", "PERMISSION_DECIDE",
            "PERMISSION_REVOKE", "TASK_ACCESS", "TASK_EDIT", "TASK_PURGE",
            "VOICE_HISTORY_ACCESS", "VOICE_HISTORY_CONTROL",
    ] },
    Defaults { code: "usersAccess", legacy_name: "Utilisateurs & accès", privileges: &[
            "CREATE_USER", "DELETE_USER", "MANAGE_ASSIGNMENT", "MANAGE_PRIVILEGE",
            "MANAGE_ROLE", "READ_ASSIGNMENT", "READ_PRIVILEGE", "READ_ROLE",
            "READ_USER", "UPDATE_USER",
    ] },
];

pub(crate) fn dataset() -> Dataset {
    Dataset {
        table: "privilege_list_defaults".into(),
        natural_key: vec!["code".into()],
        rows: DEFAULTS.iter().map(|item| {
            Map::from_iter([("code".into(), Value::from(item.code))])
        }).collect(),
        update_columns: Some(Vec::new()),
        update_only_null: false,
        delete_missing: false,
    }
}

pub(crate) async fn initialize(
    database: &Settings, tx: &mut Transaction<'_, Postgres>,
) -> Result<(), String> {
    let codes: Vec<_> = DEFAULTS.iter().map(|item| item.code).collect();
    let pending: Vec<String> = query_scalar(
        "SELECT code FROM public.privilege_list_defaults
         WHERE initialized_at IS NULL AND code = ANY($1::text[]) ORDER BY code FOR UPDATE",
    ).bind(&codes).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "lock privilege category receipts", &error))?;
    for item in DEFAULTS {
        if !pending.iter().any(|code| code == item.code) {
            continue;
        }
        let translation = format!("authorize.privilegeLists.defaults.{}", item.code);
        let id: Option<i32> = query_scalar(
            "SELECT id FROM public.privilege_lists WHERE display_name IN ($1, $2)
             ORDER BY (display_name = $1) DESC LIMIT 1 FOR UPDATE",
        ).bind(&translation).bind(item.legacy_name).fetch_optional(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "find legacy privilege category", &error))?;
        let category: i32 = if let Some(id) = id {
            query("UPDATE public.privilege_lists SET display_name = $1, translation_key = $1 WHERE id = $2
                   AND (display_name IS DISTINCT FROM $1 OR translation_key IS DISTINCT FROM $1)")
                .bind(&translation).bind(id).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "adopt existing privilege category", &error))?;
            id
        } else {
            query_scalar("INSERT INTO public.privilege_lists (display_name, translation_key) VALUES ($1, $1) RETURNING id")
                .bind(&translation).fetch_one(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "create default privilege category", &error))?
        };
        // The published Plugins rollout assigns just those privileges even if
        // they already had a category. Once receipted, never relocate any again.
        query("UPDATE public.privileges SET privilege_list_id = $1
               WHERE code = ANY($2::text[]) AND privilege_list_id IS DISTINCT FROM $1
                 AND (privilege_list_id IS NULL OR $3)")
            .bind(category).bind(item.privileges).bind(item.code == "plugins").execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "initialize privilege category assignments", &error))?;
        query("UPDATE public.privilege_list_defaults SET initialized_at = pg_catalog.statement_timestamp()
               WHERE code = $1 AND initialized_at IS NULL")
            .bind(item.code).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "record privilege category initialization", &error))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn each_bundled_privilege_has_at_most_one_initial_category() {
        let mut categories = BTreeSet::new();
        let mut privileges = BTreeSet::new();
        for item in DEFAULTS {
            assert!(categories.insert(item.code), "duplicate category {}", item.code);
            for code in item.privileges {
                assert!(privileges.insert(code), "ambiguous initial category for {code}");
            }
        }
    }
}
