#[test]
fn png_validation_reads_wide_rows_and_all_frames_including_a_default_image() {
    for separate in [false, true] {
        let mut input = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut input, 2049, 1);
            encoder.set_animated(2, 0).unwrap();
            encoder.set_sep_def_img(separate).unwrap();
            let mut writer = encoder.write_header().unwrap();
            for index in 0..(2 + u8::from(separate)) {
                writer.write_image_data(&vec![index; 2049]).unwrap();
            }
            writer.finish().unwrap();
        }
        assert!(super::validate(&input).is_ok());
        input.truncate(input.len() / 2);
        assert!(super::validate(&input).is_err());
    }
}
