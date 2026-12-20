use super::*;

#[derive(Deserialize)]
pub(super) struct Resolution {
    evidence: String,
    decision: String,
    notification: Option<Notification>,
}

#[derive(Deserialize)]
struct Notification {
    kind: NotificationKind,
    link_id: Uuid,
    attempt_number: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum NotificationKind {
    Work,
    Process,
}

pub(super) async fn resolve(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: RoundPath,
    body: Result<Json<Resolution>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, id, owner) = access(&state, &actor, &headers, path, true).await?;
    let Json(update) = body.map_err(|_| invalid(&headers))?;
    if !matches!(update.decision.as_str(), "DELIVERED" | "SKIPPED")
        || !(10..=2000).contains(&update.evidence.chars().count())
        || update.evidence.contains('\0')
        || update.notification.as_ref().is_some_and(|target| target.attempt_number < 0)
    {
        return Err(invalid(&headers));
    }
    target(&mut tx, id, owner, &headers, true).await?;
    let conflict = || {
        ApiError::new(
            StatusCode::CONFLICT,
            localized(
                &headers,
                [
                    "The delivery changed or verification evidence is insufficient. Refresh the details before trying again.",
                    "La livraison a changé ou la justification est insuffisante. Actualisez le détail avant de réessayer.",
                    "交付状态已更改或验证依据不足。请刷新后重试。",
                ],
            ),
        )
    };
    if !update.record(&mut tx, id, actor.user.id).await? {
        return Err(conflict());
    }
    detail(tx, id, owner, &headers).await
}

impl Resolution {
    /// The caller holds the round lock. A retry is valid only for the same
    /// human, evidence, decision and, for notifications, the same attempt.
    async fn record(&self, db: &mut PgConnection, round: Uuid, user: i32) -> Result<bool, sqlx::Error> {
        let evidence = self.evidence.trim();
        if evidence.chars().count() < 10 {
            return Ok(false);
        }
        let Some(notice) = &self.notification else {
            return sqlx::query_scalar(
                "WITH prior AS (
                   SELECT actor_user_id IS NOT DISTINCT FROM $2 AND decision=$3 AND evidence=$4 AS same
                   FROM public.conversation_delivery_resolutions WHERE round_id=$1
                 ), changed AS (
                   UPDATE public.conversation_rounds SET delivery_state=$3
                   WHERE id=$1 AND delivery_state='UNKNOWN' AND lease_token IS NULL
                     AND NOT EXISTS(SELECT FROM prior) RETURNING id
                 ), saved AS (
                   INSERT INTO public.conversation_delivery_resolutions (id,round_id,actor_user_id,decision,evidence)
                   SELECT gen_random_uuid(),id,$2,$3,$4 FROM changed RETURNING id
                 )
                 SELECT coalesce((SELECT same FROM prior), EXISTS(SELECT FROM saved))",
            )
            .bind(round)
            .bind(user)
            .bind(&self.decision)
            .bind(evidence)
            .fetch_one(db)
            .await;
        };
        let (table, column) = match notice.kind {
            NotificationKind::Work => ("conversation_work_links", "work_link_id"),
            NotificationKind::Process => ("conversation_process_links", "process_link_id"),
        };
        // A notifier can advance the attempt independently. Lock its exact
        // link before accepting even an otherwise identical replay.
        sqlx::query_scalar(&format!(
            "WITH target AS MATERIALIZED (
               SELECT id, notification_state='UNKNOWN' AND notification_lease_token IS NULL AS available
               FROM public.{table} WHERE id=$1 AND round_id=$2 AND notification_attempt_count=$3 FOR UPDATE
             ), prior AS (
               SELECT actor_user_id IS NOT DISTINCT FROM $4 AND decision=$5 AND evidence=$6 AS same
               FROM public.conversation_notification_resolutions
               WHERE {column}=(SELECT id FROM target) AND attempt_number=$3
             ), changed AS (
               UPDATE public.{table} SET notification_state=$5
               WHERE id=(SELECT id FROM target WHERE available) AND NOT EXISTS(SELECT FROM prior)
               RETURNING id
             ), saved AS (
               INSERT INTO public.conversation_notification_resolutions ({column},id,attempt_number,actor_user_id,decision,evidence)
               SELECT id,gen_random_uuid(),$3,$4,$5,$6 FROM changed RETURNING id
             )
             SELECT coalesce((SELECT same FROM prior), EXISTS(SELECT FROM saved))"
        ))
        .bind(notice.link_id)
        .bind(round)
        .bind(notice.attempt_number)
        .bind(user)
        .bind(&self.decision)
        .bind(evidence)
        .fetch_one(db)
        .await
    }
}
