use super::*;

#[test]
fn native_image_catalog_keeps_tiers_and_ratios_on_a_compatible_endpoint() {
    let endpoints = [
        json!({"supported_parameters":{
            "input_references":{"min":0,"max":0},
            "resolution":{"type":"enum","values":["2K","4K","8K"]},
            "aspect_ratio":{"type":"enum","values":["1:1","16:9","9:16"]}
        }}),
        json!({"supported_parameters":{
            "input_references":{"min":0,"max":4},
            "resolution":{"type":"enum","values":["1K","2K"]},
            "aspect_ratio":{"type":"enum","values":["auto","2.35:1","4:3","3:4"]}
        }}),
    ];
    for (requested, references, tier, ratio) in [
        (Pixels::new(2160, 3840), 0, "4K", "9:16"),
        (Pixels::new(4096, 4096), 0, "4K", "1:1"),
        (Pixels::new(1920, 1080), 0, "2K", "16:9"),
        (Pixels::new(2160, 3840), 1, "2K", "3:4"),
        (Pixels::new(4700, 2000), 1, "2K", "2.35:1"),
        (Pixels::new(u32::MAX, u32::MAX), 0, "4K", "1:1"),
    ] {
        let choice = choose(&endpoints, requested, references).unwrap();
        assert_eq!(choice.tier.unwrap().0, tier);
        assert_eq!(choice.ratio.unwrap().0, ratio);
    }
    let bad = json!({"supported_parameters":{
        "resolution":{"type":"enum","values":["invalid","8K"]},
        "aspect_ratio":{"type":"enum","values":["NaN:1","1:0","-4:3","auto"]}
    }});
    assert!(choose(&[bad], Pixels::new(3840, 2160), 0).is_none());
}
