use super::*;
use crate::app::document::agent_library::tests::{agent, document, user};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

const UNSAVED: &str = "<p>Édition synthétique</p><p style='break-before:page'>Page 2</p>";

#[test]
fn document_export_pdf_bounds_utf8_input_and_binary_output() {
    for (symbol, count) in [("é", HTML_BYTES / 2), ("x", HTML_CHARS)] {
        assert!(
            Snapshot {
                html: symbol.repeat(count)
            }
            .render_request()
            .is_ok()
        );
        assert!(
            Snapshot {
                html: symbol.repeat(count + 1)
            }
            .render_request()
            .is_err()
        );
    }
    let mut huge = b"%PDF-".to_vec();
    huge.resize(PDF_BYTES + 1, 0);
    assert_eq!(
        pdf_response(Ok(huge)).unwrap_err().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

async fn renderer(
    operation: &'static str,
    request: Value,
    limit: usize,
) -> Result<Vec<u8>, ApiError> {
    assert_eq!(operation, "render-pdf");
    assert_eq!(limit, 16 * 1024 * 1024);
    assert_eq!(request["first_page_only"], false);
    match request["html"].as_str().unwrap() {
        UNSAVED => Ok(b"%PDF-synthetic".to_vec()),
        "malformed" => Ok(b"invalid".to_vec()),
        "offline" => Err(ApiError::internal()),
        _ => panic!("unexpected render request"),
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_document_export_pdf_checks_live_scope_and_prints_unsaved_edits() {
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
    let mut tx = pool.begin().await.unwrap();
    let (owner, owner_token) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
    let (manager, manager_token) = user(&mut tx, &["DOCUMENT_ACCESS"]).await;
    let (other, other_token) = user(&mut tx, &["FILE_ACCESS"]).await;
    let reader = agent(&mut tx, manager, "Synthetic print reader", false).await;
    let (id, share) = document(&mut tx, Some(owner), None, "text", &[]).await;
    let (protected, _) = document(&mut tx, Some(owner), None, "text", &[]).await;
    let (process, _) = document(&mut tx, Some(owner), None, "process", &[]).await;
    let (unprivileged, _) = document(&mut tx, Some(other), None, "text", &[]).await;
    sqlx::query("UPDATE public.documents SET deletion_protected=true WHERE id=$1")
        .bind(protected)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.share_grants(id,share_id,agent_id,can_write) VALUES(gen_random_uuid(),$1,$2,false)").bind(share).bind(reader).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let saved = async || {
        sqlx::query_as::<_, (i32, i32, String)>(
            "SELECT revision,lock_version,content FROM public.documents WHERE id=$1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let before = saved().await;
    assert_ne!(before.2, UNSAVED);
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/documents", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, routes_with(renderer).with_state(state))
            .await
            .unwrap()
    });
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap();
    let post = async |doc: Uuid, token: &str, html: &str| {
        client
            .post(format!("{base}/{doc}/export-pdf"))
            .bearer_auth(token)
            .json(&json!({"html":html}))
            .send()
            .await
            .unwrap()
    };
    for token in [&owner_token, &manager_token] {
        let response = post(id, token, UNSAVED).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/pdf");
        assert_eq!(
            response.headers()[header::CONTENT_DISPOSITION],
            "attachment; filename=\"document.pdf\""
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(&response.bytes().await.unwrap()[..], b"%PDF-synthetic");
    }
    for doc in [protected, process] {
        assert_eq!(
            post(doc, &owner_token, UNSAVED).await.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    assert_eq!(
        post(unprivileged, &other_token, UNSAVED).await.status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1")
        .bind(share)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        post(id, &manager_token, UNSAVED).await.status(),
        StatusCode::FORBIDDEN
    );
    for input in ["", " \n ", "\t"] {
        assert_eq!(
            post(id, &owner_token, input).await.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    for input in ["malformed", "offline"] {
        let response = post(id, &owner_token, input).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response.json::<Value>().await.unwrap()["detail"],
            "PDF export unavailable"
        );
    }
    assert_eq!(saved().await, before);
    server.abort();
}
