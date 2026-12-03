//! Private Dispatcher receipt for admitting an ordinary root Task.

use galaris_database::{Error, Postgres, Transaction, query_scalar};

// Keep the canonical projection in step with TaskAdapter.save_execution_route. The
// public Task request can carry a dispatch_result, but cannot create a
// completed scheduler attempt with this receipt.
const CURRENT: &str = "
    SELECT recorded.id::text
      FROM public.tasks t
      JOIN public.task_attempts recorded ON recorded.task_id = t.id
     WHERE t.id = $1::text::uuid AND t.lease_token = $2::text::uuid
       AND t.lease_expires_at > clock_timestamp()
       AND t.status IN ('DISPATCH', 'EXEC') AND NOT t.paused AND NOT t.cancel_requested
       AND t.deleted_at IS NULL AND t.parent_id IS NULL AND t.source_task_id IS NULL
       AND t.dispatch_result->'success' = 'true'::jsonb
       AND t.dispatch_result->>'driver_code' = 'internal'
       AND t.dispatch_result#>>'{decision,route}' = 'EXEC'
       AND t.dispatch_result#>>'{decision,effort}' = 'standard'
       AND t.dispatch_result#>>'{decision,organization}' = 'direct'
       AND recorded.phase = 'CREATE' AND recorded.status = 'SUCCESS' AND recorded.finished_at IS NOT NULL
       AND ($3::text IS NULL OR recorded.id::text = $3)
       AND recorded.id = (
           SELECT previous.id FROM public.task_attempts previous
            WHERE previous.task_id = t.id AND previous.phase = 'CREATE'
            ORDER BY previous.attempt_number DESC LIMIT 1
       )
       AND recorded.data->>'native_direct_dispatch' = encode(sha256(convert_to(
           jsonb_build_array(t.id, t.agent_id, t.requester_user_id, t.objective, t.dispatch_result)::text,
           'UTF8')), 'hex')";

pub(super) async fn current(
    tx: &mut Transaction<'_, Postgres>,
    task: &str,
    lease: &str,
    expected: Option<&str>,
) -> Result<Option<String>, Error> {
    query_scalar(CURRENT)
        .bind(task)
        .bind(lease)
        .bind(expected)
        .fetch_optional(&mut **tx)
        .await
}
