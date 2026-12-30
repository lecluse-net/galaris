#[test]
fn isolated_renderers_respect_source_code_and_filename_precedence() {
    assert!(matches!(format("source.js", "text/html"), Format::Local));
    assert!(matches!(
        format("scene.GlB", "application/octet-stream"),
        Format::Model
    ));
    assert!(matches!(format("unknown", "model/stl"), Format::Model));
    assert!(matches!(
        format("drawing.Svg", "image/svg+xml"),
        Format::Svg
    ));
    assert!(matches!(format("page.html", "text/html"), Format::Html));
}
