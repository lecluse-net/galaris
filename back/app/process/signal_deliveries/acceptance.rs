use crate::app::process::persistence::signal_deliveries as statements;
use super::*;

struct Selection {
    count: usize,
    first: Option<(Uuid, Value, Value)>,
}

struct Address<'a> {
    run: Uuid,
    signal: &'a Value,
    keys: &'a [String],
    occurrence: Option<Uuid>,
    at: DateTime<Utc>,
}

impl Address<'_> {
    async fn matches(&self, tx: &mut Tx<'_>, native: &Value, lock: bool) -> Result<Selection> {
        let mut result = Selection {
            count: 0,
            first: None,
        };
        let eligible = |wait: &Value| {
            waits::matches(wait, self.signal)
                && (self.keys.is_empty()
                    || self.keys.iter().any(|key| wait["node_key"] == key.as_str()))
        };
        if self.occurrence.is_none()
            && native["scope_messages"]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| eligible(&item["wait"])))
        {
            // Dispatch cannot choose an ordinary recipient over a matching
            // scoped handler, which requires engine-side interruption.
            result.count = 2;
            return Ok(result);
        }
        let query = statements::MATCHES_SELECT_SIGNAL_DELIVERIES;
        let query = if lock {
            statements::matches_update(&query)
        } else {
            query.to_owned()
        };
        let rows: Vec<(Uuid, Value, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
            .bind(self.run)
            .bind(self.at)
            .bind(self.occurrence)
            .fetch_all(&mut **tx)
            .await?;
        for (id, context, earlier) in rows {
            let Some(pending) = context["pending_waits"].as_array() else {
                continue;
            };
            if !context["wake_receipt"].is_null()
                || !context["parallel_correlation"].is_null()
                || waits::timer_wins(pending, self.at).unwrap_or(true)
                || (self.signal["signal_ref"].is_null()
                    && earlier
                    && pending.iter().any(|w| !w["signal_ref"].is_null()))
            {
                continue;
            }
            for wait in pending.iter().filter(|w| eligible(w)) {
                result.count += 1;
                if result.first.is_none() {
                    result.first = Some((id, context.clone(), wait.clone()));
                }
            }
        }
        Ok(result)
    }
}

async fn active(tx: &mut Tx<'_>, run: Uuid, lock: bool) -> Result<Option<Value>> {
    let query = statements::ACTIVE_SELECT_RUNS;
    let query = if lock {
        statements::active_update(&query)
    } else {
        query.to_owned()
    };
    let row: Option<(String, Option<Value>)> = sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
        .bind(run)
        .fetch_optional(&mut **tx)
        .await?;
    let Some((status, native)) = row else {
        return Ok(None);
    };
    let native = native.unwrap_or_else(|| json!({}));
    if matches!(
        status.as_str(),
        "success" | "error" | "cancelled" | "cancelling"
    ) || matches!(
        native["status"].as_str(),
        Some("success" | "error" | "cancelled")
    ) || native["cancel_requested"] == true
    {
        return Ok(None);
    }
    Ok(Some(native))
}

pub(in crate::app::process) async fn matching_signal_waits(
    tx: &mut Tx<'_>,
    run: Uuid,
    signal: &Value,
    keys: &[String],
    at: DateTime<Utc>,
) -> Result<usize> {
    let Some(native) = active(tx, run, false).await? else {
        return Ok(0);
    };
    Ok(Address {
        run,
        signal,
        keys,
        occurrence: None,
        at,
    }
    .matches(tx, &native, false)
    .await?
    .count)
}

pub(in crate::app::process) async fn accept_signal(
    tx: &mut Tx<'_>,
    run: Uuid,
    signal: &Value,
    keys: &[String],
) -> Result<Option<Uuid>> {
    accept(tx, run, signal, keys, None, Utc::now()).await
}

pub(super) async fn accept(
    tx: &mut Tx<'_>,
    run: Uuid,
    signal: &Value,
    keys: &[String],
    occurrence: Option<Uuid>,
    at: DateTime<Utc>,
) -> Result<Option<Uuid>> {
    let Some(event_id) = signal["event_id"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
    else {
        return Ok(None);
    };
    let native = active(tx, run, occurrence.is_none()).await?;
    let key = format!("signal:{event_id}");
    if let Some(previous) = sqlx::query_scalar::<_, Value>(
        statements::ACCEPT_SELECT_RUN_EVENTS,
    )
    .bind(run)
    .bind(&key)
    .fetch_optional(&mut **tx)
    .await?
    {
        if previous["event"] != *signal {
            return Ok(None);
        }
        return Ok(previous["receipt"]["occurrence_id"]
            .as_str()
            .and_then(|s| Uuid::parse_str(s).ok()));
    }
    let Some(native) = native else {
        return Ok(None);
    };
    let selected = Address {
        run,
        signal,
        keys,
        occurrence,
        at,
    }
    .matches(tx, &native, true)
    .await?;
    let Some((id, mut context, wait)) = selected.first else {
        return Ok(None);
    };
    if selected.count != 1 || waits::capture(&mut context, &wait, signal, at).is_err() {
        return Ok(None);
    }
    run_events::persist(tx, run, &native, &key, signal, (id, context, wait)).await?;
    Ok(Some(id))
}
