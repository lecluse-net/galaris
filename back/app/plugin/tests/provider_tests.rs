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
        catalogue_directory: std::env::temp_dir().join(Uuid::new_v4().simple().to_string()),
        sample_directory: std::env::temp_dir().join(Uuid::new_v4().simple().to_string()),
        catalogue: None,
    }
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
    zip(code, version, 1, &definition, &definition, false)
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
    zip(code, version, 1, &definition, &definition, false)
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
            "contract_version":1,
            "sha256":hex::encode(Sha256::digest(declared)),
        }],
    })).unwrap();
    let backend = format!("backend/{code}.json");
    signed_zip(&manifest, &[(backend.as_str(), stored)], extra)
}

pub(super) fn signed_zip(manifest: &[u8], files: &[(&str, &[u8])], extra: bool) -> Vec<u8> {
    compressed_zip(manifest, files, extra, CompressionMethod::Deflated)
}

fn compressed_zip(
    manifest: &[u8],
    files: &[(&str, &[u8])],
    extra: bool,
    method: CompressionMethod,
) -> Vec<u8> {
    let signature = SigningKey::from_bytes(&[39; 32]).sign(manifest).to_bytes();
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(method);
    for (name, data) in [
        ("manifest.json", manifest),
        ("manifest.sig", signature.as_slice()),
    ]
    .into_iter()
    .chain(files.iter().copied())
    {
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

fn many_templates(code: &str, data: &[u8]) -> Vec<u8> {
    let labels = json!({"en":"Fixture","fr":"Exemple"});
    let mut entries = Vec::new();
    let mut files = Vec::new();
    for index in 0..35 {
        let name = format!("{code}.item-{index}");
        let bytes = if index == 34 { data } else { b"{}" };
        entries.push(json!({
            "family":"data_template", "code":name, "label": labels,
            "contract_version":1, "sha256":hex::encode(Sha256::digest(bytes)),
        }));
        files.push((format!("data/{name}.json"), bytes));
    }
    let manifest = serde_json::to_vec(&json!({
        "format_version":2, "code":code, "version":"3.0.0", "label":labels, "description":labels,
        "minimum_galaris_version":"0.1.0", "maximum_galaris_version_exclusive":"0.3.0",
        "python_requirements":[], "runtime_requirements":[],
        "contributions":entries,
    }))
    .unwrap();
    let entries: Vec<_> = files
        .iter()
        .map(|(name, data)| (name.as_str(), *data))
        .collect();
    compressed_zip(&manifest, &entries, false, CompressionMethod::Stored)
}

fn content_bundle(code: &str, data: &[u8], module: Option<&[u8]>) -> Vec<u8> {
    let labels = json!({"en":"Fixture","fr":"Exemple"});
    let mut entry = json!({
        "family":"data_template", "code":code, "label":labels,
        "contract_version":1, "sha256":hex::encode(Sha256::digest(data))
    });
    let members = if let Some(module) = module {
        entry["family"] = json!("document_format");
        entry["version"] = json!(1);
        entry["frontend_sha256"] = json!(hex::encode(Sha256::digest(module)));
        vec![
            (format!("backend/{code}.json"), data),
            (format!("frontend/{code}.mjs"), module),
        ]
    } else {
        vec![(format!("data/{code}.json"), data)]
    };
    let manifest = serde_json::to_vec(&json!({
        "format_version":1, "code":code, "version":"3.0.0", "label":labels, "description":labels,
        "minimum_galaris_version":"0.1.0", "maximum_galaris_version_exclusive":"0.3.0",
        "contributions":[entry],
    }))
    .unwrap();
    let files: Vec<_> = members
        .iter()
        .map(|(name, data)| (name.as_str(), *data))
        .collect();
    signed_zip(&manifest, &files, false)
}

#[test]
fn templates_require_json_and_document_assets_do_not_execute_the_backend() {
    let policy = fixture_policy();
    let code = "synthetic.signed";
    let invalid = content_bundle(code, b"not-json", None);
    assert_eq!(
        archive::read(&invalid, &policy.publishers).unwrap_err(),
        InvalidArchive::Invalid
    );
    let js = b"export default {}";
    let bundle = content_bundle(code, br#"{"codec":"png"}"#, Some(js));
    let verified = archive::read(&bundle, &policy.publishers).unwrap();
    assert_eq!(verified.frontend[code].as_slice(), js);
    assert!(verified.templates.is_empty());
    assert!(verified.providers.is_empty());
}

#[test]
fn signed_definition_binds_exact_endpoint_and_auth() {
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
    let unknown = zip(code, "1.0.0", 2, b"{}", b"{}", false);
    assert_eq!(
        archive::read(&unknown, &policy.publishers).unwrap_err(),
        InvalidArchive::Invalid
    );
}

#[test]
fn signed_aliases_match_only_declared_endpoints() {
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
    let long_alias = format!("https://alias.example.invalid/{}", "a".repeat(501));
    let extended = fixture_archive_with_aliases(
        "synthetic.provider",
        "1.0.0",
        base,
        "api_key",
        &[long_alias.as_str(); 17],
    );
    let loaded = archive::read(&extended, &policy.publishers).unwrap();
    assert_eq!(loaded.providers[0].aliases.len(), 17);
    assert_eq!(loaded.providers[0].aliases[16], long_alias);

    let source = |alias| {
        serde_json::to_vec(&json!({
        "base_url":base, "auth_type":"api_key", "protocol":"chat_completions", "aliases":[alias],
    })).unwrap()
    };
    let signed = source(alias);
    let altered = source("https://altered.example.invalid/v1");
    let bundle = zip("synthetic.provider", "1.0.0", 1, &signed, &altered, false);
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
            zip(code, "1.0.0", 1, valid, b"{}", false),
            InvalidArchive::Signature,
        ),
        (
            zip(code, "1.0.0", 1, valid, valid, true),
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

pub(super) async fn token(pool: &PgPool, scope: &str, privileges: &[&str]) -> String {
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

pub(super) async fn receive(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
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
    let editor = token(
        &pool,
        "editor",
        &["PLUGIN_EDIT", "DOCUMENT_ACCESS", "DOCUMENT_EDIT"],
    )
    .await;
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
    let app = router::routes(Ok(policy.clone()))
        .merge(crate::app::document::routes())
        .with_state(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    crate::core::tls::install_default();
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
    let first = inspect(&bytes).await;
    assert_eq!(first["compatibility"], "supported");
    let catalogue = format!("{base}/catalog");
    let download = format!("{catalogue}/{}", first["digest"].as_str().unwrap());
    for url in [&catalogue, &download] {
        receive(
            client.get(url.as_str()).bearer_auth(&reader),
            StatusCode::FORBIDDEN,
        )
        .await;
    }
    std::fs::create_dir(&policy.catalogue_directory).unwrap();
    std::fs::write(policy.catalogue_directory.join("release.zip"), &bytes).unwrap();
    let entries = receive(client.get(&catalogue).bearer_auth(&editor), StatusCode::OK).await;
    assert_eq!(entries, json!([first]));
    let response = client
        .get(&download)
        .bearer_auth(&editor)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "application/zip");
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.bytes().await.unwrap().as_ref(), bytes.as_slice());
    std::fs::remove_dir_all(&policy.catalogue_directory).unwrap();
    receive(
        client.get(&download).bearer_auth(&editor),
        StatusCode::NOT_FOUND,
    )
    .await;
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
    // Both releases were just read successfully. Substituting another
    // validly signed archive for one must not disable its intact neighbour
    // or keep the former alias in the current transaction's selection.
    let mut altered = pool.begin().await.unwrap();
    sqlx::query("UPDATE public.plugin_releases SET archive=$2 WHERE code=$1 AND active")
        .bind(&other)
        .bind(&bytes)
        .execute(&mut *altered)
        .await
        .unwrap();
    assert_eq!(
        provider::match_endpoint(&mut altered, &policy, &supplied_alias)
            .await
            .unwrap(),
        EndpointMatch::Unique(resolved.clone()),
    );
    altered.rollback().await.unwrap();
    assert_eq!(
        provider::match_endpoint(&mut conn, &policy, &supplied_alias)
            .await
            .unwrap(),
        EndpointMatch::Ambiguous,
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
    let data = br#"[{"sku":"synthetic"}]"#;
    let template = content_bundle(&code, data, None);
    let preview = inspect(&template).await;
    assert_eq!(preview["compatibility"], "supported");
    install(&template, &preview, StatusCode::OK).await;
    let template_url = format!("{base}/{code}/templates/{code}");
    receive(client.get(&template_url), StatusCode::UNAUTHORIZED).await;
    receive(
        client.get(&template_url).bearer_auth(&reader),
        StatusCode::NOT_FOUND,
    )
    .await;
    change("3.0.0", "activate", StatusCode::OK).await;
    let response = client
        .get(&template_url)
        .bearer_auth(&reader)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "application/json");
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.bytes().await.unwrap().as_ref(), data);
    change("3.0.0", "deactivate", StatusCode::OK).await;
    change("3.0.0", "remove", StatusCode::OK).await;
    receive(
        client.get(&template_url).bearer_auth(&reader),
        StatusCode::NOT_FOUND,
    )
    .await;
    let drawing = format!("synthetic.drawing-{}", Uuid::new_v4().simple());
    let js = b"export default {}";
    let document = content_bundle(&drawing, br#"{"codec":"png"}"#, Some(js));
    let bundled = archive::read(&document, &policy.publishers).unwrap();
    let asset_url = format!("{base}/assets/{}/{drawing}.mjs", bundled.digest);
    let installed = receive(
        client
            .post(format!("{base}/install"))
            .bearer_auth(&editor)
            .multipart(
                upload(&document)
                    .text("digest", bundled.digest.clone())
                    .text("host_identity", policy.host_identity.clone()),
            ),
        StatusCode::OK,
    )
    .await;
    assert_eq!(installed["installed"], true);
    assert_eq!(installed["active"], false);
    assert_eq!(installed["selected"], false);
    receive(client.get(&asset_url), StatusCode::NOT_FOUND).await;
    let activate = |token: &str| {
        client
            .post(format!("{base}/{drawing}/3.0.0/activate"))
            .bearer_auth(token)
            .json(&json!({"host_identity":policy.host_identity}))
    };
    receive(activate(&reader), StatusCode::FORBIDDEN).await;
    let selected = receive(activate(&editor), StatusCode::OK).await;
    assert_eq!(selected["active"], true);
    let release: i32 =
        sqlx::query_scalar("SELECT id FROM public.plugin_releases WHERE code=$1 AND active")
            .bind(&drawing)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    let response = client.get(&asset_url).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.bytes().await.unwrap().as_ref(), js);
    let root = crate::core::storage::configured_file_root().unwrap();
    assert!(root.starts_with(std::env::temp_dir()));
    std::fs::create_dir_all(&root).unwrap();
    sqlx::query("INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING")
        .execute(&pool).await.unwrap();
    let store: Uuid = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let marker = root.join(".store-uuid");
    if marker.exists() {
        assert_eq!(
            std::fs::read_to_string(marker).unwrap().trim(),
            store.to_string()
        );
    } else {
        std::fs::write(marker, store.to_string()).unwrap();
    }
    let owner: i32 =
        sqlx::query_scalar("SELECT user_id FROM public.user_tokens WHERE token_hash=$1")
            .bind(hex::encode(Sha256::digest(editor.as_bytes())))
            .fetch_one(&pool)
            .await
            .unwrap();
    let documents = format!("{}/documents", base.trim_end_matches("/plugins"));
    let formats = async || {
        receive(
            client
                .get(format!("{documents}/formats"))
                .bearer_auth(&editor),
            StatusCode::OK,
        )
        .await
    };
    assert!(
        formats()
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["code"] == drawing)
    );
    let created = receive(client.post(&documents).bearer_auth(&editor).json(&json!({
        "owner_kind":"user","owner_id":owner,"title":"Synthetic drawing","document_format":drawing
    })), StatusCode::CREATED).await;
    let url = format!("{documents}/{}", created["id"].as_str().unwrap());
    let mut image = Cursor::new(Vec::new());
    image::RgbaImage::new(12, 12)
        .write_to(&mut image, image::ImageFormat::Png)
        .unwrap();
    use base64::{Engine, engine::general_purpose::STANDARD};
    let edit = |bytes: &[u8]| {
        client
            .patch(&url)
            .bearer_auth(&editor)
            .header("x-editorial-profile-version", "1")
            .json(&json!({"expected_revision":1,"payload":{"base64":STANDARD.encode(bytes)}}))
    };
    receive(edit(b"invalid"), StatusCode::UNPROCESSABLE_ENTITY).await;
    let projections = async || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.memory_automation_jobs
             WHERE kind='document_projection' AND payload->>'identity'=$1",
        )
        .bind(created["id"].as_str().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let before_edit = projections().await;
    assert_eq!(
        receive(edit(image.get_ref()), StatusCode::OK).await["revision"],
        2
    );
    let per_revision = projections().await - before_edit;
    assert!(per_revision > 0);
    receive(edit(image.get_ref()), StatusCode::CONFLICT).await;
    for update in [
        json!({"title":"Unversioned change"}),
        json!({"keywords":["unversioned"],"expected_revision":2}),
        json!({"expected_revision":2,"title":"Combined change",
               "payload":{"base64":STANDARD.encode(image.get_ref())}}),
    ] {
        receive(
            client.patch(&url).bearer_auth(&editor)
                .header("x-editorial-profile-version", "1").json(&update),
            StatusCode::CONFLICT,
        ).await;
    }
    receive(
        client.patch(&url).bearer_auth(&editor).json(&json!({"title":"Synthetic drawing"})),
        StatusCode::OK,
    ).await;
    let rename = || {
        client.patch(&url).bearer_auth(&editor).json(
            &json!({"expected_lock_version":2,"title":"Updated drawing","keywords":["drawing"]}),
        )
    };
    let renamed = receive(rename(), StatusCode::OK).await;
    assert_eq!(renamed["revision"], 2);
    assert_eq!(renamed["title"], "Updated drawing");
    receive(rename(), StatusCode::CONFLICT).await;
    let restore = |revision: i32, expected: i32| {
        client
            .post(format!("{url}/content-revisions/{revision}/restore"))
            .bearer_auth(&editor)
            .json(&json!({"expected_revision":expected}))
    };
    let before_restore = projections().await;
    assert_eq!(
        receive(restore(1, 2), StatusCode::OK).await["content_hash"],
        created["content_hash"]
    );
    assert_eq!(projections().await - before_restore, per_revision);
    assert_eq!(receive(restore(2, 3), StatusCode::OK).await["revision"], 4);
    std::fs::create_dir_all(&policy.catalogue_directory).unwrap();
    let catalogue_key = SigningKey::from_bytes(&[29; 32]);
    let cache = CatalogueCache::new(
        &policy.catalogue_directory,
        "https://catalogue.example.invalid/",
        catalogue_key.verifying_key().to_bytes(),
    );
    let now = chrono::Utc::now();
    let index = serde_json::to_vec(&json!({
        "format_version": 1, "sequence": 1, "issued_at": now,
        "expires_at": now + chrono::TimeDelta::hours(1),
        "releases": [], "revoked": [bundled.digest],
    }))
    .unwrap();
    let signature = catalogue_key.sign(&index).to_bytes();
    let mut withdrawn = policy.clone();
    withdrawn.catalogue = Some(std::sync::Arc::new(cache));
    // Replace only the HTTPS boundary. No catalogue read in the UI is needed
    // to withdraw this release. An invalid signature cannot disable it.
    let response = |url: String, limit: Option<usize>, signature: &[u8]| {
        let body = match url.as_str() {
            "https://catalogue.example.invalid/index.sig" => signature.to_vec(),
            "https://catalogue.example.invalid/index.json" => index.clone(),
            _ => panic!("a refresh must not download or execute plugin bundles"),
        };
        assert!(limit.is_none_or(|size| body.len() <= size));
        Some(body)
    };
    let invalid = async |url, limit| response(url, limit, &[0; 64]);
    assert!(
        super::maintenance::refresh(&pool, &withdrawn, invalid)
            .await
            .is_err()
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT active AND NOT revoked FROM public.plugin_releases WHERE id=$1"
        )
        .bind(release)
        .fetch_one(&mut *conn)
        .await
        .unwrap()
    );
    let valid = async |url, limit| response(url, limit, &signature);
    super::maintenance::refresh(&pool, &withdrawn, valid)
        .await
        .unwrap();
    let (active, revoked, retained): (bool, bool, Vec<u8>) =
        sqlx::query_as("SELECT active, revoked, archive FROM public.plugin_releases WHERE id=$1")
            .bind(release)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert!(!active && revoked);
    assert_eq!(retained, document);
    // Network failure and startup replay both retain the signed withdrawal.
    super::maintenance::refresh(&pool, &withdrawn, async |_, _| None)
        .await
        .unwrap();
    // A server can deliver its signature and then stall on the index.
    let stalled = async |url: String, _| {
        if url.ends_with("/index.sig") {
            Some(signature.to_vec())
        } else {
            std::future::pending().await
        }
    };
    tokio::time::timeout(
        Duration::from_secs(3),
        crate::core::settings::TEST_CONTROL_TIMEOUT.scope(
            Some(Duration::from_millis(50)),
            super::maintenance::refresh(&pool, &withdrawn, stalled),
        ),
    ).await.unwrap().unwrap();
    super::registry::apply_revocations(&pool, &withdrawn)
        .await
        .unwrap();
    let receipts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.plugin_events WHERE release_id=$1 AND operation='revoked'",
    )
    .bind(release)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(receipts, 1);
    receive(restore(1, 4), StatusCode::CONFLICT).await;
    assert!(
        !formats()
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["code"] == drawing)
    );
    let source = client
        .get(format!("{url}/source"))
        .bearer_auth(&editor)
        .send()
        .await
        .unwrap();
    assert_eq!(source.status(), StatusCode::OK);
    assert_eq!(
        source.bytes().await.unwrap().as_ref(),
        image.get_ref().as_slice()
    );
    std::fs::remove_dir_all(&policy.catalogue_directory).unwrap();
    receive(client.get(&asset_url), StatusCode::NOT_FOUND).await;
    server.abort();
}

#[test]
fn signed_yaml_presets_require_matching_identity_and_connection_owned_credentials() {
    let labels = json!({"en":"Fixture","fr":"Exemple"});
    let policy = fixture_policy();
    let bundle = |yaml: &str| {
        let data = yaml.as_bytes();
        let manifest = serde_json::to_vec(&json!({
            "format_version":1, "code":"synthetic.catalogue", "version":"1.0.0",
            "label":labels, "description":labels,
            "minimum_galaris_version":"0.1.0", "maximum_galaris_version_exclusive":"2.0.0",
            "contributions":[{
                "family":"service_preset", "code":"fixture-rest", "label":labels,
                "contract_version":1, "sha256":hex::encode(Sha256::digest(data))
            }],
        }))
        .unwrap();
        archive::read(
            &signed_zip(&manifest, &[("services/fixture-rest.yaml", data)], false),
            &policy.publishers,
        )
    };
    let yaml = r#"
code: fixture-rest
label: Synthetic REST
catalog:
  version: 1.0.0
capabilities: [rest.api]
rest_config:
  base_url: https://fixture.example.invalid
"#;
    let valid = bundle(yaml).unwrap();
    assert!(valid.presets_supported);
    assert_eq!(
        valid.presets[0]["catalog"]["plugin_code"],
        "synthetic.catalogue"
    );
    assert_eq!(valid.presets[0]["catalog"]["plugin_version"], "1.0.0");
    assert!(bundle(&yaml.replace("fixture-rest", "other-name")).is_err());
    assert!(
        bundle(&format!(
            "{yaml}connection_schema:\n  params:\n    key: {{type: password, default: forbidden}}"
        ))
        .is_err()
    );
    assert!(bundle(&format!("{yaml}description: &a value\nicon: *a")).is_err());
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_plugin_mutations_keep_samples_and_signed_selection_separate() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let editor = token(&pool, "editor", &["PLUGIN_EDIT"]).await;
    let reader = token(&pool, "reader", &["PLUGIN_ACCESS"]).await;
    let mut policy = fixture_policy();
    policy.is_dev = true;
    let sample = policy.sample_directory.join("drawing");
    std::fs::create_dir_all(&sample).unwrap();
    let labels = json!({"en":"Fixture","fr":"Exemple"});
    std::fs::write(
        sample.join("manifest.json"),
        json!({
            "code":"sample.drawing", "version":"1.0.0", "label":labels,
            "description":labels, "contributions":[{
                "family":"document_format", "code":"sample.drawing", "label":labels,
                "contract_version":1,
            }],
        })
        .to_string(),
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/plugins", listener.local_addr().unwrap());
    let app = router::routes(Ok(policy.clone())).with_state(AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let sample_state = async |active: bool| {
        let entries = receive(client.get(&base).bearer_auth(&reader), StatusCode::OK).await;
        let item = entries
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["manifest"]["code"] == "sample.drawing")
            .unwrap();
        assert_eq!(item["source"], "development_sample");
        assert_eq!(item["active"], active);
        let detail = receive(
            client
                .get(format!("{base}/sample.drawing"))
                .bearer_auth(&reader),
            StatusCode::OK,
        )
        .await;
        assert_eq!(&detail["releases"][0], item);
        assert_eq!(detail["events"], json!([]));
    };
    let change_sample = async |verb: &str, token: &str, status| {
        receive(
            client
                .post(format!("{base}/sample.drawing/1.0.0/{verb}"))
                .bearer_auth(token)
                .json(&json!({"source":"development_sample"})),
            status,
        )
        .await
    };
    sample_state(true).await;
    change_sample("deactivate", &reader, StatusCode::FORBIDDEN).await;
    sample_state(true).await;
    for _ in 0..2 {
        assert_eq!(
            change_sample("deactivate", &editor, StatusCode::OK).await["active"],
            false
        );
    }
    sample_state(false).await;
    assert_eq!(
        change_sample("remove", &editor, StatusCode::CONFLICT).await["detail"],
        "development_sample",
    );
    change_sample("activate", &editor, StatusCode::OK).await;
    sample_state(true).await;

    let code = format!("synthetic.data-{}", Uuid::new_v4().simple());
    let content = serde_json::to_vec(&json!({"fixture":"z".repeat(4_194_305)})).unwrap();
    let bytes = many_templates(&code, &content);
    assert!(bytes.len() > 4_194_304);
    let preview = receive(
        client
            .post(format!("{base}/preview"))
            .bearer_auth(&editor)
            .multipart(upload(&bytes)),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        preview["manifest"]["contributions"]
            .as_array()
            .unwrap()
            .len(),
        35
    );
    let digest = preview["digest"].as_str().unwrap();
    let host = preview["host_identity"].as_str().unwrap();
    let install = async |token: &str, expected: &str, status| {
        receive(
            client
                .post(format!("{base}/install"))
                .bearer_auth(token)
                .multipart(
                    upload(&bytes)
                        .text("comment", "additional metadata")
                        .text("digest", expected.to_owned())
                        .text("digest", expected.to_owned())
                        .text("host_identity", host.to_owned())
                        .text("force", "False"),
                ),
            status,
        )
        .await
    };
    install(&reader, digest, StatusCode::FORBIDDEN).await;
    assert_eq!(
        install(&editor, &"0".repeat(64), StatusCode::CONFLICT).await["detail"],
        "preview_changed",
    );
    let (a, b) = tokio::join!(
        install(&editor, digest, StatusCode::OK),
        install(&editor, digest, StatusCode::OK),
    );
    assert_eq!(a, b);
    assert_eq!(a["active"], false);
    let change = async |verb: &str, status| {
        receive(
            client
                .post(format!("{base}/{code}/3.0.0/{verb}"))
                .bearer_auth(&editor)
                .json(&json!({"host_identity":host})),
            status,
        )
        .await
    };
    assert_eq!(change("activate", StatusCode::OK).await["active"], true);
    assert_eq!(change("activate", StatusCode::OK).await["active"], true);
    let received = client
        .get(format!("{base}/{code}/templates/{code}.item-34"))
        .bearer_auth(&reader)
        .send()
        .await
        .unwrap();
    assert_eq!(received.status(), StatusCode::OK);
    let received = received.bytes().await.unwrap();
    assert_eq!(received.len(), content.len());
    assert_eq!(Sha256::digest(&received), Sha256::digest(&content));
    assert_eq!(
        change("remove", StatusCode::CONFLICT).await["detail"],
        "deactivate_first"
    );
    assert_eq!(change("deactivate", StatusCode::OK).await["active"], false);
    assert_eq!(change("remove", StatusCode::OK).await["installed"], false);
    let detail = receive(
        client.get(format!("{base}/{code}")).bearer_auth(&reader),
        StatusCode::OK,
    )
    .await;
    let events = detail["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["operation"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(events, ["removed", "deactivated", "activated", "installed"]);
    server.abort();
    std::fs::remove_dir_all(&policy.sample_directory).unwrap();
}

#[test]
fn signed_protocols_limit_preview_types_and_readable_files() {
    let policy = fixture_policy();
    let code = "synthetic.files";
    let labels = json!({"en":"Fixture","fr":"Exemple"});
    let build = |family: &str, config: Value| {
        let bytes = serde_json::to_vec(&config).unwrap();
        let manifest = serde_json::to_vec(&json!({
            "format_version":1,"code":code,"version":"1.0.0","label":labels,"description":labels,
            "minimum_galaris_version":"0.1.0","maximum_galaris_version_exclusive":"1.0.0",
            "contributions":[{"family":family,"code":code,"label":labels,"contract_version":1,
                "sha256":hex::encode(Sha256::digest(&bytes))}]
        }))
        .unwrap();
        let zip = signed_zip(
            &manifest,
            &[("backend/synthetic.files.json", &bytes)],
            false,
        );
        archive::read(&zip, &policy.publishers)
    };
    let files = |name| {
        build(
            "file_share_protocol",
            json!({"transport":"http_bearer","names":[name]}),
        )
    };
    assert_eq!(files("note.txt").unwrap().files[code], ["note.txt"]);
    let names = (1..=17)
        .map(|id| format!("File {id}-{}.txt", "a".repeat(128)))
        .collect::<Vec<_>>();
    let extended = build(
        "file_share_protocol",
        json!({"transport":"http_bearer","names":names}),
    )
    .unwrap();
    assert_eq!(extended.files[code], names);
    for name in [
        "..",
        "/secret",
        "a?b",
        "a#b",
        "%2f",
        "https://other.invalid",
    ] {
        assert_eq!(files(name).unwrap_err(), InvalidArchive::Invalid);
    }
    let preview = |kind| {
        build(
            "preview_converter",
            json!({"converter":kind,"extension":".note"}),
        )
    };
    assert_eq!(preview("utf8").unwrap().previews[".note"], code);
    assert_eq!(preview("html").unwrap_err(), InvalidArchive::Invalid);
}
