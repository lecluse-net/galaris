#[tokio::test]
async fn preview_validates_utf8_across_buffers_and_checks_the_final_byte() {
    let mut bytes = vec![b'a'; 65_535];
    bytes.extend("🧪".as_bytes());
    assert!(super::utf8_contents(&mut &bytes[..]).await.unwrap());
    assert!(
        !super::utf8_contents(&mut &bytes[..bytes.len() - 1])
            .await
            .unwrap()
    );
    bytes.push(0xFF);
    assert!(!super::utf8_contents(&mut &bytes[..]).await.unwrap());
}
