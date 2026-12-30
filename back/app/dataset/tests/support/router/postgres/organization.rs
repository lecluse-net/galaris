use base64::{Engine as _, engine::general_purpose::STANDARD};

use super::*;

// One grayscale pixel, uncompressed little-endian baseline TIFF.
fn tiff() -> Vec<u8> {
    let fields = [
        (256u16, 3u16, 1u32),
        (257, 3, 1),
        (258, 3, 8),
        (259, 3, 1),
        (262, 3, 1),
        (273, 4, 134),
        (277, 3, 1),
        (278, 4, 1),
        (279, 4, 1),
        (284, 3, 1),
    ];
    let mut image = b"II*\0\x08\0\0\0\x0A\0".to_vec();
    for (tag, kind, value) in fields {
        image.extend(tag.to_le_bytes());
        image.extend(kind.to_le_bytes());
        image.extend(1u32.to_le_bytes());
        image.extend(value.to_le_bytes());
    }
    image.extend([0, 0, 0, 0, 127]);
    image
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_dataset_personal_tree_preserves_other_classification_and_canonical_data() {
    crate::core::tls::install_default();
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
    let (owner, owner_token) = user(&pool, &["DATASET_EDIT"]).await;
    let (reader, reader_token) = user(&pool, &["DATASET_READ"]).await;
    let (_, denied_token) = user(&pool, &[]).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let base = format!("{origin}/api/datasets");
    let site = routes()
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: None,
            shutdown: CancellationToken::new(),
        });
    let server = tokio::spawn(async move { axum::serve(listener, site).await.unwrap() });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(12))
        .build()
        .unwrap();
    let request = |method, path: &str, token: &str| {
        client
            .request(method, format!("{base}{path}"))
            .bearer_auth(token)
    };
    let get = |path: &str, token: &str| request(reqwest::Method::GET, path, token);
    let send = |method, path: &str, token: &str, body: Value| {
        request(method, path, token)
            .header("content-type", "application/json")
            .body(body.to_string())
    };
    let post =
        |path: &str, token: &str, body: Value| send(reqwest::Method::POST, path, token, body);
    let put = |path: &str, token: &str, body: Value| send(reqwest::Method::PUT, path, token, body);

    assert_eq!(
        client
            .get(format!("{base}/tags"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post("/tags", &denied_token, json!({"name":"Synthetic denied"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let mut documents = Vec::new();
    for title in ["Synthetic Zulu", "Synthetic alpha"] {
        let doc = value(
            post(
                "",
                &owner_token,
                json!({"title":title,"content":"{\"grain\":42}"}),
            )
            .send()
            .await
            .unwrap(),
            StatusCode::OK,
        )
        .await;
        let id = Uuid::parse_str(doc["id"].as_str().unwrap()).unwrap();
        sqlx::query(
            "INSERT INTO public.share_grants(id,share_id,user_id,can_write)
            SELECT $1,share_id,$2,false FROM public.documents WHERE id=$3",
        )
        .bind(Uuid::new_v4())
        .bind(reader)
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
        documents.push(id);
    }
    let doc = documents[0];
    let other_doc = documents[1];
    let doc_path = format!("/{doc}");
    let classification = format!("{doc_path}/classification");
    let updated = value(
        send(
            reqwest::Method::PATCH,
            &doc_path,
            &owner_token,
            json!({"expected_lock_version":1,"keywords":["grain"]}),
        )
        .send()
        .await
        .unwrap(),
        StatusCode::OK,
    )
    .await;
    let private = value(
        post("", &owner_token, json!({"title":"Unshared fixture"}))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    let private_id = private["id"].as_str().unwrap();

    let add_folder = |token: &str, body: Value| post("/tags", token, body);
    let reader_root = value(
        request(reqwest::Method::POST, "/tags", &reader_token)
            .header("content-type", "application/json")
            .body(format!(
                "{}{}",
                " ".repeat(16 * 1024 + 1),
                json!({"name":"Synthetic reader root"})
            ))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let path = format!("/tags/{reader_root}");
    assert_eq!(
        value(
            get("/tags", &owner_token).send().await.unwrap(),
            StatusCode::OK
        )
        .await,
        json!([])
    );
    assert_eq!(
        put(&path, &owner_token, json!({"name":"Intrusion"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        add_folder(
            &owner_token,
            json!({"name":"Foreign parent","parent_id":reader_root})
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::NOT_FOUND
    );

    let inert = format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\">{}<path d=\"M0 0\"/></svg>",
            " ".repeat(100_001)
        ))
    );
    for bad in [
        "javascript:alert(1)".to_string(),
        "data:image/png;base64,broken!".to_string(),
        format!("data:image/svg+xml;base64,{}",STANDARD.encode(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" onload=\"fetch('https://example.invalid')\"/>")),
    ] {
        assert_eq!(put(&path, &reader_token, json!({"name":"Synthetic denied icon","icon":bad}))
            .send().await.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert_eq!(
        put(
            &path,
            &reader_token,
            json!({"name":"Synthetic reader root","icon":inert})
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::OK
    );
    let child = value(
        add_folder(
            &reader_token,
            json!({"name":"Synthetic child","parent_id":reader_root}),
        )
        .send()
        .await
        .unwrap(),
        StatusCode::OK,
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let tags_after = value(
        get("/tags", &reader_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(tags_after.as_array().unwrap().len(), 2);
    assert!(
        tags_after
            .as_array()
            .unwrap()
            .iter()
            .all(|tag| tag["icon"] == inert)
    );
    let raster = format!("data:image/octet-stream;base64,{}", STANDARD.encode(tiff()));
    assert_eq!(
        put(
            &path,
            &reader_token,
            json!({"name":"Synthetic reader root","icon":raster})
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::OK
    );
    let tags_after = value(
        get("/tags", &reader_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    let root = tags_after
        .as_array()
        .unwrap()
        .iter()
        .find(|tag| tag["id"] == reader_root)
        .unwrap();
    assert!(
        root["icon"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    let detected = root["icon"].as_str().unwrap();
    let mislabeled = detected.replacen("image/png", "image/octet-stream", 1);
    assert_eq!(
        put(
            &path,
            &reader_token,
            json!({"name":"Synthetic reader root","icon":mislabeled})
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::OK
    );
    let saved = value(
        get("/tags", &reader_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert!(
        saved
            .as_array()
            .unwrap()
            .iter()
            .any(|tag| tag["id"] == reader_root && tag["icon"] == detected)
    );

    let owner_folder = value(
        add_folder(&owner_token, json!({"name":"Synthetic owner folder"}))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        put(
            &classification,
            &owner_token,
            json!({"tags":[owner_folder]})
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        put(
            &classification,
            &reader_token,
            json!({"tags":[child],"icon":"folder:blue"})
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::OK
    );
    let assignment = || sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.dataset_tag_assignments WHERE dataset_id=$1 AND tag_id=$2",
    ).bind(doc).bind(Uuid::parse_str(&child).unwrap()).fetch_one(&pool);
    let stable = assignment().await.unwrap();
    assert_eq!(
        put(&classification, &reader_token, json!({"tags":[child],"icon":"folder:blue"}))
            .send().await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(assignment().await.unwrap(), stable);
    assert_eq!(
        put(
            &classification,
            &reader_token,
            json!({"tags":[child,owner_folder]})
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(assignment().await.unwrap(), stable);
    assert_eq!(
        put(
            &classification,
            &reader_token,
            json!({"tags":[child,child],"icon":"folder:blue"})
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::OK
    );
    assert_eq!(assignment().await.unwrap(), stable);
    assert_eq!(
        put(
            &format!("/{private_id}/classification"),
            &reader_token,
            json!({"tags":[child]})
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post(
            "/library/move",
            &reader_token,
            json!({"kind":"tag","identity":reader_root,"parent_id":child})
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let move_doc = |id, parent: Option<&str>, root| {
        post(
            "/library/move",
            &reader_token,
            json!({"kind":"dataset","identity":id,"parent_id":parent,"at_root":root}),
        )
    };
    assert_eq!(
        move_doc(doc, None, true).send().await.unwrap().status(),
        StatusCode::OK
    );
    let page = value(
        get("?classification=root&sort_desc=0", &reader_token)
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(page["total"], 1);
    assert_eq!(page["items"][0]["id"], doc.to_string());
    assert_eq!(page["items"][0]["icon"], "folder:blue");
    for id in [doc, other_doc] {
        assert_eq!(
            move_doc(id, Some(&child), false)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
    let sort_path = format!("/tags/{child}/sort");
    assert_eq!(
        post(&sort_path, &reader_token, Value::Null)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let listing = format!("?tag_id={child}&sort_by=position&sort_desc=false");
    let mut page = value(
        get(&listing, &reader_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(page["items"][0]["id"], other_doc.to_string());
    assert_eq!(post("/library/move", &reader_token, json!({
        "kind":"dataset","identity":doc,"parent_id":child,"anchor_kind":"dataset","anchor_id":other_doc,"after":false
    })).send().await.unwrap().status(), StatusCode::OK);
    page = value(
        get(&listing, &reader_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(page["items"][0]["id"], doc.to_string());

    let acknowledge = |confirmed| {
        request(
            reqwest::Method::DELETE,
            &format!("{path}?confirmed={confirmed}"),
            &reader_token,
        )
    };
    let preview = value(acknowledge(false).send().await.unwrap(), StatusCode::OK).await;
    assert_eq!(
        preview,
        json!({"deleted":false,"tag_count":2,"dataset_count":2})
    );
    assert_eq!(
        value(
            get(&listing, &reader_token).send().await.unwrap(),
            StatusCode::OK
        )
        .await["total"],
        2
    );
    let deleted = value(acknowledge(true).send().await.unwrap(), StatusCode::OK).await;
    assert_eq!(
        deleted,
        json!({"deleted":true,"tag_count":2,"dataset_count":2})
    );
    assert_eq!(
        get(&listing, &reader_token).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let page = value(
        get(&format!("?tag_id={owner_folder}"), &owner_token)
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(page["items"][0]["id"], doc.to_string());
    let unchanged = value(
        get(&doc_path, &reader_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    for field in [
        "title",
        "content",
        "checksum",
        "revision",
        "lock_version",
        "topic_id",
    ] {
        assert_eq!(
            unchanged[field], updated[field],
            "personal operations changed canonical {field}"
        );
    }
    assert_eq!(unchanged["can_write"], false);
    let facets = value(
        get("/library/facets", &reader_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(facets["current_user_id"], reader);
    assert_eq!(facets["keywords"], json!(["grain"]));
    assert_eq!(facets["owners"][0]["id"], owner);

    let mut cycle = vec![];
    for title in ["Concurrent alpha", "Concurrent beta"] {
        cycle.push(
            value(
                add_folder(&reader_token, json!({"name":title}))
                    .send()
                    .await
                    .unwrap(),
                StatusCode::OK,
            )
            .await["id"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    let parallel_move = |index: usize| {
        post(
            "/library/move",
            &reader_token,
            json!({
                "kind":"tag","identity":cycle[index],"parent_id":cycle[1-index]
            }),
        )
        .send()
    };
    let (first, second) = tokio::join!(parallel_move(0), parallel_move(1));
    let mut outcomes = [first.unwrap().status(), second.unwrap().status()];
    outcomes.sort();
    assert_eq!(outcomes, [StatusCode::OK, StatusCode::UNPROCESSABLE_ENTITY]);
    let tree = value(
        get("/tags", &reader_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        tree.as_array()
            .unwrap()
            .iter()
            .filter(|tag| tag["parent_id"].is_null())
            .count(),
        1
    );
    let extra: Vec<Uuid> = sqlx::query_scalar(
        "INSERT INTO public.dataset_tags(id,user_id,name,position)
         SELECT gen_random_uuid(),$1,'Synthetic ' || i,i FROM generate_series(1,501) AS i RETURNING id",
    ).bind(reader).fetch_all(&pool).await.unwrap();
    let last = value(
        add_folder(
            &reader_token,
            json!({"name":"Beyond the former tree ceiling"}),
        )
        .send()
        .await
        .unwrap(),
        StatusCode::OK,
    )
    .await;
    let all = value(
        get("/tags", &reader_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    let tags = all.as_array().unwrap();
    assert_eq!(tags.len(), tree.as_array().unwrap().len() + extra.len() + 1);
    assert!(tags.iter().any(|tag| tag["id"] == last["id"]));
    assert_eq!(
        put(&classification, &reader_token, json!({"tags":extra}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let assigned: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.dataset_tag_assignments WHERE dataset_id=$1 AND tag_id=ANY($2)",
    ).bind(doc).bind(&extra).fetch_one(&pool).await.unwrap();
    assert_eq!(assigned, extra.len() as i64);
    server.abort();
}
