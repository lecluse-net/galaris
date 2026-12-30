use super::*;

#[test]
fn monthly_cycles_keep_the_anchor_calendar_day_across_utc_midnight() {
    let instant = |text: &str| text.parse::<DateTime<Utc>>().unwrap();
    for (cycle, after, expected) in [
        (
            "R3/2026-03-01T00:15:00+02:00/P1M",
            "2026-03-10T00:00:00Z",
            "2026-03-31T22:15:00Z",
        ),
        (
            "R3/P1M/2026-03-01T00:15:00+02:00",
            "2026-01-15T00:00:00Z",
            "2026-01-31T22:15:00Z",
        ),
        (
            "R3/2026-02-28T23:15:00-03:00/P1M",
            "2026-03-10T00:00:00Z",
            "2026-03-29T02:15:00Z",
        ),
    ] {
        assert_eq!(
            next_cycle(cycle, instant(after)),
            Some(Deadline::At(instant(expected))),
            "{cycle}"
        );
    }
}

#[test]
fn editor_waits_share_literal_validation_and_the_first_elapsed_deadline() {
    let instant = |text: &str| text.parse::<DateTime<Utc>>().unwrap();
    let anchor = instant("2028-01-31T12:00:00Z");
    let values = json!({"due":{"type":"datetime","value":"2028-02-01T04:30:00+02:00"}});
    for (setting, expected) in [
        (json!({"delay_seconds":1}), "2028-01-31T12:00:01Z"),
        (
            json!({"time_duration":"P1MT0.5S"}),
            "2028-02-29T12:00:00.500Z",
        ),
        (json!({"time_cycle":"R3/PT2M"}), "2028-01-31T12:02:00Z"),
        (
            json!({"time_cycle":"R3/2028-01-01T10:00:00Z/P1M"}),
            "2028-02-01T10:00:00Z",
        ),
        (
            json!({"time_cycle":"R3/P1M/2028-04-30T00:00:00Z"}),
            "2028-02-29T00:00:00Z",
        ),
        (
            json!({"time_cycle":"R/2000-01-01T00:00:00Z/PT0.001S"}),
            "2028-01-31T12:00:00Z",
        ),
        (
            json!({"at":"2028-02-01T00:30:00-02:00"}),
            "2028-02-01T02:30:00Z",
        ),
        (json!({"date_variable":"due"}), "2028-02-01T02:30:00Z"),
    ] {
        expression(&setting).unwrap();
        let config = serde_json::from_value(setting.clone()).unwrap();
        assert_eq!(
            due(&config, &values, anchor),
            Some(Deadline::At(instant(expected))),
            "{setting}"
        );
    }
    for cycle in [
        "R0/PT1S",
        "R0/PT1H",
        "R2/2028-01-01T00:00:00Z/P1D",
        "R2/2000-01-01T00:00:00Z/P1M",
        "R/PT2S/2000-01-01T00:00:00Z",
    ] {
        assert_eq!(
            next_cycle(cycle, anchor),
            Some(Deadline::Exhausted),
            "{cycle}"
        );
    }
    for invalid in [
        json!({"delay_seconds":0}),
        json!({"date_variable":"unknown.name"}),
        json!({"time_duration":"P"}),
        json!({"time_cycle":"R/PT0S"}),
        json!({"time_duration":"PT1S","delay_seconds":2}),
    ] {
        assert!(expression(&invalid).is_none());
    }
    assert!(next_cycle("R2/2028-01-01T00:00:00Z/PT0S", anchor).is_none());
    assert!(next_cycle("R-1/PT1H", anchor).is_none());
}

#[test]
fn historical_date_profiles_distinguish_anchors_deadlines_and_data_defaults() {
    let utc = date("2028-05-04T10:00:00Z", DateProfile::Anchor);
    assert!(utc.is_some());
    for alias in [
        "20280504T120000+0200",
        "2028-W18-4T12:00:00+02",
        "2028-05-04X12:00:00+01:60",
        "2028-05-04T10:00:00+00:00:00.5",
    ] {
        assert_eq!(date(alias, DateProfile::Anchor), utc, "{alias}");
        assert!(!deadline(alias), "{alias}");
    }
    for literal in [
        "2028-05-04t10:00z",
        "2028-05-04T10:00:00−00:00",
        "1710000000",
        "300000000000000.125",
        "-62135596800000.01",
    ] {
        assert!(deadline(literal), "{literal}");
        assert!(!data_datetime(literal), "{literal}");
    }
    assert!(data_datetime("2028-02-29T13:02:54.001002+05:45"));
    for literal in [
        "0000-01-01T10:00:00Z",
        "2027-02-29T10:00:00Z",
        "2028-05-04T10:00:00",
        "2028-05-04T10:00:60Z",
        "2028-05-04T10::00Z",
        "2028-05-04T23:59:59+24:00",
        "300000000000000",
    ] {
        assert!(date(literal, DateProfile::Anchor).is_none(), "{literal}");
        assert!(!deadline(literal), "{literal}");
    }
}

#[test]
fn cycles_require_elapsed_time_and_keep_the_exact_historical_literal() {
    for value in [
        "R9/2028-02-29T12:15:00Z/P1M",
        "R/PT3H/2028-05-04T22:15:00+05:45",
        "R6/2028-05-04T13:00:00+02:00/2028-05-04T11:01:00Z",
        "R/2028-05-04T24Z/2028-05-05T00:00:00.000001Z",
    ] {
        assert_eq!(
            literal("timeCycle", value, false),
            Some(("time_cycle", json!(value)))
        );
    }
    for value in [
        "R/2028-05-04T12:00:00+01:00/2028-05-04T11:00:00Z",
        "R/2028-05-04T12:00:01+01:00/2028-05-04T11:00:00Z",
        "R/2028-05-04T12:00:00.0000010Z/2028-05-04T12:00:00.0000019Z",
        "R/P1M/2028-05-04T12:00:00",
        "R/2028-05-04T12:00:00Z/PT0S",
        "R/PT1S/",
    ] {
        assert!(literal("timeCycle", value, false).is_none(), "{value}");
    }
}
