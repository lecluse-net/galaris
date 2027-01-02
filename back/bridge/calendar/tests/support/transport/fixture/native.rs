use super::*;
use serde_json::{Value, json};

const LOCAL: &str = "aaaaaaaaaaaa4aaabaaaaaaaaaaaaaaa";

fn peer(google: bool) -> impl FnMut(Outgoing) -> Incoming {
    let rows = if google { "items" } else { "value" };
    let tag = if google { "etag" } else { "@odata.etag" };
    let title = if google { "summary" } else { "subject" };
    let mut event = None::<Value>;
    move |request| {
        assert_eq!(request.headers()[header::AUTHORIZATION], "Bearer synthetic");
        let url = request.url();
        assert_eq!(
            url.host_str(),
            Some(if google {
                "www.googleapis.com"
            } else {
                "graph.microsoft.com"
            })
        );
        if !google {
            assert!(
                request.headers()["prefer"]
                    .to_str()
                    .unwrap()
                    .contains("ImmutableId")
            );
        }
        let path = url.path();
        if path.ends_with("/calendarList") || path.ends_with("/calendars") {
            assert_eq!(request.method(), Method::GET);
            return reply(
                200,
                json!({(rows):[
                    {"id":"test","accessRole":"owner","canEdit":true},
                    {"id":"readonly","accessRole":"reader","canEdit":false}
                ]})
                .to_string(),
            );
        }
        assert!(path.contains("/calendars/test/events"));
        match *request.method() {
            Method::GET if path.ends_with("/events") => {
                let objects = event.iter().collect::<Vec<_>>();
                if url.query_pairs().any(|(key, _)| key == "$filter") {
                    assert!(!google);
                    assert!(url.query().unwrap().contains(LOCAL));
                }
                return reply(200, json!({(rows):objects}).to_string());
            }
            Method::POST => {
                assert!(event.is_none());
                let mut data: Value = serde_json::from_slice(content(&request)).unwrap();
                assert_eq!(data[if google { "id" } else { "transactionId" }], LOCAL);
                assert_eq!(data[title], "Fixture");
                if !google {
                    assert!(
                        data["singleValueExtendedProperties"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|p| p["value"] == LOCAL)
                    );
                    data["id"] = json!("graph-ID");
                }
                data[tag] = json!(r#""v1""#);
                event = Some(data);
            }
            Method::GET => {
                if event.is_none() {
                    return reply(404, "");
                }
            }
            Method::PATCH => {
                let patch: Value = serde_json::from_slice(content(&request)).unwrap();
                assert_eq!(request.headers()[header::IF_MATCH], r#""v1""#);
                assert_eq!(patch[title], "Changed");
                for key in ["start", "end", "description", "body", "location"] {
                    assert!(patch.get(key).is_none(), "unexpected PATCH field {key}");
                }
                let current = event.as_mut().unwrap();
                current
                    .as_object_mut()
                    .unwrap()
                    .extend(patch.as_object().unwrap().clone());
                current[tag] = json!(r#""v2""#);
            }
            Method::DELETE => {
                assert_eq!(request.headers()[header::IF_MATCH], r#""v2""#);
                assert!(event.take().is_some());
                return reply(204, "");
            }
            _ => panic!("unexpected calendar request"),
        }
        reply(200, event.as_ref().unwrap().to_string())
    }
}

#[tokio::test]
async fn native_calendars_reconcile_creations_preserve_remote_fields_and_fence_edits() {
    for (kind, root) in [
        ("google", "https://www.googleapis.com/calendar/v3/"),
        ("microsoft", "https://graph.microsoft.com/v1.0/me/"),
    ] {
        exercise(peer(kind == "google"), async {
            let provider = Provider::new(kind, Authorization::Bearer("synthetic"), &crate::CALENDAR_TEST_CODEC).unwrap();
            let calendars = provider
                .discover(&parse_https(root).unwrap())
                .await
                .unwrap();
            assert_eq!(calendars.len(), 2);
            assert!(calendars[0].writable && !calendars[1].writable);
            let base = &calendars[0].href;
            let item = provider
                .item(
                    base,
                    &format!("{base}/aaaaaaaa-aaaa-4aaa-baaa-aaaaaaaaaaaa.ics"),
                )
                .unwrap();
            let series = ICS.replace("SUMMARY:", "RRULE:FREQ=DAILY;COUNT=3\r\nSUMMARY:");
            assert!(matches!(
                provider.put(&item, series.as_bytes(), None).await,
                Err(caldav::Error::InvalidResponse)
            ));
            let created = provider.put(&item, ICS.as_bytes(), None).await.unwrap();
            // The local URI also resolves the remote object after a lost POST reply.
            let initial = provider.fetch(&item).await.unwrap().unwrap();
            assert_eq!(initial.final_url, created.final_url);
            assert_eq!(initial.content, ICS.as_bytes());
            let actual = &initial.final_url;
            let update = ICS.replace("Fixture", "Changed");
            assert!(matches!(
                provider
                    .put(actual, update.as_bytes(), Some(r#""stale""#))
                    .await,
                Err(caldav::Error::Conflict)
            ));
            provider
                .put(actual, update.as_bytes(), Some(r#""v1""#))
                .await
                .unwrap();
            let snapshot = provider.changes(base, None).await.unwrap();
            assert!(snapshot.full && snapshot.token.is_none());
            assert_eq!(snapshot.changes.len(), 1);
            let current = &snapshot.changes[0];
            assert_eq!(&current.href, actual);
            assert_eq!(current.content.as_deref(), Some(update.as_bytes()));
            assert_eq!(current.etag.as_deref(), Some(r#""v2""#));
            provider
                .remove(actual, current.etag.as_deref().unwrap())
                .await
                .unwrap();
            assert!(provider.fetch(actual).await.unwrap().is_none());
        })
        .await;
    }
}

#[tokio::test]
async fn pagination_stays_in_the_admitted_collection_and_never_accepts_partial_data() {
    let root = parse_https("https://graph.microsoft.com/v1.0/me/").unwrap();
    let provider = Provider::new("microsoft", Authorization::Bearer("synthetic"), &crate::CALENDAR_TEST_CODEC).unwrap();
    for target in [
        "https://untrusted.example.test/capture",
        "https://graph.microsoft.com/v1.0/me/other",
    ] {
        let mut first = true;
        exercise(
            move |_| {
                assert!(std::mem::take(&mut first));
                reply(
                    200,
                    json!({"value":[],"@odata.nextLink":target}).to_string(),
                )
            },
            async {
                assert!(matches!(
                    provider.discover(&root).await,
                    Err(caldav::Error::OutsideCollection)
                ));
            },
        )
        .await;
    }
    let mut first = true;
    let handler = move |request: Outgoing| {
        if std::mem::take(&mut first) {
            reply(200,json!({"value":[{"id":"test"}],"@odata.nextLink":"https://graph.microsoft.com/v1.0/me/calendars?next=1"}).to_string())
        } else {
            assert_eq!(request.url().query(), Some("next=1"));
            reply(200, "{}")
        }
    };
    exercise(handler, async {
        assert!(matches!(
            provider.discover(&root).await,
            Err(caldav::Error::InvalidResponse)
        ));
    })
    .await;
}

#[tokio::test]
async fn renaming_an_imported_google_event_keeps_calendar_default_reminders() {
    exercise(
        |request| match *request.method() {
            Method::GET => reply(
                200,
                json!({
                    "id":"external","etag":"v1","iCalUID":"fixture@example.test",
                    "summary":"Original","reminders":{"useDefault":true},
                    "start":{"dateTime":"2026-11-15T12:00:00Z"},
                    "end":{"dateTime":"2026-11-15T13:00:00Z"}
                })
                .to_string(),
            ),
            Method::PATCH => {
                let patch: Value = serde_json::from_slice(content(&request)).unwrap();
                assert_eq!(patch["summary"], "Fixture");
                assert!(
                    patch.get("reminders").is_none(),
                    "a title edit disabled calendar reminders"
                );
                reply(200, r#"{"id":"external","etag":"v2"}"#)
            }
            _ => panic!("a rename requires a conditional patch"),
        },
        async {
            let item = parse_https(
                "https://www.googleapis.com/calendar/v3/calendars/test/events/external",
            )
            .unwrap();
            let api = Provider::new("google", Authorization::Bearer("synthetic"), &crate::CALENDAR_TEST_CODEC).unwrap();
            api.put(&item, ICS.as_bytes(), Some("v1")).await.unwrap();
        },
    )
    .await;
}
