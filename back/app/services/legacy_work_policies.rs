//! Collapse retired Work tools without broadening their effective policies.

use sqlx::PgConnection;

use crate::core::dbadmin::DbAdminError;

const MARKER: &str = "services.work_run_policies_merged";
const RETIRED: &[&str] = &["work_submit", "work_status", "work_retry", "work_stop", "work_stop_conversation"];

pub(super) async fn synchronize(db: &mut PgConnection) -> Result<(), DbAdminError> {
    let work: Option<i32> = sqlx::query_scalar("SELECT id FROM public.services WHERE code='work'")
        .fetch_optional(&mut *db)
        .await?;
    let Some(work) = work else { return Ok(()); };
    // The configuration API takes its service advisory lock before row locks.
    sqlx::query("SELECT pg_advisory_xact_lock(147,$1)")
        .bind(work).execute(&mut *db).await?;
    let still_work: Option<i32> = sqlx::query_scalar(
        "SELECT id FROM public.services WHERE id=$1 AND code='work' FOR UPDATE",
    ).bind(work).fetch_optional(&mut *db).await?;
    if still_work.is_none() {
        return Err(DbAdminError::Message("Work Service changed during policy retirement"));
    }

    let marker: Option<Option<String>> = sqlx::query_scalar(
        "SELECT value FROM public.params WHERE name=$1 FOR UPDATE",
    ).bind(MARKER).fetch_optional(&mut *db).await?;
    let first_run = marker.flatten().as_deref() != Some("true");
    sqlx::query(include_str!("legacy_work_policies.sql"))
        .bind(work).bind(first_run).execute(&mut *db).await?;

    // Keep original receipt names, including for running and terminal actions.
    // An outstanding approval is bound to the historical function and fingerprint.
    sqlx::query(
        "UPDATE public.service_action_authorizations a
         SET status='invalidated',encrypted_arguments=NULL,notification_due_at=NULL,
             wake_due_at=statement_timestamp(),finished_at=statement_timestamp()
         WHERE (a.service_id=$1 OR EXISTS(
                    SELECT FROM public.connections c WHERE c.id=a.connection_id AND c.service_id=$1))
           AND a.capability_kind='tool' AND a.status IN ('pending','approved')
           AND (a.capability_name=ANY($2) OR ($3 AND a.capability_name='work_run'))",
    ).bind(work).bind(RETIRED).bind(first_run).execute(&mut *db).await?;
    if first_run {
        sqlx::query(
            "INSERT INTO public.params(name,value) VALUES($1,'true')
             ON CONFLICT(name) DO UPDATE SET value=EXCLUDED.value",
        ).bind(MARKER).execute(db).await?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/legacy_work_policies/mod.rs"]
mod tests;
