#[test]
fn svg_node_count_does_not_hide_late_external_references() {
    let source = format!(r#"<svg xmlns="{SVG_NS}">{}</svg>"#, "<g/>".repeat(100_001));
    assert!(svg(source.as_bytes()).is_ok());
    let unsafe_svg = source.replace("</svg>", r#"<use href="https://invalid.example/"/></svg>"#);
    assert!(svg(unsafe_svg.as_bytes()).is_err());
}

#[tokio::test]
async fn netpbm_icons_preserve_pixels_and_reject_truncated_input() {
    let white = [255, 255, 255];
    let red = [255, 0, 0];
    let cases: &[(&[u8], [u8; 3])] = &[
        (b"P1\n1 1\n0\n", white),
        (b"P2\n1 1\n255\n255\n", white),
        (b"P3\n1 1\n255\n255 0 0\n", red),
        (b"P4\n1 1\n\x00", white),
        (b"P5\n1 1\n255\n\xff", white),
        (b"P6\n1 1\n255\n\xff\x00\x00", red),
        (
            b"P7\nWIDTH 1\nHEIGHT 1\nDEPTH 3\nMAXVAL 255\nTUPLTYPE RGB\nENDHDR\n\xff\x00\x00",
            red,
        ),
    ];
    for &(raw, expected) in cases {
        let value = validated(Some(data_url("image/octet-stream", raw)))
            .await
            .unwrap()
            .unwrap();
        let png = BASE64.decode(value.strip_prefix("data:image/png;base64,").unwrap()).unwrap();
        let pixels = image::load_from_memory_with_format(&png, ImageFormat::Png).unwrap().to_rgb8();
        assert_eq!(pixels.dimensions(), (1, 1));
        assert_eq!(pixels.get_pixel(0, 0).0, expected);
    }
    let truncated = data_url("image/x-portable-pixmap", b"P6\n1 1\n255\n\xff");
    assert!(validated(Some(truncated)).await.is_err());
}
