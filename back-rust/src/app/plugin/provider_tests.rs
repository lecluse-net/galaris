use std::{
    io::{Cursor, Write},
    time::Duration,
};

use axum::http::StatusCode;
use ed25519_dalek::{Signer, SigningKey};
use reqwest::{
    Client,
    multipart::{Form, Part},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use crate::core::http::AppState;

use super::{
    archive::{self, InvalidArchive},
    catalogue::cache::CatalogueCache,
    provider::{self, EndpointMatch, ProviderPolicy},
    router,
};

#[tokio::test]
async fn configured_remote_policy_cannot_bypass_an_unmounted_watermark() {
    let mut policy = fixture_policy();
    assert!(policy.watermark().await.unwrap().is_none());
    let missing =
        std::path::PathBuf::from("target").join(format!("unmounted-catalogue-{}", Uuid::new_v4()));
    policy.catalogue = Some(std::sync::Arc::new(CatalogueCache::new(
        &missing,
        "https://catalogue.example.invalid/",
        [72; 32],
    )));
    assert!(policy.watermark().await.is_err());
}

pub(crate) fn fixture_policy() -> ProviderPolicy {
    let key = SigningKey::from_bytes(&[39; 32]);
    ProviderPolicy {
        publishers: [(
            "synthetic".into(),
            hex::encode(key.verifying_key().as_bytes()),
        )]
        .into(),
        executable: ["synthetic".into()].into(),
        host_version: "0.2.0".into(),
        host_identity: "b".repeat(64),
        revision: "c".repeat(40),
        is_dev: false,
        catalogue: None,
    }
}

pub(crate) fn fixture_routes() -> axum::Router<AppState> {
    router::routes(Ok(fixture_policy()))
}

pub(crate) fn fixture_archive(
    code: &str,
    version: &str,
    endpoint: &str,
    auth_type: &str,
) -> Vec<u8> {
    let definition =
        json!({"base_url":endpoint,"auth_type":auth_type,"protocol":"chat_completions"});
    let definition = serde_json::to_vec(&definition).unwrap();
    zip(code, version, 3, &definition, &definition, false)
}

pub(crate) fn fixture_archive_with_aliases(
    code: &str,
    version: &str,
    endpoint: &str,
    auth_type: &str,
    aliases: &[&str],
) -> Vec<u8> {
    let definition = serde_json::to_vec(&json!({
        "base_url":endpoint,
        "auth_type":auth_type,
        "protocol":"chat_completions",
        "aliases":aliases,
    }))
    .unwrap();
    zip(code, version, 3, &definition, &definition, false)
}

fn zip(
    code: &str,
    version: &str,
    format: u32,
    declared: &[u8],
    stored: &[u8],
    extra: bool,
) -> Vec<u8> {
    let labels = json!({"en":"Fixture not an endpoint","fr":"Fournisseur synthétique"});
    let manifest = serde_json::to_vec(&json!({
        "format_version":format, "code":code, "version":version, "label":labels, "description":labels,
        "minimum_galaris_version":"0.1.0", "maximum_galaris_version_exclusive":"0.3.0",
        "contributions":[{
            "family":"llm_provider", "code":code, "label":labels,
            "contract_version":if format == 3 {2} else {1},
            "sha256":hex::encode(Sha256::digest(declared)),
        }],
    })).unwrap();
    let signature = SigningKey::from_bytes(&[39; 32]).sign(&manifest).to_bytes();
    let extension = if format == 3 { "json" } else { "py" };
    let backend = format!("backend/{code}.{extension}");
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, data) in [
        ("manifest.json", manifest.as_slice()),
        ("manifest.sig", signature.as_slice()),
        (backend.as_str(), stored),
    ] {
        zip.start_file(name, options).unwrap();
        zip.write_all(data).unwrap();
    }
    if extra {
        zip.start_file("backend/not-declared.json", options)
            .unwrap();
        zip.write_all(b"{}").unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn signed_definition_binds_exact_endpoint_and_auth_without_executing_legacy_python() {
    let code = "synthetic.provider";
    let policy = fixture_policy();
    let archive = fixture_archive(
        code,
        "1.0.0",
        "https://provider.example.invalid/v1",
        "api_key",
    );
    let candidate = archive::read(&archive, &policy.publishers).unwrap();
    assert_eq!(
        candidate.providers[0].display_name,
        "Fixture not an endpoint"
    );
    assert_eq!(
        candidate.providers[0].base_url,
        "https://provider.example.invalid/v1"
    );
    assert!(candidate.providers[0].requires_api_key());
    assert!(candidate.providers[0].aliases.is_empty());
    assert_eq!(
        archive::read(&archive, &Default::default()).unwrap_err(),
        InvalidArchive::Untrusted,
    );
    let legacy = b"raise NotImplementedError('not executed')";
    let archive = zip(code, "1.0.0", 2, legacy, legacy, false);
    let candidate = archive::read(&archive, &policy.publishers).unwrap();
    assert!(!candidate.manifest.native_providers() && candidate.providers.is_empty());
}

#[test]
fn signed_aliases_match_only_declared_endpoints_with_python_normalization() {
    let policy = fixture_policy();
    let base = "https://provider.example.invalid/v1";
    let alias = "https://alias.example.invalid/Legacy/V1";
    let bundle =
        fixture_archive_with_aliases("synthetic.provider", "1.0.0", base, "api_key", &[alias]);
    let verified = archive::read(&bundle, &policy.publishers).unwrap();
    let profile = &verified.providers[0];
    assert_eq!(profile.aliases, [alias]);
    assert!(profile.matches_endpoint(" HTTPS://PROVIDER.EXAMPLE.INVALID/V1/ "));
    assert!(
        profile.matches_endpoint("\u{1c}\u{a0}HTTPS://ALIAS.EXAMPLE.INVALID/LEGACY/V1///\u{1f}")
    );
    for different in [
        "https://alias.example.invalid",
        "https://alias.example.invalid:443/Legacy/V1",
        "https://alias.example.invalid/Legacy",
        "https://alias.example.invalid/Legacy/V1?query",
        "https://not-alias.example.invalid/Legacy/V1",
        "",
    ] {
        assert!(!profile.matches_endpoint(different), "{different}");
    }

    for invalid in [
        "http://alias.example.invalid/v1",
        "https://*.example.invalid/v1",
        "https://alias.example.invalid/v1?query",
        "https://alias.example.invalid/v1#fragment",
        "https://user:pass@alias.example.invalid/v1",
        "https://alias.example.invalid/../v1",
        " https://alias.example.invalid/v1",
        "file:///operator/alias",
    ] {
        let bundle = fixture_archive_with_aliases(
            "synthetic.provider",
            "1.0.0",
            base,
            "api_key",
            &[invalid],
        );
        assert_eq!(
            archive::read(&bundle, &policy.publishers).unwrap_err(),
            InvalidArchive::ProviderDefinition,
            "{invalid}",
        );
    }
    let oversize =
        fixture_archive_with_aliases("synthetic.provider", "1.0.0", base, "api_key", &[alias; 17]);
    assert_eq!(
        archive::read(&oversize, &policy.publishers).unwrap_err(),
        InvalidArchive::ProviderDefinition,
    );

    let source = |alias| {
        serde_json::to_vec(&json!({
        "base_url":base, "auth_type":"api_key", "protocol":"chat_completions", "aliases":[alias],
    })).unwrap()
    };
    let signed = source(alias);
    let altered = source("https://altered.example.invalid/v1");
    let bundle = zip("synthetic.provider", "1.0.0", 3, &signed, &altered, false);
    assert_eq!(
        archive::read(&bundle, &policy.publishers).unwrap_err(),
        InvalidArchive::Signature
    );
}

#[test]
fn rejects_changed_member_undeclared_member_and_unsafe_provider_definition() {
    let code = "synthetic.provider";
    let policy = fixture_policy();
    let valid = br#"{"base_url":"https://provider.example.invalid/v1","auth_type":"api_key","protocol":"chat_completions"}"#;
    for (archive, error) in [
        (
            zip(code, "1.0.0", 3, valid, b"{}", false),
            InvalidArchive::Signature,
        ),
        (
            zip(code, "1.0.0", 3, valid, valid, true),
            InvalidArchive::Invalid,
        ),
        (
            fixture_archive(
                code,
                "1.0.0",
                "https://provider.example.invalid/v1?token=x",
                "api_key",
            ),
            InvalidArchive::ProviderDefinition,
        ),
        (
            fixture_archive(
                code,
                "1.0.0",
                "http://provider.example.invalid/v1",
                "optional_api_key",
            ),
            InvalidArchive::ProviderDefinition,
        ),
        (
            fixture_archive(
                code,
                "1.0.0",
                "https://provider.example.invalid/v1",
                "oauth",
            ),
            InvalidArchive::ProviderDefinition,
        ),
    ] {
        assert_eq!(
            archive::read(&archive, &policy.publishers).unwrap_err(),
            error
        );
    }
}

async fn token(pool: &PgPool, scope: &str, privileges: &[&str]) -> String {
    let marker = format!("plugin-{scope}-{}", Uuid::new_v4().simple());
    let token = format!("ut_synthetic_{marker}");
    sqlx::query(
        "WITH person AS (
           INSERT INTO public.users (email,hashed_password,is_active)
           VALUES ($1,'synthetic',true) RETURNING id
         ), test_role AS (
           INSERT INTO public.roles(code) VALUES($2) RETURNING id
         ), membership AS (
           INSERT INTO public.assignments (user_id,role_id,is_default)
           SELECT person.id,test_role.id,true FROM person CROSS JOIN test_role
         ), granted AS (
           INSERT INTO public.role_privileges (role_id,privilege_id)
           SELECT test_role.id,p.id FROM test_role JOIN public.privileges p ON p.code=ANY($3)
         )
         INSERT INTO public.user_tokens(user_id,label,token_encrypted,token_hash,enabled)
           SELECT id,'Synthetic plugin test','synthetic',$4,true FROM person",
    )
    .bind(format!("{marker}@example.invalid"))
    .bind(&marker)
    .bind(privileges)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(pool)
    .await
    .unwrap();
    token
}

async fn receive(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, expected, "{body}");
    serde_json::from_str(&body).unwrap()
}

pub(crate) fn upload(data: &[u8]) -> Form {
    Form::new().part(
        "file",
        Part::bytes(data.to_vec()).file_name("synthetic.zip"),
    )
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_signed_provider_http_install_activate_replace_and_withdraw() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let editor = token(&pool, "editor", &["PLUGIN_EDIT"]).await;
    let reader = token(&pool, "reader", &["PLUGIN_ACCESS"]).await;
    let policy = fixture_policy();
    let state = AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/plugins", listener.local_addr().unwrap());
    let app = router::routes(Ok(policy.clone())).with_state(state);
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let code = format!("synthetic.provider-{}", Uuid::new_v4().simple());
    let endpoint = format!("https://provider.example.invalid/{code}/v1");
    let alias = format!("https://alias.example.invalid/{code}/Legacy");
    let supplied_alias = format!(" {}///\t", alias.to_uppercase());
    let bytes = fixture_archive_with_aliases(&code, "1.0.0", &endpoint, "api_key", &[&alias]);
    let mut conn = pool.acquire().await.unwrap();
    receive(client.get(&base), StatusCode::UNAUTHORIZED).await;
    receive(
        client
            .post(format!("{base}/preview"))
            .bearer_auth(&reader)
            .multipart(upload(&bytes)),
        StatusCode::FORBIDDEN,
    )
    .await;
    let inspect = async |bytes: &[u8]| {
        receive(
            client
                .post(format!("{base}/preview"))
                .bearer_auth(&editor)
                .multipart(upload(bytes)),
            StatusCode::OK,
        )
        .await
    };
    let install = async |bytes: &[u8], preview: &Value, status| {
        let form = upload(bytes)
            .text("digest", preview["digest"].as_str().unwrap().to_owned())
            .text(
                "host_identity",
                preview["host_identity"].as_str().unwrap().to_owned(),
            );
        receive(
            client
                .post(format!("{base}/install"))
                .bearer_auth(&editor)
                .multipart(form),
            status,
        )
        .await
    };
    let change = async |version: &str, op: &str, status| {
        receive(
            client
                .post(format!("{base}/{code}/{version}/{op}"))
                .bearer_auth(&editor)
                .json(&json!({"host_identity":policy.host_identity})),
            status,
        )
        .await
    };
    let legacy = b"# historical executable is not a native definition";
    let historical = zip(&code, "0.9.0", 2, legacy, legacy, false);
    let blocked = inspect(&historical).await;
    assert_eq!(blocked["compatibility"], "legacy_executable");
    assert_eq!(
        install(&historical, &blocked, StatusCode::CONFLICT).await["detail"],
        "legacy_executable"
    );
    let first = inspect(&bytes).await;
    assert_eq!(first["compatibility"], "supported");
    assert_eq!(
        install(&bytes, &first, StatusCode::OK).await["active"],
        false
    );
    assert_eq!(
        install(&bytes, &first, StatusCode::OK).await["selected"],
        false
    );
    assert!(
        provider::resolve(&mut conn, &policy, &code)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        provider::match_endpoint(&mut conn, &policy, &supplied_alias)
            .await
            .unwrap(),
        EndpointMatch::Absent,
    );
    assert_eq!(
        change("1.0.0", "activate", StatusCode::OK).await["active"],
        true
    );
    let resolved = provider::resolve(&mut conn, &policy, &code)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resolved.base_url, endpoint);
    assert_eq!(resolved.digest, first["digest"].as_str().unwrap());
    assert!(resolved.requires_api_key());
    for address in [&endpoint, &supplied_alias] {
        assert_eq!(
            provider::match_endpoint(&mut conn, &policy, address)
                .await
                .unwrap(),
            EndpointMatch::Unique(resolved.clone()),
        );
    }
    assert!(
        provider::list(&mut conn, &policy)
            .await
            .unwrap()
            .iter()
            .any(|entry| entry == &resolved)
    );

    let other = format!("synthetic.provider-overlap-{}", Uuid::new_v4().simple());
    let conflicting = fixture_archive_with_aliases(
        &other,
        "1.0.0",
        "https://another-provider.example.invalid/v1",
        "optional_api_key",
        &[&alias],
    );
    let conflict_preview = inspect(&conflicting).await;
    install(&conflicting, &conflict_preview, StatusCode::OK).await;
    let change_other = async |operation| {
        receive(
            client
                .post(format!("{base}/{other}/1.0.0/{operation}"))
                .bearer_auth(&editor)
                .json(&json!({"host_identity":policy.host_identity})),
            StatusCode::OK,
        )
        .await
    };
    change_other("activate").await;
    assert_eq!(
        provider::match_endpoint(&mut conn, &policy, &supplied_alias)
            .await
            .unwrap(),
        EndpointMatch::Ambiguous,
    );
    assert_eq!(
        provider::resolve(&mut conn, &policy, &code).await.unwrap(),
        Some(resolved.clone())
    );
    change_other("deactivate").await;
    change_other("remove").await;
    assert_eq!(
        provider::match_endpoint(&mut conn, &policy, &supplied_alias)
            .await
            .unwrap(),
        EndpointMatch::Unique(resolved),
    );

    let next_endpoint = "https://another-provider.example.invalid/v1";
    let next = fixture_archive(&code, "2.0.0", next_endpoint, "optional_api_key");
    let preview = inspect(&next).await;
    assert_eq!(
        install(&next, &preview, StatusCode::OK).await["active"],
        false
    );
    assert_eq!(
        provider::resolve(&mut conn, &policy, &code)
            .await
            .unwrap()
            .unwrap()
            .base_url,
        endpoint
    );
    assert_eq!(
        change("2.0.0", "activate", StatusCode::OK).await["active"],
        true
    );
    let moved = provider::resolve(&mut conn, &policy, &code)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(moved.base_url, next_endpoint);
    assert!(!moved.requires_api_key());
    assert_eq!(
        provider::match_endpoint(&mut conn, &policy, &supplied_alias)
            .await
            .unwrap(),
        EndpointMatch::Absent,
    );
    assert_eq!(
        change("2.0.0", "remove", StatusCode::CONFLICT).await["detail"],
        "deactivate_first"
    );
    assert_eq!(
        change("2.0.0", "deactivate", StatusCode::OK).await["selected"],
        false
    );
    assert!(
        provider::resolve(&mut conn, &policy, &code)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        change("2.0.0", "remove", StatusCode::OK).await["installed"],
        false
    );
    let detail = receive(
        client.get(format!("{base}/{code}")).bearer_auth(&reader),
        StatusCode::OK,
    )
    .await;
    let operations: Vec<_> = detail["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["operation"].as_str().unwrap())
        .collect();
    assert_eq!(
        operations,
        [
            "removed",
            "deactivated",
            "activated",
            "deactivated",
            "installed",
            "activated",
            "installed"
        ]
    );
    assert!(
        provider::resolve(&mut conn, &policy, &code)
            .await
            .unwrap()
            .is_none()
    );
    server.abort();
}
