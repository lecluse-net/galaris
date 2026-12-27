use std::{collections::BTreeSet, sync::LazyLock};

use chrono::{DateTime, Months, NaiveDate, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};
use uuid::Uuid;

use super::read::Topic;
use crate::app::document::TopicResource;

#[derive(Debug)]
pub(super) struct Month {
    current: String,
    pub(super) selected: String,
    start: NaiveDate,
    end: NaiveDate,
    zone: Tz,
}

impl Month {
    pub(super) fn select(selected: Option<&str>, now: DateTime<Utc>, zone: Tz) -> Option<Self> {
        let current = now.with_timezone(&zone).format("%Y-%m").to_string();
        let (year, month) = selected.unwrap_or(&current).trim().split_once('-')?;
        if !year
            .bytes()
            .chain(month.bytes())
            .all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let year = year.parse().ok()?;
        let month = month.parse().ok()?;
        if year < 1 {
            return None;
        }
        let start = NaiveDate::from_ymd_opt(year, month, 1)?;
        let end = start.checked_add_months(Months::new(1))?;
        Some(Self {
            current,
            selected: format!("{year:04}-{month:02}"),
            start,
            end,
            zone,
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct Scope {
    pub(super) user: i32,
    pub(super) global: bool,
}

#[derive(Deserialize, Serialize)]
struct NamedParticipant {
    id: i32,
    name: String,
}

#[derive(Deserialize, Serialize)]
struct Contact {
    id: Uuid,
    display_name: String,
    user_id: String,
}

#[derive(Serialize)]
struct Dataset {
    id: Uuid,
    title: String,
}

#[derive(Serialize)]
struct Document {
    id: Uuid,
    title: String,
    filename: Option<String>,
}

#[derive(sqlx::FromRow, Serialize)]
struct Entry {
    #[sqlx(flatten)]
    #[serde(flatten)]
    topic: Topic,
    llm_calls: i64,
    inference_cost: f64,
    agents: Json<Vec<NamedParticipant>>,
    users: Json<Vec<Contact>>,
    teams: Json<Vec<NamedParticipant>>,
    #[sqlx(skip)]
    documents: Vec<Document>,
    #[sqlx(skip)]
    datasets: Vec<Dataset>,
}

#[derive(Serialize)]
pub(super) struct Page {
    items: Vec<Entry>,
    total: i64,
    month: String,
    available_months: Vec<String>,
}

impl Page {
    pub(super) fn topic_ids(&self) -> Vec<Uuid> {
        self.items.iter().map(|entry| entry.topic.id).collect()
    }

    pub(super) fn attach_documents(&mut self, resources: Vec<TopicResource>) {
        let indices: std::collections::HashMap<_, _> = self
            .items
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.topic.id, index))
            .collect();
        for resource in resources {
            let Some(&index) = indices.get(&resource.topic_id) else {
                continue;
            };
            if resource.data {
                self.items[index].datasets.push(Dataset {
                    id: resource.id,
                    title: resource.title,
                });
            } else {
                self.items[index].documents.push(Document {
                    id: resource.id,
                    title: resource.title,
                    filename: resource.filename,
                });
            }
        }
    }
}

const ATTRIBUTION: &str = "
  SELECT calls.started_at, calls.inference_cost,
         coalesce(w.topic_id, process_work.topic_id, process_round.topic_id, r.topic_id) AS topic_id,
         coalesce(calls.agent_id, w.agent_id, c.agent_id, p.launcher_agent_id) AS agent_id
  FROM public.llm_calls calls
  LEFT JOIN public.work w ON w.id = calls.work_id
  LEFT JOIN public.conversation_rounds r ON r.id = calls.conversation_round_id
  LEFT JOIN public.messenger_rooms mr ON mr.id = r.room_id
  LEFT JOIN public.connections c ON c.id = mr.connection_id
  LEFT JOIN public.process_runs p ON p.id = calls.process_run_id
  LEFT JOIN public.work process_work ON process_work.id = p.work_id
  LEFT JOIN public.conversation_process_links pl ON pl.process_run_id = p.id
  LEFT JOIN public.conversation_rounds process_round ON process_round.id = pl.round_id";

pub(super) async fn page(
    db: &mut PgConnection,
    scope: Scope,
    agent: Option<i32>,
    month: Month,
    search: Option<&str>,
    skip: i64,
    limit: i64,
) -> Result<Page, sqlx::Error> {
    // Keep SQL's wildcard semantics, which are part of the existing Topic search.
    let pattern = search
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| format!("%{value}%"));
    static PAGE: LazyLock<String> = LazyLock::new(|| {
        include_str!("catalogue.sql").replace("/* topic attribution */", ATTRIBUTION)
    });
    let items = sqlx::query_as(&PAGE)
        .bind(pattern.as_deref())
        .bind(skip)
        .bind(limit)
        .bind(scope.user)
        .bind(scope.global)
        .bind(month.start)
        .bind(month.end)
        .bind(month.zone.name())
        .bind(agent)
        .fetch_all(&mut *db)
        .await?;
    // The total must survive an empty page. Months use all accessible
    // activity independently of the title search.
    static SUMMARY: LazyLock<String> = LazyLock::new(|| format!(
        "SELECT (SELECT count(*) FROM public.topics WHERE deleted_at IS NULL
          AND ($5::text IS NULL OR title ILIKE $5 OR description ILIKE $5)),
         ARRAY(SELECT DISTINCT to_char(timezone($1, a.started_at), 'YYYY-MM')
           FROM ({ATTRIBUTION}) a
           WHERE a.topic_id IS NOT NULL AND ($3 OR EXISTS (
             SELECT FROM public.agents g WHERE g.id = a.agent_id AND g.user_id = $2
               AND g.deleted_at IS NULL AND ($4::int IS NULL OR g.id=$4)
           )))"
    ));
    let (total, months): (i64, Vec<String>) = sqlx::query_as(&SUMMARY)
        .bind(month.zone.name())
        .bind(scope.user)
        .bind(scope.global)
        .bind(agent)
        .bind(pattern.as_deref())
        .fetch_one(db)
        .await?;
    let mut available_months: BTreeSet<String> = months.into_iter().collect();
    available_months.insert(month.current);
    available_months.insert(month.selected.clone());
    Ok(Page {
        items,
        total,
        month: month.selected,
        available_months: available_months.into_iter().rev().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_reporting_month_starts_at_local_midnight() {
        let now = "2026-03-31T23:00:00Z".parse().unwrap();
        let zone = chrono_tz::Europe::Paris;
        let month = Month::select(None, now, zone).unwrap();
        assert_eq!(month.selected, "2026-04");
        assert_eq!(month.start.to_string(), "2026-04-01");
        assert_eq!(month.end.to_string(), "2026-05-01");
        assert_eq!(
            Month::select(Some("2026-2"), now, zone).unwrap().selected,
            "2026-02"
        );
        assert_eq!(
            Month::select(Some("10000-3"), now, zone).unwrap().selected,
            "10000-03"
        );
        for invalid in ["2026-0", "0000-01", "2026-13", "-001-03", "2026- 3"] {
            assert!(Month::select(Some(invalid), now, zone).is_none());
        }
    }
}
