use super::*;

#[test]
fn reporting_month_respects_local_boundaries_and_offset_changes() {
    let now = "2026-03-31T23:30:00Z".parse().unwrap();
    let timezone = chrono_tz::Europe::Paris;
    let month = Month::parse(Some("2026-03"), timezone, now).unwrap();
    assert_eq!(month.current, "2026-04");
    assert_eq!(
        month.previous_start,
        "2026-01-31T23:00:00Z".parse::<DateTime<Utc>>().unwrap()
    );
    assert_eq!(
        month.start,
        "2026-02-28T23:00:00Z".parse::<DateTime<Utc>>().unwrap()
    );
    assert_eq!(
        month.end,
        "2026-03-31T22:00:00Z".parse::<DateTime<Utc>>().unwrap()
    );
    assert_eq!(
        Month::parse(None, timezone, now).unwrap().selected,
        "2026-04"
    );
}

#[test]
fn reporting_month_rejects_noncanonical_values_and_calendar_overflows() {
    let now = "2026-03-31T23:30:00Z".parse().unwrap();
    for invalid in [
        "", "2026-7", "2026-00", "2026-13", "0000-06", "0001-01", "9999-12", "éé-07",
    ] {
        assert!(Month::parse(Some(invalid), chrono_tz::UTC, now).is_err());
    }
    assert!(matches!(
        Month::parse(Some("0001-01"), chrono_tz::Europe::Paris, now),
        Err(InvalidMonth::Overflow)
    ));
    assert!(matches!(
        Month::parse(Some("0001-01"), chrono_tz::UTC, now),
        Err(InvalidMonth::Year(0))
    ));
}

#[test]
fn decimal_unicode_year_keeps_the_request_spelling_without_shifting_the_month() {
    let now = "2026-03-31T23:30:00Z".parse().unwrap();
    let timezone = chrono_tz::Europe::Paris;
    let ordinary = Month::parse(Some("2062-07"), timezone, now).unwrap();
    for selected in ["٢٠6٢-07", "𝟚𝟘𝟞𝟚-07"] {
        let month = Month::parse(Some(selected), timezone, now).unwrap();
        assert_eq!(month.selected, selected);
        assert_eq!(month.start, ordinary.start);
        assert_eq!(month.end, ordinary.end);
        assert_eq!(month.previous_start, ordinary.previous_start);
    }
    assert!(matches!(
        Month::parse(Some("٢٠6٢-٠٧"), timezone, now),
        Err(InvalidMonth::Format)
    ));
}
