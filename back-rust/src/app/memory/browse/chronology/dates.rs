use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;
use serde_json::Value;

use super::{Dimension, Period, Row, fold};

const MONTHS: [&str; 24] = [
    "janvier",
    "january",
    "fevrier",
    "february",
    "mars",
    "march",
    "avril",
    "april",
    "mai",
    "may",
    "juin",
    "june",
    "juillet",
    "july",
    "aout",
    "august",
    "septembre",
    "september",
    "octobre",
    "october",
    "novembre",
    "november",
    "decembre",
    "december",
];
const LABEL: &str = r"(?:redigee?|publiee?|datee?|ecrite?|written|published|date du document)(?:\s+(?:le|on))?\s*:?\s+";
const YEAR: &str = r"(?:18|19|20|21)[0-9]{2}";
const ISO: &str = r"(?:18|19|20|21)[0-9]{2}-[0-9]{2}-[0-9]{2}";

fn date(value: &str) -> Option<NaiveDate> {
    if value.contains('-') {
        return NaiveDate::parse_from_str(value, "%Y-%m-%d").ok();
    }
    if value.contains('/') {
        return NaiveDate::parse_from_str(value, "%d/%m/%Y").ok();
    }
    let mut parts = value.split_whitespace();
    let first = parts.next()?;
    let second = parts.next()?.trim_end_matches(',');
    let (month, day) = if first.starts_with(|c: char| c.is_ascii_digit()) {
        (second, first)
    } else {
        (first, second)
    };
    let number = MONTHS.iter().position(|&s| s == month)? / 2 + 1;
    NaiveDate::from_ymd_opt(
        parts.next()?.parse().ok()?,
        number as u32,
        day.parse().ok()?,
    )
}

fn year_token(text: &str, body: bool) -> Option<NaiveDate> {
    static YEAR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(YEAR).unwrap());
    let bound = |ch: char| {
        ch.is_ascii_digit() || (!body && (ch.is_ascii_lowercase() || "/_-".contains(ch)))
    };
    let mut years = YEAR_RE.find_iter(text).filter(|m| {
        !text[..m.start()].chars().next_back().is_some_and(bound)
            && !text[m.end()..].chars().next().is_some_and(bound)
    });
    let year = years.next()?.as_str().parse().ok()?;
    if years.next().is_some() {
        None
    } else {
        NaiveDate::from_ymd_opt(year, 1, 1)
    }
}

fn written(text: &str) -> Option<NaiveDate> {
    static DATES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"^\s*({ISO})|{LABEL}({ISO}|[0-9]{{1,2}}\s+(?:{})\s+{YEAR}|[0-9]{{1,2}}/[0-9]{{1,2}}/{YEAR})",
            MONTHS.join("|")
        ))
        .unwrap()
    });
    let mut matches = DATES.captures_iter(text).filter(|hit| {
        let span = hit.get(0).unwrap();
        let before = text[..span.start()].chars().next_back();
        let after = &text[span.end()..];
        !before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
            && !after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '/')
            && !after
                .strip_prefix('-')
                .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()))
    });
    let hit = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    date(hit.get(1).or_else(|| hit.get(2))?.as_str())
}

fn coverage(text: &str) -> Option<NaiveDate> {
    static PERIOD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"^\s*(?:bilan|budget|rapport annuel|annual report|annual review|comptes annuels|synthese annuelle)(?:\s|$)"
    ).unwrap()
    });
    static SUFFIX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!(r"\s+[—–|-]\s+|\b{LABEL}")).unwrap());
    if !PERIOD.is_match(text) {
        return None;
    }
    let prefix = SUFFIX.find(text).map_or(text, |m| &text[..m.start()]);
    year_token(prefix, false)
}

fn anchored(anchor: &Value) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(
        anchor["year"].as_i64()?.try_into().ok()?,
        anchor["month"].as_u64()?.try_into().ok()?,
        anchor["day"].as_u64()?.try_into().ok()?,
    )
}

pub(super) fn stated(body: &str) -> Option<NaiveDate> {
    static EVENT: LazyLock<Regex> = LazyLock::new(|| {
        let month = MONTHS.join("|");
        Regex::new(&format!(
            r"^(?:le|on) +({ISO}|[0-9]{{1,2}}\s+(?:{month})\s+{YEAR}|(?:{month}) +[0-9]{{1,2}},? +{YEAR}),\s+\S"
        )).unwrap()
    });
    if body.chars().count() > 800 || year_token(body, true).is_none() {
        return None;
    }
    date(&EVENT.captures(&fold(body))?[1])
}

impl Period {
    pub(super) fn rank_date(&self, row: &Row) -> Option<NaiveDate> {
        let title = fold(&row.title);
        let source = written(&title);
        let covered = coverage(&title);
        let extra = match self.dimension {
            Dimension::EventOrWritten => row
                .anchor
                .as_ref()
                .and_then(anchored)
                .or_else(|| row.can_date_event.then(|| stated(&row.excerpt)).flatten()),
            Dimension::Historical if source.is_none() && covered.is_none() => {
                year_token(&title, false)
            }
            _ => None,
        };
        let dates = match self.dimension {
            Dimension::Covered => [covered, None, None],
            Dimension::Historical => [source, covered, extra],
            Dimension::EventOrWritten => [source, extra, None],
            Dimension::Written => [source, None, None],
        };
        dates
            .into_iter()
            .flatten()
            .filter(|d| *d < self.end && self.start.is_none_or(|s| *d >= s))
            .max()
    }
}

/// Calendar precision and dates stated in the title are separate evidence.
pub(in crate::app::memory) fn metadata(title: &str, anchor: &Value, body: Option<&str>) -> Value {
    use chrono::Datelike;
    let title = fold(title);
    let source = written(&title);
    let covered = coverage(&title);
    let mentioned = if source.is_none() && covered.is_none() {
        year_token(&title, false)
    } else {
        None
    };
    serde_json::json!({
        "source_date":source,"source_date_origin":source.map(|_| "title"),
        "covered_year":covered.map(|date|date.year()),"mentioned_year":mentioned.map(|date|date.year()),
        "event_date":anchored(anchor).or_else(|| body.and_then(stated))
    })
}

/// A year names a period, not the date when a source was written.
pub(in crate::app::memory::browse) fn freshness(
    title: &str,
    changed: chrono::DateTime<chrono::Utc>,
    now: chrono::DateTime<chrono::Utc>,
) -> f64 {
    let title = fold(title);
    let age_days = if let Some(date) = written(&title) {
        (now.date_naive() - date).num_days() as f64
    } else if coverage(&title).is_some() || year_token(&title, false).is_some() {
        return 0.0;
    } else {
        (now - changed).num_milliseconds() as f64 / 86_400_000.0
    };
    (-age_days.max(0.0) / 365.0).exp()
}
