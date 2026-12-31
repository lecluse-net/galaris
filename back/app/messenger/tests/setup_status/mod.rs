use super::*;

#[test]
fn configured_channels_preserve_aliases_and_the_independent_mail_protocol() {
    let Some(protocol) = crate::modules::ROOM_PROTOCOL else { return };
    let channels = [protocol, "unknown"];
    assert!(bridge_configured(
        Some(&format!("Messenger.{}", protocol.to_uppercase().replace('_', "-"))),
        false,
        &channels
    ));
    assert!(bridge_configured(Some("talk"), false, &channels));
    assert!(!bridge_configured(Some("telegram"), false, &channels));
    assert!(!bridge_configured(Some("unknown"), true, &channels));
    assert!(bridge_configured(Some("mail"), false, &[]));
    assert!(bridge_configured(None, true, &[]));
    assert!(!bridge_configured(None, false, &[]));
}
