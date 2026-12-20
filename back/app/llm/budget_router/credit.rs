use super::*;
use chrono::{DateTime, Utc};
use sqlx::{FromRow, PgConnection, PgPool, Postgres, Transaction};
use crate::core::team::has_active_manager;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    pub session_limit: Value,
    pub weekly_limit: Value,
    pub monthly_limit: Value,
}
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub(super) enum Period {
    Session,
    Weekly,
    Monthly,
}
impl Period {
    pub(super) fn code(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Weekly => "weekly",
            Self::Monthly => "monthly",
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    pub period: Period,
    pub amount: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Grant {
    pub operation_id: Uuid,
    pub period: Period,
    pub amount: Value,
}
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Decision {
    Approved,
    Rejected,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Review {
    decision: Decision,
}

// Keep JSON numbers and strings exact, including scientific notation. Reject
// excess precision before PostgreSQL can round to the column's scale.
pub(super) fn money(value: &Value, positive: bool) -> Result<String, ApiError> {
    let raw = match value {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_owned(),
        _ => return Err(invalid()),
    };
    if raw.len() > 128 {
        return Err(invalid());
    }
    let raw = raw.strip_prefix('+').unwrap_or(&raw);
    let (mantissa, exponent) = match raw.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i16>().map_err(|_| invalid())?),
        None => (raw, 0),
    };
    let (integer, decimal) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{integer}{decimal}");
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return Err(invalid());
    }
    let significant = digits.trim_start_matches('0').trim_end_matches('0');
    if significant.is_empty() {
        return if positive { Err(invalid()) } else { Ok("0".into()) };
    }
    let point = digits.trim_start_matches('0').len() as i32 - decimal.len() as i32 + i32::from(exponent);
    if point > 6 || significant.len() as i32 - point > 6 {
        return Err(invalid());
    }
    let micros = significant.parse::<u64>().map_err(|_| invalid())?
        * 10u64.pow((point + 6 - significant.len() as i32) as u32);
    Ok(format!("{}.{:06}", micros / 1_000_000, micros % 1_000_000))
}

enum Permission {
    Policy,
    Request,
    Manage,
}
async fn write(
    pool: &PgPool,
    Account(actor, headers): &Account,
    user: i32,
    permission: Permission,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    let mut tx = pool.begin().await?;
    // Membership writers take the exclusive counterpart. Model admissions
    // and policy, window or grant changes serialize on the same user lock.
    crate::core::user::lock_sharing_read(&mut tx).await?;
    crate::app::llm::model_admission::budget::lock_user(&mut tx, user).await?;
    let accounts = crate::core::user::lock_for_update(&mut tx, &[actor.user.id, user]).await?;
    actor.lock_web_session(&mut tx, headers).await?;
    match permission {
        Permission::Policy => {
            let grants = crate::core::authorize::lock_granted_codes_in(
                &mut tx,
                actor.user.id,
                actor.role_id,
                &["LLM_BUDGET_ADMIN", "LLM_BUDGET_EDIT_OWN"],
            ).await?;
            if !grants.contains("LLM_BUDGET_ADMIN") {
                let allowed = if user == actor.user.id {
                    grants.contains("LLM_BUDGET_EDIT_OWN")
                } else {
                    has_active_manager(&mut tx, user, Some(actor.user.id)).await?
                };
                if !allowed {
                    return Err(forbidden());
                }
            }
        }
        Permission::Request => {
            if !has_active_manager(&mut tx, user, None).await? {
                return Err(conflict());
            }
        }
        Permission::Manage => {
            if !has_active_manager(&mut tx, user, Some(actor.user.id)).await? {
                return Err(missing());
            }
        }
    }
    if !accounts.contains(&(user, true)) {
        return Err(missing());
    }
    Ok(tx)
}

pub(super) async fn set_policy(
    pool: &PgPool,
    account: &Account,
    user: i32,
    [session, weekly, monthly]: [Option<String>; 3],
) -> Result<(), ApiError> {
    let mut tx = write(pool, account, user, Permission::Policy).await?;
    sqlx::query(
        "INSERT INTO public.llm_user_budgets AS b(user_id,session_limit,weekly_limit,monthly_limit)
         VALUES ($1,$2::text::numeric,$3::text::numeric,$4::text::numeric)
         ON CONFLICT (user_id) DO UPDATE SET
             session_limit=excluded.session_limit, weekly_limit=excluded.weekly_limit,
             monthly_limit=excluded.monthly_limit
         WHERE (b.session_limit,b.weekly_limit,b.monthly_limit) IS DISTINCT FROM
               (excluded.session_limit,excluded.weekly_limit,excluded.monthly_limit)",
    )
    .bind(user).bind(session).bind(weekly).bind(monthly)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

#[derive(FromRow)]
struct Window {
    ceiling: bool,
    starts: Option<DateTime<Utc>>,
}
async fn window(db: &mut PgConnection, user: i32, period: &str) -> Result<Window, ApiError> {
    Ok(sqlx::query_as("SELECT CASE $2 WHEN 'session' THEN session_limit WHEN 'weekly' THEN weekly_limit
            WHEN 'monthly' THEN monthly_limit END IS NOT NULL AS ceiling,
        CASE $2 WHEN 'session' THEN CASE WHEN session_started_at<=at_time AND at_time<session_started_at+interval '5 hours'
            THEN session_started_at END
        WHEN 'weekly' THEN date_bin(interval '168 hours',at_time,timestamptz '1970-01-05 00:00:00+00'
            +make_interval(hours=>weekly_reset_hour))
        WHEN 'monthly' THEN date_trunc('month',at_time,'UTC') END AS starts
        FROM llm_user_budgets CROSS JOIN (SELECT clock_timestamp() AS at_time) ts WHERE user_id=$1")
        .bind(user).bind(period).fetch_optional(db).await?.ok_or_else(conflict)?)
}

pub(super) async fn request(
    pool: &PgPool,
    account: &Account,
    period: &str,
    amount: String,
) -> Result<Value, ApiError> {
    let user = account.0.user.id;
    let mut tx = write(pool, account, user, Permission::Request).await?;
    if !window(&mut tx, user, period).await?.ceiling {
        return Err(conflict());
    }
    // The per-user lock makes a repeated request return the original amount,
    // without writing a new version of that pending row.
    let (id, amount): (Uuid, String) = sqlx::query_as(
        "WITH pending AS MATERIALIZED (
           SELECT id,amount FROM public.llm_credit_requests
           WHERE user_id=$1 AND period=$2 AND status='pending'
         ), created AS (
           INSERT INTO public.llm_credit_requests(id,user_id,period,amount)
           SELECT $3,$1,$2,$4::text::numeric WHERE NOT EXISTS (SELECT FROM pending)
           RETURNING id,amount
         )
         SELECT id,amount::text FROM pending UNION ALL SELECT id,amount::text FROM created",
    )
    .bind(user).bind(period).bind(Uuid::new_v4()).bind(amount)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(json!({"id":id,"period":period,"amount":amount,"status":"pending"}))
}

pub(super) async fn grant(
    pool: &PgPool,
    account: &Account,
    user: i32,
    grant: Grant,
    amount: String,
) -> Result<(), ApiError> {
    let mut tx = write(pool, account, user, Permission::Manage).await?;
    apply(&mut tx, account, user, grant, amount, None).await?;
    tx.commit().await?;
    Ok(())
}

async fn apply(
    db: &mut PgConnection,
    account: &Account,
    user: i32,
    grant: Grant,
    amount: String,
    request: Option<Uuid>,
) -> Result<(), ApiError> {
    let actor = account.0.user.id;
    let period = grant.period.code();
    let existing = || {
        sqlx::query_scalar::<_, bool>(
            "SELECT user_id=$2 AND granted_by_user_id IS NOT DISTINCT FROM $3
        AND period=$4 AND amount=$5::text::numeric AND request_id IS NOT DISTINCT FROM $6
        FROM llm_credit_grants WHERE id=$1",
        )
        .bind(grant.operation_id)
        .bind(user)
        .bind(actor)
        .bind(period)
        .bind(&amount)
        .bind(request)
    };
    if let Some(matches) = existing().fetch_optional(&mut *db).await? {
        return if matches { Ok(()) } else { Err(conflict()) };
    }
    let current = window(db, user, period).await?;
    if !current.ceiling {
        return Err(conflict());
    }
    let start = current.starts.ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            localized(
                &account.1,
                [
                    "Credit can only be granted during an active window.",
                    "Le crédit ne peut être ajouté que pendant une période en cours.",
                    "Credit can only be granted during an active window.",
                ],
            ),
        )
    })?;
    // Different accounts have different budget locks and may race for the same operation.
    let inserted = sqlx::query(
        "INSERT INTO llm_credit_grants(id,user_id,granted_by_user_id,period,amount,request_id,window_start)
        VALUES($1,$2,$3,$4,$5::text::numeric,$6,$7) ON CONFLICT DO NOTHING",
    )
    .bind(grant.operation_id)
    .bind(user)
    .bind(actor)
    .bind(period)
    .bind(&amount)
    .bind(request)
    .bind(start)
    .execute(&mut *db)
    .await?;
    if inserted.rows_affected() == 0 && existing().fetch_optional(db).await? != Some(true) {
        return Err(conflict());
    }
    Ok(())
}

pub(super) async fn review(
    pool: &PgPool,
    account: &Account,
    id: Uuid,
    input: Review,
) -> Result<(), ApiError> {
    // Identify the policy to lock, then check the binding on the locked row.
    let user: i32 = sqlx::query_scalar("SELECT user_id FROM public.llm_credit_requests WHERE id=$1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(missing)?;
    let mut tx = write(pool, account, user, Permission::Manage).await?;
    let (status, period, amount): (String, String, String) = sqlx::query_as(
        "SELECT status,period,amount::text FROM llm_credit_requests WHERE id=$1 AND user_id=$2 FOR UPDATE",
    )
    .bind(id)
    .bind(user)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(missing)?;
    let next = match input.decision {
        Decision::Approved => "approved",
        Decision::Rejected => "rejected",
    };
    if status == next {
        tx.commit().await?;
        return Ok(());
    }
    if status != "pending" {
        return Err(conflict());
    }
    if next == "approved" {
        let period = serde_json::from_value(Value::String(period)).map_err(|_| invalid())?;
        let grant = Grant {
            period,
            operation_id: Uuid::new_v4(),
            amount: Value::String(amount.clone()),
        };
        apply(&mut tx, account, user, grant, amount, Some(id)).await?;
    }
    sqlx::query("UPDATE llm_credit_requests SET status=$2,reviewed_at=clock_timestamp(),reviewer_user_id=$3 WHERE id=$1")
        .bind(id).bind(next).bind(account.0.user.id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

#[test]
fn amounts_do_not_round_into_a_different_credit() {
    for (input, expected) in [
        ("1e-6", "0.000001"),
        ("999999.999999", "999999.999999"),
        ("000.05000000", "0.050000"),
        ("10e-7", "0.000001"),
    ] {
        assert_eq!(money(&json!(input), true).unwrap(), expected);
    }
    for input in ["0", "-1", "1e-7", "1e6", "1e30000", "1.0000001", "NaN", ""] {
        assert!(money(&json!(input), true).is_err());
    }
    assert!(money(&json!(0), false).is_ok());
}
