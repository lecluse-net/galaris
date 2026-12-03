//! Monthly operational metrics over the canonical Task and LLM journals.

use std::{collections::BTreeSet, sync::LazyLock};

use galaris_database::{Error, PgConnection, PgRow, Row, query, query_scalar};
use regex::Regex;
use serde::Serialize;

pub const ACCESS: &[&str] = &["DASHBOARD_ACCESS"];
pub const MONTH_PATTERN: &str = r"^\d{4}-(0[1-9]|1[0-2])$";
static MONTH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(MONTH_PATTERN).expect("fixed month pattern"));
static DECIMAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\p{Nd}$").expect("decimal character class"));

pub struct Month {
    label: String,
    year: i32,
    number: i32,
}

#[derive(Debug)]
pub enum MonthError {
    Format,
    Year(i32),
}

impl Month {
    pub fn parse(label: &str) -> Result<Self, MonthError> {
        let (year, number) = Self::parts(label)?;
        if year == 0 || (year, number) == (1, 1) {
            return Err(MonthError::Year(0));
        }
        if (year, number) == (9999, 12) {
            return Err(MonthError::Year(10_000));
        }
        Ok(Self {
            label: label.into(),
            year,
            number,
        })
    }

    /// Decode the public YYYY-MM input syntax, including decimal Unicode
    /// digits in the year. Each reader still validates its own date bounds.
    pub fn parts(label: &str) -> Result<(i32, i32), MonthError> {
        if label.len() > 19 || !MONTH.is_match(label) {
            return Err(MonthError::Format);
        }
        let (year, number) = label.split_once('-').ok_or(MonthError::Format)?;
        let year = year
            .chars()
            .try_fold(0i32, |value, ch| {
                decimal_digit(ch).map(|digit| value * 10 + digit)
            })
            .ok_or(MonthError::Format)?;
        let number = number.parse().map_err(|_| MonthError::Format)?;
        Ok((year, number))
    }
}

fn decimal_digit(ch: char) -> Option<i32> {
    if let Some(value) = ch.to_digit(10) {
        return i32::try_from(value).ok();
    }
    // Unicode Nd ranges consist of contiguous groups of ten decimal digits.
    // Use the same class as the historical router, including adjacent sets.
    let mut buffer = [0; 4];
    let code = u32::from(ch);
    let mut beginning = code;
    while let Some(previous) = beginning.checked_sub(1).and_then(char::from_u32) {
        if !DECIMAL.is_match(previous.encode_utf8(&mut buffer)) {
            break;
        }
        beginning -= 1;
    }
    i32::try_from((code - beginning) % 10).ok()
}

fn trim_python(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{001c}'..='\u{001f}'))
}

/// Environment selection is local to the standalone process, not the client
/// or the PostgreSQL session's time zone.
pub fn timezone() -> String {
    std::env::var("TZ").ok().map_or_else(
        || "UTC".into(),
        |configured| {
            let configured = trim_python(&configured);
            if configured.is_empty() {
                "UTC".into()
            } else {
                configured.into()
            }
        },
    )
}

#[derive(Default, Serialize)]
struct Workload {
    tasks: i64,
    successful_tasks: i64,
    task_errors: i64,
    llm_calls: i64,
    llm_errors: i64,
    incidents: i64,
    tokens: i64,
    cost: f64,
    average_llm_duration: f64,
    task_success_rate: f64,
}

impl Workload {
    fn read(row: &PgRow) -> Result<Self, Error> {
        let tasks = row.try_get("tasks")?;
        let successful_tasks = row.try_get("successful_tasks")?;
        let task_errors = row.try_get::<i64, _>("task_errors")?;
        let llm_errors = row.try_get::<i64, _>("llm_errors")?;
        Ok(Self {
            tasks,
            successful_tasks,
            task_errors,
            llm_errors,
            llm_calls: row.try_get("llm_calls")?,
            incidents: task_errors + llm_errors,
            tokens: row.try_get("tokens")?,
            cost: row.try_get("cost")?,
            average_llm_duration: row.try_get("average_llm_duration")?,
            task_success_rate: success_rate(successful_tasks, tasks),
        })
    }
}

fn success_rate(successes: i64, total: i64) -> f64 {
    if total == 0 {
        0.0
    } else {
        successes as f64 / total as f64 * 100.0
    }
}

#[derive(Default, Serialize)]
struct Totals {
    #[serde(flatten)]
    workload: Workload,
    inference_cost: f64,
    llm_success_rate: f64,
}

impl Totals {
    fn read(row: &PgRow) -> Result<Self, Error> {
        let workload = Workload::read(row)?;
        let llm_success_rate =
            success_rate(workload.llm_calls - workload.llm_errors, workload.llm_calls);
        Ok(Self {
            workload,
            inference_cost: row.try_get("inference_cost")?,
            llm_success_rate,
        })
    }
}

#[derive(Serialize)]
struct DailyUsage {
    date: String,
    llm_key: String,
    llm_label: String,
    provider_name: String,
    calls: i64,
    errors: i64,
    input_tokens: i64,
    output_tokens: i64,
    tokens: i64,
    cost: f64,
    inference_cost: f64,
}

impl DailyUsage {
    fn read(row: &PgRow) -> Result<Self, Error> {
        let llm_label: String = row.try_get("llm_label")?;
        let provider_name: String = row.try_get("provider_name")?;
        let llm_id: Option<i32> = row.try_get("llm_id")?;
        let llm_key = llm_id.map_or_else(
            || format!("model:{provider_name}:{llm_label}"),
            |id| format!("llm:{id}"),
        );
        Ok(Self {
            llm_key,
            llm_label,
            provider_name,
            date: row.try_get("usage_date")?,
            calls: row.try_get("calls")?,
            errors: row.try_get("errors")?,
            input_tokens: row.try_get("input_tokens")?,
            output_tokens: row.try_get("output_tokens")?,
            tokens: row.try_get("tokens")?,
            cost: row.try_get("cost")?,
            inference_cost: row.try_get("inference_cost")?,
        })
    }
}

#[derive(Serialize)]
struct AgentUsage {
    agent_id: i32,
    agent_name: String,
    job_title: Option<String>,
    has_avatar: bool,
    #[serde(flatten)]
    workload: Workload,
}

impl AgentUsage {
    fn read(row: &PgRow) -> Result<Self, Error> {
        let first: &str = row.try_get("first_name")?;
        let last: &str = row.try_get("last_name")?;
        Ok(Self {
            agent_id: row.try_get("id")?,
            agent_name: trim_python(&format!("{first} {last}")).into(),
            job_title: row.try_get("job_title")?,
            has_avatar: row.try_get("has_avatar")?,
            workload: Workload::read(row)?,
        })
    }
}

#[derive(Serialize)]
pub struct Dashboard {
    month: String,
    available_months: Vec<String>,
    totals: Totals,
    previous_totals: Totals,
    daily_usage: Vec<DailyUsage>,
    agents: Vec<AgentUsage>,
}

// Current/selected months and rights share the authorized read snapshot. Bind
// each bound as an ISO timestamp with an explicit UTC offset to avoid ever
// using the connection's timezone. Python's fold=0 picks the earlier UTC
// instant at a repeated midnight and the pre-change offset for a skipped one.
const CALENDAR: &str = "
WITH settings AS (
    SELECT COALESCE((SELECT name FROM pg_catalog.pg_timezone_names WHERE name=$1), 'UTC') AS zone
), reference AS (
    SELECT zone,date_trunc('month',timezone(zone,transaction_timestamp())) AS current_month
    FROM settings
), selected AS (
    SELECT zone,current_month,COALESCE(make_date($2,$3,1)::timestamp,current_month) AS base FROM reference
), wall AS (
    SELECT selected.*,relative.slot,base+relative.delta AS midnight
    FROM selected CROSS JOIN (VALUES (-1,interval '-1 month'),(0,interval '0'),(1,interval '1 month')) relative(slot,delta)
), candidates AS (
    SELECT zone,current_month,base,slot,midnight,
           (midnight-(timezone(zone,probe.instant)-timezone('UTC',probe.instant))) AT TIME ZONE 'UTC' AS instant
    FROM wall CROSS JOIN LATERAL (VALUES
       ((midnight AT TIME ZONE zone)-interval '48 hours'),
       ((midnight AT TIME ZONE zone)+interval '48 hours')
    ) AS probe(instant)
), bounds AS (
    SELECT zone,current_month,base,slot,
           COALESCE(min(instant) FILTER (WHERE timezone(zone,instant)=midnight),max(instant)) AS instant
    FROM candidates GROUP BY zone,current_month,base,slot
)
SELECT zone,to_char(current_month,'YYYY-MM') AS current_month,to_char(base,'YYYY-MM') AS selected_month,
       to_char(min(instant) FILTER (WHERE slot=-1) AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS')||'+00' AS previous_start,
       to_char(min(instant) FILTER (WHERE slot=0) AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS')||'+00' AS month_start,
       to_char(min(instant) FILTER (WHERE slot=1) AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS')||'+00' AS month_end,
       CASE WHEN $5 THEN NULL ELSE ARRAY(SELECT a.id FROM public.agents a WHERE a.deleted_at IS NULL AND a.user_id=$4) END AS agent_scope
FROM bounds GROUP BY zone,current_month,base";

// The historical dashboard aggregates physical LLMCall journal rows. Only the
// Task fallback and the configured model/provider are live ORM projections.
// Do not attribute an explicit call's cost to its linked Task instead.
const TOTALS: &str = "
WITH task_stats AS (
    SELECT t.created_at>=$2::text::timestamptz AS current_month,count(*) AS tasks,
           count(*) FILTER (WHERE t.status='SUCCESS' AND t.data->>'objective_blocker' IS NULL) AS successful_tasks,
           count(*) FILTER (WHERE t.status='ERROR' AND (t.data @> '{\"plan_skipped\":true}'::jsonb) IS NOT TRUE) AS task_errors
    FROM public.tasks t
    WHERE t.deleted_at IS NULL AND t.created_at>=$1::text::timestamptz AND t.created_at<$3::text::timestamptz
      AND ($4::integer[] IS NULL OR t.agent_id=ANY($4))
    GROUP BY 1
), call_stats AS (
    SELECT c.started_at>=$2::text::timestamptz AS current_month,count(*) AS llm_calls,
           count(*) FILTER (WHERE c.status='error' OR c.error IS NOT NULL) AS llm_errors,
           sum(c.total_tokens) AS tokens,sum(c.cost) AS cost,sum(c.inference_cost) AS inference_cost,
           avg(c.duration) FILTER (WHERE c.status<>'running') AS average_llm_duration
    FROM public.llm_calls c LEFT JOIN public.tasks t ON t.id=c.task_id AND t.deleted_at IS NULL
    WHERE c.started_at>=$1::text::timestamptz AND c.started_at<$3::text::timestamptz
      AND ($4::integer[] IS NULL OR COALESCE(c.agent_id,t.agent_id)=ANY($4))
    GROUP BY 1
)
SELECT period.current_month,COALESCE(t.tasks,0) tasks,COALESCE(t.successful_tasks,0) successful_tasks,
       COALESCE(t.task_errors,0) task_errors,COALESCE(c.llm_calls,0) llm_calls,COALESCE(c.llm_errors,0) llm_errors,
       COALESCE(c.tokens,0) tokens,COALESCE(c.cost,0.0) cost,COALESCE(c.inference_cost,0.0) inference_cost,
       COALESCE(c.average_llm_duration,0.0) average_llm_duration
FROM (VALUES (true),(false)) period(current_month)
LEFT JOIN task_stats t USING (current_month) LEFT JOIN call_stats c USING (current_month)";

const DAILY: &str = "
SELECT to_char(timezone($1,c.started_at),'YYYY-MM-DD') AS usage_date,c.llm_id,
       COALESCE(NULLIF(model.label,''),NULLIF(c.effective_model,''),NULLIF(c.requested_model,''),'Unknown model') AS llm_label,
       COALESCE(NULLIF(provider.name,''),NULLIF(c.provider_name,''),'') AS provider_name,
       count(*) AS calls,count(*) FILTER (WHERE c.status='error' OR c.error IS NOT NULL) AS errors,
       COALESCE(sum(c.input_tokens),0) input_tokens,COALESCE(sum(c.output_tokens),0) output_tokens,
       COALESCE(sum(c.total_tokens),0) tokens,COALESCE(sum(c.cost),0.0) cost,COALESCE(sum(c.inference_cost),0.0) inference_cost
FROM public.llm_calls c LEFT JOIN public.tasks t ON t.id=c.task_id AND t.deleted_at IS NULL
LEFT JOIN public.llms model ON model.id=c.llm_id AND model.deleted_at IS NULL
LEFT JOIN public.llm_providers provider ON provider.id=model.llm_provider_id AND provider.deleted_at IS NULL
WHERE c.started_at>=$2::text::timestamptz AND c.started_at<$3::text::timestamptz
  AND ($4::integer[] IS NULL OR COALESCE(c.agent_id,t.agent_id)=ANY($4))
GROUP BY 1,2,3,4 ORDER BY 1,3";

const AGENTS: &str = "
WITH task_stats AS (
    SELECT t.agent_id,count(*) AS tasks,
           count(*) FILTER (WHERE t.status='SUCCESS' AND t.data->>'objective_blocker' IS NULL) AS successful_tasks,
           count(*) FILTER (WHERE t.status='ERROR' AND (t.data @> '{\"plan_skipped\":true}'::jsonb) IS NOT TRUE) AS task_errors
    FROM public.tasks t
    WHERE t.deleted_at IS NULL AND t.agent_id IS NOT NULL AND t.created_at>=$1::text::timestamptz AND t.created_at<$2::text::timestamptz
      AND ($3::integer[] IS NULL OR t.agent_id=ANY($3))
    GROUP BY 1
), call_stats AS (
    SELECT COALESCE(c.agent_id,t.agent_id) AS agent_id,count(*) AS llm_calls,
           count(*) FILTER (WHERE c.status='error' OR c.error IS NOT NULL) AS llm_errors,
           sum(c.total_tokens) AS tokens,sum(c.cost) AS cost,avg(c.duration) FILTER (WHERE c.status<>'running') AS average_llm_duration
    FROM public.llm_calls c LEFT JOIN public.tasks t ON t.id=c.task_id AND t.deleted_at IS NULL
    WHERE c.started_at>=$1::text::timestamptz AND c.started_at<$2::text::timestamptz AND COALESCE(c.agent_id,t.agent_id) IS NOT NULL
      AND ($3::integer[] IS NULL OR COALESCE(c.agent_id,t.agent_id)=ANY($3))
    GROUP BY 1
)
SELECT a.id,a.first_name,a.last_name,a.job_title,a.avatar IS NOT NULL AS has_avatar,
       COALESCE(t.tasks,0) tasks,COALESCE(t.successful_tasks,0) successful_tasks,COALESCE(t.task_errors,0) task_errors,
       COALESCE(c.llm_calls,0) llm_calls,COALESCE(c.llm_errors,0) llm_errors,COALESCE(c.tokens,0) tokens,
       COALESCE(c.cost,0.0) cost,COALESCE(c.average_llm_duration,0.0) average_llm_duration
FROM public.agents a LEFT JOIN task_stats t ON t.agent_id=a.id LEFT JOIN call_stats c ON c.agent_id=a.id
WHERE a.deleted_at IS NULL AND ($3::integer[] IS NULL OR a.id=ANY($3))
ORDER BY tasks DESC,llm_calls DESC,a.first_name,a.last_name";

const AVAILABLE: &str = "
SELECT DISTINCT month FROM (
  SELECT to_char(timezone($1,t.created_at),'YYYY-MM') AS month FROM public.tasks t
  WHERE t.deleted_at IS NULL AND ($2::integer[] IS NULL OR t.agent_id=ANY($2))
  UNION ALL
  SELECT to_char(timezone($1,c.started_at),'YYYY-MM') FROM public.llm_calls c
  LEFT JOIN public.tasks t ON t.id=c.task_id AND t.deleted_at IS NULL
  WHERE $2::integer[] IS NULL OR COALESCE(c.agent_id,t.agent_id)=ANY($2)
) activity";

/// Complete data for the real monthly Dashboard consumer. `codes` are the
/// authorized request's live selected-role grants, never a request parameter.
pub async fn read(
    db: &mut PgConnection,
    month: Option<Month>,
    configured_zone: &str,
    user: i32,
    codes: &[String],
) -> Result<Dashboard, Error> {
    let calendar = query(CALENDAR)
        .bind(configured_zone)
        .bind(month.as_ref().map(|value| value.year))
        .bind(month.as_ref().map(|value| value.number))
        .bind(user)
        .bind(codes.iter().any(|code| code == "AGENT_MANAGE_ALL"))
        .fetch_one(&mut *db)
        .await?;
    let zone: &str = calendar.try_get("zone")?;
    let current: String = calendar.try_get("current_month")?;
    let selected: String = match month {
        Some(value) => value.label,
        None => calendar.try_get("selected_month")?,
    };
    let scope: Option<Vec<i32>> = calendar.try_get("agent_scope")?;
    let mut months = BTreeSet::from([current, selected.clone()]);
    let mut dashboard = Dashboard {
        month: selected,
        available_months: vec![],
        totals: Totals::default(),
        previous_totals: Totals::default(),
        daily_usage: vec![],
        agents: vec![],
    };
    if scope.as_ref().is_none_or(|ids| !ids.is_empty()) {
        let previous: &str = calendar.try_get("previous_start")?;
        let start: &str = calendar.try_get("month_start")?;
        let end: &str = calendar.try_get("month_end")?;
        for period in query(TOTALS)
            .bind(previous)
            .bind(start)
            .bind(end)
            .bind(scope.as_deref())
            .fetch_all(&mut *db)
            .await?
        {
            let slot = if period.try_get::<bool, _>("current_month")? {
                &mut dashboard.totals
            } else {
                &mut dashboard.previous_totals
            };
            *slot = Totals::read(&period)?;
        }
        let daily = query(DAILY)
            .bind(zone)
            .bind(start)
            .bind(end)
            .bind(scope.as_deref())
            .fetch_all(&mut *db)
            .await?;
        dashboard.daily_usage = daily
            .iter()
            .map(DailyUsage::read)
            .collect::<Result<_, _>>()?;
        let agents = query(AGENTS)
            .bind(start)
            .bind(end)
            .bind(scope.as_deref())
            .fetch_all(&mut *db)
            .await?;
        dashboard.agents = agents
            .iter()
            .map(AgentUsage::read)
            .collect::<Result<_, _>>()?;
        months.extend(
            query_scalar::<_, String>(AVAILABLE)
                .bind(zone)
                .bind(scope.as_deref())
                .fetch_all(&mut *db)
                .await?,
        );
    }
    dashboard.available_months = months.into_iter().rev().collect();
    Ok(dashboard)
}
