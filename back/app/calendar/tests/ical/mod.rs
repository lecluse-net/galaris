use super::*;

#[test]
fn embedded_zone_retains_local_series_across_dst_and_roundtrips() {
    let wire = concat!(
        "BEGIN:VCALENDAR\r\nBEGIN:VTIMEZONE\r\nTZID:Custom/Example\r\n",
        "BEGIN:STANDARD\r\nDTSTART:20241027T030000\r\nTZOFFSETFROM:+0230\r\nTZOFFSETTO:+0130\r\n",
        "RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\nEND:STANDARD\r\n",
        "BEGIN:DAYLIGHT\r\nDTSTART:20240331T020000\r\nTZOFFSETFROM:+0130\r\nTZOFFSETTO:+0230\r\n",
        "RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n",
        "BEGIN:VEVENT\r\nUID:sample\r\nDTSTART;TZID=Custom/Example:20270327T090000\r\n",
        "DTEND;TZID=Custom/Example:20270327T093000\r\nRRULE:FREQ=DAILY;COUNT=3\r\n",
        "END:VEVENT\r\nEND:VCALENDAR\r\n"
    );
    let zone = chrono_tz::UTC;
    let entries = resources(wire, zone).unwrap();
    let root = parse(&entries["sample"].clone().encode()).unwrap();
    let dates = expand(
        &root,
        zone,
        "2027-03-26T00:00:00Z".parse().unwrap(),
        "2027-03-31T00:00:00Z".parse().unwrap(),
    )
    .unwrap();
    let through = wire.replace("COUNT=3", "UNTIL=20270329T063000Z");
    let last = expand(
        &parse(&through).unwrap(),
        zone,
        "2027-03-26T00:00:00Z".parse().unwrap(),
        "2027-04-04T00:00:00Z".parse().unwrap(),
    )
    .unwrap();
    assert_eq!(
        last.len(),
        3,
        "the UTC cutoff includes the last local occurrence"
    );
    assert_eq!(dates.len(), 3);
    for ((entry, item), expected) in dates.iter().zip(["07:30", "06:30", "06:30"]) {
        assert_eq!(item.start.format("%H:%M").to_string(), expected);
        assert_eq!(item.end - item.start, TimeDelta::minutes(30));
        assert_eq!(item.timezone_name, "Custom/Example");
        assert!(entry.get("DTSTART").unwrap().value.ends_with("T090000"));
    }
}

#[test]
fn large_nested_extensions_roundtrip_on_the_normal_test_stack() {
    let wire = format!(
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:test\r\nDTSTART:20270101T010000Z\r\nDESCRIPTION:{}\r\n{}{}END:VEVENT\r\nEND:VCALENDAR\r\n",
        "x".repeat(5 * 1024 * 1024 + 1),
        "BEGIN:X-EXTRA\r\n".repeat(10_000),
        "END:X-EXTRA\r\n".repeat(10_000),
    );
    let root = parse(&wire).unwrap();
    let encoded = root.clone().encode();
    let decoded = parse(&encoded).unwrap();
    assert_eq!(
        decoded.children[0].text("DESCRIPTION").len(),
        5 * 1024 * 1024 + 1
    );
    assert_eq!(encoded.matches("BEGIN:X-EXTRA").count(), 10_000);
}

#[test]
fn long_recurrences_cross_the_engines_page_boundary_without_gaps_or_duplicates() {
    let root = parse(concat!(
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:dense\r\n",
        "DTSTART:20270101T000000Z\r\nRRULE:FREQ=MINUTELY;COUNT=65538\r\n",
        "END:VEVENT\r\nEND:VCALENDAR\r\n",
    ))
    .unwrap();
    let start = "2027-01-01T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
    let mut count = 0;
    visit(
        &root,
        chrono_tz::UTC,
        start,
        start + TimeDelta::days(50),
        |_, item| {
            assert_eq!(item.start, start + TimeDelta::minutes(count));
            count += 1;
            true
        },
    )
    .unwrap();
    assert_eq!(count, 65538);
}

#[test]
fn all_day_series_preserves_local_dates_and_honors_exclusions_across_dst() {
    let zone = chrono_tz::Europe::Paris;
    let root = parse(concat!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:all-day\r\n",
        "DTSTART;VALUE=DATE:20270327\r\nDTEND;VALUE=DATE:20270328\r\n",
        "RRULE:FREQ=DAILY;COUNT=4\r\nEXDATE;VALUE=DATE:20270329\r\n",
        "END:VEVENT\r\nEND:VCALENDAR\r\n",
    ))
    .unwrap();
    let occurrences = expand(
        &root,
        zone,
        "2027-03-26T00:00:00Z".parse().unwrap(),
        "2027-04-02T00:00:00Z".parse().unwrap(),
    )
    .unwrap();
    assert_eq!(
        occurrences
            .iter()
            .map(|(_, occurrence)| occurrence.recurrence_key.as_str())
            .collect::<Vec<_>>(),
        ["D:2027-03-27", "D:2027-03-28", "D:2027-03-30"]
    );
    let (_, transition) = &occurrences[1];
    assert_eq!(transition.start_date.unwrap().to_string(), "2027-03-28");
    assert_eq!(transition.end_date.unwrap().to_string(), "2027-03-29");
    assert_eq!(transition.end - transition.start, TimeDelta::hours(23));
}

#[test]
fn preserving_unknown_fields_does_not_allow_folded_text_to_add_properties() {
    let mut root = calendar();
    let mut event = Component::new("VEVENT");
    event.set(Property::text("UID", "synthetic"));
    let text = format!("{}\nEND:VEVENT\nSUMMARY:literal", "é".repeat(90));
    event.set(Property::text("DESCRIPTION", &text));
    event.set(Property::raw("X-SYNTHETIC", "unknown"));
    root.children.push(event);
    let wire = root.encode();
    assert!(wire.lines().all(|line| line.len() <= 75));
    let reopened = parse(&wire).unwrap();
    assert_eq!(reopened.children[0].text("DESCRIPTION"), text);
    assert_eq!(reopened.children[0].text("X-SYNTHETIC"), "unknown");
    assert!(reopened.children[0].get("SUMMARY").is_none());
}
