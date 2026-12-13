use sqlx::PgConnection;

struct DefaultPrivilegeList {
    code: &'static str,
    legacy_name: &'static str,
    privilege_codes: &'static [&'static str],
}

impl DefaultPrivilegeList {
    const fn new(
        code: &'static str,
        legacy_name: &'static str,
        privilege_codes: &'static [&'static str],
    ) -> Self {
        Self {
            code,
            legacy_name,
            privilege_codes,
        }
    }
}

// Keep the upgrade names and assignments in sync with back-python/core/authorize/default_lists.py.
const DEFAULT_LISTS: &[DefaultPrivilegeList] = &[
    DefaultPrivilegeList::new(
        "functionalSettings",
        "Réglages par fonction",
        &[
            "LANGUAGE_CONFIG_ACCESS",
            "LANGUAGE_CONFIG_EDIT",
            "SEARCH_CONFIG_ACCESS",
            "SEARCH_CONFIG_EDIT",
            "INSTRUCTION_CONFIG_ACCESS",
            "INSTRUCTION_CONFIG_EDIT",
            "LOG_CONFIG_ACCESS",
            "LOG_CONFIG_EDIT",
            "MESSAGING_CONFIG_ACCESS",
            "MESSAGING_CONFIG_EDIT",
            "MEMORY_CONFIG_ACCESS",
            "MEMORY_CONFIG_EDIT",
            "VOICE_CONFIG_ACCESS",
            "VOICE_CONFIG_EDIT",
            "AUDIO_CONFIG_ACCESS",
            "AUDIO_CONFIG_EDIT",
            "PROCESS_CONFIG_ACCESS",
            "PROCESS_CONFIG_EDIT",
            "WORK_CONFIG_ACCESS",
            "WORK_CONFIG_EDIT",
            "JANUS_CONFIG_ACCESS",
            "JANUS_CONFIG_EDIT",
            "BROWSER_CONFIG_ACCESS",
            "BROWSER_CONFIG_EDIT",
            "GOAL_CONFIG_ACCESS",
            "GOAL_CONFIG_EDIT",
            "DREAM_CONFIG_ACCESS",
        ],
    ),
    DefaultPrivilegeList::new(
        "mailCalendars",
        "Mail & calendriers",
        &[
            "MAIL_ACCESS",
            "MAIL_EDIT",
            "CALENDAR_ACCESS",
            "CALENDAR_EDIT",
        ],
    ),
    DefaultPrivilegeList::new(
        "administration",
        "Administration",
        &[
            "CONSOLE_ACCESS",
            "CONSOLE_ADMIN",
            "HARNESS_CONFIG_ACCESS",
            "HARNESS_CONFIG_EDIT",
            "INCIDENT_ACCESS",
            "INCIDENT_EDIT",
            "INCIDENT_PURGE",
            "LLM_MODEL_ACCESS",
            "LLM_MODEL_EDIT",
            "LLM_PROFILE_ACCESS",
            "LLM_PROFILE_EDIT",
            "LLM_PROVIDER_ACCESS",
            "LLM_PROVIDER_EDIT",
            "PARAMS_ACCESS",
            "PARAMS_EDIT",
        ],
    ),
    DefaultPrivilegeList::new("plugins", "Plugins", &["PLUGIN_ACCESS", "PLUGIN_EDIT"]),
    DefaultPrivilegeList::new(
        "agentsTeams",
        "Agents & équipes",
        &[
            "AGENT_ACCESS",
            "AGENT_EDIT",
            "AGENT_MANAGE_ALL",
            "LLM_API_ACCESS",
            "MCP_API_ACCESS",
            "TEAM_ACCESS",
            "TEAM_EDIT",
            "TEAM_MEMBERS_EDIT",
        ],
    ),
    DefaultPrivilegeList::new(
        "discussion",
        "Discussion",
        &[
            "CHAT_ACCESS",
            "CHAT_CALL",
            "CHAT_IMPERSONATE",
            "CHAT_MANAGE",
            "CHAT_SEND",
            "CONTACT_ACCESS",
            "CONTACT_EDIT",
        ],
    ),
    DefaultPrivilegeList::new(
        "documentsDatasets",
        "Documents & jeux de données",
        &[
            "DATASET_ADMIN",
            "DATASET_EDIT",
            "DATASET_READ",
            "DOCUMENT_ACCESS",
            "DOCUMENT_ADMIN",
            "DOCUMENT_ASSIGN_ALL_USERS",
            "DOCUMENT_EDIT",
        ],
    ),
    DefaultPrivilegeList::new(
        "filesDream",
        "Fichiers & Dream",
        &[
            "DREAM_ACCESS",
            "DREAM_EDIT",
            "FILE_ACCESS",
            "FILE_EDIT",
            "FILE_INDEX_ACCESS",
            "FILE_INDEX_RUN",
        ],
    ),
    DefaultPrivilegeList::new(
        "lab",
        "Lab",
        &[
            "CONVERSATION_EXECUTOR_EVALUATION_ACCESS",
            "CONVERSATION_EXECUTOR_EVALUATION_EDIT",
            "DISPATCHER_EVALUATION_ACCESS",
            "DISPATCHER_EVALUATION_EDIT",
            "EVALUATION_ACCESS",
            "EVALUATION_EDIT",
            "GOAL_TRACKING_EVALUATION_ACCESS",
            "GOAL_TRACKING_EVALUATION_EDIT",
            "MEMORY_EXTRACTION_EVALUATION_ACCESS",
            "MEMORY_EXTRACTION_EVALUATION_EDIT",
            "OUTCOME_REFLECTION_EVALUATION_ACCESS",
            "OUTCOME_REFLECTION_EVALUATION_EDIT",
            "PLANNER_EVALUATION_ACCESS",
            "PLANNER_EVALUATION_EDIT",
            "PROCESS_EVALUATION_ACCESS",
            "PROCESS_EVALUATION_EDIT",
            "WORK_EXECUTOR_EVALUATION_ACCESS",
            "WORK_EXECUTOR_EVALUATION_EDIT",
            "TOPIC_CLASSIFICATION_EVALUATION_ACCESS",
            "TOPIC_CLASSIFICATION_EVALUATION_EDIT",
            "VOICE_EXECUTOR_EVALUATION_ACCESS",
            "VOICE_EXECUTOR_EVALUATION_EDIT",
        ],
    ),
    DefaultPrivilegeList::new(
        "memoryTopics",
        "Mémoire & dossiers",
        &[
            "MEMORY_ACCESS",
            "MEMORY_ADMIN",
            "MEMORY_EDIT",
            "TOPIC_ACCESS",
            "TOPIC_EDIT",
        ],
    ),
    DefaultPrivilegeList::new("goals", "Objectifs", &["GOAL_ACCESS", "GOAL_EDIT"]),
    DefaultPrivilegeList::new(
        "project",
        "Gestion de projet",
        &[
            "PROJECT_ACCESS",
            "PROJECT_ADMIN",
            "PROJECT_COMMENT",
            "PROJECT_CONFIG_EDIT",
            "PROJECT_EDIT",
        ],
    ),
    DefaultPrivilegeList::new(
        "servicesSkills",
        "Services & compétences",
        &[
            "CODE_ACCESS",
            "CONNECTION_ACCESS",
            "CONNECTION_EDIT",
            "PERMISSION_ACCESS",
            "SKILL_ACCESS",
            "SKILL_ASSIGN",
            "SKILL_EDIT",
            "SERVICE_ACCESS",
            "SERVICE_EDIT",
        ],
    ),
    DefaultPrivilegeList::new(
        "processes",
        "Processus",
        &[
            "PROCESS_ADMIN",
            "PROCESS_EDIT",
            "PROCESS_LAUNCH",
            "PROCESS_READ",
        ],
    ),
    DefaultPrivilegeList::new(
        "workItemsExecution",
        "Travaux & exécution",
        &[
            "AGENT_API_ACCESS",
            "CONVERSATION_ACCESS",
            "CONVERSATION_CONTROL",
            "DASHBOARD_ACCESS",
            "LLM_BUDGET_ADMIN",
            "LLM_BUDGET_EDIT_OWN",
            "LLM_CALL_ACCESS",
            "LLM_CALL_CONTROL",
            "LLM_CALL_PURGE",
            "PERMISSION_DECIDE",
            "PERMISSION_REVOKE",
            "WORK_ACCESS",
            "WORK_EDIT",
            "WORK_PURGE",
            "VOICE_HISTORY_ACCESS",
            "VOICE_HISTORY_CONTROL",
        ],
    ),
    DefaultPrivilegeList::new(
        "usersAccess",
        "Utilisateurs & accès",
        &[
            "CREATE_USER",
            "DELETE_USER",
            "MANAGE_ASSIGNMENT",
            "MANAGE_PRIVILEGE",
            "MANAGE_ROLE",
            "READ_ASSIGNMENT",
            "READ_PRIVILEGE",
            "READ_ROLE",
            "READ_USER",
            "UPDATE_USER",
        ],
    ),
];

pub(super) async fn initialize(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    let codes: Vec<_> = DEFAULT_LISTS.iter().map(|list| list.code).collect();
    sqlx::query(
        "INSERT INTO public.privilege_list_defaults (code)
         SELECT expected.code FROM unnest($1::text[]) AS expected(code)
         WHERE NOT EXISTS (
             SELECT 1 FROM public.privilege_list_defaults WHERE code = expected.code
         )
         ON CONFLICT (code) DO NOTHING",
    )
    .bind(&codes)
    .execute(&mut *connection)
    .await?;

    let pending = sqlx::query_scalar::<_, String>(
        "SELECT code FROM public.privilege_list_defaults
         WHERE initialized_at IS NULL AND code = ANY($1)
         ORDER BY code FOR UPDATE",
    )
    .bind(&codes)
    .fetch_all(&mut *connection)
    .await?;
    for default in DEFAULT_LISTS
        .iter()
        .filter(|list| pending.iter().any(|code| code == list.code))
    {
        let name = format!("authorize.privilegeLists.defaults.{}", default.code);
        let existing = sqlx::query_scalar::<_, i32>(
            "SELECT id FROM public.privilege_lists WHERE display_name IN ($1, $2)
             ORDER BY (display_name = $1) DESC LIMIT 1 FOR UPDATE",
        )
        .bind(&name)
        .bind(default.legacy_name)
        .fetch_optional(&mut *connection)
        .await?;
        let category = match existing {
            Some(id) => {
                sqlx::query(
                    "UPDATE public.privilege_lists SET display_name = $1, translation_key = $1
                     WHERE id = $2",
                )
                .bind(&name)
                .bind(id)
                .execute(&mut *connection)
                .await?;
                id
            }
            None => {
                sqlx::query_scalar(
                    "INSERT INTO public.privilege_lists (display_name, translation_key)
                     VALUES ($1, $1) RETURNING id",
                )
                .bind(&name)
                .fetch_one(&mut *connection)
                .await?
            }
        };
        // The Plugins rollout moves existing assignments only when seeding its receipt.
        sqlx::query(
            "UPDATE public.privileges SET privilege_list_id = $1
             WHERE code = ANY($2) AND ($3 OR privilege_list_id IS NULL)",
        )
        .bind(category)
        .bind(default.privilege_codes)
        .bind(default.code == "plugins")
        .execute(&mut *connection)
        .await?;
        sqlx::query(
            "UPDATE public.privilege_list_defaults SET initialized_at = clock_timestamp()
             WHERE code = $1",
        )
        .bind(default.code)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}
