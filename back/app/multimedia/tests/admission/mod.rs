use super::*;
#[test]
fn multimedia_invocation_keys_keep_python_fingerprints_for_unicode_and_defaults() {
    let args = json!({"title":"Création 🎵","x":[true,null,17]});
    let previous = "{\"title\": \"Cr\\u00e9ation \\ud83c\\udfb5\", \"x\": [true, null, 17]}";
    assert_eq!(
        legacy_fingerprint(&args),
        hex::encode(Sha256::digest(previous.as_bytes()))
    );
}
