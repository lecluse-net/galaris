use super::*;
mod media;
mod voice;

#[tokio::test]
#[ignore = "requires synchronized disposable Rust integration database"]
async fn postgres_work_http_file_copy_requires_this_work_and_private_chat() {
    explicit_journey(None, None, Extra::Files).await;
}

pub(super) async fn serve(
    State(slot): State<Arc<Mutex<String>>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let model = &request["model"];
    let job: Value = serde_json::from_str(&slot.lock().unwrap()).unwrap();
    let name = job["name"].as_str().unwrap();
    assert!(
        request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == name),
        "{name}"
    );
    let last = request["messages"].as_array().unwrap().last().unwrap();
    let continued = last["role"] == "tool";
    let delta = if continued && name == "image_read" {
        assert!(last["content"].as_str().unwrap().contains("A blue tile."));
        json!({"role":"assistant","content":ANSWER_BODY})
    } else if continued && name == "messenger_send_audio_message" {
        let receipt: Value = serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
        assert_eq!(receipt["name"], "voice-message.mp3");
        assert!(receipt["uri"].as_str().unwrap().starts_with("chat://"));
        json!({"role":"assistant","content":ANSWER_BODY})
    } else if continued {
        let receipt: Value = serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
        assert_eq!(receipt["source_uri"], job["uri"]);
        assert!(receipt["uri"].as_str().unwrap().starts_with("chat://"));
        json!({"role":"assistant","content":ANSWER_BODY})
    } else {
        json!({"role":"assistant","tool_calls":[{"index":0,"id":"copy","type":"function","function":{"name":name,"arguments":job["args"].to_string()}}]})
    };
    let chunk = json!({"id":"files","object":"chat.completion.chunk","created":1,"model":model,
        "choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let end = json!({"id":"files","object":"chat.completion.chunk","created":1,"model":model,
        "choices":[{"index":0,"delta":{},"finish_reason":if continued{"stop"}else{"tool_calls"}}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
        .into_response()
}

pub(super) async fn journey(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    agent: i32,
    owner: i32,
    editor: i32,
    token: &str,
    slot: Arc<Mutex<String>>,
) {
    use crate::{
        app::{document::work_files::data, messenger::native_room},
        core::storage,
    };
    let root = storage::configured_file_root()
        .filter(|root| root.starts_with(std::env::temp_dir()))
        .expect("isolated store");
    let store:Uuid=sqlx::query_scalar("INSERT INTO public.file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO UPDATE SET code=excluded.code RETURNING id").fetch_one(pool).await.unwrap();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join(".store-uuid"), store.to_string()).unwrap();
    sqlx::query("INSERT INTO role_privileges (role_id,privilege_id) SELECT $1,id FROM privileges WHERE code IN ('CHAT_SEND','CHAT_ACCESS','FILE_ACCESS','DOCUMENT_ACCESS')").bind(editor).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('chat','Chat','','{}'),('file_sharing','File sharing','','{}') ON CONFLICT(code) DO NOTHING").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO connections(service_id,agent_id,active) SELECT id,$1,true FROM services WHERE code IN ('chat','file_sharing')").bind(agent).execute(pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let channel = native_room::lock_connection(&mut tx, agent)
        .await
        .unwrap()
        .unwrap();
    let room = channel
        .create(&mut tx, owner, Some("Synthetic"), None, true)
        .await
        .unwrap()
        .unwrap();
    tx.commit().await.unwrap();
    let mut previous = None;
    for (direct, foreign) in [(false, false), (true, false), (true, true)] {
        let draft=response(client.post(base).bearer_auth(token).header(CONTENT_TYPE,"application/json").header("X-Editorial-Profile-Version","1")
            .body(json!({"label":"Synthetic file","objective":"<p>Send the JSON result to the personal room.</p>","agent_id":agent,"forced_route":"EXEC","forced_effort":"standard"}).to_string()), StatusCode::CREATED).await;
        let work: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
        let uri = if foreign {
            previous.clone().unwrap()
        } else {
            let mut tx = pool.begin().await.unwrap();
            let (item, _) = data::create(
                &mut tx,
                agent,
                work,
                Uuid::new_v4(),
                json!({"path":"data://","content":"{\"answer\":42}","name":"Report"}),
            )
            .await
            .unwrap();
            tx.commit().await.unwrap();
            item["uri"].clone()
        };
        previous = Some(uri.clone());
        let (name, args) = if direct {
            (
                "messenger_send_file_to_user",
                json!({"user_id":format!("user:{owner}"),"service_code":"chat","resource_uri":uri}),
            )
        } else {
            (
                "messenger_room_send_file",
                json!({"room_id":room,"filename":uri,"message":"Here is the report."}),
            )
        };
        *slot.lock().unwrap() = json!({"name":name,"args":args,"uri":uri}).to_string();
        response(
            client.post(format!("{base}/{work}/run")).bearer_auth(token),
            StatusCode::OK,
        )
        .await;
        tokio::time::timeout(Duration::from_secs(18), async {
            loop {
                let full = response(
                    client.get(format!("{base}/{work}/full")).bearer_auth(token),
                    StatusCode::OK,
                )
                .await;
                if full["status"] != "EXEC" {
                    assert_eq!(
                        full["status"],
                        if foreign { "ERROR" } else { "SUCCESS" },
                        "{full}"
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        let sent:Vec<Uuid>=sqlx::query_scalar("SELECT f.file_id FROM messenger_messages m
            JOIN messenger_message_files f ON f.message_id=m.id
            WHERE m.messenger_room_id=$1 AND m.direction='outbound' AND m.metadata->>'work_id'=$2 AND m.status='accepted'")
            .bind(room).bind(work.to_string()).fetch_all(pool).await.unwrap();
        if foreign {
            assert!(sent.is_empty());
            continue;
        }
        assert_eq!(sent.len(), 1);
        let mut tx = pool.begin().await.unwrap();
        let bytes = storage::read_immutable_file(&mut tx, &root, sent[0])
            .await
            .unwrap();
        let downloaded: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(downloaded, json!({"answer":42}));
        tx.rollback().await.unwrap();
    }
    Box::pin(voice::exercise(pool, client, base, agent, owner, token, slot.clone(), room))
        .await
        .unwrap();
    Box::pin(media::exercise(pool, client, base, agent, token, slot))
        .await
        .unwrap();
}
