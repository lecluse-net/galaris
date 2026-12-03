//! Published one-time projections. New privileges are never inferred from old grants.

use std::collections::BTreeSet;

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};

const DOMAIN: &[(&str, &[&str])] = &[
    ("MEMORY_ACCESS", &["CONTACT_ACCESS", "FILE_ACCESS", "FILE_INDEX_ACCESS"]),
    ("MEMORY_EDIT", &["CONTACT_EDIT", "FILE_EDIT", "FILE_INDEX_RUN"]),
    ("MEMORY_ADMIN", &["CONTACT_ACCESS"]),
    ("TASK_ACCESS", &["CONVERSATION_ACCESS", "VOICE_HISTORY_ACCESS", "LLM_CALL_ACCESS", "DASHBOARD_ACCESS", "DREAM_ACCESS"]),
    ("TASK_EDIT", &["CONVERSATION_CONTROL", "VOICE_HISTORY_CONTROL", "LLM_CALL_CONTROL", "DASHBOARD_ACCESS"]),
    ("CONNECTION_ACCESS", &["PERMISSION_ACCESS"]),
    ("CONNECTION_EDIT", &["PERMISSION_ACCESS", "PERMISSION_DECIDE", "PERMISSION_REVOKE"]),
    ("LLM_PROVIDER_ACCESS", &["LLM_MODEL_ACCESS"]),
    ("LLM_PROVIDER_EDIT", &["LLM_MODEL_EDIT"]),
    ("PARAMS_ACCESS", &["LLM_PROFILE_ACCESS", "HARNESS_CONFIG_ACCESS"]),
    ("PARAMS_EDIT", &["LLM_PROFILE_EDIT", "HARNESS_CONFIG_EDIT", "DREAM_EDIT"]),
];

const FUNCTIONAL: &[(&str, &[&str])] = &[
    // Frozen at the published split. Later catalogue entries must not expand
    // the meaning of this migration, or recreate older Profile/Harness/Dream grants.
    ("PARAMS_ACCESS", &[
        "LANGUAGE_CONFIG_ACCESS", "MESSAGING_CONFIG_ACCESS", "MEMORY_CONFIG_ACCESS",
        "VOICE_CONFIG_ACCESS", "AUDIO_CONFIG_ACCESS", "PROCESS_CONFIG_ACCESS",
        "TASK_CONFIG_ACCESS", "SEARCH_CONFIG_ACCESS", "JANUS_CONFIG_ACCESS",
        "INSTRUCTION_CONFIG_ACCESS", "LOG_CONFIG_ACCESS", "BROWSER_CONFIG_ACCESS",
        "GOAL_CONFIG_ACCESS", "DREAM_CONFIG_ACCESS",
    ]),
    ("PARAMS_EDIT", &[
        "LANGUAGE_CONFIG_EDIT", "MESSAGING_CONFIG_EDIT", "MEMORY_CONFIG_EDIT",
        "VOICE_CONFIG_EDIT", "AUDIO_CONFIG_EDIT", "PROCESS_CONFIG_EDIT",
        "TASK_CONFIG_EDIT", "SEARCH_CONFIG_EDIT", "JANUS_CONFIG_EDIT",
        "INSTRUCTION_CONFIG_EDIT", "LOG_CONFIG_EDIT", "BROWSER_CONFIG_EDIT", "GOAL_CONFIG_EDIT",
    ]),
    ("DREAM_ACCESS", &["DREAM_CONFIG_ACCESS"]),
    ("CONNECTION_ACCESS", &["MAIL_ACCESS", "CALENDAR_ACCESS"]),
    ("CONNECTION_EDIT", &["MAIL_EDIT", "CALENDAR_EDIT"]),
    ("GOAL_ACCESS", &["GOAL_CONFIG_ACCESS"]),
    ("GOAL_EDIT", &["GOAL_CONFIG_EDIT"]),
];

enum Projection {
    Domain,
    Functional,
}

impl Projection {
    fn marker(&self) -> &'static str {
        match self {
            Self::Domain => "domain_privileges_initialized_at",
            Self::Functional => "functional_isolation_initialized_at",
        }
    }

    fn mapping(&self) -> &'static [(&'static str, &'static [&'static str])] {
        match self {
            Self::Domain => DOMAIN,
            Self::Functional => FUNCTIONAL,
        }
    }

    async fn project(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<(), String> {
        let pairs = self.mapping().iter()
            .flat_map(|(source, targets)| targets.iter().map(|target| (*source, *target)));
        let (sources, targets): (Vec<_>, Vec<_>) = pairs.unzip();
        let target_count = targets.iter().copied().collect::<BTreeSet<_>>().len();
        let available: Vec<String> = query_scalar(
            "SELECT code FROM public.privileges WHERE code = ANY($1::text[]) ORDER BY id FOR KEY SHARE",
        ).bind(&targets).fetch_all(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "lock privilege projection catalogue", &error))?;
        if available.len() != target_count {
            let kind = match self { Self::Domain => "Domain", Self::Functional => "Functional" };
            return Err(format!("{kind} privilege projection requires the complete target catalogue"));
        }

        // The marker is one of two fixed column names. Role locks cover both
        // writing the projected grants and marking their one-time transfer.
        let marker = self.marker();
        let sql = format!(
            "WITH pending AS MATERIALIZED (
                SELECT id FROM public.roles WHERE {marker} IS NULL ORDER BY id FOR UPDATE
             ), transferred AS (
                INSERT INTO public.role_privileges (role_id, privilege_id)
                SELECT pending.id, target.id FROM pending
                JOIN public.role_privileges grant_row ON grant_row.role_id = pending.id
                JOIN public.privileges origin ON origin.id = grant_row.privilege_id
                JOIN unnest($1::text[], $2::text[]) mapping(source_code, target_code) ON mapping.source_code = origin.code
                JOIN public.privileges target ON target.code = mapping.target_code
                ORDER BY pending.id, target.id
                ON CONFLICT (role_id, privilege_id) DO NOTHING
             )
             UPDATE public.roles role SET {marker} = pg_catalog.statement_timestamp()
             FROM pending WHERE role.id = pending.id",
        );
        query(&sql).bind(&sources).bind(&targets).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "project retained role privileges", &error))?;
        Ok(())
    }
}

impl NativeAction for Projection {
    fn spec(&self) -> ActionSpec {
        let (key, checksum, requires_schema, when_any) = match self {
            Self::Domain => (
                "core.authorize.split_domain_privileges", "explicit-capability-projection",
                &["roles.domain_privileges_initialized_at", "privileges", "role_privileges"][..],
                &[Trigger::TableAdded("roles"), Trigger::ColumnAdded("roles.domain_privileges_initialized_at")][..],
            ),
            Self::Functional => (
                "core.authorize.functional_isolation", "functional-read-write-domains",
                &["roles.domain_privileges_initialized_at", "roles.functional_isolation_initialized_at", "privileges", "role_privileges"][..],
                &[Trigger::TableAdded("roles"), Trigger::ColumnAdded("roles.functional_isolation_initialized_at")][..],
            ),
        };
        ActionSpec { key, phase: "after_dataset", checksum, required: true, compatible_checksums: &[], requires_schema, when_any }
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        let marker = self.marker();
        query_scalar(&format!("SELECT NOT EXISTS(SELECT 1 FROM public.roles WHERE {marker} IS NULL)"))
            .fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify one-time role privilege projection", &error))
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        if matches!(self, Self::Functional) {
            // A direct upgrade can cross both splits. Their effects and the
            // functional receipt must roll back together on any failure.
            Self::Domain.project(tx, database).await?;
        }
        self.project(tx, database).await
    }
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("core.authorize", Projection::Domain)?;
    catalogue.register("core.authorize", Projection::Functional)
}
