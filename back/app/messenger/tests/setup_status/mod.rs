use super::*;

#[test]
fn configured_channels_preserve_aliases_and_the_independent_mail_protocol() {
    let channels = ["nextcloud_talk", "unknown"];
    assert!(bridge_configured(
        Some("Messenger.Nextcloud-Talk"),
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
