use super::*;
#[tokio::test]
async fn service_catalogue_revalidates_cache_and_rejects_unsafe_presets() {
    let large = format!(
        "summary: {}\nitems: [{}]",
        "x".repeat(524_289),
        "1,".repeat(65_537)
    );
    let parsed = yaml(&large).unwrap();
    assert_eq!(parsed["items"].as_array().unwrap().len(), 65_537);
    assert!(yaml("code: first\n---\ncode: second\n").is_err());
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    fs::create_dir(&dir).await.unwrap();
    let cache = dir.join("snapshot.json");
    let mut raw = json!({"code":"example","label":"Original","catalog":{"version":"1.0.0"},"capabilities":["rest.api"],"rest_config":{"base_url":"https://synthetic.invalid"}});
    fs::write(
        dir.join("index.yaml"),
        "format_version: 1\nservices: [example.yaml]\n",
    )
    .await
    .unwrap();
    fs::write(dir.join("example.yaml"), raw.to_string())
        .await
        .unwrap();
    raw["label"] = json!("Updated");
    let publish = |item: &Value| {
        save(
            &cache,
            json!({"revision":"a".repeat(40),"source":"github","entries":[{"definition":item,"compatible":true}]}),
        )
    };
    publish(&raw).await.unwrap();
    let fresh = load(&dir, &cache, false, &[]).await.unwrap();
    assert_eq!(fresh["source"], "github");
    assert_eq!(fresh["entries"][0]["definition"]["label"], "Updated");
    let mut extension = raw.clone();
    extension["capabilities"] = json!(["archive.file_share"]);
    publish(&extension).await.unwrap();
    let inactive = load(&dir, &cache, false, &[]).await.unwrap();
    assert_eq!(inactive["entries"][0]["definition"]["label"], "Original");
    let active = load(&dir, &cache, false, &["archive.file_share".to_owned()])
        .await
        .unwrap();
    assert_eq!(active["entries"][0]["definition"]["label"], "Updated");
    raw["catalog"]["minimum_galaris_version"] = json!("999.0.0");
    publish(&raw).await.unwrap();
    let fallback = load(&dir, &cache, true, &[]).await.unwrap();
    assert_eq!(fallback["entries"][0]["definition"]["label"], "Original");
    assert_eq!(fallback["refresh_failed"], true);
    raw["connection_schema"] =
        json!({"params":{"token":{"type":"password","default":"synthetic"}}});
    publish(&raw).await.unwrap();
    assert_eq!(
        load(&dir, &cache, false, &[]).await.unwrap()["source"],
        "bundled"
    );
    assert!(filenames("format_version: 1\nservices: [../example.yaml]").is_err());
    fs::remove_dir_all(dir).await.unwrap();
}
