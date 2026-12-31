use super::*;
use crate::app::file_share::managed;
use crate::app::image::generation::fixture::{Portrait, Sample};
use tokio::io::AsyncReadExt;

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    role: i32,
    session: &str,
    approvals: &str,
) -> Result<(), sqlx::Error> {
    let root = crate::core::storage::configured_file_root()
        .filter(|r| r.starts_with(std::env::temp_dir()))
        .expect("MCP PDF conversion requires the isolated test file store");
    let store:Uuid=sqlx::query_scalar("INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO UPDATE SET code=excluded.code RETURNING id").fetch_one(pool).await?;
    std::fs::create_dir_all(&root)?;
    if !root.join(".store-uuid").exists() {
        std::fs::write(root.join(".store-uuid"), store.to_string())?
    }
    let id = Uuid::new_v4();
    let mut buffer = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(120, 60, image::Rgba([70, 200, 16, 128]))
        .write_to(&mut buffer, image::ImageFormat::Png)
        .unwrap();
    let bytes = buffer.into_inner();
    let mut tx = pool.begin().await?;
    let uri = managed::create(
        &mut tx,
        &root,
        managed::Create {
            id,
            agent_id: agent,
            name: "test.png",
            media_type: "image/png",
            content: bytes.clone(),
        },
    )
    .await
    .unwrap();
    tx.commit().await?;
    let convert = |source: &str, destination: &str| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"file_to_pdf","arguments":{"source":source,"destination":destination}}),
        )
    };
    let granted:Option<i32>=sqlx::query_scalar("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='FILE_EDIT' ON CONFLICT DO NOTHING RETURNING privilege_id").bind(role).fetch_optional(pool).await?;
    for (source, target) in [("file://invalid", "file://"), (uri.as_str(), uri.as_str())] {
        assert_eq!(
            response(convert(source, target), StatusCode::OK).await["result"]["isError"],
            true
        );
    }
    let mut output = None;
    for reused in [false, true] {
        let result = response(convert(&uri, "file://"), StatusCode::OK).await;
        assert_eq!(result["result"]["isError"], false, "{result}");
        let receipt: Value = serde_json::from_str(
            result["result"]["structuredContent"]["result"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(receipt["source_uri"], uri);
        assert_eq!(receipt["page_count"], 1);
        assert_eq!(receipt["reused"].as_bool().unwrap_or(false), reused);
        let pdf = managed::file_id(receipt["uri"].as_str().unwrap()).unwrap();
        assert_ne!(id, pdf);
        assert_eq!(*output.get_or_insert(pdf), pdf);

        // A subsequent model turn must accept the original tool output, even
        // after the conversion memo has made a round trip through JSONB.
        let args = json!({"source":uri,"destination":"file://"});
        let prior = &result["result"]["structuredContent"]["result"];
        let mut tx = pool.begin().await?;
        let verified = crate::app::file_share::pdf::convert(
            &mut tx,
            agent,
            None,
            args.as_object().unwrap(),
            Some(prior),
        )
        .await
        .expect("valid conversion receipt");
        assert_eq!(&verified, prior);
        let mut changed = receipt.clone();
        changed["page_count"] = json!(2);
        let forged = Value::String(changed.to_string());
        assert!(matches!(
            crate::app::file_share::pdf::convert(
                &mut tx,
                agent,
                None,
                args.as_object().unwrap(),
                Some(&forged),
            )
            .await,
            Err(crate::app::inference::contracts::InferenceError::Forbidden)
        ));
        tx.rollback().await?;
    }
    let pdf = output.unwrap();
    Box::pin(check_private_files(pool, client, url, token, agent, &uri, pdf, &bytes)).await?;
    let mut tx = pool.begin().await?;
    let mut download = managed::open_owned(&mut tx, &root, agent, pdf)
        .await
        .unwrap();
    let mut content = Vec::new();
    download.file.read_to_end(&mut content).await?;
    assert_eq!(download.media_type, "application/pdf");
    assert_eq!(download.name, "test.pdf");
    tx.rollback().await?;
    let pages =
        crate::app::image::pdf::extract_text(content, &tokio_util::sync::CancellationToken::new())
            .await
            .unwrap();
    assert_eq!(pages, [""]);
    let account:i32=sqlx::query_scalar("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='multimedia' RETURNING id")
        .bind(agent).fetch_one(pool).await?;
    let request = |meta: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"image_from_pdf","arguments":{"file":format!("file://{pdf}"),"destination":"file://"},"_meta":meta}),
        )
    };
    let proposal = response(request(json!({})), StatusCode::OK).await;
    let meta = &proposal["result"]["_meta"];
    assert_eq!(
        meta["galaris.authorization/v1"]["status"], "pending",
        "{proposal}"
    );
    let ticket: Uuid =
        serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone()).unwrap();
    let decision = response(
        client
            .post(format!("{approvals}/{ticket}/answer"))
            .bearer_auth(session)
            .json(&json!({"approved":true})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(decision["accepted"], true);
    let mut rendered = None;
    for _ in 0..2 {
        let reply = response(request(meta.clone()), StatusCode::OK).await;
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let image = &reply["result"]["structuredContent"];
        assert_eq!(image["page"], 1);
        assert_eq!(image["page_count"], 1);
        assert_eq!(image["media_type"], "image/png");
        let output = managed::file_id(image["uri"].as_str().unwrap()).unwrap();
        assert_ne!(output, id);
        assert_eq!(*rendered.get_or_insert(output), output);
    }
    let png = rendered.unwrap();
    let mut tx = pool.begin().await?;
    let mut preview = managed::open_owned(&mut tx, &root, agent, png)
        .await
        .unwrap();
    let mut pixels = Vec::new();
    preview.file.read_to_end(&mut pixels).await?;
    tx.rollback().await?;
    let image = image::load_from_memory(&pixels).unwrap().to_rgb8();
    assert_eq!((image.width(), image.height()), (120, 60));
    let pixel = image.get_pixel(60, 30);
    assert!(pixel[1] > pixel[0] && pixel[0] > pixel[2]);
    crate::app::llm::fixture_catalog::with_catalog_slot(pool, "openrouter", async {
        Box::pin(super::vision::exercise(pool, client, url, token, agent, png))
            .await
            .expect("MCP vision and transcription fixture");
    })
    .await;
    assert_eq!(
        response(request(meta.clone()), StatusCode::OK).await["result"]["isError"],
        true
    );
    let completed = sqlx::query(
        "DELETE FROM public.service_action_authorizations
         WHERE id=$1 AND agent_id=$2 AND capability_name='image_from_pdf' AND status='completed'",
    )
    .bind(ticket)
    .bind(agent)
    .execute(pool)
    .await?;
    assert_eq!(completed.rows_affected(), 1);
    sqlx::query("DELETE FROM public.file_operation_memos WHERE agent_id=$1 AND result->'receipt'->>'source_uri'=$2").bind(agent).bind(format!("file://{pdf}")).execute(pool).await?;
    let mut files = vec![id, pdf, png];
    for sample in [Sample::Portrait, Sample::Landscape4K, Sample::Catalog4K] {
        let generated = Box::pin(generate(
            pool, client, url, token, agent, session, approvals, &root, sample,
        ))
        .await?;
        files.push(generated);
    }
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    if let Some(grant) = granted {
        sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id=$2")
            .bind(role)
            .bind(grant)
            .execute(pool)
            .await?;
        assert_eq!(
            response(convert(&uri, "file://"), StatusCode::OK).await["result"]["isError"],
            true
        );
    }
    sqlx::query("DELETE FROM public.file_operation_memos WHERE agent_id=$1 AND result->'receipt'->>'source_uri'=$2").bind(agent).bind(&uri).execute(pool).await?;
    for sql in [
        "DELETE FROM file_aliases WHERE file_id=ANY($1)",
        "DELETE FROM file_owners WHERE file_id=ANY($1)",
        "DELETE FROM files WHERE id=ANY($1)",
    ] {
        sqlx::query(sql).bind(&files).execute(pool).await?;
    }
    Ok(())
}

async fn check_private_files(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    uri: &str,
    pdf: Uuid,
    bytes: &[u8],
) -> Result<(), sqlx::Error> {
    let file = |name: &str, arguments: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":name,"arguments":arguments}),
        )
    };
    let parse = |reply: Value| -> Value {
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        serde_json::from_str(reply["result"]["structuredContent"]["result"].as_str().unwrap())
            .unwrap()
    };
    let info = parse(response(file("file_info", json!({"uri":uri})), StatusCode::OK).await);
    assert_eq!(info["uri"], uri);
    assert_eq!(info["name"], "test.png");
    assert_eq!(info["size"], bytes.len());
    let read = parse(response(file("file_read", json!({"uri":uri})), StatusCode::OK).await);
    assert_eq!(read["encoding"], "base64");
    assert_eq!(read["uri"], uri);
    assert_eq!(
        read["content"],
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes)
    );
    for name in ["file_info", "file_read"] {
        for invalid in [format!("{uri}#fragment"), format!("file://{}", Uuid::new_v4())] {
            let denied = response(file(name, json!({"uri":invalid})), StatusCode::OK).await;
            assert_eq!(denied["result"]["isError"], true, "{denied}");
            assert!(!denied.to_string().contains("test.png"));
        }
    }

    let mut seen = std::collections::BTreeSet::new();
    let mut cursor = String::new();
    loop {
        let args = json!({"uri":"file://","max_entries":1,"cursor":cursor});
        let page = parse(response(file("file_list", args), StatusCode::OK).await);
        assert_eq!(page["entries"].as_array().unwrap().len(), 1);
        assert!(seen.insert(page["entries"][0]["uri"].as_str().unwrap().to_owned()));
        if page["truncated"] == false {
            break;
        }
        cursor = page["next_cursor"].as_str().unwrap().to_owned();
    }
    assert!(seen.contains(uri) && seen.contains(&format!("file://{pdf}")));

    let listing = parse(response(file("file_list", json!({"uri":"file://"})), StatusCode::OK).await);
    let mut tx = pool.begin().await?;
    let (other, manager): (i32, i32) = sqlx::query_as(
        "INSERT INTO agents(code, user_id, title_id, first_name, last_name)
         SELECT gen_random_uuid()::text,user_id,title_id,'Another','Reader' FROM agents
         WHERE id=$1 RETURNING id,user_id",
    )
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    let arguments = |uri: &str| json!({"uri":uri}).as_object().unwrap().clone();
    for tool in ["file_info", "file_read"] {
        for (reader, user) in [(other, Some(manager)), (agent, None)] {
            assert!(matches!(
                managed::read(&mut tx, reader, user, tool, arguments(uri)).await,
                Err(crate::app::inference::contracts::InferenceError::Forbidden)
            ));
        }
    }

    let observed = json!({"uri":uri});
    let query = json!({"uri":"file://","query":"test.png"});
    let hits: Value = serde_json::from_str(
        &managed::search_names(&mut tx, agent, manager, &query).await.unwrap()
    ).unwrap();
    assert!(hits["hits"].as_array().unwrap().iter().any(|hit| hit["resource"]["uri"] == uri));
    sqlx::query("UPDATE files SET name='renamed.txt' WHERE id=$1")
        .bind(managed::file_id(uri).unwrap())
        .execute(&mut *tx)
        .await?;
    managed::authorize_observation(&mut tx, agent, manager, uri, &observed).await.unwrap();
    managed::authorize_listing(&mut tx, agent, manager, "file_list", &arguments("file://"), &listing)
        .await.unwrap();
    managed::authorize_listing(&mut tx, agent, manager, "file_search", query.as_object().unwrap(), &hits)
        .await.unwrap();
    assert!(hits.to_string().contains("test.png"));
    assert!(listing.to_string().contains("test.png"));

    // Losing an entry invalidates the previously disclosed page.
    assert!(listing["entries"].as_array().unwrap().iter().any(|entry| entry["uri"] == uri));
    sqlx::query("DELETE FROM file_owners WHERE file_id=$1")
        .bind(managed::file_id(uri).unwrap())
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        managed::authorize_observation(&mut tx, agent, manager, uri, &observed).await,
        Err(crate::app::inference::contracts::InferenceError::Forbidden)
    ));
    assert!(matches!(
        managed::authorize_listing(&mut tx, agent, manager, "file_list", &arguments("file://"), &listing).await,
        Err(crate::app::inference::contracts::InferenceError::Forbidden)
    ));
    assert!(matches!(
        managed::authorize_listing(&mut tx, agent, manager, "file_search", query.as_object().unwrap(), &hits).await,
        Err(crate::app::inference::contracts::InferenceError::Forbidden)
    ));
    tx.rollback().await?;
    Ok(())
}

async fn generate(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    session: &str,
    approvals: &str,
    root: &std::path::Path,
    sample: Sample,
) -> Result<Uuid, sqlx::Error> {
    let manager = sqlx::query_scalar("SELECT user_id FROM agents WHERE id=$1")
        .bind(agent)
        .fetch_one(pool)
        .await?;
    let fixture = Portrait::with_sample(pool, agent, manager, None, sample).await?;
    let (width, height, expected) = match sample {
        Sample::Portrait => (1024, 1024, (1024, 1024)),
        Sample::Landscape4K => (3840, 2160, (5440, 3060)),
        Sample::Catalog4K => (3840, 2160, (4096, 2304)),
    };
    let args = json!({"prompt":"Appearance, framing and atmosphere: Natural light","destination":"file://","width":width,"height":height});
    let call = |args: Value, meta: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"image_generate","arguments":args,"_meta":meta}),
        )
    };
    let mut invalid = args.clone();
    invalid["attachments"] = json!([format!("file://{}", Uuid::new_v4())]);
    let denied = response(call(invalid, json!({})), StatusCode::OK).await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    assert!(denied["result"]["_meta"]["galaris.authorization/v1"].is_null());
    let first = response(call(args.clone(), json!({})), StatusCode::OK).await;
    let meta = &first["result"]["_meta"];
    assert_eq!(
        meta["galaris.authorization/v1"]["status"], "pending",
        "{first}"
    );
    let ticket: Uuid =
        serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone()).unwrap();
    let approve = || {
        client
            .post(format!("{approvals}/{ticket}/answer"))
            .bearer_auth(session)
            .json(&json!({"approved":true}))
    };
    sqlx::query("UPDATE llms SET cost_per_input_token=4 WHERE id=$1")
        .bind(fixture.model)
        .execute(pool)
        .await?;
    assert!(!approve().send().await.unwrap().status().is_success());
    sqlx::query("UPDATE llms SET cost_per_input_token=1 WHERE id=$1")
        .bind(fixture.model)
        .execute(pool)
        .await?;
    assert_eq!(response(approve(), StatusCode::OK).await["accepted"], true);
    assert_eq!(fixture.calls(), 0);
    let completed = response(call(args.clone(), meta.clone()), StatusCode::OK).await;
    assert_eq!(completed["result"]["isError"], false, "{completed}");
    let text = completed["result"]["structuredContent"]["result"]
        .as_str()
        .unwrap();
    assert!(
        text.contains(&format!("{} × {}", expected.0, expected.1)),
        "{text}"
    );
    let id = managed::file_id(text.split_whitespace().last().unwrap()).unwrap();
    let replay = response(call(args.clone(), meta.clone()), StatusCode::OK).await;
    assert_eq!(replay["result"], completed["result"]);
    let mut tx = pool.begin().await?;
    let mut output = managed::open_owned(&mut tx, root, agent, id).await.unwrap();
    assert_eq!(output.name, "generated_image.png");
    assert_eq!(output.media_type, "image/png");
    let mut bytes = Vec::new();
    output.file.read_to_end(&mut bytes).await?;
    tx.rollback().await?;
    let dimensions =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png)
            .into_dimensions()
            .unwrap();
    assert_eq!(dimensions, expected);
    sqlx::query("DELETE FROM file_owners WHERE file_id=$1")
        .bind(id)
        .execute(pool)
        .await?;
    assert_eq!(
        response(call(args, meta.clone()), StatusCode::OK).await["result"]["isError"],
        true
    );
    assert_eq!(fixture.calls(), 1);
    sqlx::query("DELETE FROM service_action_authorizations WHERE id=$1")
        .bind(ticket)
        .execute(pool)
        .await?;
    fixture.cleanup(pool).await?;
    Ok(id)
}
