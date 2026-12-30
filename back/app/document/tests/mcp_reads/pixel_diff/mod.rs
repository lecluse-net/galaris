use super::*;
#[test]
fn compares_clipped_regions_and_ignores_hidden_colours() {
    let image = |pixels: &[u8]| {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, 3, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(pixels)
                .unwrap();
        }
        out
    };
    let before = image(&[0; 12]);
    let after = image(&[255, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 255]);
    let full = compare(before.clone(), after.clone(), Value::Null)
        .unwrap()
        .unwrap();
    assert_eq!(full["changed_pixels"], 2);
    let region = json!({"x":1,"y":0,"width":10,"height":1});
    let cropped = compare(before, after, region).unwrap().unwrap();
    assert_eq!(cropped["changed_pixels"], 1);
    assert_eq!(
        cropped["changed_bounds"],
        json!({"x":2,"y":0,"width":1,"height":1})
    );
}
