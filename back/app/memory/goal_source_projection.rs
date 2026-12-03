//! Converge private Goal and bounded cycle projections from their canonical rows.

use std::collections::HashSet;

use galaris_database::{Acquire, PgRow, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::{
    native_action::sql_diagnostic,
    native_data::{ReconcileContext, ReconcileEvent},
};
use galaris_document::goal_tracking;
use serde_json::{Value, json};

use crate::agent_source_projection::{
    MISSING, PrivateSource, Projection, VERSION, agent_name, prepare, publish_private, read_limit,
    safe_inline, safe_inline_limit, safe_text,
};
use crate::source_projection_retention::CYCLE_WINDOW;

pub const KEY: &str = "app.memory.source_projections";
const GOAL: &str = "goal";
const CYCLE: &str = "goal_cycle";

// Match the historical missing-only predicate. An unprojected cycle outside
// the bounded window never selects an otherwise converged Goal.
const NEXT_GOAL: &str = r#"
    SELECT g.id::text id, g.memory_item_id::text memory_item_id, g.tracking_document_id::text tracking_document_id,
           g.title, g.agent_id, g.revision, g.description, g.status::text status, g.cycle_delay_seconds,
           g.pause_reason, g.last_error, g.referrer_type::text referrer_type, g.referrer_agent_id,
           g.referrer_display_name, g.referrer_platform,
           a.first_name owner_first, a.last_name owner_last,
           r.first_name referrer_first, r.last_name referrer_last,
           to_char(g.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US') created_at,
           to_char(g.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US') updated_at,
           to_char(g.next_cycle_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US') next_cycle_at,
           to_char(g.completed_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US') completed_at
    FROM public.goals g
    JOIN public.agents a ON a.id=g.agent_id
    LEFT JOIN public.agents r ON r.id=g.referrer_agent_id
    WHERE g.deleted_at IS NULL AND ($1::text IS NULL OR g.id > $1::text::uuid)
      AND (g.memory_item_id IS NULL OR EXISTS (
          SELECT 1 FROM public.memory_items i WHERE i.id=g.memory_item_id
            AND i.deleted_at IS NULL AND i.source_managed
            AND ((i.metadata->>'projection_version') IS NULL OR (i.metadata->>'projection_version')::integer < $2)
        ) OR EXISTS (
          SELECT 1 FROM (
            SELECT c.memory_item_id FROM public.goal_cycles c
            WHERE c.goal_id=g.id ORDER BY c.sequence DESC, c.id DESC LIMIT $3
          ) recent WHERE recent.memory_item_id IS NULL
        ))
    ORDER BY g.id LIMIT 1 FOR UPDATE OF g"#;

const RECENT_CYCLES: &str = "
    SELECT id::text FROM (
      SELECT id, sequence FROM public.goal_cycles WHERE goal_id=$1::text::uuid
      ORDER BY sequence DESC, id DESC LIMIT $2 FOR UPDATE
    ) recent ORDER BY sequence, id";

// Only report fields cross this boundary, not the Task's prompt, messages,
// structured output or credentials. A historized Task remains cycle evidence.
const READ_CYCLE: &str = r#"
    SELECT c.id::text id, c.memory_item_id::text memory_item_id, c.task_id::text task_id,
           c.sequence, c.status::text status, c.verdict::text verdict,
           c.progress_changed, c.progress_summary, c.evidence::text evidence,
           c.reason, c.continuation_context, c.task_cost, c.judge_cost, c.error,
           to_char(c.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US') created_at,
           to_char(c.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US') updated_at,
           to_char(c.task_finished_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US') task_finished_at,
           to_char(c.judge_finished_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US') judge_finished_at,
           t.status::text task_status, t.label task_label, t.objective task_objective,
           CASE WHEN t.execution_result IS NOT NULL THEN jsonb_build_object(
               'shape', jsonb_typeof(t.execution_result), 'prompt_shape', jsonb_typeof(t.execution_result->'prompt'),
               'schema', coalesce(t.execution_result->'schema_version', to_jsonb('galaris.execution-result/v1'::text)),
               'result', coalesce(t.execution_result->'result', to_jsonb(''::text)),
               'tools', coalesce(t.execution_result->'tools_used', '[]'::jsonb)
           )::text END AS task_report
    FROM public.goal_cycles c LEFT JOIN public.tasks t ON t.id=c.task_id WHERE c.id=$1::text::uuid"#;

fn field<'a>(row: &'a PgRow, key: &str) -> &'a str {
    row.get::<Option<&str>, _>(key).unwrap_or_default()
}

fn iso(row: &PgRow, key: &str) -> String {
    let value = field(row, key);
    if value.is_empty() {
        return String::new();
    }
    format!("{}+00:00", value.strip_suffix(".000000").unwrap_or(value))
}

fn bullet(label: &str, value: &str) -> String {
    format!("- **{label} :** {}", safe_inline(value))
}

fn number(value: i32) -> String {
    if value == 0 {
        String::new()
    } else {
        value.to_string()
    }
}

fn cost(value: f64) -> String {
    if value.is_nan() {
        "nan".into()
    } else {
        format!("{:.6}", if value == 0.0 { 0.0 } else { value })
    }
}

struct GoalSource<'a> {
    id: &'a str,
    owner: i32,
    name: String,
    title: String,
    row: &'a PgRow,
}

impl<'a> GoalSource<'a> {
    fn new(row: &'a PgRow) -> Self {
        let owner = row.get("agent_id");
        Self {
            id: row.get("id"),
            owner,
            name: agent_name(owner, field(row, "owner_first"), field(row, "owner_last")),
            title: safe_inline(row.get("title")),
            row,
        }
    }

    fn referrer(&self) -> String {
        let row = self.row;
        match field(row, "referrer_type") {
            "AGENT" => row
                .get::<Option<i32>, _>("referrer_agent_id")
                .map(|id| {
                    agent_name(
                        id,
                        field(row, "referrer_first"),
                        field(row, "referrer_last"),
                    )
                })
                .unwrap_or_else(|| MISSING.into()),
            "MESSENGER" => {
                let display = safe_inline(field(row, "referrer_display_name"));
                let platform = safe_inline(field(row, "referrer_platform"));
                if platform == MISSING {
                    display
                } else {
                    format!("{display} ({platform})")
                }
            }
            _ => MISSING.into(),
        }
    }

    fn render(&self, tracking: &str, max_bytes: usize) -> Result<Projection, String> {
        let row = self.row;
        let id = self.id;
        let owner = self.owner;
        let revision: i32 = row.get("revision");
        let status = field(row, "status");
        let description = field(row, "description");
        let title = format!("Objectif — {}", self.title);
        let markdown = [
            format!("# {title}"),
            String::new(),
            "> Projection générée automatiquement depuis le Goal Galaris. ".into(),
            "> Le Goal reste la source de vérité.".into(),
            String::new(),
            "## Références".into(),
            String::new(),
            bullet("Goal UUID", id),
            bullet("Agent responsable", &self.name),
            bullet("Agent ID", &number(owner)),
            bullet("Demandeur", &self.referrer()),
            String::new(),
            "## État".into(),
            String::new(),
            bullet("Statut", status),
            bullet("Révision source", &number(revision)),
            bullet(
                "Délai entre cycles (secondes)",
                &row.get::<Option<i32>, _>("cycle_delay_seconds")
                    .map(number)
                    .unwrap_or_default(),
            ),
            bullet("Prochain cycle", &iso(row, "next_cycle_at")),
            bullet("Terminé le", &iso(row, "completed_at")),
            bullet("Motif de pause", field(row, "pause_reason")),
            String::new(),
            "## Description de l’objectif".into(),
            String::new(),
            safe_text(description, 100_000),
            String::new(),
            "## Suivi courant".into(),
            String::new(),
            safe_text(tracking, 30_000),
            String::new(),
            "## Dernière erreur".into(),
            String::new(),
            safe_text(field(row, "last_error"), 20_000),
            String::new(),
            "## Repères".into(),
            String::new(),
            bullet("Créé le", &iso(row, "created_at")),
            bullet("Mis à jour le", &iso(row, "updated_at")),
        ]
        .join("\n")
            + "\n";
        prepare(
            title,
            markdown,
            &[description, tracking],
            json!([
                "goal",
                "objectif",
                "tracking",
                "suivi",
                format!("goal:{id}"),
                format!("agent:{owner}"),
                format!("status:{}", status.to_ascii_lowercase())
            ]),
            json!({"projection_version":VERSION,"source_kind":GOAL,"goal_id":id,"agent_id":owner,
                "status":status,"source_revision":revision}),
            format!("goal-{id}.html"),
            max_bytes,
        )
    }
}

fn normalized_tool(mut tool: &str) -> &str {
    while let Some(local) = ["mcp__galaris__", "mcp_galaris_", "galaris_"]
        .into_iter()
        .find_map(|prefix| tool.strip_prefix(prefix))
    {
        tool = local;
    }
    tool
}

fn cycle_report(row: &PgRow) -> Result<(String, String), String> {
    let Some(report) = row.get::<Option<&str>, _>("task_report") else {
        return Ok((String::new(), MISSING.into()));
    };
    let invalid = "The canonical Goal cycle Task report is invalid";
    let report: Value = serde_json::from_str(report).map_err(|_| invalid)?;
    if report["shape"] != "object"
        || report["prompt_shape"] != "string"
        || !matches!(
            report["schema"].as_str(),
            Some("galaris.execution-result/v1" | "galaris.execution-result/v2")
        )
    {
        return Err(invalid.into());
    }
    let result = report["result"].as_str().ok_or(invalid)?.to_owned();
    let mut seen = HashSet::new();
    let mut rendered = Vec::new();
    for tool in report["tools"].as_array().ok_or(invalid)? {
        let tool = normalized_tool(tool.as_str().ok_or(invalid)?);
        if seen.insert(tool) {
            rendered.push(format!("- `{}`", safe_inline(tool)));
        }
    }
    Ok((
        result,
        if rendered.is_empty() {
            MISSING.into()
        } else {
            rendered.join("\n")
        },
    ))
}

fn render_cycle(
    goal: &GoalSource<'_>,
    row: &PgRow,
    max_bytes: usize,
) -> Result<Projection, String> {
    let id: &str = row.get("id");
    let sequence: i32 = row.get("sequence");
    let status: &str = row.get("status");
    let verdict: Option<&str> = row.get("verdict");
    let task: Option<&str> = row.get("task_id");
    let goal_id = goal.id;
    let owner = goal.owner;
    let title = format!("Cycle {sequence} — {}", goal.title);
    let (result, tools) = cycle_report(row)?;
    let evidence: Vec<String> = serde_json::from_str(row.get("evidence"))
        .map_err(|_| "The canonical Goal cycle evidence list is invalid")?;
    let evidence = if evidence.is_empty() {
        MISSING.into()
    } else {
        evidence
            .iter()
            .map(|item| format!("- {}", safe_inline_limit(item, 2_000)))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let markdown = [
        format!("# {title}"),
        String::new(),
        "> Compte rendu généré automatiquement depuis un cycle de Goal Galaris. ".into(),
        "> Le Goal, le cycle et sa Task restent les sources de vérité.".into(),
        String::new(),
        "## Références".into(),
        String::new(),
        bullet("Cycle UUID", id),
        bullet("Goal UUID", goal_id),
        bullet("Numéro de cycle", &number(sequence)),
        bullet("Agent responsable", &goal.name),
        bullet(
            "Ressource Task",
            &task
                .map(|id| format!("galaris://task/{id}"))
                .unwrap_or_default(),
        ),
        bullet("Libellé de Task", field(row, "task_label")),
        String::new(),
        "## État du cycle".into(),
        String::new(),
        bullet("Statut du cycle", status),
        bullet("Verdict", verdict.unwrap_or_default()),
        bullet("Statut de la Task", field(row, "task_status")),
        bullet(
            "Progression constatée",
            if row.get::<Option<bool>, _>("progress_changed") == Some(true) {
                "True"
            } else {
                ""
            },
        ),
        bullet("Task terminée le", &iso(row, "task_finished_at")),
        bullet("Évaluation terminée le", &iso(row, "judge_finished_at")),
        String::new(),
        "## Compte rendu de progression".into(),
        String::new(),
        safe_text(field(row, "progress_summary"), 30_000),
        String::new(),
        "## Résultat de la Task".into(),
        String::new(),
        safe_text(&result, 100_000),
        String::new(),
        "## Éléments de preuve".into(),
        String::new(),
        evidence,
        String::new(),
        "## Motif du verdict".into(),
        String::new(),
        safe_text(field(row, "reason"), 30_000),
        String::new(),
        "## Contexte de continuation".into(),
        String::new(),
        safe_text(field(row, "continuation_context"), 30_000),
        String::new(),
        "## Outils utilisés".into(),
        String::new(),
        tools,
        String::new(),
        "## Coûts techniques".into(),
        String::new(),
        bullet("Task", &cost(row.get("task_cost"))),
        bullet("Évaluation", &cost(row.get("judge_cost"))),
        String::new(),
        "## Erreur".into(),
        String::new(),
        safe_text(field(row, "error"), 20_000),
        String::new(),
        "## Repères".into(),
        String::new(),
        bullet("Créé le", &iso(row, "created_at")),
        bullet("Mis à jour le", &iso(row, "updated_at")),
    ]
    .join("\n")
        + "\n";
    let mut keywords = json!([
        "goal",
        "objectif",
        "cycle",
        "report",
        "compte-rendu",
        "progress",
        "progression",
        format!("goal:{goal_id}"),
        format!("goal-cycle:{id}"),
        format!("cycle:{sequence}"),
        format!("agent:{owner}"),
        format!("status:{}", status.to_ascii_lowercase())
    ]);
    if let Some(verdict) = verdict {
        keywords
            .as_array_mut()
            .expect("cycle keywords are an array")
            .push(json!(format!("verdict:{}", verdict.to_ascii_lowercase())));
    }
    prepare(
        title,
        markdown,
        &[field(row, "task_objective")],
        keywords,
        json!({"projection_version":VERSION,"source_kind":CYCLE,"goal_cycle_id":id,"goal_id":goal_id,
            "agent_id":owner,"sequence":sequence,"status":status,"verdict":verdict,"task_id":task}),
        format!("goal-cycle-{id}.html"),
        max_bytes,
    )
}

async fn ensure_cycle_link(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    cycle: &str,
    goal: &str,
) -> Result<(), String> {
    let exists: bool = query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.memory_links WHERE source_item_id=$1::text::uuid
          AND target_item_id=$2::text::uuid AND relation_type='cycle_of' AND deleted_at IS NULL)",
    )
    .bind(cycle)
    .bind(goal)
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| sql_diagnostic(database, "read the active Goal cycle membership", &error))?;
    if exists {
        return Ok(());
    }
    query("DELETE FROM public.memory_links WHERE source_item_id=$1::text::uuid AND relation_type='cycle_of'")
        .bind(cycle).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "retire the stale Goal cycle membership", &error))?;
    query(
        "INSERT INTO public.memory_links (id,source_item_id,target_item_id,relation_type,confidence,suggested,
             projection_key,projection_version,metadata)
         VALUES(gen_random_uuid(),$1::text::uuid,$2::text::uuid,'cycle_of',1,false,'goal.cycle_membership',1,
             '{\"managed_projection\":true}'::jsonb)",
    ).bind(cycle).bind(goal).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "attach the current Goal cycle membership", &error))?;
    Ok(())
}

async fn publish(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    goal: GoalSource<'_>,
    max_bytes: usize,
) -> Result<(), String> {
    let tracking = goal_tracking::read_for_projection(
        &mut **tx,
        database,
        goal.id,
        goal.owner,
        goal.row.get("tracking_document_id"),
    )
    .await?;
    // Load only the bounded keys at once, not the potentially large cycle bodies.
    // Attach oldest first as in the original reconciliation.
    let recent: Vec<String> = query_scalar(RECENT_CYCLES)
        .bind(goal.id)
        .bind(CYCLE_WINDOW)
        .fetch_all(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "lock the bounded Goal cycle window", &error))?;
    let pointed: Option<&str> = goal.row.get("memory_item_id");
    let rendered = goal.render(&tracking, max_bytes)?;
    let item = publish_private(
        tx,
        database,
        PrivateSource {
            owner: goal.owner,
            kind: GOAL,
            reference: &format!("goal:{}", goal.id),
            pointed,
            restore_goal_owner: true,
        },
        &rendered,
    )
    .await?;
    if pointed != Some(item.as_str()) {
        // A derived pointer must not invalidate an open canonical Goal edit.
        query("UPDATE public.goals SET memory_item_id=$2::text::uuid WHERE id=$1::text::uuid")
            .bind(goal.id)
            .bind(&item)
            .execute(&mut **tx)
            .await
            .map_err(|error| {
                sql_diagnostic(
                    database,
                    "attach the private Memory pointer to its Goal",
                    &error,
                )
            })?;
    }
    for cycle in recent {
        let row = query(READ_CYCLE)
            .bind(&cycle)
            .fetch_one(&mut **tx)
            .await
            .map_err(|error| {
                sql_diagnostic(database, "read one canonical Goal cycle report", &error)
            })?;
        let pointed: Option<&str> = row.get("memory_item_id");
        let rendered = render_cycle(&goal, &row, max_bytes)?;
        let cycle_item = publish_private(
            tx,
            database,
            PrivateSource {
                owner: goal.owner,
                kind: CYCLE,
                reference: &format!("goal-cycle:{cycle}"),
                pointed,
                restore_goal_owner: true,
            },
            &rendered,
        )
        .await?;
        if pointed != Some(cycle_item.as_str()) {
            query("UPDATE public.goal_cycles SET memory_item_id=$2::text::uuid, updated_at=now() WHERE id=$1::text::uuid")
                .bind(&cycle).bind(&cycle_item).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "attach Memory to its canonical Goal cycle", &error))?;
        }
        ensure_cycle_link(tx, database, &cycle_item, &item).await?;
    }
    Ok(())
}

pub async fn reconcile(context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    let mut connection = database
        .connect_for_write("galaris-dbadmin-goal-source-memory")
        .await?;
    let max_bytes = read_limit(&mut connection, database).await?;
    let mut cursor: Option<String> = None;
    let mut failures = Vec::new();
    loop {
        let mut tx = connection.begin().await.map_err(|error| {
            sql_diagnostic(database, "begin one Goal Memory convergence", &error)
        })?;
        let row = query(NEXT_GOAL)
            .bind(cursor.as_deref())
            .bind(VERSION)
            .bind(CYCLE_WINDOW)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|error| {
                sql_diagnostic(
                    database,
                    "find the next unmapped or outdated Goal Memory",
                    &error,
                )
            })?;
        let Some(row) = row else {
            break;
        };
        let goal = GoalSource::new(&row);
        cursor = Some(goal.id.to_owned());
        if let Err(message) = publish(&mut tx, database, goal, max_bytes).await {
            tx.rollback().await.map_err(|error| {
                format!(
                    "{message}\n{}",
                    sql_diagnostic(
                        database,
                        "roll back the Goal projections and memberships",
                        &error
                    )
                )
            })?;
            let object = format!("goal:{}", cursor.as_deref().expect("selected Goal cursor"));
            (context.report)(ReconcileEvent::Notice {
                object: object.clone(),
                message,
            })?;
            failures.push(object);
        } else {
            tx.commit().await.map_err(|error| {
                sql_diagnostic(
                    database,
                    "commit the Goal projections and memberships",
                    &error,
                )
            })?;
        }
        (context.report)(ReconcileEvent::Progress)?;
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Goal Memory projections did not converge: {}",
            failures.join(", ")
        ))
    }
}
