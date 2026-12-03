//! Private scheduler receipts for execution of ordinary root PLAN leaves.

use galaris_database::{Error, Postgres, Transaction, query, query_scalar};
use serde_json::Value;

type Tx<'a> = Transaction<'a, Postgres>;

const LOCAL_READS: &[&str] = &[
    "agent_get", "agent_list", "dataset_query", "document_chart", "document_revision_compare",
    "document_revision_list", "document_sharing", "task_get", "team_list", "team_members",
];

pub(super) fn qualified_read_names(value: &Value) -> bool {
    let Some(names) = value.as_array().filter(|names| !names.is_empty()) else { return false };
    let mut previous = "";
    for name in names {
        let Some(name) = name.as_str() else { return false };
        if name <= previous || LOCAL_READS.binary_search(&name).is_err() {
            return false;
        }
        previous = name;
    }
    true
}

fn local_reads_json() -> String {
    serde_json::json!(LOCAL_READS).to_string()
}

// Keep the plan's structure and objective fixed while allowing normal cursor
// progression. Only installation by the PLAN writer can produce this receipt.
const SAVE_INSTALL: &str = "
    UPDATE public.task_attempts a
       SET data = coalesce(a.data, '{}'::jsonb) || jsonb_build_object('native_plan_graph',
           encode(sha256(convert_to(jsonb_build_array(t.objective, t.plan - 'cursor')::text, 'UTF8')), 'hex'))
      FROM public.tasks t
     WHERE t.id = a.task_id AND t.id = $1::text::uuid AND t.parent_id IS NULL
       AND t.lease_token = $2::text::uuid AND a.lease_token = t.lease_token
       AND a.phase = 'PLAN' AND a.status = 'CLAIMED' AND a.finished_at IS NULL";

pub(super) async fn record_install(tx: &mut Tx<'_>, task: &str, lease: &str) -> Result<(), Error> {
    query(SAVE_INSTALL).bind(task).bind(lease).execute(&mut **tx).await?;
    Ok(())
}

// Called only by the two ordinary native release operations after both Task
// rows have been written. The receipt is inaccessible through Task.data.
const SAVE_RELEASE: &str = "
    UPDATE public.task_attempts release
       SET data = coalesce(release.data, '{}'::jsonb) || jsonb_build_object('native_plan_leaf',
           jsonb_build_object('child', child.id, 'slot', $4::integer, 'graph', current_graph.digest))
      FROM public.tasks root
      JOIN public.tasks child ON child.parent_id = root.id
      CROSS JOIN LATERAL (
          SELECT root.plan->'steps'->$4::integer AS step,
                 encode(sha256(convert_to(jsonb_build_array(root.objective, root.plan - 'cursor')::text, 'UTF8')), 'hex')
                 AS digest
      ) current_graph
     WHERE root.id = $1::text::uuid AND child.id = $2::text::uuid
       AND release.task_id = root.id AND release.attempt_number = $3
       AND release.phase = 'PLAN' AND release.status = 'CLAIMED' AND release.finished_at IS NULL
       AND release.lease_token = root.lease_token
       AND root.parent_id IS NULL AND root.requester_user_id IS NOT NULL
       AND child.requester_user_id = root.requester_user_id AND child.agent_id = root.agent_id
       AND child.status = 'DISPATCH' AND NOT child.paused AND child.effort IN ('standard', 'high')
       AND child.effort = coalesce(current_graph.step->>'effort', 'standard')
       AND child.data->'plan_step' = to_jsonb($4::integer)
       AND child.objective = current_graph.step->>'objective'
       AND coalesce(current_graph.step->>'organization', 'direct') = 'direct'
       AND coalesce(current_graph.step->>'artifact_policy', 'none') = 'none'
       AND coalesce(current_graph.step->>'delivery_policy', 'forbidden') = 'forbidden'
       AND (
           (coalesce(current_graph.step->'tools', 'null'::jsonb) IN ('null'::jsonb, '[]'::jsonb)
            AND coalesce(child.data->'plan_tools', 'null'::jsonb) IN ('null'::jsonb, '[]'::jsonb))
           OR (CASE WHEN jsonb_typeof(current_graph.step->'tools') = 'array'
                    THEN jsonb_array_length(current_graph.step->'tools') BETWEEN 1 AND 10
                         AND $5::text::jsonb @> (current_graph.step->'tools')
                    ELSE false END
               AND child.data->'plan_tools' = current_graph.step->'tools')
       )
       AND coalesce(current_graph.step->'steps', 'null'::jsonb) IN ('null'::jsonb, '[]'::jsonb)
       AND current_graph.step->>'collection' IS NULL
       AND EXISTS (
           SELECT FROM public.task_attempts installed
           WHERE installed.task_id = root.id AND installed.phase = 'PLAN'
             AND installed.data->>'native_plan_graph' = current_graph.digest
       )";

pub(super) async fn record_release(
    tx: &mut Tx<'_>, root: &str, child: &str, attempt: i32, slot: i32,
) -> Result<(), Error> {
    query(SAVE_RELEASE).bind(root).bind(child).bind(attempt).bind(slot).bind(local_reads_json())
        .execute(&mut **tx).await?;
    Ok(())
}

// Use the same evidence for preflight and the final admission CAS. At the
// latter the parent is locked before the child, matching the PLAN writer.
const CURRENT_RELEASE: &str = "
    SELECT release.id::text
      FROM public.tasks child
      JOIN public.tasks root ON root.id = child.parent_id
      JOIN public.task_attempts release ON release.task_id = root.id
      CROSS JOIN LATERAL (
          SELECT CASE WHEN root.plan->>'cursor' ~ '^(0|[1-9][0-9]{0,2})$'
                      THEN (root.plan->>'cursor')::integer END AS slot
      ) cursor
      CROSS JOIN LATERAL (
          SELECT root.plan->'steps'->cursor.slot->'tools' AS tools, $4::text::jsonb AS expected
      ) planned
     WHERE child.id = $1::text::uuid AND child.lease_token = $2::text::uuid
       AND child.lease_expires_at > clock_timestamp()
       AND child.status IN ('DISPATCH', 'EXEC') AND NOT child.paused AND NOT child.cancel_requested
       AND child.deleted_at IS NULL AND child.effort IN ('standard', 'high')
       AND child.effort = coalesce(root.plan->'steps'->cursor.slot->>'effort', 'standard')
       AND coalesce(child.plan, 'null'::jsonb) IN ('null'::jsonb, '{}'::jsonb)
       AND child.requester_user_id = root.requester_user_id AND child.agent_id = root.agent_id
       AND child.objective = root.plan->'steps'->cursor.slot->>'objective'
       AND child.data->'plan_step' = to_jsonb(cursor.slot)
       AND (
           ((planned.expected IS NULL OR planned.expected = '[]'::jsonb)
            AND coalesce(planned.tools, 'null'::jsonb) IN ('null'::jsonb, '[]'::jsonb)
            AND coalesce(child.data->'plan_tools', 'null'::jsonb) IN ('null'::jsonb, '[]'::jsonb))
           OR (CASE WHEN jsonb_typeof(planned.tools) = 'array'
                    THEN jsonb_array_length(planned.tools) BETWEEN 1 AND 10 AND $5::text::jsonb @> planned.tools
                         AND (planned.expected IS NULL OR (
                             jsonb_array_length(planned.tools) = jsonb_array_length(planned.expected)
                             AND planned.tools @> planned.expected AND planned.expected @> planned.tools))
                    ELSE false END
               AND child.data->'plan_tools' = planned.tools)
       )
       AND root.parent_id IS NULL AND root.deleted_at IS NULL AND NOT root.cancel_requested
       AND root.status = 'PLAN' AND root.paused AND root.data->'pause_reasons' = '[\"plan\"]'::jsonb
       AND release.phase = 'PLAN' AND ($3::text IS NULL OR release.id::text = $3)
       AND release.data->'native_plan_leaf' = jsonb_build_object('child', child.id, 'slot', cursor.slot,
           'graph', encode(sha256(convert_to(jsonb_build_array(root.objective, root.plan - 'cursor')::text, 'UTF8')), 'hex'))
    ORDER BY release.attempt_number DESC
    LIMIT 1
    FOR SHARE OF root";

pub(super) async fn current_release(
    tx: &mut Tx<'_>, task: &str, lease: &str, expected: Option<&str>,
) -> Result<Option<String>, Error> {
    current_release_matching(tx, task, lease, expected, None).await
}

pub(super) async fn current_release_matching(
    tx: &mut Tx<'_>, task: &str, lease: &str, expected: Option<&str>, tools: Option<&Value>,
) -> Result<Option<String>, Error> {
    query_scalar(CURRENT_RELEASE).bind(task).bind(lease).bind(expected)
        .bind(tools.map(Value::to_string)).bind(local_reads_json())
        .fetch_optional(&mut **tx).await
}
