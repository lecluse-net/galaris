use super::*;
#[test]
fn music_requires_final_done_and_carries_only_provider_reported_cost() {
    let wire=b"data: {\"choices\":[{\"delta\":{\"audio\":{\"data\":\"UklGRgAAAABXQVZF\"}}}],\"usage\":{\"cost\":0.012}}\n";
    assert!(music_result(wire).is_err());
    let final_wire = [wire.as_slice(), b"data: [DONE]\n"].concat();
    let (audio, cost) = music_result(&final_wire).unwrap();
    assert_eq!(&audio[..4], b"RIFF");
    assert_eq!(cost, Some(0.012));
}
