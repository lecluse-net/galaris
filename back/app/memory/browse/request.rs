//! Wire validation for the Memory library browse request.

use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, TimeDelta, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Deserialize)]
pub(in crate::app::memory) struct BrowseRequest {
    pub(super) agent_id: i32,
    #[serde(default)]
    pub(super) query: String,
    pub(super) recall_query: Option<String>,
    pub(super) keyword: Option<String>,
    #[serde(default = "default_limit")]
    pub(super) limit: i64,
    #[serde(default)]
    pub(super) offset: i64,
    #[serde(default)]
    pub(super) node_kinds: Vec<NodeKind>,
    pub(super) sort_by: Option<SortField>,
    #[serde(default = "descending")]
    pub(super) sort_desc: bool,
    #[serde(rename = "work_id")]
    _work_id: Option<Uuid>,
    pub(super) memory_role: Option<MemoryRole>,
    pub(super) topic_item_id: Option<Uuid>,
    pub(super) contact_item_id: Option<Uuid>,
    pub(super) filter_topic_item_id: Option<Uuid>,
    pub(super) filter_contact_item_id: Option<Uuid>,
    #[serde(default)]
    pub(super) strict_contact_scope: bool,
    #[serde(default)]
    pub(super) require_personal_subject: bool,
    #[serde(default)]
    pub(super) exclude_topic_projections: bool,
    #[serde(default)]
    pub(super) exclude_agent_projections: bool,
    #[serde(default)]
    pub(super) exclude_source_managed: bool,
    #[serde(default)]
    pub(super) exclude_temporal: bool,
    #[serde(default)]
    pub(super) hybrid: bool,
    pub(super) temporal: Option<TemporalFilter>,
}

fn default_limit() -> i64 {
    8
}

fn descending() -> bool {
    true
}

macro_rules! wire_enum {
    ($name:ident { $($variant:ident => $value:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
        pub(super) enum $name {
            $(#[serde(rename = $value)] $variant),+
        }

        impl $name {
            pub(super) fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $value),+
                }
            }
        }
    };
}

wire_enum!(NodeKind {
    Memory => "memory",
    Document => "document",
    Attachment => "attachment",
    Folder => "folder",
    File => "file",
    Directory => "directory",
});

wire_enum!(SortField {
    Title => "title",
    Visibility => "visibility",
    Owner => "owner",
    AccessCount => "access_count",
    LastAccessedAt => "last_accessed_at",
    UpdatedAt => "updated_at",
});

wire_enum!(MemoryRole {
    Experience => "experience",
    Ordinary => "ordinary",
});

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TemporalFilter {
    target_at: Option<WireDateTime>,
    pub(super) lookahead_hours: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum WireDateTime {
    Text(String),
    Epoch(f64),
}

#[derive(Debug, Serialize)]
pub(super) struct TemporalWindow {
    pub(super) start: DateTime<Utc>,
    pub(super) end: DateTime<Utc>,
    pub(super) timezone: String,
    #[serde(skip)]
    pub(super) zone: Tz,
}

impl BrowseRequest {
    pub(super) fn validate(&self) -> bool {
        self.agent_id > 0
            && self.limit > 0
            && self.offset >= 0
            && !self.query.contains('\0')
            && self
                .recall_query
                .as_ref()
                .is_none_or(|value| !value.contains('\0'))
            && self
                .keyword
                .as_ref()
                .is_none_or(|value| !value.contains('\0'))
            && self.temporal.as_ref().is_none_or(|filter| {
                filter.lookahead_hours.is_none_or(|hours| hours >= 0)
            })
    }

    pub(super) fn temporal_window(
        &self,
        now: DateTime<Utc>,
        default_hours: i64,
    ) -> Result<Option<TemporalWindow>, ()> {
        let timezone = timezone_name();
        let zone = timezone.parse::<Tz>().map_err(|_| ())?;
        self.temporal
            .as_ref()
            .map(|filter| filter.window(now, default_hours, timezone, zone))
            .transpose()
    }
}

impl TemporalFilter {
    fn window(
        &self,
        now: DateTime<Utc>,
        default_hours: i64,
        timezone: String,
        zone: Tz,
    ) -> Result<TemporalWindow, ()> {
        let start = match &self.target_at {
            Some(target) => target.resolve(zone).ok_or(())?,
            None => now,
        };
        let hours = self.lookahead_hours.unwrap_or(default_hours);
        if hours < 0 {
            return Err(());
        }
        let end = start
            .checked_add_signed(TimeDelta::try_hours(hours).ok_or(())?)
            .ok_or(())?;
        Ok(TemporalWindow {
            start,
            end,
            timezone,
            zone,
        })
    }
}

pub(in crate::app::memory) fn timezone_name() -> String {
    let configured = std::env::var("TZ").unwrap_or_default();
    let timezone = configured.trim();
    if timezone.parse::<Tz>().is_ok() {
        timezone.to_owned()
    } else {
        "UTC".to_owned()
    }
}

impl WireDateTime {
    fn resolve(&self, zone: Tz) -> Option<DateTime<Utc>> {
        match self {
            Self::Text(value) => resolve_text(value, zone),
            Self::Epoch(value) => resolve_epoch(*value),
        }
    }
}

fn valid_target<T: Datelike + Timelike>(value: T) -> Option<T> {
    // chrono represents a leap second as an overflowing nanosecond field.
    ((2..=9998).contains(&value.year()) && value.nanosecond() < 1_000_000_000).then_some(value)
}

fn resolve_text(value: &str, zone: Tz) -> Option<DateTime<Utc>> {
    let value = value.trim();
    let offset_target = DateTime::parse_from_rfc3339(value).ok().or_else(|| {
        // The Python request also accepts minute precision (including the
        // documented 09:30Z form) and compact UTC offsets.
        [
            "%Y-%m-%dT%H:%M%#z",
            "%Y-%m-%d %H:%M%#z",
            "%Y-%m-%dT%H:%M:%S%.f%#z",
            "%Y-%m-%d %H:%M:%S%.f%#z",
        ]
        .into_iter()
        .find_map(|format| DateTime::parse_from_str(value, format).ok())
    });
    if let Some(target) = offset_target {
        return valid_target(target).map(|target| target.to_utc());
    }
    if let Some(utc) = value.strip_suffix(['Z', 'z']) {
        return valid_target(naive_datetime(utc)?).map(|target| target.and_utc());
    }
    if let Some(target) = naive_datetime(value) {
        // A wall time in a DST gap or fold has no unique instant.
        return zone
            .from_local_datetime(&valid_target(target)?)
            .single()
            .map(|target| target.to_utc());
    }
    resolve_epoch(value.parse().ok()?)
}

fn naive_datetime(value: &str) -> Option<NaiveDateTime> {
    [
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
    ]
    .into_iter()
    .find_map(|format| NaiveDateTime::parse_from_str(value, format).ok())
    .or_else(|| {
        NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .ok()?
            .and_hms_opt(0, 0, 0)
    })
}

fn resolve_epoch(value: f64) -> Option<DateTime<Utc>> {
    // Keep the legacy datetime field's seconds-or-milliseconds convention.
    let seconds = if value.abs() > 20_000_000_000.0 {
        value / 1_000.0
    } else {
        value
    };
    if !seconds.is_finite() {
        return None;
    }
    let micros = (seconds * 1_000_000.0).round() as i64;
    valid_target(DateTime::from_timestamp_micros(micros)?)
}

#[cfg(test)]
#[path = "../tests/browse/request/mod.rs"]
mod tests;
