#[test]
fn evaluation_history_retains_delivery_context_and_omits_prior_code() {
    use serde_json::json;
    let messages = (0..=21).map(|id| json!({"id":id, "text":format!("Message {id}")})).collect::<Vec<_>>();
    let history = in_zone(
        &json!({"messages":messages, "data":{"id":21, "text":"Current"}}),
        chrono_tz::UTC,
    ).unwrap();
    let lines = history.lines().filter(|line| line.starts_with("- ")).collect::<Vec<_>>();
    assert_eq!(lines.len(), 21);
    for (index, line) in lines.iter().enumerate() {
        assert_eq!(*line, format!("- Interlocutor: Message {index}"));
    }
    let input = json!({"messages":[
        {"text":"Earlier   message```sample```","time":1699999900,"sender":{"display_name":"Sam","agent_id":4},"role":"assistant"},
        {"text":"unfinished ```code","timestamp":1699999900,"role":"assistant"}],
        "data":{"text":"Test  A\n```current```","timestamp":1700000000,"sender_is_ai":true,"sender_contact_label":"Synthetic","sender_contact_id":"abc","attachments":[{"name":"sample.txt","uri":"chat://room/abc"}],"resource_uris":["chat://room/abc","data://def"]}});
    assert_eq!(
        in_zone(&input, chrono_tz::UTC).unwrap(),
        "<conversation_context>\n<history>\n- [2023-11-14 22:11 | Sam | human] Earlier message[code block omitted]\n- Interlocutor: unfinished [code block omitted]\n</history>\n\n<current_message>\n[2023-11-14 22:13 | Synthetic (contact:abc) | AI] Test A ```current``` [file: sample.txt] chat://room/abc [file] data://def\n</current_message>\n</conversation_context>"
    );
    assert_eq!(
        compact(&"é".repeat(501), true),
        "é".repeat(501)
    );
}
