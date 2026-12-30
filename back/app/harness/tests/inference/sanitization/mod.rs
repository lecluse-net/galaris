use super::*;
use uuid::Uuid;

#[test]
fn image_and_link_keep_the_same_file_uri_across_every_stream_split() {
    let host = std::env::var("APP_HOST").unwrap_or_else(|_| "http://localhost:8484".into());
    let host = url::Url::parse(&host).unwrap();
    let origin = &host[..url::Position::BeforePath];
    let authority = format!(
        "//{}",
        &host[url::Position::BeforeHost..url::Position::BeforePath]
    );
    let id = Uuid::new_v4();
    let path = format!("/files?uri=file%3A%2F%2F{id}");
    let expected = format!("![Preview](file://{id})\n\n[Download](file://{id})");
    for prefix in [origin, "", &authority] {
        let input = format!("![Preview]({origin}{path})\n\n[Download]({prefix}{path})");
        let mut answer = input.clone();
        ResponseSanitizer::answer(&mut answer);
        assert_eq!(answer, expected);
        for split in 1..input.len() {
            let mut sanitizer = ResponseSanitizer::default();
            let mut first = AIMessage::text(input[..split].into(), "reply");
            let mut last = AIMessage::text(input[split..].into(), "reply");
            last.stream_complete = Some(true);
            sanitizer.push(0, None, &mut first);
            sanitizer.push(0, Some(&first), &mut last);
            assert_eq!(first.content + &last.content, expected, "split at {split}");
        }
    }
}

#[test]
fn only_unambiguous_local_resource_links_are_rewritten() {
    let host = std::env::var("APP_HOST").unwrap_or_else(|_| "http://localhost:8484".into());
    let host = host.trim_end_matches('/');
    let id = Uuid::new_v4();
    let attachment = Uuid::new_v4();
    let mut text = format!(
        r#"Résumé «{host}/files?agent_id=2&uri=cloud%3A%2F%2Farchive%2FA%2520B». <a href="{host}/documents?document_id={id}&amp;attachment_id={attachment}">{host}/topic/{id}</a> ({host}/agent?agent_id=3)"#
    );
    let expected = format!(
        r#"Résumé «cloud://archive/A%20B». <a href="document://{id}/attachments/{attachment}">galaris://topic/{id}</a> (galaris://agent/3)"#
    );
    ResponseSanitizer::answer(&mut text);
    assert_eq!(text, expected);
    ResponseSanitizer::answer(&mut text);
    assert_eq!(text, expected);

    for original in [
        format!("https://outside.invalid/files?uri=file%3A%2F%2F{id}"),
        format!("https://[2001:db8::1]/files?uri=file%3A%2F%2F{id}"),
        format!("{host}@outside.invalid/files?uri=file%3A%2F%2F{id}"),
        format!("//outside.invalid/files?uri=file%3A%2F%2F{id}"),
        format!("https://outside.invalid/?next=/files?uri=file%3A%2F%2F{id}"),
        format!("/other/files?uri=file%3A%2F%2F{id}"),
        format!("https://outside.invalid/?next={host}/work?work_id={id}"),
        format!("{host}/files?uri=http%3A%2F%2Foutside.invalid"),
        format!("{host}/files?uri=https%3A%2F%2Foutside.invalid"),
        format!("{host}/files?uri=mailto%3A%2F%2Foutside.invalid"),
        format!("{host}/files?uri=javascript%3A%2F%2Fexample"),
        format!("{host}/files?uri=file%3A%2F%2F{id}&uri=memory://{id}"),
        format!("{host}/files?uri=file://broken"),
        format!("{host}/files?uri=cloud://bucket/../secret"),
        format!("{host}/settings?work_id={id}"),
        format!("{host}/work?work_id={id}&round_id={id}"),
        format!("file://{id}"),
    ] {
        let mut answer = original.clone();
        ResponseSanitizer::answer(&mut answer);
        assert_eq!(answer, original);
    }
}
