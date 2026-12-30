use p256::{SecretKey, elliptic_curve::sec1::ToEncodedPoint};
use ring::signature;
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

use super::*;

#[test]
fn rfc_8291_record_matches_the_published_example() {
    // RFC 8291 section 5 and appendix A provide this public test vector.
    let b64 = |encoded: &str| URL_SAFE_NO_PAD.decode(encoded).unwrap();
    let client = b64(concat!(
        "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcx",
        "aOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4"
    ));
    let server = b64(concat!(
        "BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIg",
        "Dll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8"
    ));
    let shared = b64("kyrL1jIIOHEzg3sM2ZWRHDRB62YACZhhSlknJ672kSs");
    let auth = b64("BTBZMqHH6r4Tts7J_aSIgg");
    let salt = b64("DGv6ra1nlYgDCS1FRnbzlw");
    let plain = b64("V2hlbiBJIGdyb3cgdXAsIEkgd2FudCB0byBiZSBhIHdhdGVybWVsb24");
    let sealed = encode_record(
        &plain,
        &shared,
        &auth,
        &client,
        server.as_slice().try_into().unwrap(),
        salt.as_slice().try_into().unwrap(),
    )
    .unwrap();
    assert_eq!(
        sealed,
        b64(concat!(
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27ml",
            "mlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPT",
            "pK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        ))
    );
}

#[test]
fn encrypted_body_uses_one_record_and_rejects_bad_device_keys() {
    let device = receiver();
    let valid = device.public_key().to_encoded_point(false);
    let auth = [0xa3; 16];
    for n in [
        GUARANTEED_BODY_BYTES - HEADER_LEN - 1 - aead::MAX_TAG_LEN,
        4097,
        8192,
    ] {
        let wire = encrypt(&vec![0; n], valid.as_bytes(), &auth).unwrap();
        let size = u32::from_be_bytes(wire[SALT_LEN..SALT_LEN + 4].try_into().unwrap()) as usize;
        assert!(size > wire.len() - HEADER_LEN);
        assert_eq!(wire.len(), HEADER_LEN + n + 1 + aead::MAX_TAG_LEN);
    }
    assert_eq!(
        encrypt(b"synthetic", valid.as_bytes(), b"short secret"),
        Err(Error::InvalidDevice)
    );
    let mut invalid = [0u8; POINT_LEN];
    invalid[0] = 4;
    assert_eq!(
        encrypt(b"synthetic", &invalid, &auth),
        Err(Error::InvalidDevice)
    );
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_push_wire_vapid_signs_request_and_encrypts_for_python_oracle() {
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Encryption::from_master_key(Some(&master), false).unwrap();
    let identity = crate::core::params::web_push::load_or_initialize(&pool, &encryption)
        .await
        .unwrap();
    let receiver = receiver().public_key().to_encoded_point(false);
    let dispatch = Dispatch {
        user_id: 1,
        room_id: Uuid::new_v4(),
        message_id: Uuid::new_v4(),
        agent_id: 1,
        label: "Synthetic".into(),
        sender: None,
        text: String::new(),
        show_preview: false,
        endpoint_encrypted: encryption
            .encrypt("https://push.example.invalid:8443/opaque-device?test=true"),
        p256dh_encrypted: encryption.encrypt(&URL_SAFE_NO_PAD.encode(receiver.as_bytes())),
        auth_encrypted: encryption.encrypt(&URL_SAFE_NO_PAD.encode([0xa3; 16])),
    };
    let payload = br#"{"title":"Synthetic interoperability fixture"}"#;
    let now = 1_800_000_000;
    let subject = "mailto:push-test@example.invalid";
    let first = envelope(&dispatch, &encryption, &identity, subject, now, payload).unwrap();
    let second = envelope(&dispatch, &encryption, &identity, subject, now, payload).unwrap();
    assert_eq!(
        first.endpoint.as_str(),
        "https://push.example.invalid:8443/opaque-device?test=true"
    );
    assert_eq!(first.headers[header::CONTENT_ENCODING], "aes128gcm");
    assert_eq!(
        first.headers[header::CONTENT_TYPE],
        "application/octet-stream"
    );
    assert_eq!(first.headers["ttl"], "86400");
    assert_ne!(&first.body[..SALT_LEN], &second.body[..SALT_LEN]);
    assert_ne!(
        &first.body[SALT_LEN + 5..HEADER_LEN],
        &second.body[SALT_LEN + 5..HEADER_LEN]
    );
    let wrapped = &first.headers[header::AUTHORIZATION];
    assert!(wrapped.is_sensitive());
    let (token, key) = wrapped
        .to_str()
        .unwrap()
        .strip_prefix("vapid t=")
        .unwrap()
        .split_once(", k=")
        .unwrap();
    let b64 = |encoded: &str| URL_SAFE_NO_PAD.decode(encoded).unwrap();
    let (signed, sign) = token.rsplit_once('.').unwrap();
    let (jose, claims) = signed.split_once('.').unwrap();
    let public = b64(key);
    assert_eq!(
        public.as_slice(),
        &decode(identity.public_key()).unwrap()[..]
    );
    assert_ne!(
        public.as_slice(),
        &first.body[SALT_LEN + 5..HEADER_LEN],
        "VAPID must not reuse the ECDH key"
    );
    signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, public)
        .verify(signed.as_bytes(), &b64(sign))
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&b64(jose)).unwrap(),
        json!({"alg":"ES256","typ":"JWT"})
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&b64(claims)).unwrap(),
        json!({
            "aud":"https://push.example.invalid:8443", "sub":subject, "exp":now + 43_200,
        })
    );
    if std::env::var_os("GALARIS_PUSH_ORACLE_STDOUT").is_some() {
        // The oracle receives ciphertext only, never VAPID or secrets.
        println!(
            "CHAT_PUSH_ORACLE {} {}",
            URL_SAFE_NO_PAD.encode(first.body),
            URL_SAFE_NO_PAD.encode(second.body)
        );
    }
}

fn receiver() -> SecretKey {
    // Synthetic receiver used only by the independent Python test decoder.
    SecretKey::from_slice(&[7; 32]).unwrap()
}
