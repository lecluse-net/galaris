//! Resolve Process waits on callback or service deletion, and release deleted
//! approvals. NOTIFY only accelerates the scheduler after the caller commits.
use crate::core::websocket::notify;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) struct ProcessResult {
    pub run: Uuid,
    pub child: Uuid,
    pub label: String,
    pub status: String,
    pub output: Option<Value>,
    pub error: Option<String>,
}

impl ProcessResult {
    fn feedback(&self, language: Option<&str>) -> String {
        let label = &self.label;
        let status = &self.status;
        if status == "success" {
            let output = self
                .output
                .as_ref()
                .filter(|v| !v.is_null())
                .map(Value::to_string)
                .unwrap_or_else(|| "{}".into());
            match language {
                Some("fr") => format!(
                    "Le processus {label} est terminé avec le statut {status}. Résultat : {output}"
                ),
                Some("zh") => format!("流程 {label} 已结束，状态为 {status}。结果：{output}"),
                _ => format!("Process {label} finished with status {status}. Result: {output}"),
            }
        } else {
            let error = self
                .error
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(status);
            match language {
                Some("fr") => format!(
                    "Le processus {label} est terminé avec le statut {status}. Erreur : {error}"
                ),
                Some("zh") => format!("流程 {label} 已结束，状态为 {status}。错误：{error}"),
                _ => format!("Process {label} finished with status {status}. Error: {error}"),
            }
        }
    }
}

pub(crate) async fn settle_process(
    tx: &mut Tx<'_>,
    mut result: ProcessResult,
) -> Result<(), sqlx::Error> {
    if result.error.as_deref().is_none_or(str::is_empty) {
        result.error = Some("The owning Tool was deleted.".into());
    }
    settle(tx, result, true).await
}

/// The caller locks the terminal Process run and marks its wait resolved in
/// this transaction only after Work has recorded the outcome and attempted fan-in.
pub(crate) async fn resolve_process_await(
    tx: &mut Tx<'_>,
    result: ProcessResult,
) -> Result<(), sqlx::Error> {
    if !matches!(result.status.as_str(), "success" | "error" | "cancelled") {
        return Ok(());
    }
    settle(tx, result, false).await
}

async fn settle(
    tx: &mut Tx<'_>,
    result: ProcessResult,
    deleting: bool,
) -> Result<(), sqlx::Error> {
    // Match the durable correlation, not only the foreign key. Use the same
    // parent-first locking order as the coordination backstop.
    let Some((parent, paused)) = sqlx::query_as::<_, (Uuid, bool)>(
        "SELECT p.id,p.paused FROM public.work p JOIN public.work c ON c.parent_id=p.id
         WHERE c.id=$1 AND c.agent_id=p.agent_id AND c.deleted_at IS NULL
           AND c.data#>>'{awaiting_reply,kind}'='process'
           AND c.data#>'{awaiting_reply,run_id}'=to_jsonb($2::uuid) FOR NO KEY UPDATE OF p",
    )
    .bind(result.child)
    .bind(result.run)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(());
    };
    let Some((status, lang, leased)) = sqlx::query_as::<_, (String, Option<String>, bool)>(
        "SELECT status::text,data->>'language',lease_token IS NOT NULL FROM public.work
         WHERE id=$1 AND parent_id=$2 AND data#>>'{awaiting_reply,kind}'='process'
           AND data#>'{awaiting_reply,run_id}'=to_jsonb($3::uuid)
           AND deleted_at IS NULL FOR NO KEY UPDATE",
    )
    .bind(result.child)
    .bind(parent)
    .bind(result.run)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(());
    };
    let open = matches!(status.as_str(), "CREATE" | "PAUSE" | "DISPATCH");
    if leased || (!open && !matches!(status.as_str(), "SUCCESS" | "ERROR")) {
        if deleting {
            return Ok(());
        }
        return Err(sqlx::Error::Protocol(
            "Process wait is not ready for resolution".into(),
        ));
    }
    if open {
        sqlx::query(
            "UPDATE public.work SET status=CASE WHEN $2 THEN 'SUCCESS'::workstatus ELSE 'ERROR'::workstatus END,
              paused=false,feedback=$3,revision=revision+1,updated_at=clock_timestamp(),
              data=(data-'pause_reasons')||jsonb_build_object('resolved_by_work_id',$4::text)
             WHERE id=$1")
            .bind(result.child).bind(result.status=="success").bind(result.feedback(lang.as_deref()))
            .bind(format!("process:{}",result.run)).execute(&mut **tx).await?;
        notify(tx, "task.update", None, json!({"id":result.child})).await?;
    }
    if !paused && !deleting {
        return Ok(());
    }
    super::collaboration::consolidate(tx, parent, result.child, None).await?;
    wake_if_ready(tx, parent).await
}

async fn wake_if_ready(tx: &mut Tx<'_>, id: Uuid) -> Result<(), sqlx::Error> {
    if sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT FROM public.work WHERE id=$1 AND status='DISPATCH' AND NOT paused
          AND deleted_at IS NULL AND NOT cancel_requested AND lease_token IS NULL AND lease_owner IS DISTINCT FROM $2)")
        .bind(id).bind(super::native_text::WORKER).fetch_one(&mut **tx).await? {
        notify(tx,"task.wake",None,json!({"id":id})).await?;
    }
    Ok(())
}

pub(crate) async fn release_approval(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Uuid,
) -> Result<bool, sqlx::Error> {
    // Native attempts are reclaimed by retry::approval::wake, which also
    // transfers the encrypted proposal. Never steal an active attempt.
    let Some((mut data, paused, leased)) = sqlx::query_as::<_, (Value, bool, bool)>(
        "SELECT COALESCE(data,'{}'::jsonb),paused,lease_token IS NOT NULL FROM public.work
         WHERE id=$1 AND agent_id=$2 AND lease_owner IS DISTINCT FROM $3
           AND deleted_at IS NULL AND NOT cancel_requested AND status NOT IN ('SUCCESS','ERROR')
         FOR NO KEY UPDATE",
    )
    .bind(id)
    .bind(agent)
    .bind(super::native_text::WORKER)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(true);
    };
    if leased {
        return Ok(false);
    }
    if !paused
        || data["pause_reasons"]
            .as_array()
            .is_none_or(|reasons| !reasons.iter().any(|r| r == "approval"))
    {
        return Ok(true);
    }
    if sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS (SELECT FROM public.service_action_authorizations a
         WHERE a.agent_id=$1 AND a.status='pending' AND (a.expires_at IS NULL OR a.expires_at>clock_timestamp()) AND $2::jsonb ? a.id::text)")
        .bind(agent).bind(&data["authorization_requests"]).fetch_one(&mut **tx).await?{
        return Ok(true)
    }
    let reasons = data["pause_reasons"].as_array_mut().expect("checked above");
    reasons.retain(|v| v != "approval");
    let paused = !reasons.is_empty();
    if !paused {
        data.as_object_mut().unwrap().remove("pause_reasons");
    }
    sqlx::query(
        "UPDATE public.work SET data=$2, paused=$3,
         status=CASE WHEN NOT $3 AND status='EXEC' THEN 'DISPATCH'::workstatus ELSE status END,
         revision=revision+1,updated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(id)
    .bind(data)
    .bind(paused)
    .execute(&mut **tx)
    .await?;
    notify(tx, "task.update", None, json!({"id":id})).await?;
    wake_if_ready(tx, id).await?;
    Ok(true)
}
