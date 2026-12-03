//! Durable human activity attempts owned by Process. The messaging owner
//! delivers and authenticates a reply, then calls this port in its transaction.

use galaris_database::{
    Error, PgConnection, PgPool, PgRow, Postgres, Row, Transaction, query, query_scalar,
};
use serde_json::{Value, json};

use crate::{
    execution_plan::{HumanDecision, Plan},
    execution_run::PROFILE,
};

const BINARY: &str = "binary_decision";
const DELIVERY_BATCH: i64 = 20;

#[derive(Debug)]
pub struct BinaryChoiceDelivery {
    pub attempt_id: String,
    pub run_id: String,
    pub agent_id: i32,
    pub assigned_user_id: i32,
    pub title: String,
    pub prompt: String,
    pub inputs: Value,
}

const UNDELIVERED: &str = "SELECT a.id::text AS attempt_id,n.run_id::text,r.launcher_agent_id,
          (n.context->>'human_user_id')::integer AS assigned_user_id,
          n.context->>'human_title' AS title,a.prompt,a.input
    FROM public.process_node_attempts a
    JOIN public.process_node_runs n ON n.id=a.node_run_id
    JOIN public.process_runs r ON r.id=n.run_id
    WHERE r.engine_code='galaris' AND r.deleted_at IS NULL AND r.status='running'
      AND r.engine_metadata#>>'{native,execution_profile}'=$1
      AND (r.engine_metadata#>'{native,cancel_requested}') IS DISTINCT FROM 'true'::jsonb
      AND n.status='waiting' AND a.status='human_waiting'
      AND n.context#>>'{native_human,contract}'=$2
      AND n.context#>>'{native_human,room_id}' IS NULL
      AND (n.context#>>'{native_human,retry_at}' IS NULL
           OR (n.context#>>'{native_human,retry_at}')::timestamptz<=clock_timestamp())";

fn delivery(row: PgRow) -> Result<BinaryChoiceDelivery, Error> {
    Ok(BinaryChoiceDelivery {
        attempt_id: row.try_get("attempt_id")?,
        run_id: row.try_get("run_id")?,
        agent_id: row.try_get("launcher_agent_id")?,
        assigned_user_id: row.try_get("assigned_user_id")?,
        title: row.try_get("title")?,
        prompt: row.try_get("prompt")?,
        inputs: row.try_get("input")?,
    })
}

/// A bounded scan for transport composition. Nothing is sent or reserved
/// until the caller locks the room and rechecks the exact attempt.
pub async fn pending_binary_choices(pool: &PgPool) -> Result<Vec<BinaryChoiceDelivery>, Error> {
    let sql = format!("{UNDELIVERED} ORDER BY a.created_at,a.id LIMIT $3");
    query(&sql)
        .bind(PROFILE)
        .bind(BINARY)
        .bind(DELIVERY_BATCH)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(delivery)
        .collect()
}

/// After locking Messenger's candidate room, take Process locks in run then
/// attempt order. Creating the prompt and acknowledging it must share this tx.
pub async fn lock_binary_delivery(
    tx: &mut Transaction<'_, Postgres>,
    run_id: &str,
    attempt_id: &str,
) -> Result<Option<BinaryChoiceDelivery>, Error> {
    let locked: Option<bool> = query_scalar(
        "SELECT true FROM public.process_runs
         WHERE id=$1::text::uuid AND deleted_at IS NULL AND status='running'
           AND engine_code='galaris' AND engine_metadata#>>'{native,execution_profile}'=$2
         FOR UPDATE",
    )
    .bind(run_id)
    .bind(PROFILE)
    .fetch_optional(&mut **tx)
    .await?;
    if locked.is_none() {
        return Ok(None);
    }
    let sql =
        format!("{UNDELIVERED} AND r.id=$3::text::uuid AND a.id=$4::text::uuid FOR UPDATE OF n,a");
    query(&sql)
        .bind(PROFILE)
        .bind(BINARY)
        .bind(run_id)
        .bind(attempt_id)
        .fetch_optional(&mut **tx)
        .await?
        .map(delivery)
        .transpose()
}

/// Bind the exact private conversation whose choice and prompt were written
/// in this transaction. No other room can complete this attempt.
pub async fn acknowledge_binary_delivery(
    tx: &mut Transaction<'_, Postgres>,
    choice: &BinaryChoiceDelivery,
    room_id: &str,
) -> Result<bool, Error> {
    update_delivery(tx, choice, "room_id", json!(room_id)).await
}

/// A room can close or lose eligibility after launch. Leave the wait intact
/// while allowing other pending deliveries to make progress.
pub async fn defer_binary_delivery(
    tx: &mut Transaction<'_, Postgres>,
    choice: &BinaryChoiceDelivery,
) -> Result<bool, Error> {
    let next: Value = query_scalar("SELECT to_jsonb(clock_timestamp()+interval '30 seconds')")
        .fetch_one(&mut **tx)
        .await?;
    update_delivery(tx, choice, "retry_at", next).await
}

async fn update_delivery(
    tx: &mut Transaction<'_, Postgres>,
    choice: &BinaryChoiceDelivery,
    field: &str,
    value: Value,
) -> Result<bool, Error> {
    let changed = query(
        "UPDATE public.process_node_runs n
           SET context=jsonb_set(n.context, ARRAY['native_human',$3::text], $4)
         FROM public.process_node_attempts a WHERE a.node_run_id=n.id
           AND n.run_id=$1::text::uuid AND a.id=$2::text::uuid AND a.status='human_waiting'
           AND n.status='waiting' AND n.context#>>'{native_human,contract}'=$5
           AND n.context#>>'{native_human,room_id}' IS NULL",
    )
    .bind(&choice.run_id)
    .bind(&choice.attempt_id)
    .bind(field)
    .bind(value)
    .bind(BINARY)
    .execute(&mut **tx)
    .await?;
    Ok(changed.rows_affected() == 1)
}

/// Answer from the authenticated Messenger participant, not from a raw Process
/// endpoint. The adapter holds and settles the authoritative interaction row.
pub struct BinaryChoice<'a> {
    pub run_id: &'a str,
    pub attempt_id: &'a str,
    pub room_id: &'a str,
    pub agent_id: i32,
    pub assigned_user_id: i32,
    pub question_id: Option<&'a str>,
    pub decision: bool,
}

pub struct BinaryChoiceScope<'a> {
    pub run_id: &'a str,
    pub attempt_id: &'a str,
    pub room_id: &'a str,
    pub agent_id: i32,
    pub assigned_user_id: i32,
    pub question_id: Option<&'a str>,
}

/// A checked wait for the Messenger choice projection. It discloses no
/// Process payload and does not authorize the mutation in its place.
pub async fn can_answer_binary_choice(
    db: &mut PgConnection,
    scope: BinaryChoiceScope<'_>,
) -> Result<bool, Error> {
    if scope.question_id.is_some() || scope.assigned_user_id <= 0 || scope.room_id.is_empty() {
        return Ok(false);
    }
    query_scalar("SELECT EXISTS (
       SELECT 1 FROM public.process_node_attempts a
       JOIN public.process_node_runs n ON n.id=a.node_run_id
       JOIN public.process_runs r ON r.id=n.run_id
       JOIN public.users recipient ON recipient.id=$5 AND recipient.is_active
       WHERE a.id=$1::text::uuid AND n.run_id=$2::text::uuid AND r.launcher_agent_id=$6
         AND n.context#>>'{native_human,contract}'=$3 AND n.context#>>'{native_human,room_id}'=$4
         AND n.context->'human_user_id'=to_jsonb($5::integer)
         AND a.task_id IS NULL AND a.child_run_id IS NULL AND a.status='human_waiting'
         AND n.status='waiting' AND r.status='running' AND r.deleted_at IS NULL AND r.engine_code='galaris'
         AND r.engine_metadata#>>'{native,execution_profile}'=$7
         AND (r.engine_metadata#>'{native,cancel_requested}') IS DISTINCT FROM 'true'::jsonb)")
       .bind(scope.attempt_id).bind(scope.run_id).bind(BINARY).bind(scope.room_id)
       .bind(scope.assigned_user_id).bind(scope.agent_id).bind(PROFILE).fetch_one(db).await
}

#[derive(Debug, PartialEq, Eq)]
pub enum ApplyChoice {
    Applied,
    Replay,
    Forbidden,
    Stopped,
    Conflict,
}

pub async fn accept_binary_choice(
    tx: &mut Transaction<'_, Postgres>,
    answer: BinaryChoice<'_>,
) -> Result<ApplyChoice, Error> {
    // Activity follow-up questions use a distinct typed reply protocol.
    if answer.question_id.is_some() || answer.assigned_user_id <= 0 || answer.room_id.is_empty() {
        return Ok(ApplyChoice::Forbidden);
    }
    let run = query(
        "SELECT status,launch_snapshot#>'{definition,graph}' AS graph,
                       engine_metadata#>'{native,cancel_requested}'='true'::jsonb AS cancelled
      FROM public.process_runs WHERE id=$1::text::uuid AND launcher_agent_id=$2
        AND deleted_at IS NULL AND engine_code='galaris'
        AND engine_metadata#>>'{native,execution_profile}'=$3 FOR UPDATE",
    )
    .bind(answer.run_id)
    .bind(answer.agent_id)
    .bind(PROFILE)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(run) = run else {
        return Ok(ApplyChoice::Forbidden);
    };
    let attempt = query(
        "SELECT n.status AS occurrence_status,n.node_key,a.status,a.receipt
      FROM public.process_node_attempts a JOIN public.process_node_runs n ON n.id=a.node_run_id
      WHERE a.id=$1::text::uuid AND n.run_id=$2::text::uuid
        AND n.context#>>'{native_human,contract}'=$3 AND n.context#>>'{native_human,room_id}'=$4
        AND n.context->'human_user_id'=to_jsonb($5::integer)
        AND a.task_id IS NULL AND a.child_run_id IS NULL FOR UPDATE OF n,a",
    )
    .bind(answer.attempt_id)
    .bind(answer.run_id)
    .bind(BINARY)
    .bind(answer.room_id)
    .bind(answer.assigned_user_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(attempt) = attempt else {
        return Ok(ApplyChoice::Forbidden);
    };
    let frozen: Option<Value> = run.try_get("graph")?;
    let plan = frozen.as_ref().and_then(Plan::from_frozen);
    let node_key: &str = attempt.try_get("node_key")?;
    if plan.and_then(|plan| plan.human_assignee(node_key)) != Some(answer.assigned_user_id) {
        return Ok(ApplyChoice::Forbidden);
    }
    if !active_recipient(tx, answer.assigned_user_id).await? {
        return Ok(ApplyChoice::Forbidden);
    }
    let status: &str = attempt.try_get("status")?;
    let accepted = binary_receipt(answer.decision);
    if status == "completed" {
        return Ok(
            if attempt.try_get::<Option<Value>, _>("receipt")? == Some(accepted) {
                ApplyChoice::Replay
            } else {
                ApplyChoice::Conflict
            },
        );
    }
    if run.try_get::<&str, _>("status")? != "running"
        || run.try_get::<Option<bool>, _>("cancelled")? == Some(true)
        || status != "human_waiting"
        || attempt.try_get::<&str, _>("occurrence_status")? != "waiting"
    {
        return Ok(ApplyChoice::Stopped);
    }
    let updated = query("UPDATE public.process_node_attempts SET status='completed',receipt=$2,finished_at=clock_timestamp()
        WHERE id=$1::text::uuid AND status='human_waiting'")
        .bind(answer.attempt_id).bind(accepted).execute(&mut **tx).await?;
    if updated.rows_affected() != 1 {
        return Err(Error::Protocol(
            "human decision receipt was not written".into(),
        ));
    }
    Ok(ApplyChoice::Applied)
}

pub(crate) async fn active_recipient(db: &mut PgConnection, user: i32) -> Result<bool, Error> {
    Ok(
        query_scalar::<_, bool>(
            "SELECT true FROM public.users WHERE id=$1 AND is_active FOR SHARE",
        )
        .bind(user)
        .fetch_optional(db)
        .await?
        .is_some(),
    )
}

pub(crate) async fn stage(
    db: &mut PgConnection,
    occurrence_id: &str,
    decision: HumanDecision<'_>,
) -> Result<(), Error> {
    let marker = json!({"human_user_id":decision.assigned_user_id,"human_title":decision.title,
        "human_waiting":true,"native_human":{"contract":BINARY}});
    let staged = query("UPDATE public.process_node_runs SET status='waiting',started_at=clock_timestamp(),context=context||$2
      WHERE id=$1::text::uuid AND status='ready'")
        .bind(occurrence_id).bind(marker).execute(&mut *db).await?;
    if staged.rows_affected() != 1 {
        return Err(Error::Protocol("human occurrence was not staged".into()));
    }
    let created = query(
        "INSERT INTO public.process_node_attempts (id,node_run_id,number,status,prompt,input)
           VALUES (gen_random_uuid(),$1::text::uuid,1,'human_waiting',$2,$3)",
    )
    .bind(occurrence_id)
    .bind(decision.prompt)
    .bind(Value::Object(decision.inputs))
    .execute(db)
    .await?;
    if created.rows_affected() != 1 {
        return Err(Error::Protocol("human attempt was not staged".into()));
    }
    Ok(())
}

fn binary_receipt(decision: bool) -> Value {
    json!({"decision":{"type":"bool","value":decision}})
}

pub(crate) async fn accepted_decision(
    db: &mut PgConnection,
    occurrence_id: &str,
) -> Result<Option<bool>, Error> {
    let result: Option<Value> = query_scalar(
        "SELECT receipt FROM public.process_node_attempts
          WHERE node_run_id=$1::text::uuid AND number=1 AND status='completed'",
    )
    .bind(occurrence_id)
    .fetch_optional(db)
    .await?
    .flatten();
    Ok(result.and_then(|result| {
        let decision = result.get("decision")?.get("value")?.as_bool()?;
        (result == binary_receipt(decision)).then_some(decision)
    }))
}

/// Cancellation never takes the Messenger lock. Its still-visible choice is
/// retired by the transport separately and cannot change a terminal run.
pub(crate) async fn stop_waits(
    db: &mut PgConnection,
    run_id: &str,
    reason: Option<&str>,
) -> Result<(), Error> {
    query(
        "UPDATE public.process_node_attempts a SET status=$2,finished_at=clock_timestamp(),error=$3
         FROM public.process_node_runs n WHERE n.run_id=$1::text::uuid AND n.id=a.node_run_id
            AND n.context#>>'{native_human,contract}'=$4 AND a.status='human_waiting'",
    )
    .bind(run_id)
    .bind(if reason.is_some() {
        "failed"
    } else {
        "cancelled"
    })
    .bind(reason)
    .bind(BINARY)
    .execute(db)
    .await?;
    Ok(())
}
