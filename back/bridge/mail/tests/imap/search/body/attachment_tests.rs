use super::*;
#[test]
fn only_the_web_reader_receives_original_html() {
    let wire = b"Content-Type: text/html; charset=utf-8\r\n\r\n<p>Hello</p>";
    let reference = format!("m1_{}",URL_SAFE_NO_PAD.encode(br#"{"mailbox":"INBOX","uid_validity":1,"uid":2}"#));
    let body = Body::new(json!({"message_ref":reference}),&json!({}),String::new()).unwrap();
    assert!(detail(&body,"",wire).unwrap().get("html_body").is_none());
    let shown = detail(&body.for_webmail(),"",wire).unwrap();
    assert_eq!(shown["html_body"],"<p>Hello</p>");
    assert_eq!(shown["body"],"Hello");
}

#[test]
fn exact_attachment_never_projects_the_message_text_or_an_oversize_part() {
    let wire=b"Content-Type: multipart/mixed; boundary=test\r\n\r\n--test\r\nContent-Type: text/plain\r\n\r\nsecret body\r\n--test\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=demo.bin\r\nContent-Transfer-Encoding: base64\r\n\r\naGk=\r\n--test--\r\n";
    assert_eq!(attachment(wire, "part-3", 2).unwrap(), b"hi");
    for invalid in ["part-1", "part-2", "part-03", "part-4"] {
        assert!(attachment(wire, invalid, 100).is_err());
    }
    assert!(attachment(wire, "part-3", 1).is_err());
}
