#[test]
fn legacy_png_is_migrated_without_overwriting_a_newer_thumbnail() {
    let root = std::env::temp_dir().join(format!("thumb-{}", Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let target = path(&root, "synthetic");
    let legacy = root.join(target.file_stem().unwrap()).with_extension("png");
    image::RgbImage::new(1, 1).save(&legacy).unwrap();
    let image = lookup(&root, "synthetic").unwrap();
    assert!(image.starts_with(b"RIFF"));
    assert!(!legacy.exists());
    assert_eq!(bytes(&target).unwrap(), image);
    publish(&target, b"new", true).unwrap();
    publish(&target, b"stale", false).unwrap();
    assert_eq!(lookup(&root, "synthetic").unwrap(), b"new");
    assert!(lookup(&root, "other").is_none());
    fs::remove_dir_all(root).unwrap();
}
