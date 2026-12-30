use super::*;

#[test]
fn join_preserves_nested_alarms_and_folded_exception_lines_without_a_second_envelope() {
    let master =
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:one\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let exception = concat!(
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:one\r\nRECURRENCE-ID:20400101T090000Z\r\n",
        "DESCRIPTION:contents\r\n END:VEVENT\r\nBEGIN:VALARM\r\nTRIGGER:-PT15M\r\n",
        "END:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    );
    let joined = join(master.into(), vec![exception.into()]).unwrap();
    assert_eq!(scan(&joined).unwrap().events.len(), 2);
    assert_eq!(joined.matches("BEGIN:VCALENDAR").count(), 1);
    assert!(joined.contains("DESCRIPTION:contents\r\n END:VEVENT"));
    assert!(joined.contains("BEGIN:VALARM\r\nTRIGGER:-PT15M\r\nEND:VALARM"));
    assert!(join(master.into(), vec!["BEGIN:VCALENDAR\nEND:VEVENT\n".into()]).is_err());
}
