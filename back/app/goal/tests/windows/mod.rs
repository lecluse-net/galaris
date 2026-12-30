use super::*;
use serde_json::json;

#[test]
fn many_windows_and_duplicate_days_keep_the_last_opening() {
    assert_eq!(clock("9:30"), clock("09:30"));
    assert!(clock("24:61").is_none());
    let mut schedules = vec![
        Window {
            weekdays: vec![0; 8],
            start_time: "01:00".to_owned(),
            end_time: "02:00".to_owned()
        };
        50
    ];
    schedules.push(Window {
        weekdays: vec![1],
        start_time: "13:00".to_owned(),
        end_time: "14:00".to_owned(),
    });
    let at = "2026-03-03T13:30:00Z".parse().unwrap();
    assert!(open(true, &schedules, at, chrono_tz::UTC));
}

#[test]
fn tree_intersects_overnight_windows_and_honours_independent_pauses() {
    let config: Runtime = serde_json::from_value(json!({
        "globally_paused":true, "goals_paused":false, "schedule_enabled":true,
        "schedule":[{"weekdays":[0],"start_time":"22:00","end_time":"03:00"}]
    }))
    .unwrap();
    let now = "2026-01-05T20:00:00Z".parse::<DateTime<Utc>>().unwrap();
    let zone = chrono_tz::Europe::Paris;
    let status = config.status(false, now, zone);
    assert_eq!(status["inactive_reason"], "OUTSIDE_SCHEDULE");
    assert_eq!(status["next_active_at"], "2026-01-05T21:00:00Z");
    let mut row = Projection {
        node: json!({}),
        schedule: json!([{"weekdays":[1],"start_time":"01:00","end_time":"04:00"}]),
        schedule_enabled: true,
        next_cycle_at: Some(now),
        manual_run_requested_at: None,
        is_weekly_retrospective: false,
    };
    let next = config.projection(&row, now, zone).unwrap();
    assert_eq!(json!(next), "2026-01-06T00:00:00Z");
    assert_eq!(config.status(true, next, zone)["is_active"], true);
    row.manual_run_requested_at = Some(now);
    assert_eq!(config.projection(&row, now, zone), Some(now));
    row.is_weekly_retrospective = true;
    assert_eq!(config.projection(&row, now, zone), None);
}
