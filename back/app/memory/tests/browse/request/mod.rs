use super::*;
use serde_json::json;

#[test]
fn browse_wire_keeps_frontend_defaults_and_rejects_bad_bounds() {
    let request: BrowseRequest = serde_json::from_value(json!({
        "agent_id": 3,
        "hybrid": true,
        "temporal": {"target_at": "2027-09-27T09:30Z", "lookahead_hours": 0},
        "node_kinds": ["document"],
        "sort_by": "last_accessed_at",
        "memory_role": "ordinary"
    }))
    .unwrap();
    assert!(request.validate());
    assert_eq!(
        (request.limit, request.offset, request.sort_desc),
        (8, 0, true)
    );
    assert_eq!(request.node_kinds[0].as_str(), "document");
    assert_eq!(request.sort_by.unwrap().as_str(), "last_accessed_at");
    assert_eq!(request.memory_role.unwrap().as_str(), "ordinary");
    let window = request.temporal_window(Utc::now(), 24).unwrap().unwrap();
    assert_eq!(window.start.to_rfc3339(), "2027-09-27T09:30:00+00:00");
    assert_eq!(window.end, window.start);

    let wide: BrowseRequest = serde_json::from_value(json!({
        "agent_id":1,"limit":501,"keyword":"x".repeat(101),"query":"q".repeat(4001),
        "hybrid":true,"temporal":{"lookahead_hours":745}
    }))
    .unwrap();
    assert!(wide.validate());
    let window = wide.temporal_window(Utc::now(), 0).unwrap().unwrap();
    assert_eq!((window.end - window.start).num_hours(), 745);
    let impossible: BrowseRequest = serde_json::from_value(json!({
        "agent_id":1,"temporal":{"lookahead_hours":i64::MAX}
    }))
    .unwrap();
    assert!(impossible.temporal_window(Utc::now(), 0).is_err());
    for invalid in [
        json!({"agent_id": 0}),
        json!({"agent_id": 1, "limit": 0}),
        json!({"agent_id": 1, "offset": -1}),
        json!({"agent_id": 1, "temporal": {"lookahead_hours": -1}}),
    ] {
        let request: BrowseRequest = serde_json::from_value(invalid).unwrap();
        assert!(!request.validate());
    }
    for invalid in [
        json!({"agent_id": 1, "sort_by": "revision"}),
        json!({"agent_id": 1, "node_kinds": ["topic"]}),
        json!({"agent_id": 1, "temporal": {"lookahead_hours": true}}),
        json!({"agent_id": 1, "temporal": {"timezone": "Europe/Paris"}}),
    ] {
        assert!(serde_json::from_value::<BrowseRequest>(invalid).is_err());
    }
}

#[test]
fn browse_calendar_requires_an_offset_for_dst_gaps_and_folds() {
    let zone = chrono_tz::Europe::Paris;
    assert!(resolve_text("2027-03-28T02:30", zone).is_none());
    assert!(resolve_text("2027-10-31T02:30", zone).is_none());
    assert!(resolve_text("0001-01-01T00:00:00Z", zone).is_none());
    assert!(resolve_text("9999-12-31T23:59:59Z", zone).is_none());
    assert!(resolve_text("2016-12-31T23:59:60Z", zone).is_none());
    assert!(resolve_text("2027-02-30T09:30", zone).is_none());
    let winter = resolve_text("2027-12-21T09:30", zone).unwrap();
    assert_eq!(winter.to_rfc3339(), "2027-12-21T08:30:00+00:00");
    let first = resolve_text("2027-10-31T02:30+02:00", zone).unwrap();
    let second = resolve_text("2027-10-31T02:30+01:00", zone).unwrap();
    assert_eq!(second - first, TimeDelta::hours(1));
    assert_eq!(
        resolve_epoch(1_700_000_000.0),
        resolve_epoch(1_700_000_000_000.0)
    );
}
