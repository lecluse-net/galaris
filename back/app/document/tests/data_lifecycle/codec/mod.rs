use super::*;

#[test]
fn accepts_free_roots_and_exact_numbers_without_interpreting_private_keys() {
    for value in [
        "null",
        "false",
        "99999999999999999999999999999999999999",
        r#"{"$serde_json::private::Number":"not a numeric marker"}"#,
        " \r\n [ -0.0, \"é\" ]\r\n",
    ] {
        assert_eq!(validate(value), Ok(()), "{value}");
    }
    assert_eq!(validate(r#"{"a":1,"\u0061":null}"#), Err(DUPLICATE));
    assert_eq!(canonical("1e350"), Ok("1e350".into()));
    assert_eq!(canonical("1e-900"), Ok("1e-900".into()));
    for sign in ["", "-"] {
        let large = format!("{sign}{}", "8".repeat(4300));
        assert_eq!(validate(&format!("[{large}]")), Ok(()));
        assert_eq!(validate(&format!("[{large}8]")), Ok(()));
    }
    assert_eq!(validate(&format!("[{}0]", "0,".repeat(19_998))), Ok(()));
    assert!(validate("Infinity").is_err());
    assert_eq!(
        validate(&format!("{}0{}", "[".repeat(33), "]".repeat(33))),
        Ok(())
    );
    assert_eq!(
        validate(&format!("[{}0]", "0,".repeat(19_999))),
        Ok(())
    );
    assert!(validate(r#"{"a":"\uD800"}"#).is_err());
    assert!(validate("[0,1").is_err());
    assert!(validate("NaN").is_err());
    let nested = format!("{}0{}", "[".repeat(5000), "]".repeat(5000));
    assert_eq!(canonical(&nested).unwrap(), nested);
    assert_eq!(application(&nested, nested.len()).unwrap(), nested);
}

#[test]
fn application_keeps_order_and_canonical_summary_sorts_decoded_keys() {
    let input = r#"{"z":[{},[],{"b,}":"\\\"","a":3}],"a":-0}"#;
    assert_eq!(
        canonical(input).unwrap(),
        r#"{"a":0,"z":[{},[],{"a":3,"b,}":"\\\""}]}"#
    );
    assert_eq!(
        application(input, usize::MAX).unwrap(),
        "{\n  \"z\": [\n    {},\n    [],\n    {\n      \"b,}\": \"\\\\\\\"\",\n      \"a\": 3\n    }\n  ],\n  \"a\": 0\n}"
    );
    let large = format!("{{\"text\":\"{}\"}}", "x".repeat(2_000_001));
    let out = application(&large, usize::MAX).unwrap();
    assert_eq!(out.len(), large.len() + 5);
    assert_eq!(canonical(&out).unwrap(), large);
}
