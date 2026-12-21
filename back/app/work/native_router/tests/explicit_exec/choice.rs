use super::*;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_http_chat_choice_requires_the_exact_human_reply() {
    explicit_journey(Journey::Choice).await
}

pub(super) async fn serve(
    State(ref_id): State<Arc<Mutex<String>>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let model = &request["model"];
    let continued = request["messages"].as_array().unwrap().last().unwrap()["role"] == "tool";
    let tool = request["tools"].as_array().and_then(|a| {
        a.iter()
            .find(|t| t["function"]["name"] == "chat_choice_resolve")
    });
    let delta = if continued {
        json!({"role":"assistant","content":ANSWER_BODY})
    } else {
        let (name, args) = if tool.is_some() {
            (
                "chat_choice_resolve",
                json!({"reference":ref_id.lock().unwrap().clone(),"option_id":"allow"}),
            )
        } else {
            ("team_list", json!({}))
        };
        json!({"role":"assistant","tool_calls":[{"index":0,"id":"one","type":"function","function":{"name":name,"arguments":args.to_string()}}]})
    };
    let chunk = json!({"id":"choice","object":"chat.completion.chunk","created":1,"model":model,
        "choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let end = json!({"id":"choice","object":"chat.completion.chunk","created":1,"model":model,
        "choices":[{"index":0,"delta":{},"finish_reason":if continued{"stop"}else{"tool_calls"}}],
        "usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n"),
    )
        .into_response()
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn journey(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    agent: i32,
    owner: i32,
    editor: i32,
    token: &str,
    email: &str,
    signing: &str,
    slot: Arc<Mutex<String>>,
) {
    sqlx::query("UPDATE llm_profiles SET text_low_llm_id=text_standard_llm_id WHERE id=(SELECT profile_id FROM agents WHERE id=$1)").bind(agent).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO role_privileges (role_id,privilege_id) SELECT $1,id FROM privileges WHERE code IN ('CHAT_SEND','CHAT_ACCESS','LLM_CALL_ACCESS','LLM_API_ACCESS')").bind(editor).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('chat','Chat','','{}'),('agent','Agent','','{}') ON CONFLICT(code) DO NOTHING").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO connections(service_id,agent_id,active) SELECT id,$1,true FROM services WHERE code IN ('agent','chat')").bind(agent).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state) SELECT c.id,'team_list',true,'ask'
       FROM connections c JOIN services s ON s.id=c.service_id WHERE c.agent_id=$1 AND s.code='agent'").bind(agent).execute(pool).await.unwrap();
    let family = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO user_refresh_sessions(user_id,family_id,token_hash,expires_at) VALUES($1,$2,$3,now()+interval '10 minutes')")
        .bind(owner).bind(&family).bind(Uuid::new_v4().simple().to_string()).execute(pool).await.unwrap();
    let bearer=encode(&Header::default(),&json!({"sub":email,"user_id":owner,"role_id":editor,"exp":Utc::now().timestamp()+120,"session_family":family}),&EncodingKey::from_secret(signing.as_bytes()).expect("valid test signing key")).unwrap();
    let draft=response(client.post(base).bearer_auth(token).header(CONTENT_TYPE,"application/json").header("X-Editorial-Profile-Version","1")
        .body(json!({"label":"Synthetic directory","objective":"<p>List teams.</p>","agent_id":agent,"forced_route":"EXEC"}).to_string()), StatusCode::CREATED).await;
    let work: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
    native_text::historical::forced(pool, work).await;
    response(
        client.post(format!("{base}/{work}/run")).bearer_auth(token),
        StatusCode::OK,
    )
    .await;
    let (id,room,reference):(Uuid,String,String)=tokio::time::timeout(Duration::from_secs(12),async{
        loop{
            if let Some(row)=sqlx::query_as("SELECT a.id,i.room_id,i.reference FROM service_action_authorizations a
                JOIN messenger_interactions i ON i.id=a.interaction_id WHERE a.agent_id=$1 AND a.status='pending'")
              .bind(agent).fetch_optional(pool).await.unwrap(){return row}
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }).await.expect("pending choice");
    *slot.lock().unwrap() = reference.clone();
    let send = |token: &str, text: String| {
        client
            .post(format!(
                "{}/chat/rooms/{room}/messages",
                base.trim_end_matches("/work")
            ))
            .bearer_auth(token)
            .header(CONTENT_TYPE, "application/json")
            .body(
                json!({"text":text,"client_message_id":Uuid::new_v4(),"expected_deep":false})
                    .to_string(),
            )
    };
    response(
        send(token, format!("allow #{reference}")),
        StatusCode::FORBIDDEN,
    )
    .await;
    for text in [
        format!("Do not allow #{reference}"),
        "allow #NOTTHISONE".to_owned(),
    ] {
        response(send(&bearer, text), StatusCode::UNPROCESSABLE_ENTITY).await;
    }
    let pending:bool=sqlx::query_scalar("SELECT status='pending' AND decision_source IS NULL FROM service_action_authorizations WHERE id=$1")
        .bind(id).fetch_one(pool).await.unwrap();
    assert!(pending);
    let valid = send(&bearer, format!("allow #{reference}"));
    response(valid.try_clone().unwrap(), StatusCode::CREATED).await;
    response(valid, StatusCode::CREATED).await;
    tokio::time::timeout(Duration::from_secs(15),async{
        loop{
            let complete:bool=sqlx::query_scalar("SELECT count(*)=1 FROM service_action_authorizations a JOIN messenger_interactions i ON i.id=a.interaction_id
                JOIN work w ON w.id=$2 JOIN conversation_rounds r ON r.room_id=i.room_id::uuid
                WHERE a.id=$1 AND a.status='completed' AND a.decision_source='human' AND w.status='SUCCESS'
                AND i.status='RESOLVED' AND i.resolution->>'option_id'='allow' AND r.status='SUCCEEDED' AND r.delivery_state='DELIVERED'")
                .bind(id).bind(work).fetch_one(pool).await.unwrap();
            if complete{break}
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }).await.expect("one completed Work and Chat after exact decision");
}
