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
