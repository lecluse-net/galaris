use super::super::agent_library::tests::{agent, user};
use super::*;
use reqwest::multipart::{Form, Part};
use serde_json::json;
use std::io::{Cursor, Write};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

#[test]
fn office_preview_escapes_text_and_stops_before_later_pages_and_sheets() {
    let docx = archive_bytes(&[("word/document.xml", br#"<w:document xmlns:w="urn:test"><w:body>
        <w:p><w:t>&lt;script&gt;</w:t></w:p><w:br w:type="page"/><w:t>later</w:t>
        </w:body></w:document>"#)]);
    assert_eq!(office_preview(&docx, "docx").as_deref(), Some("<p>&lt;script&gt;</p>"));
    let ods = archive_bytes(&[("content.xml", br#"<sheet xmlns:t="urn:test">
        <t:table><t:p>123</t:p></t:table><t:table><t:p>456</t:p></t:table></sheet>"#)]);
    assert_eq!(office_preview(&ods, "ods").as_deref(), Some("<p>123</p>"));
    assert!(office_preview(&ods, "docx").is_none());
    assert!(office_preview(b"invalid archive", "ods").is_none());
}

#[test]
fn office_preview_keeps_long_first_sheet_and_nested_text() {
    let source = format!(
        "<sheet><table>{}<p>{}{}end{}</p></table></sheet>",
        "<n/>".repeat(100_001),
        "<span>".repeat(24),
        "a".repeat(2_100_000),
        "</span>".repeat(24),
    );
    let ods = archive_bytes(&[("content.xml", source.as_bytes())]);
    assert!(office_preview(&ods, "ods").unwrap().ends_with("end</p>"));
}

#[test]
fn archive_keeps_deep_entries_and_large_file_counts() {
    let mut names: Vec<_> = (0..2_001).map(|id| format!("file-{id}")).collect();
    names.push(format!("{}file", "folder/".repeat(35)));
    let files: Vec<_> = names
        .iter()
        .map(|name| (name.as_str(), &b"x"[..]))
        .collect();
    let bytes = archive_bytes(&files);
    let quota = bytes.len();
    assert!(archive::expand(bytes, quota).is_ok());
}

fn archive_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in files {
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        if name.ends_with('/') {
            zip.add_directory(*name, options).unwrap();
        } else {
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn archive_rejects_collisions_traversal_bad_crc_and_oversized_expansion() {
    for name in [
        "../escape",
        "/absolute",
        "C:/drive",
        "a/../file",
        "dir//file",
        "dir /file",
    ] {
        assert!(
            archive::expand(archive_bytes(&[(name, b"data")]), 4096).is_err(),
            "{name}"
        );
    }
    for pair in [("a", "a/b"), ("a/b", "a\\b"), ("a/b", "a")] {
        assert!(archive::expand(archive_bytes(&[(pair.0, b"1"), (pair.1, b"2")]), 4096).is_err());
    }
    assert!(archive::expand(archive_bytes(&[("a", &[b'x'; 5000])]), 1024).is_err());
    let mut damaged = archive_bytes(&[("data", b"fixture")]);
    let offset = damaged.windows(4).position(|s| s == b"PK\x01\x02").unwrap();
    damaged[offset + 16] ^= 1;
    assert!(archive::expand(damaged, 4096).is_err());
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_document_import_keeps_original_revision_and_enforces_scope()
-> Result<(), Box<dyn std::error::Error>> {
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let mut tx = pool.begin().await?;
    let (owner, token) = user(&mut tx, &["DOCUMENT_EDIT", "DATASET_READ"]).await;
    let selected = agent(&mut tx, owner, "Synthetic reader", false).await;
    let (other, visitor) = user(&mut tx, EDIT).await;
    let (_, reader) = user(&mut tx, &["DOCUMENT_ACCESS"]).await;
    let foreign = agent(&mut tx, other, "Synthetic recipient", false).await;
    tx.commit().await?;
    let router = super::super::routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: tokio_util::sync::CancellationToken::new(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/api/documents/import", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(12))
        .build()?;
    let send = |suffix: &str, data: &Value, name: &str, bytes: &[u8]| {
        client.post(format!("{url}{suffix}")).multipart(
            Form::new()
                .text("extra", "ignored")
                .text("data", format!("{}{data}", " ".repeat(65_537)))
                .part(
                "file",
                Part::bytes(bytes.to_vec()).file_name(name.to_string()),
            ),
        )
    };
    let data =
        json!({"owner_kind":"user","owner_id":owner,"title":"Imported fixture","folder":"Folder"});
    let post = |data: &Value, name: &str, bytes: &[u8], who: &str| {
        send("", data, name, bytes)
            .bearer_auth(who)
            .header("x-editorial-profile-version", "1")
            .send()
    };
    assert_eq!(
        send("", &data, "file.txt", b"x").send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send("", &data, "file.txt", b"x")
            .bearer_auth(&token)
            .send()
            .await?
            .status(),
        StatusCode::CONFLICT
    );
    for who in [&visitor, &reader] {
        assert_eq!(
            post(&data, "file.txt", b"x", who).await?.status(),
            StatusCode::FORBIDDEN
        );
    }
    let foreign_data = json!({"owner_kind":"agent","owner_id":foreign,"actor_agent_id":foreign,"title":"Not allowed"});
    assert_eq!(
        post(&foreign_data, "file.txt", b"x", &token)
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    for (name, bytes) in [
        ("error.json", br#"{"x":1,"x":2}"#.as_slice()),
        ("error.txt", b"\xff"),
        ("error.txt", b"a\0b"),
    ] {
        assert_eq!(
            post(&data, name, bytes, &token).await?.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let zipped = archive_bytes(&[("empty/", b""), ("nested/deep/file.bin", b"\xff\x01\x00")]);
    let archive = |who: &str| {
        send("-archive", &json!({}), "data.zip", &zipped)
            .bearer_auth(who)
            .header("x-editorial-profile-version", "1")
            .send()
    };
    assert_eq!(archive(&reader).await?.status(), StatusCode::FORBIDDEN);
    let expanded = archive(&token).await?.error_for_status()?;
    assert!(
        expanded.headers()["content-type"]
            .to_str()?
            .starts_with("multipart/form-data; boundary=")
    );
    let bytes = expanded.bytes().await?;
    let manifest = String::from_utf8_lossy(&bytes);
    assert!(
        manifest.contains(r#""directories":["empty","nested","nested/deep"]"#),
        "{manifest}"
    );
    assert!(bytes.windows(3).any(|s| s == b"\xff\x01\x00"));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM documents WHERE owner_user_id=$1")
            .bind(owner)
            .fetch_one(&pool)
            .await?,
        0
    );
    for (name, content, format, source) in [
        ("file.json", " {\"n\": 2}\n", "data", " {\"n\": 2}\n"),
        ("file.md", "# Heading", "text", "<h1>Heading</h1>"),
        (
            "file.txt",
            "\u{feff}<x> & test",
            "text",
            "<p>&lt;x&gt; &amp; test</p>",
        ),
        (
            "file.html",
            "<html><body><h1 onclick=\"bad()\">Ok</h1><script>bad()</script></body></html>",
            "text",
            "<h1>Ok</h1>",
        ),
    ] {
        let response = post(&data, name, content.as_bytes(), &token).await?;
        assert_eq!(
            response.status(),
            StatusCode::CREATED,
            "{name}: {}",
            response.text().await?
        );
        let document: Value = response.json().await?;
        let id: Uuid = serde_json::from_value(document["id"].clone())?;
        assert_eq!(document["owner_user_id"], owner);
        assert_eq!(document["document_format"], format);
        assert_eq!(document["metadata"]["document_path"], "Folder");
        let (actual,revision,count):(String,String,i64)=sqlx::query_as(
            "SELECT d.content,r.content,(SELECT count(*) FROM document_revisions WHERE document_id=d.id)
             FROM documents d JOIN document_revisions r ON r.document_id=d.id AND r.revision=1 WHERE d.id=$1")
            .bind(id).fetch_one(&pool).await?;
        assert_eq!(actual, source);
        assert_eq!(actual, revision);
        assert_eq!(count, 1);
        let copy = |actor: i32, principal: i32, bearer: &str| {
            let scheme = if format == "data" { "data" } else { "document" };
            client
                .post(url.trim_end_matches("/import"))
                .bearer_auth(bearer)
                .header("x-editorial-profile-version", "1")
                .json(
                    &json!({"owner_kind":"user","owner_id":principal,"title":"Independent copy",
                    "import_from":{"agent_id":actor,"uri":format!("{scheme}://{id}")}}),
                )
                .send()
        };
        assert_eq!(
            copy(foreign, other, &visitor).await?.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            copy(foreign, owner, &token).await?.status(),
            StatusCode::NOT_FOUND
        );
        let result = copy(selected, owner, &token).await?;
        assert_eq!(
            result.status(),
            StatusCode::CREATED,
            "{}",
            result.text().await?
        );
        let copied: Value = result.json().await?;
        let new_id: Uuid = serde_json::from_value(copied["id"].clone())?;
        assert_ne!(id, new_id);
        assert_eq!(copied["document_format"], format);
        let independent = sqlx::query_scalar::<_, bool>(
            "SELECT d.content=$3 AND r.content=d.content AND d.share_id<>original.share_id
             FROM documents d JOIN document_revisions r ON r.document_id=d.id AND r.revision=1
             JOIN documents original ON original.id=$2 WHERE d.id=$1 AND d.revision=1",
        )
        .bind(new_id)
        .bind(id)
        .bind(source)
        .fetch_one(&pool)
        .await?;
        assert!(independent);
    }
    server.abort();
    Ok(())
}

#[cfg(target_os = "linux")]
pub(in crate::app::document) async fn import_original(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    owner: i32,
    token: &str,
    other: &str,
) -> Uuid {
    let bytes = archive_bytes(&[(
        "word/document.xml",
        br#"<document><body><p><r><t>Synthetic source</t></r></p></body></document>"#,
    )]);
    let data = json!({"owner_kind":"user","owner_id":owner,"title":"Imported original"});
    let response = client
        .post(format!("{base}/import"))
        .bearer_auth(token)
        .header("x-editorial-profile-version", "1")
        .multipart(
            Form::new()
                .text("data", data.to_string())
                .part("file", Part::bytes(bytes.clone()).file_name("source.docx")),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let document: Value = response.json().await.unwrap();
    let id: Uuid = serde_json::from_value(document["id"].clone()).unwrap();
    let file: Uuid =
        serde_json::from_value(document["metadata"]["document_attachments"][0]["id"].clone())
            .unwrap();
    let revision:bool=sqlx::query_scalar("SELECT d.revision=1 AND r.metadata=d.metadata AND r.content='<p>Synthetic source</p>' FROM documents d JOIN document_revisions r ON r.document_id=d.id AND r.revision=1 WHERE d.id=$1").bind(id).fetch_one(pool).await.unwrap();
    assert!(revision);
    let read = |who: &str| {
        client
            .get(format!("{base}/{id}/attachments/{file}"))
            .bearer_auth(who)
            .send()
    };
    assert_eq!(
        read(token)
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap()
            .as_ref(),
        bytes
    );
    assert!(!read(other).await.unwrap().status().is_success());
    file
}

#[test]
fn mindmap_import_preserves_nested_notes_order_and_unicode() {
    let source=Upload{name:"source.mm".into(),mime:"application/octet-stream".into(),bytes:r#"<map><node TEXT="Tête&nbsp;二"><node TEXT="First" LINK="https://example.test/a"><richcontent TYPE="NOTE"><p>One</p><p>Two</p></richcontent></node><node TEXT="Last"/></node></map>"#.as_bytes().to_vec()};
    let native = maps::import(&source, "mm", 100_000).unwrap();
    for (format, target) in [("mm", "freeplane"), ("opml", "opml"), ("xmind", "xmind")] {
        let (bytes, _, _) =
            super::super::mindmap_summary::export::convert(native.as_bytes(), target).unwrap();
        let file = Upload {
            name: format!("test.{format}"),
            mime: "".into(),
            bytes,
        };
        let restored: Value =
            serde_json::from_str(&maps::import(&file, format, 100_000).unwrap()).unwrap();
        let nodes = &restored["nodes"];
        assert_eq!(nodes[0]["title"], "Tête\u{a0}二");
        assert_eq!(nodes[1]["note"], "One\nTwo");
        assert_eq!(nodes[1]["link"], "https://example.test/a");
        assert_eq!(nodes[2]["title"], "Last");
        assert_eq!(nodes[2]["parent"], nodes[0]["id"]);
    }
}
