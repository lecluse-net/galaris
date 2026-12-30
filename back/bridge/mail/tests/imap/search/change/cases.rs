#[test]
fn edit_combines_flags_and_numeric_labels_without_assuming_five_colours() {
    let identity = Reference {
        mailbox: "INBOX",
        uid_validity: 19,
        uid: 3,
    };
    let reference = format!(
        "m1_{}",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&identity).unwrap())
    );
    let edit = Edit::parse(
        json!({"message_ref": reference, "seen":true, "flagged":false}),
        Change::Flags,
        &[],
        None,
        Some((257, true)),
    )
    .unwrap();
    assert_eq!(edit.label, Some((257, true)));
    assert_eq!(edit.flagged, Some(false));
    assert_eq!(
        label_numbers("$Label257 $Label4 $LABEL257 unrelated"),
        BTreeSet::from([4, 257])
    );
    assert!(
        Edit::new(
            json!({"message_ref":reference, "mailbox":"Unrelated"}),
            Change::Move,
            &["INBOX".to_owned()],
            None,
        )
        .is_err()
    );
}
