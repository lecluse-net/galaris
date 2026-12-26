//! Read a bounded informational agenda in the current internal owner's scope.
//! The caller rechecks both tool permissions and the visibility of previously returned sources.
use super::{calendar_match, request::timezone_name, selection_with_catalogue};
use crate::{
    app::{file_share, messenger},
    core::params::crypto::Encryption,
};
use chrono::{DateTime, Datelike, Months, TimeDelta, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::LazyLock;
use uuid::Uuid;

const LIMIT: usize = 10_000;

#[derive(sqlx::FromRow)]
struct Source {
    id: Uuid,
    title: String,
    revision: i32,
    excerpt: String,
    temporal: Value,
}

#[derive(sqlx::FromRow)]
struct Candidate {
    #[sqlx(flatten)]
    source: Source,
    lock_version: i32,
    needs_proof: bool,
}

enum Page<'a> {
    Scan(Option<Uuid>),
    Current(&'a [Uuid], bool),
}

/// Scan dates only. After any external checks, read the selected titles,
/// dates, versions and permitted excerpts through the identical live scope.
async fn candidates(
    db: &mut PgConnection,
    agent: i32,
    page: Page<'_>,
) -> Result<Vec<Candidate>, sqlx::Error> {
    static READ: LazyLock<String> = LazyLock::new(|| {
        include_str!("agenda/http.sql").replace(
            "/* document rights */",
            &crate::app::document::agent_graph_references_sql(),
        )
    });
    let (after, selected, excerpt) = match page {
        Page::Scan(after) => {
            sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
            (after, None, false)
        }
        Page::Current(ids, excerpt) => (None, Some(ids), excerpt),
    };
    sqlx::query_as(&READ)
        .bind(agent)
        .bind(after)
        .bind(selected)
        .bind(excerpt)
        .fetch_all(db)
        .await
}

type Period = (DateTime<Utc>, DateTime<Utc>);
fn period(anchor: &Value, at: DateTime<Utc>, zone: Tz) -> Option<Period> {
    let local = at.with_timezone(&zone);
    let aligned = at.with_nanosecond(0)?.with_second(0)?;
    if !anchor["minute"].is_null() {
        return Some((aligned, aligned + TimeDelta::minutes(1)));
    }
    if !anchor["hour"].is_null() {
        let start = aligned - TimeDelta::minutes(i64::from(local.minute()));
        return Some((start, start + TimeDelta::hours(1)));
    }
    let date = local.date_naive();
    let (from, to) = if !anchor["day"].is_null() || !anchor["weekday"].is_null() {
        (date, date.succ_opt()?)
    } else if !anchor["month"].is_null() {
        let first = date.with_day(1)?;
        (first, first.checked_add_months(Months::new(1))?)
    } else {
        let first = date.with_ordinal(1)?;
        (first, first.checked_add_months(Months::new(12))?)
    };
    Some((
        zone.from_local_datetime(&from.and_hms_opt(0, 0, 0)?)
            .earliest()?
            .to_utc(),
        zone.from_local_datetime(&to.and_hms_opt(0, 0, 0)?)
            .earliest()?
            .to_utc(),
    ))
}

fn occurrence(
    source: &Source,
    zone: Tz,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    index: usize,
) -> Option<Reverse<(DateTime<Utc>, Uuid, usize, DateTime<Utc>)>> {
    let at = calendar_match::next_match(&source.temporal, start, end, zone)?;
    let (lower, upper) = period(&source.temporal, at, zone)?;
    if lower >= end || upper <= start {
        return None;
    }
    let identity = format!("memory://{}/occurrences/{}", source.id, lower.to_rfc3339());
    let id = Uuid::new_v5(&Uuid::NAMESPACE_URL, identity.as_bytes());
    Some(Reverse((lower, id, index, upper)))
}

/// Check only the source identities in a sealed observation. Changes to
/// titles, dates and the order of occurrences do not invalidate the read.
pub(crate) async fn agenda_sources_visible(
    db: &mut PgConnection,
    key: &Encryption,
    agent: i32,
    ids: &std::collections::BTreeSet<Uuid>,
) -> Result<bool, sqlx::Error> {
    if ids.is_empty() {
        return Ok(true);
    }
    static VISIBLE: LazyLock<String> = LazyLock::new(|| {
        let selection = selection_with_catalogue(include_str!("agenda.sql"), file_share::journal_entries_sql());
        format!("SELECT DISTINCT id FROM ({selection}) AS visible")
    });
    let accounts = messenger::archived_accounts(db, agent, Some(key), &[]).await?;
    sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
    let visible: Vec<Uuid> = sqlx::query_scalar(&VISIBLE)
        .bind(agent)
        .bind(json!({"now":Utc::now(),"kinds":[],"personal_subject":false,
          "archive_accounts":accounts,"graph_ids":ids,"exclude_temporal":false,"exclude_topic":false,
          "exclude_agent":true,"exclude_managed":false}))
        .bind(i32::MIN)
        .bind(i32::MAX)
        .bind(false)
        .bind(None::<&[Uuid]>)
        .bind(json!([]))
        .bind(json!([]))
        .fetch_all(db)
        .await?;
    Ok(visible.len() == ids.len())
}

pub(crate) async fn agenda(
    db: &mut PgConnection,
    key: &Encryption,
    agent: i32,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<(Vec<Value>, bool), sqlx::Error> {
    if end <= start || end - start > TimeDelta::days(32) {
        return Ok((vec![], false));
    }
    let zone = timezone_name().parse::<Tz>().unwrap_or(chrono_tz::UTC);
    static AGENDA: LazyLock<String> = LazyLock::new(|| {
        selection_with_catalogue(include_str!("agenda.sql"), file_share::journal_entries_sql())
    });
    let accounts = messenger::archived_accounts(db, agent, Some(key), &[]).await?;
    sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
    let rows: Vec<Source> = sqlx::query_as(&AGENDA)
        .bind(agent)
        .bind(json!({"now":Utc::now(),"kinds":[],"personal_subject":false,
          "archive_accounts":accounts,"exclude_temporal":false,"exclude_topic":false,
          "exclude_agent":true,"exclude_managed":false}))
        .bind(start.with_timezone(&zone).year())
        .bind(end.with_timezone(&zone).year())
        .bind(false)
        .bind(None::<&[Uuid]>)
        .bind(json!([]))
        .bind(json!([]))
        .fetch_all(db)
        .await?;
    let mut queue = BinaryHeap::new();
    for (index, row) in rows.iter().enumerate() {
        if index % 128 == 0 {
            tokio::task::yield_now().await;
        }
        if let Some(item) = occurrence(row, zone, start, end, index) {
            queue.push(item);
        }
    }
    let mut items = vec![];
    while items.len() < LIMIT {
        let Some(Reverse((lower, id, index, upper))) = queue.pop() else {
            break;
        };
        let row = &rows[index];
        let anchor = &row.temporal;
        let all_day = anchor["hour"].is_null() && anchor["minute"].is_null();
        items.push(json!({"contact_id":null,"source_kind":"memory","source_uri":format!("memory://{}",row.id),
            "informational":true,"temporal":anchor,"event_id":id,"occurrence_id":id,
            "recurrence_key":lower.to_rfc3339(),"calendar_id":-1,"calendar_label":"Memory","uid":id,
            "summary":row.title,"description":row.excerpt,"revision":row.revision,"location":"",
            "recurring":false,"sync_state":"local","start":lower,"end":upper,"all_day":all_day,
            "timezone_name":zone.name(),"status":"","transparent":true,"untrusted_content":true,
            "start_date":all_day.then(||lower.with_timezone(&zone).date_naive()),
            "end_date":all_day.then(||upper.with_timezone(&zone).date_naive())
        }));
        if upper < end
            && let Some(item) = occurrence(row, zone, upper, end, index)
        {
            queue.push(item);
        }
        if items.len() % 128 == 0 {
            tokio::task::yield_now().await;
        }
    }
    Ok((items, rows.len() <= LIMIT && queue.is_empty()))
}

mod http;
pub(in crate::app::memory) use http::routes;
