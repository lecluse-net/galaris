use std::{sync::Arc, time::Duration};

use p256::ecdsa::{VerifyingKey, signature::Verifier};
use sec1::der::{Encode, asn1::ObjectIdentifier};
use sqlx::postgres::PgPoolOptions;
use tokio::sync::Barrier;

use super::*;

const MASTER_KEY: &str = "synthetic legacy master passphrase 01";
const PUBLIC_KEY: &str =
    "BI5TO2-gv3tGJbswZnwB-2B--fi4qA_vWzAGKHAxh7Kjc-sdveAzGDZtBp-DpvWQAFPHNjPLBBshxV4ahsH0ALQ";
const INPUT: &[u8] = b"synthetic VAPID signing input";

// Produced by the qualified Python backend using synthetic P-256 scalar 7,
// its own VAPID validator, and its own Fernet serializer. Not deployed keys.
const PYTHON_RAW: &str = "gAAAAABrF9niuFhiyph5vjEeDR5Im5LiKEEVYPgdQmveu7pUYjeiuTi2hbRKEdwTM8MESE7jmHO-VMI9_2FFmcmHplyQ7YeHcu2WmtTrSfhN2Nhs6EhRXZBNDrEWULrJpojD-qsnpubp-JOkmSvINMF7tV7RQ92h6BZWM57ttHE5eRreH_3iBpSHsyhdTe0gT11rtJuyoNT25YJTPwW5K9X-AVKeQJ6uesDBcX8V1XiIQb1ILjTJ81LOuUhSIl279Gfw_-yUlV2kmGS5WK6Jyfn1MYwOJ513IHihAhVSRcZPT0-LhGdaKuI=";
const PYTHON_SEC1: &str = "gAAAAABrF9niaDXLad04zBKAMIhphB6MEOECSgy5YAXeUJXt1SrFqKsz-AuMiEVEEHgwirQiUtpgtpAY3A8uTExWM_eF__VfXx_G31OJpynUcE9awmtk4rk0szqdFw8AiPhXrcHZxcoy5OVAMZ_Aq3cgV9tuELm0LbAbbaEDU_N0PKj8dgNR4pPxFg1XPIXNWUgH8P-pBn8l-eoq_gh_L6SdYRqV7iGYBfe4WM9e-w3J1QOsaMTOQ2tbecSJMC9ltj8MCYmzKJb3ub9AxpQGTQ8zSg9WrgBvRw1DAGCa_OsViHLatb-No7do2vS8jKPA5kSv1F6tIiCqV7VwBV7hr39VtTkd891RAXmOmqAIm46DfVIiVAJTO8q9HL11OdqQ9l0lTP64WemJDsV7BNAERf6s_u-ypYdgiRD3dGyclhDjn1M7-1v_YzyI05e6YlhBJJ5LXoG7MQJm";
const PYTHON_PKCS8: &str = "gAAAAABrF9nihutwWIsSt_4K4KReK881IuPVI_NM2VJe9zgXdUktdxino5ZgVKydl84NSvriDJeh5AYSqJjQiJoqcq18xUiZ8-E0C4f-V01qi36zt5L-BDNqdld68dofJywaWyN14MuxFNKbgrFzBqfm58qM_R83oayUC7gVjAGttedOLEw3x7vSDVt4Pg1UB8Lt5pQVBSKLBH_JcOzu8gaq2xjpPoulrq-ZfTnXPIdQJ9fegQFV1Iw6bb0g8Y_dsq7I2Pzr8jbSQqVmqPdSOnenFBuIdZI8JQMFKZyxQZymuY85uhVZRw_xjt7wUfRewwHpfCnPRYgADn5gjGD65WtWOFy4FYLSGFcvojajuWTbIeHXQbBx6aKsVDkM_cIAke__lOKfo-IUCe-POARIP3lqqjlqSTjUVOCnyz8iTTa3eFLzvJMJ_0cou8v0l42tipSWF-oU_GKRs_D_6WPSbqmXLhGQJcOItBaG7jA4pDZkqQQAlKBcfiA=";

fn encryption() -> Encryption {
    Encryption::from_master_key(Some(MASTER_KEY), false).unwrap()
}

fn assert_signs_as(identity: &Identity, public_key: &str) {
    assert_eq!(identity.public_key(), public_key);
    let bytes = decode_legacy(public_key).unwrap();
    let verifying = VerifyingKey::from_sec1_bytes(&bytes).unwrap();
    let signature = Signature::from_slice(&identity.sign_es256(INPUT).unwrap()).unwrap();
    verifying.verify(INPUT, &signature).unwrap();
    assert!(verifying.verify(b"different input", &signature).is_err());
}

#[test]
fn python_raw_sec1_and_pkcs8_identities_still_sign_for_the_same_subscriber_key() {
    let encryption = encryption();
    for ciphertext in [PYTHON_RAW, PYTHON_SEC1, PYTHON_PKCS8] {
        assert_signs_as(&unseal(Some(ciphertext), &encryption).unwrap(), PUBLIC_KEY);
    }
    let native = Identity::generate().unwrap();
    assert_eq!(native.public_key().len(), 87);
    assert_signs_as(
        &unseal(Some(&native.seal(&encryption)), &encryption).unwrap(),
        native.public_key(),
    );
}

#[test]
fn rejects_plaintext_wrong_master_key_mismatched_point_and_wrong_curve() {
    let encryption = encryption();
    let plaintext = Zeroizing::new(encryption.decrypt(PYTHON_RAW).unwrap());
    let parsed: StoredPair<String, PrivateText> = serde_json::from_str(&plaintext).unwrap();
    let wrong_key =
        Encryption::from_master_key(Some("different synthetic passphrase for Web Push"), false)
            .unwrap();
    let different_point = Identity::generate().unwrap();
    let mismatch = encryption.encrypt(
        &serde_json::to_string(&StoredPair {
            public_key: different_point.public_key(),
            private_key: parsed.private_key.0.as_str(),
        })
        .unwrap(),
    );
    let scalar = decode_legacy(&parsed.private_key.0).unwrap();
    let mut der = [0; 128];
    let wrong_curve_der = EcPrivateKey {
        private_key: &scalar,
        parameters: Some(EcParameters::NamedCurve(ObjectIdentifier::new_unwrap(
            "1.3.132.0.10",
        ))),
        public_key: None,
    }
    .encode_to_slice(&mut der)
    .unwrap();
    let wrong_curve = encryption.encrypt(
        &serde_json::to_string(&StoredPair {
            public_key: PUBLIC_KEY,
            private_key: URL_SAFE_NO_PAD.encode(wrong_curve_der),
        })
        .unwrap(),
    );
    assert!(matches!(
        unseal(Some(PYTHON_RAW), &wrong_key),
        Err(Error::InvalidStoredIdentity)
    ));
    for value in [
        None,
        Some(""),
        Some("corrupt"),
        Some(plaintext.as_str()),
        Some(&mismatch),
        Some(&wrong_curve),
    ] {
        assert!(matches!(
            unseal(value, &encryption),
            Err(Error::InvalidStoredIdentity)
        ));
    }
}

async fn row(pool: &PgPool) -> Option<(Option<String>, String)> {
    sqlx::query_as("SELECT value, xmin::text FROM public.params WHERE name = $1")
        .bind(KEY_NAME)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn insert(pool: &PgPool, value: Option<&str>) {
    sqlx::query("INSERT INTO public.params(name, value) VALUES ($1, $2)")
        .bind(KEY_NAME)
        .bind(value)
        .execute(pool)
        .await
        .unwrap();
}

async fn remove(pool: &PgPool) {
    sqlx::query("DELETE FROM public.params WHERE name = $1")
        .bind(KEY_NAME)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires the isolated PostgreSQL integration database"]
async fn postgres_params_vapid_creation_is_atomic_and_legacy_failures_do_not_rotate() {
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let encryption = Arc::new(encryption());
    let baseline = row(&pool).await;
    remove(&pool).await;

    let barrier = Arc::new(Barrier::new(6));
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..6 {
        let (pool, encryption, barrier) = (pool.clone(), encryption.clone(), barrier.clone());
        tasks.spawn(async move {
            barrier.wait().await;
            load_or_initialize(&pool, &encryption).await.unwrap()
        });
    }
    let first = tasks.join_next().await.unwrap().unwrap();
    while let Some(identity) = tasks.join_next().await {
        assert_signs_as(&identity.unwrap(), first.public_key());
    }
    let initialized = row(&pool).await.unwrap();
    let ciphertext = initialized.0.as_deref().unwrap();
    assert!(!ciphertext.contains(first.public_key()));
    assert_signs_as(
        &unseal(Some(ciphertext), &encryption).unwrap(),
        first.public_key(),
    );
    assert_signs_as(
        &load_or_initialize(&pool, &encryption).await.unwrap(),
        first.public_key(),
    );
    assert!(
        row(&pool).await == Some(initialized),
        "replay rewrote the identity"
    );

    // Force the conflict branch instead of depending on scheduler timing.
    remove(&pool).await;
    let mut winner = pool.begin().await.unwrap();
    let winner_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *winner)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.params(name, value) VALUES ($1, $2)")
        .bind(KEY_NAME)
        .bind(PYTHON_RAW)
        .execute(&mut *winner)
        .await
        .unwrap();
    let contender = {
        let (pool, encryption) = (pool.clone(), encryption.clone());
        tokio::spawn(async move { load_or_initialize(&pool, &encryption).await })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
            ).bind(winner_pid).fetch_one(&pool).await.unwrap();
            if blocked {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("expected a concurrent initialization blocked on the winner");
    winner.commit().await.unwrap();
    assert_signs_as(&contender.await.unwrap().unwrap(), PUBLIC_KEY);
    assert!(stored(&pool).await.unwrap().flatten().as_deref() == Some(PYTHON_RAW));

    for ciphertext in [PYTHON_RAW, PYTHON_SEC1, PYTHON_PKCS8] {
        remove(&pool).await;
        insert(&pool, Some(ciphertext)).await;
        let before = row(&pool).await;
        assert_signs_as(
            &load_or_initialize(&pool, &encryption).await.unwrap(),
            PUBLIC_KEY,
        );
        assert!(
            row(&pool).await == before,
            "historical ciphertext was rewritten"
        );
    }
    for value in [None, Some("not sealed")] {
        remove(&pool).await;
        insert(&pool, value).await;
        let before = row(&pool).await;
        assert!(matches!(
            load_or_initialize(&pool, &encryption).await,
            Err(Error::InvalidStoredIdentity)
        ));
        assert!(
            row(&pool).await == before,
            "invalid stored identity was replaced"
        );
    }

    remove(&pool).await;
    if let Some((value, _)) = baseline {
        insert(&pool, value.as_deref()).await;
    }
}
