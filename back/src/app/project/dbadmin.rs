use crate::core::dbadmin::DbAdminError;
use sqlx::PgConnection;

/// Populate missing codes only. In particular, leave a renamed, archived or
/// reordered tracker untouched, and never replace the administrator's default.
pub(super) async fn seed(connection: &mut PgConnection) -> Result<(), DbAdminError> {
    sqlx::query(
        "INSERT INTO public.project_task_status
             (code, label, position, min_progress, max_progress, is_default)
         SELECT code, label, position, minimum, maximum,
                code = 'NEW' AND NOT EXISTS (
                    SELECT FROM public.project_task_status WHERE is_default
                )
         FROM (VALUES
             ('NEW',         'task_status.new',         10,   0,   0),
             ('IN_PROGRESS', 'task_status.in_progress', 20,   0,  99),
             ('DONE',        'task_status.done',        30, 100, 100),
             ('CLOSED',      'task_status.closed',      40, 100, 100)
         ) AS seed(code, label, position, minimum, maximum)
         WHERE NOT EXISTS (SELECT FROM public.project_task_status s WHERE s.code = seed.code)
         ON CONFLICT (code) DO NOTHING",
    )
    .execute(&mut *connection)
    .await?;
    sqlx::query(
        "INSERT INTO public.project_trackers (code, label, position, is_default)
         SELECT code, label, position,
                code = 'task' AND NOT EXISTS (
                    SELECT FROM public.project_trackers WHERE is_default
                )
         FROM (VALUES
             ('task',    'task_tracker.task',    10),
             ('support', 'task_tracker.support', 20),
             ('bug',     'task_tracker.bug',     30),
             ('feature', 'task_tracker.feature', 40)
         ) AS seed(code, label, position)
         WHERE NOT EXISTS (SELECT FROM public.project_trackers t WHERE t.code = seed.code)
         ON CONFLICT (code) DO NOTHING",
    )
    .execute(connection)
    .await?;
    Ok(())
}
