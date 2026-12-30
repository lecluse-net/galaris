//! The dated recall branch bypasses embeddings. A calendar union, if
//! requested, is still applied by the caller after ordinary recall.
use std::{cmp::Reverse, collections::BTreeMap, sync::LazyLock};

use chrono::{DateTime, Datelike, Days, Months, NaiveDate, Utc};
use chrono_tz::Tz;
use futures_util::TryStreamExt;
use regex::Regex;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    ApiError, BrowseRequest, Reader, Snapshot, check_media,
    excerpt::{STOPWORDS, terms},
    hybrid::Recall,
    lexical::{fold, identity},
    ranking::names,
    request::timezone_name,
    selection_statement,
};

pub(in crate::app::memory) mod dates;
#[cfg(test)]
#[path = "../tests/browse/chronology/mod.rs"]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::app::memory) enum Dimension {
    Written,
    EventOrWritten,
    Covered,
    Historical,
}

pub(in crate::app::memory) struct Period {
    pub(in crate::app::memory) lookup: String,
    pub(in crate::app::memory) start: Option<NaiveDate>,
    pub(in crate::app::memory) end: NaiveDate,
    pub(in crate::app::memory) dimension: Dimension,
    participants: Option<String>,
    pub(super) discussion: Option<Discussion>,
}

static RAW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"["«»“”]|\bor\b|(?:^|\s)-|\b(?:recemment\s+(?:indexe|importe|enregistre)|recently\s+(?:indexed|imported|recorded))\b"#
).unwrap()
});
static YEAR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"\b(?:(?:redige[es]*|publie[es]*|ecrit[es]*)\s+en|(?:written|published)\s+in|(?:au sujet de|sur|pour|de|en|from|in|about|for))\s+((?:18|19|20|21)[0-9]{2})\b"
).unwrap()
});
static RELATIVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\b(?:(?:la )?semaine derniere|semaine precedente|last week|previous week|cette semaine|this week|",
        r"l['’]annee derniere|annee precedente|last year|cette annee|this year|",
        r"le mois dernier|mois precedent|last month|ce mois(?:-ci)?|this month)\b"
    ))
    .unwrap()
});
static WRITTEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:written|published|sent|redige[es]*|publie[es]*|envoye[es]*)\s*$").unwrap()
});
static PERSONAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:mon|ma|mes|my)\s+dernier(?:e)?s?\b|\bmy\s+(?:last|latest)\b").unwrap()
});
static RECENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:les plus recent(?:e)?s?|(?:the )?(?:latest|newest)|plus recent(?:e)?s?|recent(?:e)?s?)\b",
    )
    .unwrap()
});
static TERM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]+(?:[-./][\p{L}\p{N}]+)*").unwrap());

pub(in crate::app::memory) fn parse(query: &str, now: DateTime<Utc>) -> Option<Period> {
    parse_on(
        query,
        now.with_timezone(&timezone_name().parse::<Tz>().ok()?)
            .date_naive(),
    )
}

fn parse_on(query: &str, today: NaiveDate) -> Option<Period> {
    let text = fold(query);
    if RAW.is_match(&text) {
        return None;
    }
    let personal = PERSONAL.find(&text);
    let recent = personal
        .into_iter()
        .chain(RECENT.find_iter(&text).filter(|_| personal.is_none()));
    let mut markers = YEAR
        .find_iter(&text)
        .chain(RELATIVE.find_iter(&text))
        .chain(recent);
    let marker = markers.next()?;
    if markers.next().is_some() {
        return None;
    }
    let label = marker.as_str();
    let mut participants = None;
    let (start, end, dimension) = if let Some(year) = YEAR.captures(label) {
        let year = year[1].parse::<i32>().ok()?;
        let dimension = match label.split_whitespace().next()? {
            "au" | "sur" | "pour" | "about" | "for" => Dimension::Covered,
            "de" | "en" | "from" | "in" => Dimension::Historical,
            _ => Dimension::Written,
        };
        (
            Some(NaiveDate::from_ymd_opt(year, 1, 1)?),
            NaiveDate::from_ymd_opt(year + 1, 1, 1)?,
            dimension,
        )
    } else if RELATIVE.is_match(label) {
        let (start, end) = relative(label, today)?;
        let dimension = if WRITTEN.is_match(&text[..marker.start()]) {
            Dimension::Written
        } else {
            Dimension::EventOrWritten
        };
        let phrases = names(query, false)
            .iter()
            .filter(|group| group.len() >= 2)
            .map(|group| format!("({})", group.join(" <-> ")))
            .collect::<Vec<_>>();
        if !phrases.is_empty() {
            participants = Some(phrases.join(" | "));
        }
        (Some(start), end, dimension)
    } else {
        let latest = personal.is_some()
            || ["les plus ", "plus ", "the ", "latest", "newest"]
                .iter()
                .any(|prefix| label.starts_with(prefix));
        let start = if latest {
            None
        } else {
            Some(today.checked_sub_days(Days::new(29))?)
        };
        (start, today.succ_opt()?, Dimension::Written)
    };
    let remaining = format!("{} {}", &text[..marker.start()], &text[marker.end()..]);
    let lookup = relaxed_query(&remaining);
    let discussion = if dimension == Dimension::EventOrWritten {
        Discussion::parse(query, &text)
    } else {
        None
    };
    Some(Period {
        lookup,
        start,
        end,
        dimension,
        participants,
        discussion,
    })
}

fn relative(label: &str, today: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
    let current = label.starts_with("ce ") || label.starts_with("cette ") || label.starts_with("this ");
    if label.contains("week") || label.contains("semaine") {
        let monday = today.checked_sub_days(Days::new(today.weekday().num_days_from_monday().into()))?;
        let start = if current {
            monday
        } else {
            monday.checked_sub_days(Days::new(7))?
        };
        return Some((start, start.checked_add_days(Days::new(7))?));
    }
    let month = label.contains("month") || label.contains("mois");
    let base = NaiveDate::from_ymd_opt(today.year(), if month { today.month() } else { 1 }, 1)?;
    let duration = Months::new(if month { 1 } else { 12 });
    let start = if current {
        base
    } else {
        base.checked_sub_months(duration)?
    };
    Some((start, start.checked_add_months(duration)?))
}

// A dated query uses the relaxed OR lookup, without prefix expansion.
fn relaxed_query(text: &str) -> String {
    const FILLER: &str = "mes my chose choses truc trucs thing stuff ecrit ecrits retrouve find";
    const SKIP: &str = "cela comme donc faites juste non oui sans those tout très vais without";
    let kept: Vec<_> = TERM
        .find_iter(text)
        .map(|m| m.as_str())
        .filter(|s| !STOPWORDS.contains(*s) && !FILLER.split_whitespace().any(|f| f == *s))
        .collect();
    let mut result = Vec::new();
    for token in &kept {
        for word in token.split(|ch: char| !ch.is_alphanumeric()) {
            if word.chars().count() < 3
                || SKIP.split_whitespace().any(|f| f == word)
                || result.contains(&word)
            {
                continue;
            }
            result.push(word);
            if result.len() == 12 {
                return result.join(" OR ");
            }
        }
    }
    if result.is_empty() {
        kept.join(" ")
    } else {
        result.join(" OR ")
    }
}

pub(super) struct Discussion {
    names: Vec<Vec<String>>,
    subject: Vec<String>,
}

impl Discussion {
    fn parse(query: &str, text: &str) -> Option<Self> {
        static QUESTION: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"\b(?:discut\w*|evoqu\w*|echang(?:e|es|er)|discuss\w*|spoke|talk(?:ed)? about|conversation)\b"
        ).unwrap()
        });
        static EXCLUSION: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\b(?:except|without|sans|not|pas|plutot|instead)\b|://").unwrap());
        if !QUESTION.is_match(text) || EXCLUSION.is_match(text) {
            return None;
        }
        let subject = terms(&QUESTION.replace_all(text, " "));
        let names = names(&query.replace('-', " "), true)
            .into_iter()
            .filter(|g| g.len() > 1 || g.iter().any(|w| subject.contains(w)))
            .collect();
        Some(Self { names, subject })
    }

    pub(super) fn supports(&self, title: &str, excerpt: &str) -> bool {
        static DISCUSSION: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\b(?:discut\w*|evoqu\w*|echang\w*|discuss\w*|spoke|talked|conversation|entretien)\b")
                .unwrap()
        });
        let text = fold(&format!("{title}\n{excerpt}"));
        if !DISCUSSION.is_match(&text) {
            return false;
        }
        let tokens = terms(&text);
        if self.names.is_empty() {
            self.subject.is_empty() || self.subject.iter().any(|word| tokens.contains(word))
        } else {
            self.names
                .iter()
                .any(|name| tokens.windows(name.len()).any(|part| part == name))
        }
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    snapshot: Value,
    title: String,
    anchor: Option<Value>,
    excerpt: String,
    can_date_event: bool,
    needs_provider: bool,
}

pub(super) async fn recall(
    reader: &Reader<'_>,
    mut db: Snapshot,
    criteria: &mut Value,
    mut mail: bool,
    input: &BrowseRequest,
    period: Period,
) -> Result<(Snapshot, bool, Recall), ApiError> {
    let mut scoped = criteria.clone();
    if !scoped["target"].is_null() {
        scoped["exclude_temporal"] = json!(true);
    }
    scoped["target"] = Value::Null;
    scoped["exclude_topic"] = json!(true);
    scoped["exact_id"] = json!(identity(&period.lookup));
    scoped["literal"] = json!((!period.lookup.is_empty()).then_some(&period.lookup));
    scoped["folded"] = json!(fold(&period.lookup));
    scoped["reference_ids"] = json!([]);
    let sql = selection_statement(include_str!("chronology/read.sql"));
    let mut rows = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(input.agent_id)
        .bind(&scoped)
        .bind(period.dimension == Dimension::EventOrWritten)
        .bind(&period.participants)
        .bind(mail)
        .bind(None::<&[Uuid]>)
        .bind(json!([]))
        .bind(json!([]))
        .fetch(&mut *db);

    // Date evidence is ranked before the configured recall window and pagination.
    let budget = criteria["candidate_limit"]
        .as_u64()
        .map(|limit| limit as usize);
    let mut best = BTreeMap::new();
    let mut count = 0usize;
    while let Some(row) = rows.try_next().await? {
        let Some(date) = period.rank_date(&row) else {
            continue;
        };
        count += 1;
        best.insert((date, Reverse(count)), row);
        if budget.is_some_and(|limit| best.len() > limit) {
            best.pop_first();
        }
    }
    drop(rows);
    let needs_provider = best.values().any(|row| row.needs_provider);
    let mut selected = Vec::new();
    for (_, mut row) in best.into_iter().rev() {
        let priority = period
            .discussion
            .as_ref()
            .is_some_and(|d| d.supports(&row.title, &row.excerpt));
        if criteria["recall_only"] == true && row.can_date_event {
            row.snapshot["event_date"] = json!(dates::stated(&row.excerpt));
        }
        selected.push((priority, row.snapshot));
    }
    selected.sort_by_key(|(priority, _)| Reverse(*priority));
    let total = selected.len();
    let mut snapshots: Vec<_> = selected
        .into_iter()
        .enumerate()
        .map(|(index, (_, mut snapshot))| {
            snapshot["score"] = json!(total - index);
            snapshot
        })
        .collect();
    if needs_provider {
        // Check the entire recall window, independently of the visible page.
        // Reader releases the snapshot during I/O and checks rights again.
        let mut search = input.clone();
        search.limit = i64::try_from(snapshots.len()).unwrap_or(i64::MAX);
        search.offset = 0;
        search.sort_by = None;
        search.query.clear();
        scoped["ranked"] = Value::Array(snapshots.clone());
        let (current, permission, page) = reader.page(db, mail, &search, &mut scoped, None).await?;
        check_media(&page.hits, reader.headers)?;
        db = current;
        mail = permission;
        criteria["now"] = scoped["now"].clone();
        criteria["archive_accounts"] = scoped["archive_accounts"].clone();
        let admitted: std::collections::BTreeSet<_> = page.hits.iter()
            .filter(|hit| hit.media_decision == 1)
            .map(|hit| hit.id.to_string())
            .collect();
        snapshots.retain(|snapshot| snapshot["id"].as_str().is_some_and(|id| admitted.contains(id)));
    }
    criteria["ranked"] = Value::Array(snapshots);
    Ok((db, mail, Recall {
        truncated: budget.is_some_and(|limit| count > limit),
        degradation: None,
        passages: BTreeMap::new(),
    }))
}
