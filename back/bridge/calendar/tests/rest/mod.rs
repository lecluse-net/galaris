use super::*;

#[test]
fn item_requests_cannot_leave_their_bound_native_collection() {
    let provider = Provider::new(true, "synthetic", &crate::CALENDAR_TEST_CODEC);
    let base =
        Url::parse("https://www.googleapis.com/calendar/v3/calendars/owned/events").unwrap();
    assert!(
        provider
            .item(
                &base,
                "https://www.googleapis.com/calendar/v3/calendars/owned/events/item"
            )
            .is_ok()
    );
    for url in [
        "https://www.googleapis.com/calendar/v3/calendars/other/events/item",
        "https://www.googleapis.com/calendar/v3/calendars/owned/events/../item",
        "https://www.googleapis.com/calendar/v3/calendars/owned/events/item?alt=media",
        "https://unrelated.example.invalid/calendar/v3/calendars/owned/events/item",
    ] {
        assert!(provider.item(&base, url).is_err());
    }
}
