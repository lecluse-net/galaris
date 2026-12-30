#[test]
fn accepts_inline_svg_as_html_but_not_as_a_raster_image() {
    for doc in [b"<svg/>".as_slice(), b"<?xml version=\"1.0\"?><svg/>"] {
        assert_eq!(
            media("diagram.html", "text/html", doc).ok().as_deref(),
            Some("text/html")
        );
        assert_eq!(
            media("diagram.xhtml", "", doc).ok().as_deref(),
            Some("application/xhtml+xml")
        );
        assert!(media("picture.png", "image/png", doc).is_err());
    }
}

#[test]
fn chat_image_aliases_require_matching_bytes() {
    let jpeg = b"\xff\xd8\xff\xe0";
    let png = b"\x89PNG\r\n\x1a\n";
    for (alias, bytes, canonical) in [
        ("IMAGE/JPG; name=portrait", jpeg.as_slice(), "image/jpeg"),
        ("image/pjpeg", jpeg.as_slice(), "image/jpeg"),
        ("image/x-png", png.as_slice(), "image/png"),
    ] {
        assert_eq!(
            media("picture", alias, bytes).ok().as_deref(),
            Some(canonical)
        );
        assert!(media("picture.svg", alias, bytes).is_err());
        assert!(media("picture", alias, b"GIF89a").is_err());
    }
    assert!(media("picture.png", "image/x-png", jpeg).is_err());
    assert!(media("picture.jpg", "image/jpg", png).is_err());
}
