use super::*;

#[test]
fn download_ranges_are_bounded_by_the_selected_representation() {
    let mut request = HeaderMap::new();
    for (header, expected) in [
        ("bytes=4-5", Ok(Some(4..6))),
        ("bytes=4-99", Ok(Some(4..8))),
        ("bytes=4-", Ok(Some(4..8))),
        ("bytes=-3", Ok(Some(5..8))),
        ("bytes=8-", Err(RangeError::Unsatisfied)),
        ("bytes=+1-3", Err(RangeError::Malformed)),
        ("bytes=5-3", Err(RangeError::Malformed)),
    ] {
        request.insert(header::RANGE, HeaderValue::from_static(header));
        assert_eq!(download_range(&request, 8, None), expected);
    }
    request.insert(header::RANGE, HeaderValue::from_static("bytes=4-7"));
    let validator = HeaderValue::from_static("\"snapshot\"");
    request.insert(header::IF_RANGE, validator.clone());
    assert_eq!(
        download_range(&request, 8, Some(&validator)),
        Ok(Some(4..8))
    );
    assert_eq!(download_range(&request, 8, None), Ok(None));
}
