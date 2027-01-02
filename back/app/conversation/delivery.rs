use serde::Deserialize;
use sqlx::PgConnection;
use uuid::Uuid;
#[derive(Deserialize)]
pub struct Resolution {
    pub evidence: String,
    pub decision: String,
    pub notification: Option<Notification>,
}

#[derive(Deserialize)]
pub struct Notification {
    kind: NotificationKind,
    link_id: Uuid,
    pub attempt_number: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum NotificationKind {
    Work,
    Process,
}

impl Resolution {
    /// The caller holds the round lock. A retry is valid only for the same
    /// human, evidence, decision and, for notifications, the same attempt.
    pub async fn record(&self, db: &mut PgConnection, round: Uuid, user: i32) -> Result<bool, sqlx::Error> {
        let evidence = self.evidence.trim();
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
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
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
        )))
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
