use std::time::Duration;

use chrono::{DateTime, Utc};
use image::Rgba;
use reqwest::multipart::{Form, Part};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;
use crate::app::agent::management_read;

pub(crate) fn normalized_fixture(bytes: &[u8]) -> Vec<u8> {
    normalize(bytes).unwrap()
}

fn png_image() -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(RgbaImage::from_pixel(1200, 600, Rgba([255, 0, 0, 0])))
        .write_to(&mut bytes, ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

#[test]
fn normalizes_real_images_and_preserves_canvas_without_upscaling() {
    let mut gif = Vec::new();
    {
        let mut writer = gif::Encoder::new(&mut gif, 4, 3, &[0, 0, 0, 255, 255, 255]).unwrap();
        let frame = gif::Frame {
            left: 1,
            top: 1,
            width: 2,
            height: 1,
            buffer: [0, 1][..].into(),
            ..gif::Frame::default()
        };
        writer.write_frame(&frame).unwrap();
    }
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(RgbaImage::from_pixel(5, 3, Rgba([1, 2, 3, 255])))
        .write_to(&mut bytes, ImageFormat::WebP)
        .unwrap();
    let webp = bytes.into_inner();
    for (input, size) in [(gif, (4, 3)), (webp, (5, 3)), (png_image(), (500, 250))] {
        let stored = normalize(&input).expect("valid compressed image");
        assert_eq!(image::guess_format(&stored).unwrap(), ImageFormat::Jpeg);
        let jpeg = image::load_from_memory_with_format(&stored, ImageFormat::Jpeg).unwrap();
        assert_eq!((jpeg.width(), jpeg.height()), size);
        if size == (500, 250) {
            assert!(
                jpeg.to_rgb8()
                    .get_pixel(250, 125)
                    .0
                    .into_iter()
                    .all(|component| component >= 250)
            );
        }
    }
    assert!(normalize(b"\x89PNG\r\n\x1a\nnot an image").is_none());
    let mut large = png_image();
    large.resize(15 * 1024 * 1024 + 1, 0);
    assert!(normalize(&large).is_some());
    assert!(dimensions((8193, 1)).is_some());
    assert!(dimensions((4001, 4000)).is_some());
    assert!(dimensions((u32::MAX, u32::MAX)).is_none());

    let mut jpeg = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(7, 3)
        .write_to(&mut jpeg, ImageFormat::Jpeg)
        .unwrap();
    let mut jpeg = jpeg.into_inner();
    // TIFF Orientation 6 means a clockwise quarter-turn. The fixture has no
    // supplier metadata and detects a decoder that silently drops orientation.
    let exif = b"\xff\xe1\x00\x22Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
    jpeg.splice(2..2, exif.iter().copied());
    let oriented = normalize(&jpeg).unwrap();
    let oriented = image::load_from_memory_with_format(&oriented, ImageFormat::Jpeg).unwrap();
    assert_eq!((oriented.width(), oriented.height()), (3, 7));
}

async fn principal(
    db: &mut PgConnection,
    tag: &str,
    privileges: &[&str],
) -> Result<(i32, String), sqlx::Error> {
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active)
        VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("agent-avatar-{tag}@example.invalid"))
    .fetch_one(&mut *db)
    .await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("agent-avatar-{tag}"))
        .fetch_one(&mut *db)
        .await?;
    let granted = sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code=ANY($2)",
    )
    .bind(role)
    .bind(privileges)
    .execute(&mut *db)
    .await?;
    assert_eq!(granted.rows_affected(), privileges.len() as u64);
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(id)
        .bind(role)
        .execute(&mut *db)
        .await?;
    let token = format!("ut_agent_avatar_{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO user_tokens(user_id,label,token_encrypted,token_hash,enabled)
        VALUES($1,'Agent avatar fixture','synthetic',$2,true)",
    )
    .bind(id)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(db)
    .await?;
    Ok((id, token))
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_agent_avatar_http_checks_live_scope_and_preserves_revisions()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let tag = Uuid::new_v4().simple().to_string();
    let mut db = pool.begin().await?;
    let (owner, editor) = principal(&mut db, &format!("owner-{tag}"), EDIT).await?;
    let (_, unrelated) = principal(&mut db, &format!("other-{tag}"), EDIT).await?;
    let (admin, global) = principal(
        &mut db,
        &format!("global-{tag}"),
        &["AGENT_EDIT", "AGENT_MANAGE_ALL", "TEAM_ACCESS"],
    )
    .await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO titles(label,gender) VALUES('Synthetic avatar','F') RETURNING id",
    )
    .fetch_one(&mut *db)
    .await?;
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO agents(user_id,title_id,code,first_name,last_name)
        VALUES($1,$2,$3,'Synthetic','Avatar') RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .bind(format!("avatar-{tag}"))
    .fetch_one(&mut *db)
    .await?;
    db.commit().await?;
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    };
    let router = routes().merge(management_read::routes()).with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!(
        "http://{}/api/agents/{agent}/avatar",
        listener.local_addr()?
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()?;
    let upload = |token: &str, data: Vec<u8>| {
        client.post(&origin).bearer_auth(token).multipart(
            Form::new().part(
                "file",
                Part::bytes(data)
                    .file_name("synthetic.png")
                    .mime_str("image/png")
                    .unwrap(),
            ),
        )
    };
    let read = || client.get(&origin).bearer_auth(&editor);
    let clear = |token: &str| client.delete(&origin).bearer_auth(token);
    let record = || {
        sqlx::query_as::<_, (Option<Vec<u8>>, Option<DateTime<Utc>>, Option<i32>)>(
            "SELECT avatar,updated_at,updated_by FROM agents WHERE id=$1",
        )
        .bind(agent)
        .fetch_one(&pool)
    };
    let png = png_image();
    assert_eq!(
        client.delete(&origin).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        upload(&unrelated, png.clone()).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        clear(&unrelated).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        upload(&editor, b"\x89PNG\r\n\x1a\ninvalid image".to_vec())
            .send()
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(record().await?, (None, None, None));
    assert_eq!(
        upload(&editor, png.clone()).send().await?.status(),
        StatusCode::NO_CONTENT
    );
    let (first_bytes, first_at, first_by) = record().await?;
    assert_eq!(first_by, Some(owner));
    let first_bytes = first_bytes.unwrap();
    let response = read().send().await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "image/jpeg");
    assert_eq!(&response.bytes().await?[..], first_bytes.as_slice());
    let decoded = image::load_from_memory_with_format(&first_bytes, ImageFormat::Jpeg)?;
    assert_eq!((decoded.width(), decoded.height()), (500, 250));
    assert_eq!(
        upload(&editor, png).send().await?.status(),
        StatusCode::NO_CONTENT
    );
    let (same, repeat_at, repeat_by) = record().await?;
    assert_eq!(same, Some(first_bytes));
    assert!(repeat_at > first_at);
    assert_eq!(repeat_by, Some(owner));
    sqlx::query("UPDATE assignments SET deleted_at=now() WHERE user_id=$1")
        .bind(owner)
        .execute(&pool)
        .await?;
    assert_eq!(clear(&editor).send().await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(record().await?.1, repeat_at);
    assert_eq!(
        clear(&global).send().await?.status(),
        StatusCode::NO_CONTENT
    );
    let (cleared, cleared_at, cleared_by) = record().await?;
    assert!(cleared.is_none() && cleared_at > repeat_at && cleared_by == Some(admin));
    assert_eq!(
        client
            .get(&origin)
            .bearer_auth(&global)
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        clear(&global).send().await?.status(),
        StatusCode::NO_CONTENT
    );
    assert!(record().await?.1 > cleared_at);
    sqlx::query("UPDATE agents SET deleted_at=now() WHERE id=$1")
        .bind(agent)
        .execute(&pool)
        .await?;
    assert_eq!(clear(&global).send().await?.status(), StatusCode::NOT_FOUND);
    server.abort();
    Ok(())
}
