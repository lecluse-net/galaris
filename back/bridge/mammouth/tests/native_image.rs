use super::*;

#[test]
fn mammouth_does_not_fetch_external_images() {
    let reply = json!({"choices":[{"message":{"images":[
        {"image_url":{"url":"https://untrusted.invalid/image.png"}},
        {"image_url":{"url":"data:image/png;base64,"}}
    ]}}]});
    assert!(matches!(
        image_from_reply(&reply),
        Err(Error::InvalidOutput)
    ));
}
