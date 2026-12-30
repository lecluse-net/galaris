use super::*;

#[test]
fn provider_extensions_follow_actual_storage_and_preserve_unbounded_native_text() {
    let wire = |text: &str| {
        let mut root = ical::calendar();
        let mut event = Component::new("VEVENT");
        event.set(Property::text("UID", "long"));
        event.set(Property::raw("DTSTART", "20400101T090000Z"));
        event.set(Property::raw("DTEND", "20400101T093000Z"));
        event.set(Property::text("DESCRIPTION", text));
        event.set(Property::text("X-LOCAL", "retained"));
        root.children.push(event);
        root.encode()
    };
    let large = wire(&"x".repeat(300_001));
    let content = (0..1000)
        .map(|i| ical::digest(&i.to_string()))
        .collect::<String>();
    let dense = wire(&content);
    for google in [true, false] {
        for original in [&large, &dense] {
            let payload = encode(original.as_bytes(), google).unwrap();
            if google {
                let parts = payload["extendedProperties"]["private"]
                    .as_object()
                    .unwrap();
                assert!(parts.values().all(|v| v.as_str().unwrap().len() <= 1024));
                if original == &dense {
                    assert_eq!(envelope(&payload, true).unwrap()["mirrored"], true);
                }
            }
            assert_eq!(decode(&payload, google, &[]).unwrap(), original.as_bytes());
        }
    }
    let packed = pack(&json!({"comment":&content[..30000]})).unwrap();
    let fields = google_parts(&packed).unwrap();
    assert!(fields.as_object().unwrap().len() > 20);
    let google = json!({"extendedProperties":{"private":fields}});
    assert_eq!(
        envelope(&google, true).unwrap()["comment"],
        &content[..30000]
    );
}

#[test]
fn both_api_formats_preserve_the_local_uid_and_original_resource() {
    let content=b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:local\r\nDTSTART:20400101T090000Z\r\nDTEND:20400101T093000Z\r\nSUMMARY:Synthetic\r\nX-FUTURE-PROPERTY:kept\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    for google in [true, false] {
        let mut wire = encode(content, google).unwrap();
        wire[if google { "iCalUID" } else { "iCalUId" }] = json!("remote");
        assert_eq!(decode(&wire, google, &[]).unwrap(), content);
        wire[if google { "summary" } else { "subject" }] = json!("Provider edit");
        let updated = String::from_utf8(decode(&wire, google, &[]).unwrap()).unwrap();
        assert!(updated.contains("SUMMARY:Provider edit"));
        assert!(updated.contains("UID:local"));
        assert!(updated.contains("X-FUTURE-PROPERTY:kept"));
    }
}

#[test]
fn graph_series_uses_its_windows_zone_and_preserves_a_cancelled_instance() {
    let event = json!({
        "id":"graph-master","iCalUId":"synthetic-series","subject":"Synthetic",
        "start":{"dateTime":"2027-03-21T08:00:00","timeZone":"UTC"},
        "end":{"dateTime":"2027-03-21T08:30:00","timeZone":"UTC"},
        "recurrence":{
            "pattern":{"type":"weekly","interval":1,"daysOfWeek":["sunday"],"firstDayOfWeek":"monday"},
            "range":{"type":"numbered","numberOfOccurrences":3,"recurrenceTimeZone":"W. Europe Standard Time"}
        },
        "cancelledOccurrences":["synthetic.2027-03-28"],
        "exceptionOccurrences":[]
    });
    let content = decode(&event, false, &[]).unwrap();
    let calendar = ical::parse(std::str::from_utf8(&content).unwrap()).unwrap();
    let times = ical::expand(
        &calendar,
        chrono_tz::UTC,
        "2027-03-20T00:00:00Z".parse().unwrap(),
        "2027-04-06T00:00:00Z".parse().unwrap(),
    )
    .unwrap();
    let times = times
        .iter()
        .map(|(_, event)| event.start.to_rfc3339())
        .collect::<Vec<_>>();
    assert_eq!(
        times,
        ["2027-03-21T08:00:00+00:00", "2027-04-04T07:00:00+00:00"]
    );
    assert!(
        encode(&content, false).is_err(),
        "an atomic Graph write must not discard a series"
    );
}
