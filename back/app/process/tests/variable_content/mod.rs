use std::fs;

use serde_json::json;

use super::*;
use crate::{app::process::journey_ports::managed, core::storage};

pub(in crate::app::process) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    native: Uuid,
    agent: i32,
    [owner, reader, denied]: [String; 3],
) {
    let root = storage::configured_file_root().expect("disposable managed store root");
    fs::create_dir_all(&root).unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING")
        .execute(&mut *tx).await.unwrap();
    let identity: Uuid = sqlx::query_scalar("SELECT id FROM public.file_stores WHERE code='disk'")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let marker = root.join(".store-uuid");
    if !marker.try_exists().unwrap() {
        fs::write(&marker, identity.to_string()).unwrap();
    }
    assert_eq!(
        fs::read_to_string(marker).unwrap().trim(),
        identity.to_string()
    );
    let file = Uuid::new_v4();
    let uri = managed::create(
        &mut tx,
        &root,
        managed::Create {
            id: file,
            agent_id: agent,
            name: "source.txt",
            media_type: "text/plain",
            content: b"synthetic attachment".to_vec(),
        },
    )
    .await
    .unwrap();
    let image_id = Uuid::new_v4();
    let mut image = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(24, 16)
        .write_to(&mut image, image::ImageFormat::Png)
        .unwrap();
    let image_uri = managed::create(
        &mut tx,
        &root,
        managed::Create {
            id: image_id,
            agent_id: agent,
            name: "sample.png",
            media_type: "image/png",
            content: image.into_inner(),
        },
    )
    .await
    .unwrap();
    let doc = Uuid::new_v4();
    let data = r#"{"synthetic":true}"#;
    sqlx::query(
        "WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'document') RETURNING id
         )
         INSERT INTO public.documents(id,share_id,share_kind,title,owner_agent_id,provider_code,
            resource_id,content,content_hash,media_type,size_bytes,document_format)
         SELECT id,id,'document','Synthetic data.json',$2,'native',id::text,$3,
                encode(sha256(convert_to($3,'UTF8')),'hex'),'application/json',octet_length($3::text),'data'
         FROM config"
    ).bind(doc).bind(agent).bind(data).execute(&mut *tx).await.unwrap();
    let run = Uuid::new_v4();
    let snapshot = json!({"definition":{"graph":{"variables":[
        {"name":"source","type":"File"},{"name":"dataset","type":"Document"},{"name":"score","type":"int"},
        {"name":"picture","type":"File"}
    ]}}});
    let vars = json!({"source":{"type":"File","value":uri},"dataset":{"type":"Document","value":format!("data://{doc}")},
        "picture":{"type":"File","value":image_uri},
        "score":{"type":"int","value":1},"hidden":{"type":"File","value":uri}});
    let share:Uuid=sqlx::query_scalar(
        "WITH run AS (
            INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,
                   callback_token,status,launch_snapshot,data)
            SELECT $2,process_id,launcher_agent_id,'galaris',$2::uuid::text,'synthetic','success',$3,$4
            FROM public.process_runs WHERE id=$1 RETURNING process_id
         )
         SELECT d.share_id FROM public.process_definitions d JOIN run ON run.process_id=d.id"
    ).bind(native).bind(run).bind(snapshot).bind(vars).fetch_one(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let get = |token: &str, endpoint: &str, name: &str| {
        client
            .get(format!(
                "{base}/internal/runs/{run}/variables/{endpoint}?name={name}"
            ))
            .bearer_auth(token)
    };
    for token in [&denied, &reader] {
        assert_eq!(
            get(token, "thumbnail", "picture")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            get(token, "resource", "source")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    sqlx::query("UPDATE public.share_configs SET global_access=1 WHERE id=$1")
        .bind(share)
        .execute(pool)
        .await
        .unwrap();
    for invalid in ["score", "hidden", "invented"] {
        assert_eq!(
            get(&owner, "thumbnail", invalid)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(&owner, "content", invalid)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
    }
    let preview = get(&reader, "thumbnail", "picture")
        .header(header::RANGE, "bytes=0-8")
        .send()
        .await
        .unwrap();
    assert_eq!(preview.status(), StatusCode::OK);
    assert_eq!(preview.headers()[header::CONTENT_TYPE], "image/webp");
    assert_eq!(
        preview.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let image = preview.bytes().await.unwrap();
    assert_eq!(
        image::guess_format(&image).unwrap(),
        image::ImageFormat::WebP
    );
    sqlx::query("DELETE FROM public.file_owners WHERE file_id=$1")
        .bind(image_id)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        get(&reader, "thumbnail", "picture")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    fs::remove_file(root.join(storage::file_key(image_id))).unwrap();
    for (name, title, content) in [
        ("source", "source.txt", "synthetic attachment"),
        ("dataset", "Synthetic data.json", data),
    ] {
        let descriptor = get(&reader, "resource", name)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(descriptor["name"], title);
        let response = get(&reader, "content", &format!("{name}&preview=false"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
        assert_eq!(response.bytes().await.unwrap().as_ref(), content.as_bytes());
    }
    let partial = get(&reader, "content", "source")
        .header(header::RANGE, "bytes=0-8")
        .send()
        .await
        .unwrap();
    assert_eq!(partial.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(partial.bytes().await.unwrap().as_ref(), b"synthetic");
    sqlx::query("DELETE FROM public.file_owners WHERE file_id=$1")
        .bind(file)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        get(&reader, "content", "source")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query("UPDATE public.share_configs SET global_access=0 WHERE id=$1")
        .bind(share)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        get(&reader, "content", "dataset")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
}
