#[test]
fn runtime_replays_late_snapshots_and_all_delta_blocks() {
    let mut draft = Draft::default();
    for index in 0..513 {
        draft.push(Fragment {
            stream_id: Some(index.to_string()),
            snapshot: false,
            text: "é".repeat(1024),
        });
    }
    draft.push(Fragment {
        stream_id: Some("0".into()),
        snapshot: true,
        text: "Updated".into(),
    });
    draft.push(Fragment {
        stream_id: Some("512".into()),
        snapshot: false,
        text: "終".into(),
    });
    assert_eq!(
        draft.finish(),
        format!("Updated{}終", "é".repeat(512 * 1024))
    );
}
