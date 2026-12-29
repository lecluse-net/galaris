//! A picker selection can reference several previously published Chat files.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use crate::app::{
    file_share::managed,
    llm::rig::scripted::{Exchange, Reply, ScriptedRig},
    messenger::native_resources::image_fixture::publish_file,
};

pub(super) async fn reattach(
    pool: &PgPool,
    client: &reqwest::Client,
    web: &str,
    browser: &draft_http::Fixture<'_>,
    other_agent: i32,
) {
    let owner = browser.owner;
    let room = Uuid::new_v4();
    let (agent, connection, _, _) = create_room(pool, room, owner, "https://example.invalid").await;
    // The native worker mounts file_info and file_read through the source registry.
    let _sources = crate::app::mcp::native::install_test_documentation(
        agent,
        crate::app::documentation::Snapshots::fixture(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("app/mcp/fixtures/documentation"),
            false,
        ),
    );
    sqlx::query("UPDATE messenger_rooms SET external_id=$2 WHERE id=$1")
        .bind(room)
        .bind(format!("chat:direct:{agent}:{owner}:{room}"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO connections(agent_id,service_id,active)
                 SELECT $1,id,true FROM services WHERE code IN ('file_sharing','multimedia')")
        .bind(agent)
        .execute(pool)
        .await
        .unwrap();
    let root = crate::core::storage::configured_file_root().unwrap();
    let mut aliases = Vec::new();
    let mut uris = Vec::new();
    // An unpaged tool result would exceed the scripted provider's request size.
    let mut image = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut image, 640, 640);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_compression(png::Compression::NoCompression);
        encoder.write_header().unwrap().write_image_data(&vec![75; 640 * 640 * 3]).unwrap();
    }
    for index in 0..3 {
        let alias = if index == 0 {
            publish_file(pool, &root, room, owner, connection,
                ("large.png", "image/png", "image", image.clone())).await
        } else {
            publish_image(pool, &root, room, owner, connection).await
        };
        uris.push(format!("file://{}", alias.rsplit_once('/').unwrap().1));
        aliases.push(alias);
    }

    let steps = [
        ("info", "file_info", &uris[0]),
        ("first", "file_read", &uris[0]),
        ("second", "file_read", &uris[1]),
        ("third", "file_read", &uris[2]),
    ];
    // A text-only Chat model should be able to inspect a large shared image
    // directly, without downloading a page of base64 first.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let app = axum::Router::new().route("/v1/chat/completions", axum::routing::post(
        |Json(body): Json<Value>| async move {
            let url = body["messages"][0]["content"][1]["image_url"]["url"].as_str().unwrap();
            assert!(url.starts_with("data:image/png;base64,"));
            assert!(!body.to_string().contains("file://"));
            Json(json!({"choices":[{"message":{"content":"A gray square."}}],"usage":{"cost":0.001}}))
        },
    ));
    let vision = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    sqlx::query("WITH provider AS (
        INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,api_key,is_active)
        VALUES($1,'fireworks','openai_compatible',$2,'synthetic-only',true) RETURNING id
    ), model AS (
        INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,input_text,input_image,output_text)
        SELECT id,$1,'synthetic-vision','Synthetic vision','chat',true,true,true FROM provider RETURNING id
    ) UPDATE llm_profiles SET vision_llm_id=(SELECT id FROM model)
      WHERE id=(SELECT profile_id FROM agents WHERE id=$3)")
        .bind(format!("vision-{room}")).bind(endpoint).bind(agent).execute(pool).await.unwrap();
    let mut dialogue = vec![Exchange::new(
        |body| body["tools"].as_array().is_some_and(|tools| {
            tools.iter().any(|tool| tool["function"]["name"] == "image_read")
        }),
        Reply::Tool { id: "vision", name: "image_read", arguments: json!({"file":uris[0]}) },
    )];
    for (id, name, uri) in steps {
        dialogue.push(Exchange::new(
            move |body| body["tools"].as_array().is_some_and(|tools| {
                tools.iter().any(|tool| tool["function"]["name"] == name)
            }),
            Reply::Tool { id, name, arguments: json!({"uri":uri}) },
        ));
    }
    dialogue.push(Exchange::new(|_| true, Reply::Text(&["Three images received."])));
    let model = ScriptedRig::start("chat-fixture-model", dialogue).await;
    sqlx::query("UPDATE llm_providers SET base_url=$2 WHERE id=(
        SELECT l.llm_provider_id FROM agents a JOIN llm_profiles p ON p.id=a.profile_id
        JOIN llms l ON l.id=p.text_low_llm_id WHERE a.id=$1)")
        .bind(agent)
        .bind(&model.base_url)
        .execute(pool)
        .await
        .unwrap();
    let body = json!({"client_message_id":Uuid::new_v4(),"text":"Inspect these images.","resource_uris":uris});
    let url = format!("{web}/api/chat/rooms/{room}/messages");
    let (status, receipt) = send(client, &url, Some(browser.legacy), &body).await;
    assert_eq!(status, StatusCode::CREATED, "{receipt}");
    assert_eq!(receipt["resource_uris"], json!(uris));
    let (round, _) = private_files::delivery_ids(pool, &receipt).await;
    wait_round(pool, round, "SUCCEEDED").await;
    let requests = model.finish().await.unwrap();
    let input = requests[0]["messages"].as_array().unwrap().last().unwrap()["content"].to_string();
    assert!(uris.iter().all(|uri| input.contains(uri)));
    vision.abort();
    let result = requests[1]["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(result["tool_call_id"], "vision");
    assert_eq!(result["content"], "A gray square.");
    let mut pages = Vec::new();
    for ((id, tool, uri), request) in steps.into_iter().zip(&requests[2..]) {
        let result = request["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(result["role"], "tool");
        assert_eq!(result["tool_call_id"], id);
        let page: Value = serde_json::from_str(result["content"].as_str().unwrap()).unwrap();
        assert_eq!(page["uri"], uri.as_str());
        assert_eq!(page["media_type"], "image/png");
        if tool == "file_info" {
            assert_eq!(page["metadata"]["can_rename"], false);
            assert_eq!(page["capabilities"], json!(["info", "read", "copy"]));
        } else {
            assert_eq!(page["encoding"], "base64");
            if id == "first" {
                assert_eq!(page["total"], image.len());
                assert_eq!(page["next_offset"], 20_000);
                assert_eq!(STANDARD.decode(page["content"].as_str().unwrap()).unwrap(), image[..20_000]);
            } else {
                assert_eq!(page["content"], PNG);
            }
        }
        pages.push(page);
    }

    // Sharing never transfers ownership. A copied URI cannot grant access,
    // and revocation also applies to delivery of previously sealed results.
    let mut tx = pool.begin().await.unwrap();
    let uri = &uris[0];
    let id = managed::file_id(uri).unwrap();
    assert!(managed::owned_digest(&mut tx, agent, id).await.unwrap().is_none());
    let mut decoded = STANDARD.decode(pages[1]["content"].as_str().unwrap()).unwrap();
    let args = json!({"uri":uri,"offset":pages[1]["next_offset"],"max_chars":image.len()});
    let rest = managed::read(
        &mut tx, agent, Some(owner), "file_read", args.as_object().unwrap().clone(),
    ).await.unwrap();
    assert_eq!(rest["start"], decoded.len());
    assert_eq!(rest["end"], image.len());
    assert!(rest["next_offset"].is_null());
    decoded.extend(STANDARD.decode(rest["content"].as_str().unwrap()).unwrap());
    assert!(decoded == image);
    for reader in [other_agent, agent] {
        if reader == agent {
            sqlx::query("DELETE FROM file_aliases WHERE uri=$1")
                .bind(&aliases[0])
                .execute(&mut *tx)
                .await
                .unwrap();
        }
        assert!(matches!(
            crate::app::multimedia::analysis::authorize_image(&mut tx, reader, uri).await,
            Err(InferenceError::Forbidden)
        ));
        for (tool, page) in [("file_info", &pages[0]), ("file_read", &pages[1])] {
            let args = json!({"uri":uri}).as_object().unwrap().clone();
            assert!(matches!(
                managed::read(&mut tx, reader, Some(owner), tool, args).await,
                Err(InferenceError::Forbidden)
            ));
            assert!(matches!(
                managed::authorize_observation(&mut tx, reader, owner, uri, page).await,
                Err(InferenceError::Forbidden)
            ));
        }
    }
    tx.rollback().await.unwrap();
}
