//! Preserve Goal and Task state while retiring legacy columns.

use galaris_database::{Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};
use galaris_storage::legacy_read::{native_resource_id, read_managed_text, read_native_text};

enum Migration {
    RetireReviews,
    PrepareDescriptionRetirement,
    CurrentDescription,
    SnapshotCycles,
}

const REVIEW_COLUMN: &str = "goal_cycles.review_task_id";
const DESCRIPTION_REFERENCE: &str = "goals.description_document_id";

impl NativeAction for Migration {
    fn spec(&self) -> ActionSpec {
        let (key, phase, checksum, requires_schema, when_any) = match self {
            Self::RetireReviews => (
                "app.goal.retire_reviews",
                "before_expand",
                "drop-review-control-metadata-preserve-all-task-state-v1",
                &["tasks.data", "goal_cycles"][..],
                &[Trigger::ColumnRemoved(REVIEW_COLUMN)][..],
            ),
            Self::PrepareDescriptionRetirement => (
                "app.goal.prepare_description_retirement",
                "before_expand",
                "retained-description-reference-allows-new-goals-v1",
                &[][..],
                &[Trigger::ColumnRemoved(DESCRIPTION_REFERENCE)][..],
            ),
            Self::CurrentDescription => (
                "app.goal.current_content",
                "after_expand",
                "current-description-html-with-staged-goal-writes-v2",
                &["goals.description", "documents.content"][..],
                &[Trigger::ColumnRemoved(DESCRIPTION_REFERENCE)][..],
            ),
            Self::SnapshotCycles => (
                "app.goal.agenda_cycle_snapshots",
                "after_expand",
                "append-only-cycle-date-title-and-task-links-v1",
                &["goal_occurrences", "goals.recurrence"][..],
                &[
                    Trigger::TableAdded("goal_occurrences"),
                    Trigger::ColumnAdded("goals.recurrence"),
                ][..],
            ),
        };
        ActionSpec {
            key,
            phase,
            checksum,
            required: true,
            compatible_checksums: match self {
                Self::CurrentDescription => &["current-description-html-into-goal-keep-tracking-document-v1"],
                _ => &[],
            },
            requires_schema,
            when_any,
        }
    }

    async fn satisfied(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        database: &Settings,
    ) -> Result<bool, String> {
        match self {
            Self::RetireReviews => {
                if exists(
                    tx,
                    database,
                    "check legacy Goal review markers",
                    "SELECT EXISTS(SELECT 1 FROM public.tasks WHERE data ? 'goal_review')",
                )
                .await?
                {
                    return Ok(false);
                }
                if !review_reference_exists(tx, database).await? {
                    return Ok(true);
                }
                Ok(!exists(
                    tx,
                    database,
                    "check legacy Goal review retention reasons",
                    "SELECT EXISTS (
                       SELECT 1 FROM public.tasks t JOIN public.goal_cycles c ON c.review_task_id=t.id
                       WHERE t.data->'retention_reasons' @> '[\"goal_judgement\"]'::jsonb
                     )",
                )
                .await?)
            }
            Self::PrepareDescriptionRetirement => {
                // A missing source also satisfies a retried pre-expansion action.
                Ok(!exists(
                    tx,
                    database,
                    "check legacy Goal description write compatibility",
                    "SELECT EXISTS (
                       SELECT 1 FROM information_schema.columns
                       WHERE table_schema='public' AND table_name='goals'
                         AND column_name='description_document_id' AND is_nullable='NO'
                     )",
                )
                .await?)
            }
            Self::CurrentDescription => description_complete(tx, database).await,
            Self::SnapshotCycles => Ok(!exists(
                tx,
                database,
                "check Goal agenda snapshots",
                "SELECT EXISTS (
                   SELECT 1 FROM public.goal_cycles c WHERE NOT EXISTS (
                     SELECT 1 FROM public.goal_occurrences o WHERE o.cycle_id = c.id)
                 )",
            )
            .await?),
        }
    }

    async fn apply(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        database: &Settings,
        _previously_completed: bool,
    ) -> Result<(), String> {
        match self {
            Self::RetireReviews => {
                let linked = if review_reference_exists(tx, database).await? {
                    " OR t.id IN (SELECT review_task_id FROM public.goal_cycles WHERE review_task_id IS NOT NULL)"
                } else {
                    ""
                };
                // Only a fixed schema-dependent clause varies. Keep all other
                // Task data, including reasons owned by other domains.
                let update = format!(
                    "UPDATE public.tasks t SET data = CASE
                       WHEN (t.data->'retention_reasons') - 'goal_judgement' = '[]'::jsonb
                         THEN t.data - 'retention_reasons'
                       ELSE jsonb_set(t.data, '{{retention_reasons}}',
                         (t.data->'retention_reasons') - 'goal_judgement') END
                     WHERE jsonb_typeof(t.data->'retention_reasons')='array'
                       AND (t.data->'retention_reasons') ? 'goal_judgement'
                       AND (t.data ? 'goal_review'{linked})"
                );
                run(tx, database, "retire Goal review retention reasons", &update).await?;
                run(
                    tx,
                    database,
                    "retire Goal review markers",
                    "UPDATE public.tasks SET data=data-'goal_review' WHERE data ? 'goal_review'",
                )
                .await
            }
            Self::PrepareDescriptionRetirement => {
                // Keep the source until the transfer is proven while permitting
                // new Goal writes if another action defers contraction.
                run(
                    tx,
                    database,
                    "allow staged Goal creation",
                    "ALTER TABLE public.goals ALTER COLUMN description_document_id DROP NOT NULL",
                )
                .await
            }
            Self::CurrentDescription => transfer_descriptions(tx, database).await,
            Self::SnapshotCycles => {
                // Include retired Goals. A prior snapshot owns its original
                // title and identity even if the Goal has since changed.
                run(
                    tx,
                    database,
                    "snapshot legacy Goal cycles",
                    "INSERT INTO public.goal_occurrences
                       (id, goal_id, cycle_id, scheduled_at, title, timezone, state)
                     SELECT c.id, c.goal_id, c.id, c.created_at, g.title, 'UTC', 'linked'
                     FROM public.goal_cycles c JOIN public.goals g ON g.id = c.goal_id
                     WHERE NOT EXISTS (
                       SELECT 1 FROM public.goal_occurrences o WHERE o.cycle_id = c.id)
                     ON CONFLICT DO NOTHING",
                )
                .await
            }
        }
    }
}

async fn description_complete(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
) -> Result<bool, String> {
    if exists(
        tx,
        database,
        "check copied Goal descriptions",
        "SELECT EXISTS(SELECT 1 FROM public.goals WHERE description IS NULL)",
    )
    .await?
    {
        return Ok(false);
    }
    if !exists(
        tx,
        database,
        "inspect legacy Goal description references",
        "SELECT EXISTS (
           SELECT 1 FROM information_schema.columns
           WHERE table_schema='public' AND table_name='goals' AND column_name='description_document_id'
         )",
    )
    .await?
    {
        return Ok(true);
    }
    // A prior transfer can be followed by edits to its new Goal field. Do not
    // compare mutable live text against the retired Document after a commit.
    Ok(!exists(
        tx,
        database,
        "check retired Goal description Documents",
        "SELECT EXISTS (
           SELECT 1 FROM public.documents d JOIN public.goals g ON d.id=g.description_document_id
           WHERE d.deleted_at IS NULL
         )",
    )
    .await?)
}

async fn transfer_descriptions(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
) -> Result<(), String> {
    if exists(
        tx,
        database,
        "protect Goal tracking Documents",
        "SELECT EXISTS (
           SELECT 1 FROM public.goals d JOIN public.goals t
           ON d.description_document_id=t.tracking_document_id
         )",
    )
    .await?
    {
        return Err("Refusing to retire a description also used for tracking".into());
    }
    // Include soft-deleted Goals and retain the UUID of every source until
    // Atlas contraction. The same receipt transaction holds all row locks.
    let rows = query(
        "SELECT id::text AS goal, description_document_id::text AS source FROM public.goals
         WHERE description_document_id IS NOT NULL ORDER BY id FOR UPDATE",
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(|error| sql_diagnostic(database, "lock legacy Goal descriptions", &error))?;
    for row in rows {
        let goal: &str = row.try_get("goal")
            .map_err(|error| sql_diagnostic(database, "decode legacy Goal identity", &error))?;
        let source: &str = row.try_get("source")
            .map_err(|error| sql_diagnostic(database, "decode legacy Goal description reference", &error))?;
        let content = description_source(tx, database, source).await?;
        let compatible: Option<bool> = query_scalar(
            "SELECT convert_to(description,'UTF8')=convert_to($2,'UTF8') FROM public.goals WHERE id=$1::text::uuid",
        )
        .bind(goal)
        .bind(&content)
        .fetch_one(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "validate existing Goal description", &error))?;
        match compatible {
            None => {
                query("UPDATE public.goals SET description=$2 WHERE id=$1::text::uuid")
                    .bind(goal)
                    .bind(content)
                    .execute(&mut **tx)
                    .await
                    .map_err(|error| sql_diagnostic(database, "copy Goal description", &error))?;
            }
            Some(false) => return Err("Cannot retire Goal Document: current contents differ".into()),
            Some(true) => {}
        }
        query(
            "UPDATE public.documents SET deleted_at=coalesce(deleted_at,pg_catalog.now())
             WHERE id=$1::text::uuid",
        )
        .bind(source)
        .execute(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "retire Goal description Document", &error))?;
    }
    Ok(())
}

async fn description_source(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    source: &str,
) -> Result<String, String> {
    let row = query(
        "SELECT content, provider_code, resource_id, media_type
         FROM public.documents WHERE id=$1::text::uuid FOR UPDATE",
    )
    .bind(source)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|error| sql_diagnostic(database, "read Goal description Document", &error))?
    .ok_or("Cannot transfer Goal content: source Document is missing")?;
    let media: &str = row.try_get("media_type")
        .map_err(|error| sql_diagnostic(database, "decode Goal Document media type", &error))?;
    if !media.starts_with("text/") {
        return Err("Cannot transfer Goal content: source is not text".into());
    }
    if let Some(content) = row.try_get::<Option<String>, _>("content")
        .map_err(|error| sql_diagnostic(database, "decode inline Goal Document content", &error))?
    {
        return Ok(content);
    }
    let provider: &str = row.try_get("provider_code")
        .map_err(|error| sql_diagnostic(database, "decode Goal Document storage provider", &error))?;
    if !provider.is_empty() && !provider.trim().eq_ignore_ascii_case("native") {
        return Err("Cannot transfer Goal content: unsupported historical storage provider".into());
    }
    let pointer: &str = row.try_get("resource_id")
        .map_err(|error| sql_diagnostic(database, "decode Goal Document resource pointer", &error))?;
    let id = native_resource_id(pointer)?;
    // These are legacy storage bindings, not runtime cross-domain ACLs. The
    // Goal's physical source is its locked Document, never a request-supplied
    // pointer. Preserve the native provider's owner-row precedence for aliases.
    let alias = query(
        "SELECT COALESCE(
           (SELECT content FROM public.documents WHERE provider_code='native' AND resource_id=$1 LIMIT 1),
           (SELECT content FROM public.document_revisions WHERE provider_code='native' AND resource_id=$1 LIMIT 1),
           (SELECT summary_content FROM public.documents
            WHERE summary_provider_code='native' AND summary_resource_id=$1 LIMIT 1)
         ) AS content,
         (SELECT file_id::text FROM (
            SELECT file_id FROM public.documents
            WHERE provider_code='native' AND resource_id=$1 AND storage_kind='file'
            UNION
            SELECT file_id FROM public.document_revisions
            WHERE provider_code='native' AND resource_id=$1 AND storage_kind='file'
          ) owned_file LIMIT 1
         ) AS file",
    )
    .bind(pointer)
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| sql_diagnostic(database, "resolve legacy Document text alias", &error))?;
    if let Some(content) = alias.try_get::<Option<String>, _>("content")
        .map_err(|error| sql_diagnostic(database, "decode legacy Document alias text", &error))?
    {
        return Ok(content);
    }
    if let Some(file) = alias.try_get::<Option<&str>, _>("file")
        .map_err(|error| sql_diagnostic(database, "decode managed Document text reference", &error))?
    {
        return read_managed_text(file);
    }
    let legacy = query(
        "SELECT item.content,
                COALESCE(item.source_managed AND item.managed_source_kind='messenger_contact',false) AS contact
         FROM public.memory_items item WHERE item.provider_code='native' AND item.resource_id=$1
         UNION ALL
         SELECT revision.content,
                COALESCE(item.source_managed AND item.managed_source_kind='messenger_contact',false) AS contact
         FROM public.memory_revisions revision JOIN public.memory_items item ON item.id=revision.item_id
         WHERE revision.provider_code='native' AND revision.resource_id=$1
         LIMIT 1",
    )
    .bind(pointer)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|error| sql_diagnostic(database, "resolve legacy Memory text alias", &error))?;
    if let Some(legacy) = legacy {
        let contact: bool = legacy.try_get("contact")
            .map_err(|error| sql_diagnostic(database, "decode legacy Memory text origin", &error))?;
        if contact {
            return Err("Cannot transfer Goal content: pointer resolves to a live contact, not Document text".into());
        }
        if let Some(content) = legacy.try_get::<Option<String>, _>("content")
            .map_err(|error| sql_diagnostic(database, "decode legacy Memory text", &error))?
        {
            return Ok(content);
        }
    }
    read_native_text(&id)
}

async fn review_reference_exists(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
) -> Result<bool, String> {
    exists(
        tx,
        database,
        "inspect legacy Goal review reference",
        "SELECT EXISTS (
           SELECT 1 FROM information_schema.columns
           WHERE table_schema='public' AND table_name='goal_cycles' AND column_name='review_task_id'
         )",
    )
    .await
}

async fn exists(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    stage: &str,
    sql: &str,
) -> Result<bool, String> {
    query_scalar(sql)
        .fetch_one(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, stage, &error))
}

async fn run(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    stage: &str,
    sql: &str,
) -> Result<(), String> {
    query(sql)
        .execute(&mut **tx)
        .await
        .map(|_| ())
        .map_err(|error| sql_diagnostic(database, stage, &error))
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    for action in [
        Migration::RetireReviews,
        Migration::PrepareDescriptionRetirement,
        Migration::CurrentDescription,
        Migration::SnapshotCycles,
    ] {
        catalogue.register("app.goal", action)?;
    }
    Ok(())
}
