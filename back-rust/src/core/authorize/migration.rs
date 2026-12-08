use sqlx::PgConnection;

use crate::core::dbadmin::{
    DbAdminError,
    module_actions::{ModuleAction, Phase, Requirement, TransitionSet},
};

#[cfg(test)]
mod tests;

// Keep the migration key, checksum and mapping compatible with the Python
// implementation. The marker on each role is what prevents restoring a grant
// that an administrator revoked after the original migration.
const DOMAIN_GRANTS: &[(&str, &[&str])] = &[
    (
        "MEMORY_ACCESS",
        &["CONTACT_ACCESS", "FILE_ACCESS", "FILE_INDEX_ACCESS"],
    ),
    (
        "MEMORY_EDIT",
        &["CONTACT_EDIT", "FILE_EDIT", "FILE_INDEX_RUN"],
    ),
    ("MEMORY_ADMIN", &["CONTACT_ACCESS"]),
    (
        "WORK_ACCESS",
        &[
            "CONVERSATION_ACCESS",
            "VOICE_HISTORY_ACCESS",
            "LLM_CALL_ACCESS",
            "DASHBOARD_ACCESS",
            "DREAM_ACCESS",
        ],
    ),
    (
        "WORK_EDIT",
        &[
            "CONVERSATION_CONTROL",
            "VOICE_HISTORY_CONTROL",
            "LLM_CALL_CONTROL",
            "DASHBOARD_ACCESS",
        ],
    ),
    ("CONNECTION_ACCESS", &["PERMISSION_ACCESS"]),
    (
        "CONNECTION_EDIT",
        &[
            "PERMISSION_ACCESS",
            "PERMISSION_DECIDE",
            "PERMISSION_REVOKE",
        ],
    ),
    ("LLM_PROVIDER_ACCESS", &["LLM_MODEL_ACCESS"]),
    ("LLM_PROVIDER_EDIT", &["LLM_MODEL_EDIT"]),
    (
        "PARAMS_ACCESS",
        &["LLM_PROFILE_ACCESS", "HARNESS_CONFIG_ACCESS"],
    ),
    (
        "PARAMS_EDIT",
        &["LLM_PROFILE_EDIT", "HARNESS_CONFIG_EDIT", "DREAM_EDIT"],
    ),
];

// Freeze the historical authorization split so new configuration permissions
// don't expand the rights inferred for these legacy roles.
const FUNCTIONAL_GRANTS: &[(&str, &[&str])] = &[
    (
        "PARAMS_ACCESS",
        &[
            "LANGUAGE_CONFIG_ACCESS",
            "MESSAGING_CONFIG_ACCESS",
            "MEMORY_CONFIG_ACCESS",
            "VOICE_CONFIG_ACCESS",
            "AUDIO_CONFIG_ACCESS",
            "PROCESS_CONFIG_ACCESS",
            "WORK_CONFIG_ACCESS",
            "SEARCH_CONFIG_ACCESS",
            "JANUS_CONFIG_ACCESS",
            "INSTRUCTION_CONFIG_ACCESS",
            "LOG_CONFIG_ACCESS",
            "BROWSER_CONFIG_ACCESS",
            "GOAL_CONFIG_ACCESS",
            "DREAM_CONFIG_ACCESS",
        ],
    ),
    (
        "PARAMS_EDIT",
        &[
            "LANGUAGE_CONFIG_EDIT",
            "MESSAGING_CONFIG_EDIT",
            "MEMORY_CONFIG_EDIT",
            "VOICE_CONFIG_EDIT",
            "AUDIO_CONFIG_EDIT",
            "PROCESS_CONFIG_EDIT",
            "WORK_CONFIG_EDIT",
            "SEARCH_CONFIG_EDIT",
            "JANUS_CONFIG_EDIT",
            "INSTRUCTION_CONFIG_EDIT",
            "LOG_CONFIG_EDIT",
            "BROWSER_CONFIG_EDIT",
            "GOAL_CONFIG_EDIT",
        ],
    ),
    ("DREAM_ACCESS", &["DREAM_CONFIG_ACCESS"]),
    ("CONNECTION_ACCESS", &["MAIL_ACCESS", "CALENDAR_ACCESS"]),
    ("CONNECTION_EDIT", &["MAIL_EDIT", "CALENDAR_EDIT"]),
    ("GOAL_ACCESS", &["GOAL_CONFIG_ACCESS"]),
    ("GOAL_EDIT", &["GOAL_CONFIG_EDIT"]),
];

const DOMAIN_MARKER_COLUMN: &str = "domain_privileges_initialized_at";
const FUNCTIONAL_MARKER_COLUMN: &str = "functional_isolation_initialized_at";
const DOMAIN_MARKER: Requirement = Requirement {
    table: "roles",
    column: Some(DOMAIN_MARKER_COLUMN),
};
const FUNCTIONAL_MARKER: Requirement = Requirement {
    table: "roles",
    column: Some(FUNCTIONAL_MARKER_COLUMN),
};
const ROLE_GRANTS: Requirement = Requirement {
    table: "role_privileges",
    column: None,
};
const PRIVILEGE_CODES: Requirement = Requirement {
    table: "privileges",
    column: Some("code"),
};

pub(crate) const DOMAIN_PROJECTION: ModuleAction = ModuleAction {
    key: "core.authorize.split_domain_privileges",
    phase: Phase::AfterDataset,
    checksum: "explicit-capability-projection",
    compatible_checksums: &[],
    once_per_checksum: false,
    required: true,
    contractions: &[],
    requires_schema: &[DOMAIN_MARKER, ROLE_GRANTS, PRIVILEGE_CODES],
    predicate: |delta| DOMAIN.required_for(delta),
    apply: |connection, _| Box::pin(DOMAIN.apply(connection)),
    postcondition: |connection, _| Box::pin(DOMAIN.complete(connection)),
};

pub(crate) const FUNCTIONAL_ISOLATION: ModuleAction = ModuleAction {
    key: "core.authorize.functional_isolation",
    phase: Phase::AfterDataset,
    checksum: "functional-read-write-domains",
    compatible_checksums: &[],
    once_per_checksum: false,
    required: true,
    contractions: &[],
    requires_schema: &[
        FUNCTIONAL_MARKER,
        DOMAIN_MARKER,
        ROLE_GRANTS,
        PRIVILEGE_CODES,
    ],
    predicate: |delta| FUNCTIONAL.required_for(delta),
    apply: |connection, _| {
        Box::pin(async move {
            // A direct upgrade may cross both splits. Only unstamped roles
            // get the earlier grants, including any needed as sources here.
            DOMAIN.apply(connection).await?;
            FUNCTIONAL.apply(connection).await
        })
    },
    postcondition: |connection, _| Box::pin(FUNCTIONAL.complete(connection)),
};

static DOMAIN: Projection = Projection {
    marker: DOMAIN_MARKER_COLUMN,
    grants: DOMAIN_GRANTS,
    missing_catalogue: "Domain privilege projection requires the complete target catalogue",
};

static FUNCTIONAL: Projection = Projection {
    marker: FUNCTIONAL_MARKER_COLUMN,
    grants: FUNCTIONAL_GRANTS,
    missing_catalogue: "Functional projection requires the complete target catalogue",
};

struct Projection {
    marker: &'static str,
    grants: &'static [(&'static str, &'static [&'static str])],
    missing_catalogue: &'static str,
}

impl Projection {
    fn required_for(&self, delta: &TransitionSet<'_>) -> bool {
        delta.table_added("roles") || delta.column_added("roles", self.marker)
    }

    async fn apply(&self, connection: &mut PgConnection) -> Result<(), DbAdminError> {
        let (sources, targets): (Vec<_>, Vec<_>) = self
            .grants
            .iter()
            .flat_map(|(source, targets)| targets.iter().map(|target| (*source, *target)))
            .unzip();
        let missing: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM unnest($1::text[]) t(code)
             WHERE NOT EXISTS(SELECT FROM public.privileges p WHERE p.code=t.code))",
        )
        .bind(&targets)
        .fetch_one(&mut *connection)
        .await?;
        if missing {
            return Err(DbAdminError::Message(self.missing_catalogue));
        }
        let roles: Vec<i32> = sqlx::query_scalar(&format!(
            "SELECT id FROM public.roles WHERE {} IS NULL ORDER BY id FOR UPDATE",
            self.marker,
        ))
        .fetch_all(&mut *connection)
        .await?;
        if roles.is_empty() {
            return Ok(());
        }
        sqlx::query(
            "INSERT INTO public.role_privileges (role_id, privilege_id)
             SELECT old.role_id, target.id FROM public.role_privileges old
             JOIN public.privileges source ON source.id=old.privilege_id
             JOIN unnest($1::text[], $2::text[]) projection(source, target) ON projection.source=source.code
             JOIN public.privileges target ON target.code=projection.target
             WHERE old.role_id = ANY($3) ON CONFLICT DO NOTHING",
        ).bind(sources).bind(targets).bind(&roles).execute(&mut *connection).await?;
        sqlx::query(&format!(
            "UPDATE public.roles SET {}=clock_timestamp() WHERE id=ANY($1)",
            self.marker,
        ))
        .bind(roles)
        .execute(connection)
        .await?;
        Ok(())
    }

    async fn complete(&self, connection: &mut PgConnection) -> Result<bool, DbAdminError> {
        Ok(sqlx::query_scalar(&format!(
            "SELECT NOT EXISTS(SELECT FROM public.roles WHERE {} IS NULL)",
            self.marker,
        ))
        .fetch_one(connection)
        .await?)
    }
}
