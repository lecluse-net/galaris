use super::*;

#[test]
fn benchmark_fingerprints_match_python_for_frozen_and_default_settings() {
    let cases = [
        json!({"reasoning_effort":"high",
            "input_data":{"variable_value":"Été 🧪","context":{"kind":"a\nb"}},
            "expected_output":{"ok":true,"score":1e-7}}),
        json!({"input_data":{"variable_value":42},"expected_output":null}),
    ];
    let config = json!({
        "dataset_name":"ignored","dataset_revision":3,"dataset_id":"ignored",
        "fingerprints":{},"parameters":{"lang":"fr"},
        "rubric":{"version":"v1"},"judge_reasoning_effort":"low",
        "algorithm":{"id":7,"rubric":"ignored","judge_inference":{"effort":"ignored"}}
    });
    let candidate = json!({"binding":"candidate"});
    let judge = json!({"binding":"judge"});
    // Generated with the Python implementation, including its ASCII escapes,
    // float exponent padding and distinction between absent and null values.
    let mut expected = json!({
        "corpus":"c589bc17cf3b248f121bc4cd08919a725eb86233974ef0542e208dcec64235a7",
        "context":"c46e5df211a1498d0f44f61d0ba4d1b49f85d95613f5cd913c0dad8b6d78f95f",
        "candidate":"5048230e5ac5b01771d3d3553b809a0009e9fd2cdf239fb9f389f2431d3ee893",
        "judge":"cee7321adcf053f4b4ca00513aba4a217f49e70018161a8fbaced276d0fdfeb3"
    });
    assert_eq!(
        benchmark_fingerprints(&cases, &config, &candidate, &judge).unwrap(),
        expected
    );
    expected["context"] =
        json!("3545d9cb72f04fad1312f5ae8dbd98b7489cf0b6b88476371f293c638ce4f4f5");
    expected["judge"] =
        json!("ca8ea95c63805253da5335d5f050003729c3ed669ea1132b1df4459283eadb22");
    assert_eq!(
        benchmark_fingerprints(&cases, &json!({}), &candidate, &json!({})).unwrap(),
        expected
    );
}
