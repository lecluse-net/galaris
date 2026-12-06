use chrono::{DateTime, Utc};
use sqlx::PgConnection;
use uuid::Uuid;

use super::{AdmissionError, InferenceError};

const USER_BUDGET_LOCK: i32 = 119_618_005;

pub(super) async fn assert_active_user(
    connection: &mut PgConnection,
    user_id: i32,
) -> Result<(), AdmissionError> {
    let active =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE id = $1 AND is_active)")
            .bind(user_id)
            .fetch_one(connection)
            .await?;
    if active {
        Ok(())
    } else {
        Err(AdmissionError::Inference(InferenceError::Forbidden))
    }
}

pub(super) async fn check(
    connection: &mut PgConnection,
    user_id: i32,
) -> Result<(), AdmissionError> {
    let now = database_now(connection).await?;
    check_at(connection, user_id, false, now).await
}

pub(super) async fn admit(
    connection: &mut PgConnection,
    user_id: Option<i32>,
    round_id: Option<Uuid>,
) -> Result<DateTime<Utc>, AdmissionError> {
    let Some(user_id) = user_id else {
        if let Some(round_id) = round_id {
            reject_shared_capped_round(connection, round_id).await?;
        }
        return database_now(connection).await;
    };

    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
        .bind(USER_BUDGET_LOCK)
        .bind(user_id)
        .execute(&mut *connection)
        .await?;
    assert_active_user(connection, user_id).await?;
    let now = database_now(connection).await?;
    check_at(connection, user_id, true, now).await?;
    sqlx::query(
        "INSERT INTO llm_user_budgets (user_id, session_started_at) VALUES ($1, $2)
         ON CONFLICT (user_id) DO UPDATE SET session_started_at = excluded.session_started_at
         WHERE llm_user_budgets.session_started_at IS NULL
            OR llm_user_budgets.session_started_at > $2
            OR llm_user_budgets.session_started_at + interval '5 hours' <= $2",
    )
    .bind(user_id)
    .bind(now)
    .execute(&mut *connection)
    .await?;
    Ok(now)
}

async fn reject_shared_capped_round(
    connection: &mut PgConnection,
    round_id: Uuid,
) -> Result<(), AdmissionError> {
    let has_capped_requester = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM conversation_round_messages r
            JOIN messenger_messages m ON m.id = r.message_id
            JOIN llm_user_budgets b ON b.user_id = m.requester_user_id
            WHERE r.round_id = $1 AND r.role = 'input'
              AND coalesce(b.session_limit, b.weekly_limit, b.monthly_limit) IS NOT NULL
         )",
    )
    .bind(round_id)
    .fetch_one(connection)
    .await?;
    if has_capped_requester {
        Err(AdmissionError::SharedRound)
    } else {
        Ok(())
    }
}

async fn database_now(connection: &mut PgConnection) -> Result<DateTime<Utc>, AdmissionError> {
    Ok(sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(connection)
        .await?)
}

async fn check_at(
    connection: &mut PgConnection,
    user_id: i32,
    reject_running: bool,
    now: DateTime<Utc>,
) -> Result<(), AdmissionError> {
    let capped: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM llm_user_budgets WHERE user_id = $1
              AND coalesce(session_limit, weekly_limit, monthly_limit) IS NOT NULL
         )",
    )
    .bind(user_id)
    .fetch_one(&mut *connection)
    .await?;
    if !capped {
        return Ok(());
    }

    if reject_running {
        let busy = sqlx::query_scalar(
            "SELECT EXISTS (
                SELECT 1 FROM llm_calls WHERE user_id = $1 AND status = 'running'
             )",
        )
        .bind(user_id)
        .fetch_one(&mut *connection)
        .await?;
        if busy {
            return Err(AdmissionError::BudgetBusy);
        }
    }

    let exhausted = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM llm_user_budgets b
            CROSS JOIN LATERAL (
                SELECT
                    CASE WHEN b.session_started_at <= $2
                           AND $2 < b.session_started_at + interval '5 hours'
                         THEN b.session_started_at END AS session_start,
                    date_bin(interval '168 hours', $2,
                        timestamptz '1970-01-05 00:00:00+00'
                        + make_interval(hours => b.weekly_reset_hour)) AS week_start,
                    date_trunc('month', $2, 'UTC') AS month_start
            ) AS windows
            CROSS JOIN LATERAL (VALUES
                ('session', windows.session_start, windows.session_start + interval '5 hours', b.session_limit),
                ('weekly', windows.week_start, windows.week_start + interval '168 hours', b.weekly_limit),
                ('monthly', windows.month_start,
                    ((windows.month_start AT TIME ZONE 'UTC') + interval '1 month') AT TIME ZONE 'UTC',
                    b.monthly_limit)
            ) AS period(name, starts, ends, ceiling)
            WHERE b.user_id = $1 AND period.ceiling IS NOT NULL
              AND coalesce((
                    SELECT sum(greatest(c.cost, c.inference_cost)) FROM llm_calls c
                    WHERE c.user_id = b.user_id AND c.started_at >= period.starts AND c.started_at < period.ends
                  ), 0)::numeric(24, 6)
                  >= period.ceiling + coalesce((
                    SELECT sum(g.amount) FROM llm_credit_grants g
                    WHERE g.user_id = b.user_id AND g.period = period.name
                      AND g.window_start = period.starts
                  ), 0)
         )",
    )
    .bind(user_id)
    .bind(now)
    .fetch_one(connection)
    .await?;
    if exhausted {
        Err(AdmissionError::BudgetExhausted)
    } else {
        Ok(())
    }
}
