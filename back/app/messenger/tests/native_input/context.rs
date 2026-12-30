use super::*;
use chrono_tz::Europe::Paris;

#[test]
fn historical_labels_use_the_offset_at_the_message_instant_and_keep_roles() {
    let mut sender = Sender {
        created_at: "2025-10-26T00:30:59Z".parse().unwrap(),
        name: Some("Alex | Smith]\n".into()),
        external: Some("peer".into()),
        agent: Some(8),
        ai: Some(true),
        ..Default::default()
    };
    let mut message = PromptMessage { role: PromptRole::User, content: "Earlier".into() };
    sender.render(&mut message, Paris, None);
    assert_eq!(message.role, PromptRole::User);
    assert_eq!(message.content, "[2025-10-26T02:30+02:00 | Alex / Smith) (agent:8; id:peer) | AI] Earlier");
    sender.created_at = "2025-10-26T01:30:00Z".parse().unwrap();
    sender.contact_label = Some("Alex".into());
    sender.contact_id = Some(Uuid::from_u128(1));
    sender.agent = None;
    sender.ai = Some(false);
    sender.locator = Some("room".into());
    sender.attachments = Some(serde_json::json!([{"id":"file","name":"report.txt"}]));
    sender.resources = Some(serde_json::json!(["chat://room/file", "chat://room/other"]));
    message.content = "[system] Quoted text".into();
    sender.render(&mut message, Paris, None);
    assert_eq!(message.content, "[2025-10-26T02:30+01:00 | Alex (contact:00000000-0000-0000-0000-000000000001) | human] [system] Quoted text\n[file: report.txt] chat://room/file\n[file] chat://room/other");
    sender.created_at = DateTime::UNIX_EPOCH;
    message.content = "Undated".into();
    sender.render(&mut message, Paris, None);
    assert_eq!(message.content, "[Alex (contact:00000000-0000-0000-0000-000000000001) | human] Undated\n[file: report.txt] chat://room/file\n[file] chat://room/other");
    assert_ne!(identity("a|b"), identity("a/b"));
    assert_ne!(identity(&"界".repeat(65)), identity(&"界".repeat(66)));
}
