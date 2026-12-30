use super::*;
#[test]
fn provider_cannot_substitute_an_offset_version_or_compressed_body() {
    let mut request = HeaderMap::new();
    request.insert(header::RANGE, "bytes=3-5".parse().unwrap());
    let span = Span::select(&request, 12, None).unwrap();
    let mut reply = HeaderMap::new();
    let partial = StatusCode::PARTIAL_CONTENT;
    assert_eq!(
        provider_skip(StatusCode::OK, &reply, span, 12, None),
        Some(3)
    );
    assert_eq!(provider_skip(partial, &reply, span, 12, None), None);
    for bad in [
        "bytes 2-5/12",
        "bytes 3-4/12",
        "bytes 3-5/8",
        "bytes 3-99/12",
        "bytes 3-5/12, 8-9/12",
    ] {
        reply.insert(header::CONTENT_RANGE, bad.parse().unwrap());
        assert_eq!(provider_skip(partial, &reply, span, 12, None), None);
    }
    reply.insert(header::CONTENT_RANGE, "bytes 3-5/12".parse().unwrap());
    assert_eq!(provider_skip(partial, &reply, span, 12, None), Some(0));
    assert_eq!(
        provider_skip(partial, &reply, span, 12, Some("version")),
        None
    );
    reply.insert(header::CONTENT_ENCODING, "gzip".parse().unwrap());
    assert_eq!(provider_skip(partial, &reply, span, 12, None), None);
}
