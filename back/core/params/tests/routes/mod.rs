use std::sync::Arc;

use reqwest::{Client, Response};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;
use crate::core::{crypto::Encryption, params::{AUTH_SECRET_KEY, definitions::catalogue, seed_defaults, stored_value}};

const MASTER_KEY: &str = "synthetic legacy master passphrase 01";
const ENGLISH_PROMPT: &str = "ai.topic-continuity-system-prompt";
const SMTP_PASSWORD: &str = "PLATFORM_SMTP_PASSWORD";

#[test]
fn embedded_parameter_contract_has_a_unique_policy_and_usable_defaults() {
    let rows = catalogue();
    assert!(rows.windows(2).all(|pair| pair[0].name < pair[1].name));
    for parameter in rows {
        assert!(
            parameter
                .normalize(parameter.default.clone(), false)
                .is_ok(),
            "invalid default for {}",
            parameter.name
        );
    }
    for key in ["ai.planner-system-prompt", "ai.work-objective-system-prompt"] {
        let prompt = find_parameter(key).unwrap();
        let default = prompt.prompt_default().unwrap();
        assert!(!default.trim().is_empty());
        assert_eq!(prompt.display_value(None).as_deref(), Some(default));
        assert_eq!(prompt.normalize(Some(default.into()), false).unwrap(), None);
        let custom = Some("Synthetic custom instructions".to_owned());
        assert_eq!(prompt.normalize(custom.clone(), false).unwrap(), custom);
    }
    let work = find_parameter("WORK_ROOT_RESERVE_TOKENS").unwrap();
    assert_eq!(
        work.privileges(),
        Some(["WORK_CONFIG_ACCESS", "WORK_CONFIG_EDIT"])
    );
    assert_eq!(
        work.normalize(None, false).unwrap().as_deref(),
        Some("30000")
    );
    assert!(work.normalize(Some("0".into()), false).is_err());
    assert!(find_parameter("TASK_ROOT_RESERVE_TOKENS").is_none());
    let private = find_parameter(AUTH_SECRET_KEY).unwrap();
    assert!(private.secret);
    assert!(private.privileges().is_none());
    let default = find_parameter(ENGLISH_PROMPT)
        .unwrap()
        .prompt_default()
        .unwrap();
    assert!(default.contains("weak, revisable evidence"));
    assert_eq!(
        find_parameter(ENGLISH_PROMPT)
            .unwrap()
            .normalize(Some(default.into()), false)
            .unwrap(),
        None
    );
}

#[test]
fn managed_secret_read_preserves_plaintext_legacy_and_rejects_an_unverified_envelope() {
    let encryption = Encryption::from_master_key(Some(MASTER_KEY), false).unwrap();
    let other =
        Encryption::from_master_key(Some("different synthetic master passphrase"), false).unwrap();
    let legacy = "synthetic plaintext smtp credential";
    assert_eq!(reveal_managed_secret(&encryption, legacy).unwrap(), legacy);
    assert_eq!(
        reveal_managed_secret(&encryption, &encryption.encrypt(legacy)).unwrap(),
        legacy
    );
    assert!(reveal_managed_secret(&encryption, &other.encrypt(legacy)).is_err());
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_params_http_preserves_legacy_secrets_and_enforces_domain_grants() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(&url)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let encryption = Arc::new(Encryption::from_master_key(Some(MASTER_KEY), false).unwrap());
    let (reader_id, reader) = grant(&pool, &["LANGUAGE_CONFIG_ACCESS"]).await;
    let (editor_id, editor) = grant(&pool, &["LANGUAGE_CONFIG_EDIT"]).await;
    let (system_id, system) = grant(&pool, &["PARAMS_EDIT"]).await;
    let (dream_id, dream) = grant(&pool, &["DREAM_EDIT"]).await;
    let (goal_id, goal) = grant(&pool, &["GOAL_CONFIG_EDIT"]).await;
    let (outsider_id, outsider) = grant(&pool, &["CHAT_ACCESS"]).await;
    let tracked: &[&str] = &["DEFAULT_LANGUAGE", ENGLISH_PROMPT, SMTP_PASSWORD];
    let snapshot: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT name, value, default_digest FROM public.params WHERE name = ANY($1)",
    )
    .bind(tracked)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(snapshot.len(), tracked.len());
    sqlx::query("UPDATE public.params SET value = 'fr' WHERE name = 'DEFAULT_LANGUAGE'")
        .execute(&pool)
        .await
        .unwrap();
    let previous_credential = "synthetic migrated SMTP token";
    let synthetic_historical_token = encryption.encrypt(previous_credential);
    sqlx::query("UPDATE public.params SET value = $2 WHERE name = $1")
        .bind(SMTP_PASSWORD)
        .bind(&synthetic_historical_token)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE public.params SET value = 'Custom retained instruction', default_digest = 'old-default' WHERE name = $1")
        .bind(ENGLISH_PROMPT).execute(&pool).await.unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/api/params", listener.local_addr().unwrap());
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption.clone()),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    use crate::core::websocket::{self, Wakeup};
    use std::time::Duration;
    let ready = Arc::new(tokio::sync::Notify::new());
    let (app, _io) = websocket::attach_with_wakeups(
        routes().with_state(state.clone()),
        state.clone(),
        "https://example.invalid",
        &websocket::Registry {
            rooms: &[], events: &[], other_subjects: &[], notification_subjects: &[],
            private_notices: &[],
        },
        vec![crate::core::store::wakeup(), Wakeup::Notice("test.ready", ready.clone())],
    );
    tokio::time::timeout(Duration::from_secs(5), ready.notified()).await.unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build().unwrap();
    let get = |token: &str| client.get(&endpoint).bearer_auth(token);
    let put = |token: &str, name: &str, body: Value| {
        client
            .put(format!("{endpoint}/{name}"))
            .bearer_auth(token)
            .json(&body)
    };
    assert_eq!(
        client.get(&endpoint).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get(&outsider).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let list = ok(get(&reader).send().await.unwrap()).await;
    let items = list["params"].as_array().unwrap();
    assert_eq!(
        items
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["DEFAULT_LANGUAGE", "LOCALIZATION"]
    );
    assert_eq!(items[0]["value"], "fr");
    assert_eq!(
        put(&reader, "DEFAULT_LANGUAGE", json!({"value":"zh"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        put(&system, "DEFAULT_LANGUAGE", json!({"value":"zh"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        put(
            &editor,
            "DEFAULT_LANGUAGE",
            json!({"value":"not-a-language"})
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        stored_value(&pool, "DEFAULT_LANGUAGE")
            .await
            .unwrap()
            .as_deref(),
        Some("fr")
    );
    assert_eq!(
        ok(put(&editor, "DEFAULT_LANGUAGE", json!({"value":"zh"}))
            .send()
            .await
            .unwrap())
        .await["value"],
        "zh"
    );
    assert_eq!(
        ok(get(&reader).send().await.unwrap()).await["params"][0]["value"],
        "zh"
    );
    let language = || stored_value(&pool, "DEFAULT_LANGUAGE");
    assert_eq!(language().await.unwrap().as_deref(), Some("zh"));
    // Saving an unchanged scalar must not create another PostgreSQL row version.
    let version = || sqlx::query_scalar::<_, String>(
        "SELECT xmin::text FROM public.params WHERE name='DEFAULT_LANGUAGE'",
    ).fetch_one(&pool);
    let saved = version().await.unwrap();
    ok(put(&editor, "DEFAULT_LANGUAGE", json!({"value":"zh"})).send().await.unwrap()).await;
    assert_eq!(version().await.unwrap(), saved);

    // A second writer is invisible until commit. A rolled-back notice must
    // not publish its transaction-local value to the shared reader.
    for (value, commit) in [("en", false), ("fr", true), ("zh", true)] {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("UPDATE public.params SET value=$1 WHERE name='DEFAULT_LANGUAGE'")
            .bind(value).execute(&mut *tx).await.unwrap();
        websocket::notify(&mut tx, crate::core::websocket::SETTINGS_WAKE, None, Value::Null).await.unwrap();
        let own = super::super::stored_value_in(&mut *tx, "DEFAULT_LANGUAGE").await.unwrap();
        assert_eq!(own.as_deref(), Some(value));
        assert_ne!(language().await.unwrap().as_deref(), Some(value));
        if commit {
            tx.commit().await.unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                while language().await.unwrap().as_deref() != Some(value) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }).await.unwrap();
        } else {
            tx.rollback().await.unwrap();
            assert_eq!(language().await.unwrap().as_deref(), Some("zh"));
        }
    }
    assert_eq!(
        put(&goal, "goal.runtime.settings", json!({"value":"{}"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        put(
            &system,
            AUTH_SECRET_KEY,
            json!({"value":"not a signing key"})
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::NOT_FOUND
    );

    let before = ok(get(&dream).send().await.unwrap()).await;
    let prompt = before["params"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == ENGLISH_PROMPT)
        .unwrap();
    assert_eq!(prompt["value"], "Custom retained instruction");
    assert_eq!(prompt["prompt"]["default_changed"], true);
    let kept = ok(put(
        &dream,
        ENGLISH_PROMPT,
        json!({"prompt_action":"keep_custom"}),
    )
    .send()
    .await
    .unwrap())
    .await;
    assert_eq!(kept["value"], "Custom retained instruction");
    assert_eq!(kept["prompt"]["customized"], true);
    assert_eq!(kept["prompt"]["default_changed"], false);
    let reset = ok(put(
        &dream,
        ENGLISH_PROMPT,
        json!({"prompt_action":"use_default"}),
    )
    .send()
    .await
    .unwrap())
    .await;
    assert_eq!(reset["value"], reset["prompt"]["default_value"]);
    assert_eq!(reset["prompt"]["customized"], false);
    assert_eq!(reset["configured"], false);
    assert!(stored_value(&pool, ENGLISH_PROMPT).await.unwrap().is_none());

    // Reconciliation accepts the real stored envelope and must not rewrite a secret,
    // a user-selected language or the origin of a customized prompt.
    let mut tx = pool.begin().await.unwrap();
    seed_defaults(&mut tx, &encryption).await.unwrap();
    seed_defaults(&mut tx, &encryption).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        stored_value(&pool, "DEFAULT_LANGUAGE")
            .await
            .unwrap()
            .as_deref(),
        Some("zh")
    );
    let masked = ok(get(&system).send().await.unwrap()).await;
    assert!(!masked.to_string().contains(previous_credential));
    assert!(!masked.to_string().contains(AUTH_SECRET_KEY));
    let secret = masked["params"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == SMTP_PASSWORD)
        .unwrap();
    assert_eq!(secret["value"], Value::Null);
    assert_eq!(secret["secret"], true);
    assert_eq!(secret["configured"], true);
    assert_eq!(
        ok(put(&system, SMTP_PASSWORD, json!({"value":null}))
            .send()
            .await
            .unwrap())
        .await["configured"],
        true
    );
    assert_eq!(
        stored_value(&pool, SMTP_PASSWORD).await.unwrap(),
        Some(synthetic_historical_token)
    );
    sqlx::query("UPDATE public.params SET value = $2 WHERE name = $1")
        .bind(SMTP_PASSWORD)
        .bind(previous_credential)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        ok(put(&system, SMTP_PASSWORD, json!({})).send().await.unwrap()).await["configured"],
        true
    );
    assert_eq!(
        stored_value(&pool, SMTP_PASSWORD).await.unwrap().as_deref(),
        Some(previous_credential)
    );
    let new_secret = "replacement synthetic SMTP token";
    let saved = ok(put(&system, SMTP_PASSWORD, json!({"value":new_secret}))
        .send()
        .await
        .unwrap())
    .await;
    assert!(!saved.to_string().contains(new_secret));
    assert_eq!(
        encryption
            .decrypt(&stored_value(&pool, SMTP_PASSWORD).await.unwrap().unwrap())
            .unwrap(),
        new_secret
    );
    let cleared = ok(put(&system, SMTP_PASSWORD, json!({"clear_secret":true}))
        .send()
        .await
        .unwrap())
    .await;
    assert_eq!(cleared["configured"], false);

    sqlx::query("DELETE FROM public.role_privileges WHERE role_id = $1")
        .bind(editor_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        get(&editor).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        put(&editor, "DEFAULT_LANGUAGE", json!({"value":"en"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        stored_value(&pool, "DEFAULT_LANGUAGE")
            .await
            .unwrap()
            .as_deref(),
        Some("zh")
    );
    state.shutdown.cancel();
    server.abort();
    for (name, value, digest) in snapshot {
        sqlx::query("UPDATE public.params SET value = $2, default_digest = $3 WHERE name = $1")
            .bind(name)
            .bind(value)
            .bind(digest)
            .execute(&pool)
            .await
            .unwrap();
    }
    for role in [
        reader_id,
        editor_id,
        system_id,
        dream_id,
        goal_id,
        outsider_id,
    ] {
        sqlx::query("DELETE FROM public.roles WHERE id = $1")
            .bind(role)
            .execute(&pool)
            .await
            .unwrap();
    }
}

async fn ok(response: Response) -> Value {
    let status = response.status();
    let value: Value = response.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{value}");
    value
}

async fn grant(pool: &PgPool, privileges: &[&str]) -> (i32, String) {
    let identity = Uuid::new_v4().simple().to_string();
    let token = format!("ut_params_{identity}");
    let user: i32 = sqlx::query_scalar("INSERT INTO public.users (email, hashed_password, is_active) VALUES ($1,'synthetic',true) RETURNING id")
        .bind(format!("params-{identity}@example.invalid")).fetch_one(pool).await.unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
        .bind(format!("params-{identity}"))
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.role_privileges (role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code=ANY($2)")
        .bind(role).bind(privileges).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES ($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.user_tokens(user_id,token_encrypted,token_hash,enabled) VALUES ($1,'synthetic',encode(sha256(convert_to($2,'UTF8')),'hex'),true)")
        .bind(user).bind(&token).execute(pool).await.unwrap();
    (role, token)
}
