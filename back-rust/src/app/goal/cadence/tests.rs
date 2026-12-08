use super::*;
use serde_json::json;

fn time(value: &str) -> DateTime<Utc> {
    value.parse().unwrap()
}

fn cadence(anchor: &str, frequency: &str) -> Cadence {
    serde_json::from_value(json!({
        "start_at": anchor, "frequency": frequency, "timezone": "Europe/Paris"
    }))
    .unwrap()
}

#[test]
fn goal_recurrence_skips_nonexistent_and_short_month_dates_without_clock_drift() {
    let daily = cadence("2026-03-28T02:30:00+01:00", "DAILY");
    assert_eq!(
        daily.next(time("2026-03-28T01:30:00Z"), false),
        Some(time("2026-03-30T00:30:00Z"))
    );
    let normal = cadence("2026-03-28T09:00:00+01:00", "DAILY");
    assert_eq!(
        normal.next(time("2026-03-28T08:00:00Z"), false),
        Some(time("2026-03-29T07:00:00Z"))
    );
    let monthly = cadence("2026-01-31T09:00:00+01:00", "MONTHLY");
    assert_eq!(
        monthly.next(time("2026-02-01T00:00:00Z"), true),
        Some(time("2026-03-31T07:00:00Z"))
    );
}

#[test]
fn goal_recurrence_keeps_fold_and_python_passage_identity() {
    let weekly = cadence("2026-10-25T02:30:00+01:00", "WEEKLY");
    let instant = time("2026-10-25T01:30:00Z");
    assert_eq!(
        weekly.next(time("2026-10-25T00:30:00Z"), true),
        Some(instant)
    );
    assert_eq!(
        passage_id(Uuid::nil(), instant),
        Uuid::new_v5(&Uuid::nil(), b"2026-10-25T01:30:00+00:00")
    );
    let precise = time("2026-10-25T01:30:00.027Z");
    assert_eq!(
        passage_id(Uuid::nil(), precise),
        Uuid::new_v5(&Uuid::nil(), b"2026-10-25T01:30:00.027000+00:00")
    );
}
