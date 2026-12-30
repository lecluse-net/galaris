#[test]
fn matching_rows_keep_long_values_beyond_the_first_three() {
    let mut matches = Matches {
        wanted: terms("needle"),
        best: vec![],
        revision: 1,
    };
    let value = format!("needle {} end", "x".repeat(2001));
    matches.visit(&json!(vec![&value; 5]), "");
    assert_eq!(matches.best.len(), 5);
    assert_eq!(matches.best[4].1["json_pointer"], "/4");
    assert_eq!(matches.best[4].1["excerpt"], json!(value).to_string());
}
