use super::*;
use serde_json::json;

fn instant(value: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(value).unwrap().to_utc()
}

#[test]
fn active_minute_preserves_the_exact_start() {
    let start = instant("2026-09-27T09:42:53.123456789Z");
    assert_eq!(next_match(&json!({"hour":9}), start, start, chrono_tz::UTC), Some(start));
    assert_eq!(next_match(&json!({"hour":8}), start, start, chrono_tz::UTC), None);
}

#[test]
fn local_minutes_include_the_end_and_honor_historical_second_offsets() {
    for (zone, anchor, from, until) in [
        (chrono_tz::UTC, json!({"month":2,"day":29}),
            "2028-02-28T23:59:39Z", "2028-02-29T00:00:00Z"),
        (chrono_tz::Europe::Paris, json!({"hour":9,"minute":0}),
            "1900-01-01T08:50:38Z", "1900-01-01T08:50:39Z"),
    ] {
        let start = instant(from);
        let end = instant(until);
        assert_eq!(next_match(&anchor, start, end, zone), Some(end));
        assert_eq!(next_match(&anchor, start, end - TimeDelta::nanoseconds(1), zone), None);
    }
}

#[test]
fn gaps_skip_nonexistent_minutes_and_folds_compare_utc_instants() {
    for (zone, anchor, from, until, expected) in [
        (chrono_tz::Europe::Paris, json!({"hour":2,"minute":30}),
            "2026-03-29T00:00:00Z", "2026-03-29T22:00:00Z", None),
        (chrono_tz::Europe::Paris, json!({"hour":2,"minute":30}),
            "2026-10-25T00:45:00Z", "2026-10-25T02:00:00Z", Some("2026-10-25T01:30:00Z")),
        (chrono_tz::Australia::Lord_Howe, json!({"hour":1,"minute":40}),
            "2026-04-04T14:50:00Z", "2026-04-04T15:15:00Z", Some("2026-04-04T15:10:00Z")),
        (chrono_tz::Antarctica::Casey, json!({"minute":30}),
            "2020-03-07T14:45:00Z", "2020-03-07T17:00:00Z", Some("2020-03-07T15:30:00Z")),
    ] {
        assert_eq!(next_match(&anchor, instant(from), instant(until), zone), expected.map(instant));
    }
}

#[test]
fn validates_partial_fields_without_inventing_a_match() {
    let from = instant("2027-02-28T00:00:00Z");
    let until = instant("2027-03-01T00:00:00Z");
    for invalid in [json!({}), json!({"day":null}), json!({"day":false}), json!({"day":1.0}),
        json!({"hour":24}), json!({"weekday":0}), json!({"month":2,"day":29}),
        json!({"hour":9,"timezone":"UTC"}), json!({"month":2,"day":31})] {
        assert_eq!(next_match(&invalid, from, until, chrono_tz::UTC), None, "{invalid}");
    }
    assert_eq!(next_match(&json!({"weekday":1,"hour":0,"minute":0}), from, until,
        chrono_tz::UTC), Some(until));
    assert_eq!(next_match(&json!({"hour":0}), until, from, chrono_tz::UTC), None);
    assert_eq!(next_match(&json!({"hour":0}), DateTime::<Utc>::MAX_UTC,
        DateTime::<Utc>::MAX_UTC, chrono_tz::Europe::Paris), None);
}
