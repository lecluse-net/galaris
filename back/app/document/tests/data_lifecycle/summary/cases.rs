#[test]
fn dataset_refresh_threshold_counts_unicode_edits_and_repeated_values() {
    let baseline = "é".repeat(1024);
    let revised = format!("ø{}ø", "é".repeat(1022));
    assert!(!changed(&baseline, &revised, 3));
    assert!(changed(&baseline, &revised, 2));
    assert!(!changed("abcde", "bcdea", 2));
    assert!(changed("abcde", "bcdea", 1));
    let inserted = format!("a{baseline}bc");
    assert!(!changed(&baseline, &inserted, 4));
    assert!(changed(&baseline, &inserted, 3));
}
