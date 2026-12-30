use super::*;

#[test]
fn event_launch_occurrence_changes_use_effective_local_dates() {
    let mut document = ical::parse(concat!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:sample\r\n",
        "DTSTART;VALUE=DATE:20260328\r\nDTEND;VALUE=DATE:20260329\r\n",
        "RRULE:FREQ=DAILY;COUNT=4\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )).unwrap();
    let data = Update {
        scope: Scope::Occurrence,
        recurrence_key: Some("D:2026-03-28".to_owned()),
        start: Some(Temporal::from_key("D:2026-03-29").unwrap()),
        end: Some(Temporal::from_key("D:2026-03-30").unwrap()),
        location: Some("Room A".to_owned()),
        ..Update::default()
    };
    let zone = chrono_tz::Europe::Paris;
    for _ in 0..2 {
        update_content(&mut document, &data, zone).unwrap();
        assert_eq!(document.children.len(), 2);
        let exception = &document.children[1];
        assert_eq!(exception.text("LOCATION"), "Room A");
        let (start, end) = ical::range(exception, zone).unwrap();
        assert_eq!(start, data.start.unwrap());
        assert_eq!(end, data.end.unwrap());
    }
}

#[test]
fn outbox_hash_matches_python_for_folded_recurring_reminders() {
    // Generated with icalendar 7.3.0 and Calendar's _digest_parts. A
    // different hash makes an acknowledged upload look like a conflict.
    let data: Create = serde_json::from_value(serde_json::json!({
        "uid":"test-meeting","summary":"Synthetic meeting","timezone":"UTC",
        "description":format!("{}{}", "A".repeat(61), ",é".repeat(5)),
        "start":"2030-01-07","end":"2030-01-08","reminder_minutes_before":90,
        "rrule":"INTERVAL=2;COUNT=4;FREQ=WEEKLY","rdates":["2030-01-07","2030-01-08"]
    }))
    .unwrap();
    let resource = create_content(&data, chrono_tz::UTC).unwrap();
    assert_eq!(
        ical::content_hash(&resource),
        "02b2e3eb0147454373bdbd556c5ea68c6afda7c6a147b985ce7fa3c78493c8c9"
    );
}
