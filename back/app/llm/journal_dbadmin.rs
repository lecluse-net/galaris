//! Ordered upgrades for historical LLM charges and their accountable users.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};

const COSTS: &str = "app.llm.consolidate_call_costs";
const ATTRIBUTION: &str = "app.llm.attribute_call_users";
const PAGE_SIZE: i64 = 2_000;

const COSTS_TRANSFERRED: &str = r#"
        SELECT NOT EXISTS (
            SELECT 1 FROM public.llm_call_costs k
            LEFT JOIN public.llm_calls c ON c.id = k.id
            WHERE c.id IS NULL OR (k.call_id IS NOT NULL AND k.call_id <> k.id)
               OR ROW(c.cost, c.inference_cost, c.cost_estimated, c.is_subscription, c.usage->'_galaris_cost')
                  IS DISTINCT FROM
                  ROW(k.cost, k.inference_cost, k.cost_estimated, k.is_subscription, k.evidence->'_galaris_cost')
        )
"#;

const RESTORE_ARCHIVED_COSTS: &str = r#"
        INSERT INTO public.llm_calls (
            id, task_id, agent_id, conversation_round_id, correlation_ref, purpose, status,
            started_at, completed_at, created_at, updated_at, deleted_at, duration,
            cost, inference_cost, cost_estimated, is_subscription, usage,
            provider_name, requested_model, effective_model, stream, request_messages,
            prompt, system_prompt, response_text, reasoning, tool_calls,
            input_tokens, output_tokens, total_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens
        )
        SELECT k.id, k.task_id, k.agent_id, k.conversation_round_id, k.correlation_ref, k.purpose,
            CASE WHEN k.status = 'running' THEN 'cancelled' ELSE k.status END,
            k.started_at, coalesce(k.completed_at, k.started_at), k.started_at,
            coalesce(k.completed_at, k.started_at), now(),
            greatest(0, extract(epoch FROM k.completed_at - k.started_at)),
            k.cost, k.inference_cost, k.cost_estimated, k.is_subscription,
            k.evidence || '{"trace_retention": "expired"}'::jsonb,
            '', '', '', false, '[]', '', '', '', '', '[]', 0, 0, 0, 0, 0, 0
        FROM public.llm_call_costs k
        WHERE NOT EXISTS (SELECT 1 FROM public.llm_calls c WHERE c.id = k.id)
        ON CONFLICT (id) DO NOTHING
"#;

const UPDATE_PAIRED_COSTS: &str = r#"
        UPDATE public.llm_calls c
        SET cost = k.cost, inference_cost = k.inference_cost, cost_estimated = k.cost_estimated,
            is_subscription = k.is_subscription, usage = (c.usage - '_galaris_cost') || k.evidence
        FROM public.llm_call_costs k
        WHERE c.id = k.id AND (k.call_id IS NULL OR k.call_id = k.id)
          AND ROW(c.cost, c.inference_cost, c.cost_estimated, c.is_subscription, c.usage->'_galaris_cost')
              IS DISTINCT FROM
              ROW(k.cost, k.inference_cost, k.cost_estimated, k.is_subscription, k.evidence->'_galaris_cost')
"#;

// Keep exactly the same evidence precedence as live call admission. The
// migration never introduces a fallback to an agent's current manager.
const ASSIGN_HISTORICAL_USERS: &str = concat!(
    r#"WITH selected_calls AS (
        SELECT id, task_id, conversation_round_id, process_run_id, deep_session_id,
               media_generation_id, inference_attempt_id, requester_user_id,
               created_by AS authenticated_user, correlation_ref,
               NULL::text AS source_kind, NULL::text AS source_ref
        FROM public.llm_calls WHERE user_id IS NULL
          AND id IN (SELECT unnest($1::text[])::uuid)
    )
"#,
    include_str!("call_attribution.sql"),
    "UPDATE public.llm_calls c SET user_id = attributed.user_id FROM attributed
     WHERE c.id = attributed.id AND c.user_id IS NULL",
);

const HISTORICAL_USERS_ASSIGNED: &str = concat!(
    r#"WITH selected_calls AS (
        SELECT id, task_id, conversation_round_id, process_run_id, deep_session_id,
               media_generation_id, inference_attempt_id, requester_user_id,
               created_by AS authenticated_user, correlation_ref,
               NULL::text AS source_kind, NULL::text AS source_ref
        FROM public.llm_calls WHERE user_id IS NULL
    )
"#,
    include_str!("call_attribution.sql"),
    "SELECT NOT EXISTS (SELECT 1 FROM attributed)",
);

#[derive(Clone, Copy)]
enum Migration {
    Costs,
    Users,
}

async fn historical_costs_ready(
    tx: &mut Transaction<'_, Postgres>, database: &Settings,
) -> Result<bool, String> {
    let has_source: bool = query_scalar("SELECT to_regclass('public.llm_call_costs') IS NOT NULL")
        .fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "detect historical LLM cost evidence", &error))?;
    if !has_source {
        return Ok(true);
    }
    query_scalar(COSTS_TRANSFERRED).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "verify historical LLM costs before attribution", &error))
}

impl NativeAction for Migration {
    fn spec(&self) -> ActionSpec {
        match self {
            Self::Costs => ActionSpec {
                key: COSTS,
                phase: "after_expand",
                checksum: "historized-physical-call-costs-v2",
                compatible_checksums: &["historized-physical-call-costs-v1"],
                required: true,
                requires_schema: &["llm_call_costs", "llm_calls.deleted_at"],
                when_any: &[Trigger::TableRemoved("llm_call_costs")],
            },
            Self::Users => ActionSpec {
                key: ATTRIBUTION,
                phase: "after_dataset",
                checksum: "call-user-provenance-v1",
                compatible_checksums: &[],
                required: true,
                requires_schema: &[
                    "llm_calls.user_id", "llm_inference_attempts", "llm_inferences", "multimedia_generations",
                    "dream_receipts", "contact_discovery_jobs", "lab_evaluation_runs", "process_runs", "tasks",
                    "goals", "deep_sessions", "conversation_task_links", "conversation_rounds",
                    "voice_sessions", "messenger_messages", "users",
                ],
                when_any: &[Trigger::ColumnAdded("llm_calls.user_id")],
            },
        }
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        let (sql, stage) = match self {
            Self::Costs => (COSTS_TRANSFERRED, "verify historical LLM costs"),
            Self::Users => {
                if !historical_costs_ready(tx, database).await? {
                    return Ok(false);
                }
                (HISTORICAL_USERS_ASSIGNED, "verify historical LLM attribution")
            }
        };
        query_scalar(sql).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, stage, &error))
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        match self {
            Self::Costs => {
                query("LOCK TABLE public.llm_call_costs IN SHARE MODE").execute(&mut **tx).await
                    .map_err(|error| sql_diagnostic(database, "lock historical LLM cost evidence", &error))?;
                let contradictory: bool = query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM public.llm_call_costs WHERE call_id IS NOT NULL AND call_id <> id)",
                ).fetch_one(&mut **tx).await
                    .map_err(|error| sql_diagnostic(database, "validate historical LLM cost identities", &error))?;
                if contradictory {
                    return Err("historical LLM cost row points to a different physical call; source preserved".into());
                }
                for (statement, stage) in [
                    (RESTORE_ARCHIVED_COSTS, "restore archived LLM costs"),
                    (UPDATE_PAIRED_COSTS, "transfer paired LLM costs"),
                ] {
                    query(statement).execute(&mut **tx).await
                        .map_err(|error| sql_diagnostic(database, stage, &error))?;
                }
                Ok(())
            }
            Self::Users => {
                // The coordinator can still run later actions after an
                // independent failure. Do not mark attribution complete
                // while the earlier transfer can still add historical calls.
                if !historical_costs_ready(tx, database).await? {
                    return Err("historical LLM cost transfer is incomplete; attribution awaits its retry".into());
                }
                let mut after = None::<String>;
                loop {
                    let ids: Vec<String> = query_scalar(
                        "SELECT id::text FROM public.llm_calls WHERE user_id IS NULL
                         AND ($1::text IS NULL OR id > $1::text::uuid) ORDER BY id LIMIT $2",
                    ).bind(after.as_deref()).bind(PAGE_SIZE).fetch_all(&mut **tx).await
                        .map_err(|error| sql_diagnostic(database, "page historical LLM attribution", &error))?;
                    let Some(last) = ids.last() else { return Ok(()); };
                    query(ASSIGN_HISTORICAL_USERS).bind(&ids).execute(&mut **tx).await
                        .map_err(|error| sql_diagnostic(database, "assign historical LLM users", &error))?;
                    after = Some(last.clone());
                }
            }
        }
    }
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.llm.journal", Migration::Costs)?;
    catalogue.register("app.llm.journal", Migration::Users)
}
