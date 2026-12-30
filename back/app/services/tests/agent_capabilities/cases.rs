#[test]
fn editor_separates_settings_from_shared_account_parameters_and_extensions() {
    let choices = catalogue(&[("synthetic.storage".into(), "Synthetic storage".into())]).unwrap();
    let protocol = |name: &str| {
        choices
            .iter()
            .flat_map(|item| item["protocols"].as_array().unwrap())
            .find(|row| row["value"] == name)
    };
    assert_eq!(choices.len(), 8);
    let book = protocol("carddav.contact").unwrap();
    assert_eq!(book["parameters"]["base_url"]["type"], "string");
    assert_eq!(book["connection_parameters"]["login"]["parameter"], "login");
    assert_eq!(book["connection_parameters"]["password"]["definition"]["type"], "password");
    assert!(protocol("mail.messenger").is_none());
    assert!(protocol("internal.messenger").is_none());
    let extension = protocol("synthetic.storage.file_share").unwrap();
    assert_eq!(extension["builtin"], false);
    assert_eq!(extension["label"], "Synthetic storage");
    let mail = protocol("imap_smtp.mail").unwrap();
    let connection = &mail["connection_parameters"];
    for field in [
        "password",
        "email_address",
        "allowed_mailboxes",
        "approver_user_id",
        "poll_interval_s",
    ] {
        assert!(mail["parameters"].get(field).is_none());
    }
    assert_eq!(
        mail["parameters"]["max_attachment_mb"]["section"],
        "services.protocolSections.smtp"
    );
    assert_eq!(connection["imap_username"]["parameter"], "login");
    assert_eq!(connection["smtp_username"]["definition"]["description"], "");
    assert_eq!(connection["imap_password"]["parameter"], "password");
    assert_eq!(connection["smtp_password"]["parameter"], "password");
    assert_eq!(
        connection["allowed_mailboxes"]["definition"]["widget"],
        "mail_folder_tree"
    );
    let calendar = protocol("caldav.calendar").unwrap();
    assert_eq!(
        calendar["connection_parameters"]["username"]["parameter"],
        "login"
    );
    assert_eq!(
        calendar["parameters"]["slot_step_minutes"]["type"],
        "integer"
    );
}
