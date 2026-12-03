//! Agent migrations and the one-time installation assistant.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};
use galaris_dbadmin::native_data;

use crate::defaults::{Initializer, ensure_initial_assistant};

const INITIAL_TITLES: &str = "VALUES ('agent_titles.mr', 'M'), ('agent_titles.ms', 'F')";

enum Source {
    InitialTitles,
    TeamMemberships,
    GalarisIdentity,
    HumanManagers,
}

async fn has_legacy_column(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, name: &str,
) -> Result<bool, String> {
    query_scalar(
        "SELECT EXISTS(SELECT 1 FROM information_schema.columns
         WHERE table_schema = 'public' AND table_name = 'agents' AND column_name = $1)",
    ).bind(name).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "inspect legacy Agent columns", &error))
}

impl NativeAction for Source {
    fn can_resume_on_current_schema(&self) -> bool {
        matches!(self, Self::InitialTitles)
    }

    fn spec(&self) -> ActionSpec {
        let (key, checksum, compatible_checksums, requires_schema, when_any) = match self {
            Self::InitialTitles => (
                // This is a one-time default, not a permanent dataset.
                "app.agent.initial_titles", "initial-i18n-mr-ms", &[][..], &["titles"][..],
                &[Trigger::TableAdded("titles")][..],
            ),
            Self::TeamMemberships => (
                "app.agent.team_memberships", "preserve-team-sources-without-replaying-memberships-v2",
                &["preserve-group-identities-and-agent-memberships"][..], &["agents", "agent_teams"][..],
                &[Trigger::TableAdded("agent_teams"), Trigger::ColumnRemoved("agents.group_id")][..],
            ),
            Self::GalarisIdentity => (
                "app.agent.galaris_identity", "global-parameter-preserves-initial-agent-id",
                &[][..], &["agents", "params"][..],
                &[Trigger::ColumnRemoved("agents.initialization_key")][..],
            ),
            Self::HumanManagers => (
                "app.agent.backfill_human_managers", "v1-created-by-then-first-user",
                &[][..], &["agents.user_id", "users"][..],
                &[Trigger::ColumnRequired("agents.user_id")][..],
            ),
        };
        ActionSpec { key, phase: "after_expand", checksum, required: true, compatible_checksums, requires_schema, when_any }
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        let check_titles;
        let (sql, stage) = match self {
            Self::InitialTitles => {
                check_titles = format!(
                    "SELECT NOT EXISTS(
                         SELECT 1 FROM ({INITIAL_TITLES}) desired(label, gender)
                         WHERE NOT EXISTS (SELECT 1 FROM public.titles AS existing
                            WHERE existing.label = desired.label AND existing.gender = desired.gender)
                     )"
                );
                (check_titles.as_str(), "verify initial agent titles")
            }
            Self::TeamMemberships => {
                if !has_legacy_column(tx, database, "group_id").await? {
                    return Ok(true);
                }
                let exists: bool = query_scalar(
                    "SELECT pg_catalog.to_regclass('galaris_migration.agent_team_sources') IS NOT NULL",
                ).fetch_one(&mut **tx).await
                    .map_err(|error| sql_diagnostic(database, "inspect Agent membership archive", &error))?;
                if !exists {
                    return Ok(false);
                }
                (
                    "SELECT NOT EXISTS (
                       SELECT 1 FROM public.agents AS agent WHERE group_id IS NOT NULL AND NOT EXISTS (
                          SELECT 1 FROM galaris_migration.agent_team_sources AS source
                          WHERE source.identity = agent.id AND source.team = agent.group_id AND source.transferred
                       )
                    )",
                    "verify the Agent membership archive",
                )
            }
            Self::GalarisIdentity => {
                if !has_legacy_column(tx, database, "initialization_key").await? {
                    return Ok(true);
                }
                (
                    "SELECT NOT EXISTS(
                        SELECT 1 FROM public.agents AS agent WHERE initialization_key = 'galaris'
                        AND NOT EXISTS (SELECT 1 FROM public.params WHERE name = 'galaris.agent_id'
                            AND value = agent.id::text)
                     )",
                    "verify retained assistant identity",
                )
            }
            Self::HumanManagers => (
                "SELECT NOT EXISTS(SELECT 1 FROM public.agents WHERE user_id IS NULL)",
                "verify Agent human managers",
            ),
        };
        query_scalar(sql).fetch_one(&mut **tx).await.map_err(|error| sql_diagnostic(database, stage, &error))
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, previously_completed: bool,
    ) -> Result<(), String> {
        let insert_titles;
        let (sql, stage) = match self {
            Self::InitialTitles => {
                run_sql(tx, database, "serialize initial agent titles", "LOCK TABLE public.titles IN SHARE ROW EXCLUSIVE MODE").await?;
                insert_titles = format!(
                    "INSERT INTO public.titles (label, gender)
                     SELECT desired.label, desired.gender FROM ({INITIAL_TITLES}) desired(label, gender)
                     WHERE NOT EXISTS (SELECT 1 FROM public.titles AS existing
                        WHERE existing.label = desired.label AND existing.gender = desired.gender)"
                );
                (insert_titles.as_str(), "initialize agent titles")
            }
            Self::TeamMemberships => return transfer_teams(tx, database, previously_completed).await,
            Self::GalarisIdentity => {
                if !has_legacy_column(tx, database, "initialization_key").await? {
                    return Ok(());
                }
                (
                    "INSERT INTO public.params (name, value)
                     SELECT 'galaris.agent_id', id::text FROM public.agents WHERE initialization_key = 'galaris'
                     ON CONFLICT (name) DO UPDATE SET value = EXCLUDED.value
                     WHERE params.value IS NULL OR params.value = ''",
                    "retain the legacy assistant identity",
                )
            }
            Self::HumanManagers => (
                "UPDATE public.agents
                 SET user_id = coalesce(created_by, (SELECT id FROM public.users ORDER BY is_active DESC, id LIMIT 1)),
                     updated_at = pg_catalog.now()
                 WHERE user_id IS NULL",
                "backfill Agent human managers",
            ),
        };
        run_sql(tx, database, stage, sql).await
    }
}

async fn run_sql(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, stage: &str, sql: &str,
) -> Result<(), String> {
    query(sql).execute(&mut **tx).await.map(|_| ()).map_err(|error| sql_diagnostic(database, stage, &error))
}

async fn transfer_teams(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, previously_completed: bool,
) -> Result<(), String> {
    if !has_legacy_column(tx, database, "group_id").await? {
        return Ok(());
    }
    run_sql(tx, database, "create Agent membership archive schema", "CREATE SCHEMA IF NOT EXISTS galaris_migration").await?;
    run_sql(tx, database, "create Agent membership archive",
        "CREATE TABLE IF NOT EXISTS galaris_migration.agent_team_sources
         (identity integer PRIMARY KEY, team integer NOT NULL, transferred boolean NOT NULL)",
    ).await?;
    // Published versions already imported these memberships. Later
    // revocations are authoritative even if another action kept group_id.
    query(
        "INSERT INTO galaris_migration.agent_team_sources
         SELECT id, group_id, $1 FROM public.agents WHERE group_id IS NOT NULL
         FOR UPDATE ON CONFLICT DO NOTHING",
    ).bind(previously_completed).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "archive Agent membership sources", &error))?;
    let changed: bool = query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM galaris_migration.agent_team_sources source
            LEFT JOIN public.agents agent ON agent.id = source.identity
            WHERE NOT source.transferred AND (agent.id IS NULL OR agent.group_id IS DISTINCT FROM source.team)
         )",
    ).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "check Agent membership sources", &error))?;
    if changed {
        return Err("Legacy team source changed; membership transfer refused".into());
    }
    run_sql(tx, database, "transfer Agent memberships",
        "INSERT INTO public.agent_teams (agent_id, team_id)
         SELECT identity, team FROM galaris_migration.agent_team_sources WHERE NOT transferred
         ON CONFLICT (agent_id, team_id) DO NOTHING",
    ).await?;
    run_sql(tx, database, "confirm Agent membership archive",
        "UPDATE galaris_migration.agent_team_sources SET transferred = true WHERE NOT transferred",
    ).await
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    for action in [Source::InitialTitles, Source::TeamMemberships, Source::GalarisIdentity, Source::HumanManagers] {
        catalogue.register("app.agent", action)?;
    }
    catalogue.register("app.agent", PrepareProfileRetirement)?;
    super::editorial_migration::register(catalogue)
}

struct PrepareProfileRetirement;

impl NativeAction for PrepareProfileRetirement {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.agent.prepare_profile_retirement",
            phase: "before_expand",
            checksum: "new-profiles-remain-html-until-format-column-retirement-v1",
            required: true,
            compatible_checksums: &[],
            requires_schema: &[],
            when_any: &[Trigger::ColumnRemoved("agents.profile_media_type")],
        }
    }

    async fn satisfied(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
        query_scalar(
            "SELECT NOT EXISTS(SELECT 1 FROM information_schema.columns
             WHERE table_schema = 'public' AND table_name = 'agents' AND column_name = 'profile_media_type'
             AND (column_default IS NULL OR column_default NOT IN ($1, $2)))",
        ).bind("'text/html'::character varying").bind("'text/html'::text")
            .fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify legacy Agent profile default", &error))
    }

    async fn apply(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _: bool) -> Result<(), String> {
        run_sql(tx, database, "protect new HTML profiles before expansion",
            "ALTER TABLE public.agents ALTER COLUMN profile_media_type SET DEFAULT 'text/html'").await
    }
}

pub fn register_reconcilers(
    catalogue: &mut native_data::Catalogue, initialize: Initializer,
) -> Result<(), String> {
    catalogue.register_reconciler(
        "app.agent", "app.agent.initial_galaris",
        &["app.llm.current_profile", "app.skill.assignments", "core.authorize.admin_role",
          "core.params.declarations", "app.services.rename_domain_tools", "app.services.merge_media_and_search"],
        true,
        async move |ctx| {
            let mut connection = ctx.database.connect_for_write("galaris-dbadmin-initial-assistant").await?;
            ensure_initial_assistant(&mut connection, initialize).await
        },
    )
}
