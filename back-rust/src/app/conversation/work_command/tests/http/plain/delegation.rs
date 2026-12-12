use super::*;

pub(super) const CONTRIBUTION: &str = "The synthetic specimen reference is XJ-42.";
const QUESTION: &str = "Identify the synthetic specimen reference.";

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_peer_message_rechecks_both_accounts() {
    serve_journey(Journey::PeerMessage { revoke: false }).await;
    serve_journey(Journey::PeerMessage { revoke: true }).await;
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_run_delegates_after_dispatch() {
    serve_journey(Journey::Delegation).await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_chat_http_plain_work_run_skips_revoked_peer() {
    serve_journey(Journey::RevokedPeer).await;
    serve_journey(Journey::RevokedSummary).await;
}

pub(super) async fn exercise(
    pool: &PgPool,
    source: &Source,
    client: &reqwest::Client,
    endpoint: &str,
    sender: &str,
    fixture: &DispatcherFixture,
    journey: Journey,
) {
    let peer:i32=sqlx::query_scalar("INSERT INTO agents(code,user_id,title_id,first_name,last_name,agent_driver,profile_id)
        SELECT $1,user_id,title_id,'Synthetic','Shell specialist','internal',profile_id FROM agents WHERE id=$2 RETURNING id")
        .bind(format!("chat-peer-{}",source.room.simple())).bind(source.agent).fetch_one(pool).await.unwrap();
    crate::app::skill::disable_shared_for_test(pool, peer)
        .await
        .unwrap();
    sqlx::query("INSERT INTO agent_teams(agent_id,team_id) SELECT $1,team_id FROM agent_teams WHERE agent_id=$2")
        .bind(peer).bind(source.agent).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='WORK_EDIT'")
        .bind(source.role).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('agent','Agent','','{}') ON CONFLICT(code) DO NOTHING")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO connections(service_id,agent_id,active) SELECT id,$1,true FROM services WHERE code='agent'")
        .bind(source.agent).execute(pool).await.unwrap();
    let dialogue = matches!(journey, Journey::PeerMessage { .. });
    if dialogue {
        sqlx::query("INSERT INTO connections(service_id,agent_id,active) SELECT id,$1,true FROM services WHERE code='chat'")
            .bind(peer).execute(pool).await.unwrap();
        sqlx::query(
            "INSERT INTO connection_params(connection_id,param_name,param_value)
            SELECT c.id,'services.work_delegation_scope','personal' FROM connections c
            JOIN services s ON s.id=c.service_id WHERE c.agent_id=$1 AND s.code='work'",
        )
        .bind(source.agent)
        .execute(pool)
        .await
        .unwrap();
    }
    *fixture.peer.lock().unwrap() = Some((peer, source.room, dialogue));
    let permits = match journey {
        Journey::RevokedPeer => 1,
        Journey::RevokedSummary | Journey::PeerMessage { revoke: true } => 2,
        _ => 3,
    };
    fixture.release.add_permits(permits);
    let request = json!({"client_message_id":Uuid::new_v4(),
        "text":format!("{SUBMIT_DEMAND} Ask Synthetic Shell specialist for the specimen reference."),
        "text_format":"composer","expected_deep":false,"language":"en"});
    let (status, receipt) = send(client, endpoint, sender, &request).await;
    assert_eq!(status, StatusCode::CREATED, "{receipt}");
    let input = serde_json::from_value(receipt["id"].clone()).unwrap();
    if permits < 3 {
        tokio::time::timeout(
            Duration::from_secs(40),
            fixture.started.acquire_many(permits as u32 + 1),
        )
        .await
        .expect("dispatcher and peer at provider")
        .unwrap()
        .forget();
        let changed = sqlx::query(if dialogue {
            "UPDATE public.connections SET active=false WHERE agent_id=$1 AND service_id=(SELECT id FROM public.services WHERE code='chat')"
        } else {
            "DELETE FROM public.agent_teams WHERE agent_id=$1"
        })
            .bind(peer)
            .execute(pool)
            .await
            .unwrap();
        assert_eq!(changed.rows_affected(), 1);
        fixture.release.add_permits(1);
        let closed=tokio::time::timeout(Duration::from_secs(60),async{
            loop {
                let result=sqlx::query_as::<_,(String,String,i32,bool,bool)>(
                    "SELECT w.status::text,l.notification_state,w.attempt_count,
                       w.execution_result->>'disposition' IS DISTINCT FROM 'waiting_for_children',
                       NOT (w.data ? 'collab_context') AND l.notification_message_id IS NULL
                    FROM public.work w JOIN public.conversation_work_links l ON l.work_id=w.id
                    WHERE w.messenger_message_id=$1 AND w.status IN ('ERROR','SUCCESS') AND w.lease_token IS NULL")
                    .bind(input).fetch_optional(pool).await.unwrap();
                if let Some(result)=result {break result;}
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await.expect("rejected contribution settled");
        assert_eq!(
            closed,
            (
                "ERROR".to_owned(),
                "SKIPPED".to_owned(),
                permits as i32 + 1,
                true,
                true
            )
        );
        assert_eq!(
            fixture.calls.lock().unwrap().last(),
            Some(if permits == 1 {
                &Phase::Peer
            } else {
                &Phase::Execute
            })
        );
        return;
    }
    let result = tokio::time::timeout(Duration::from_secs(40), async {
        loop {
            if let Some(done) = completed(pool, input).await {
                break done;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "missing delegated result, phases {:?}",
            fixture.calls.lock().unwrap()
        )
    });
    assert_eq!(result.status, "SUCCESS");
    assert_eq!(result.execution.unwrap()["result"], ANSWER);
    assert_eq!((result.attempt_count, result.notified_attempt), (3, 3));
    let contributions:i64=sqlx::query_scalar("SELECT count(*) FROM work c
        JOIN work_attempts p ON p.work_id=c.parent_id AND p.status='WAITING_CHILDREN'
        JOIN work_attempts a ON a.work_id=c.parent_id AND a.attempt_number=p.attempt_number+1
        WHERE c.parent_id=$1 AND c.source_work_id=$1 AND c.requester_agent_id=$2 AND c.agent_id=$3
          AND c.status='SUCCESS' AND c.attempt_count=1 AND c.data->'fanned_in'='true'
          AND c.messenger_message_id IS NULL AND NOT EXISTS(SELECT FROM conversation_work_links WHERE work_id=c.id)
          AND a.status='SUCCESS' AND a.data->'native_synthesis_children'=jsonb_build_array(c.id)
          AND p.data#>>'{native_tools,effects,0,tool_name}'='agent_list'
          AND p.data#>>'{native_tools,effects,1,tool_name}'=$4
          AND p.data#>>'{native_child_result,tools_used,0}'=$4
          AND p.data#>'{agent_run,request_run_id}'=a.data#>'{agent_run,request_run_id}'")
        .bind(result.work).bind(source.agent).bind(peer)
        .bind(if dialogue {"messenger_send_message_to_user"} else {"work_run"}).fetch_one(pool).await.unwrap();
    assert_eq!(contributions, 1);
    assert_eq!(
        *fixture.calls.lock().unwrap(),
        [
            Phase::Submit,
            Phase::Submit,
            Phase::Inspect,
            Phase::Amend,
            Phase::Amend,
            Phase::Amend,
            Phase::Confirm,
            Phase::Dispatch,
            Phase::Directory,
            Phase::Delegate,
            Phase::Peer,
            Phase::Execute
        ]
    );
}

pub(super) fn answer(
    request: &Value,
    prompt: &str,
    (peer, room, dialogue): (i32, Uuid, bool),
) -> (Phase, Option<Value>) {
    let empty = request["tools"].is_null() || request["tools"] == json!([]);
    if prompt.contains(CONTRIBUTION) {
        assert!(empty && prompt.contains(SUBMIT_DEMAND));
        assert_eq!(prompt.matches(CONTRIBUTION).count(), 1);
        (Phase::Execute, None)
    } else if prompt.contains(QUESTION) {
        assert!(empty && !prompt.contains(SUBMIT_DEMAND));
        (Phase::Peer, None)
    } else if request["messages"].as_array().unwrap().last().unwrap()["tool_call_id"] == "peers" {
        let list: Value = serde_json::from_str(prompt).expect(prompt);
        let agent = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["name"] == "Synthetic Shell specialist")
            .unwrap();
        assert_eq!(agent["agent_id"], peer);
        if dialogue {
            let tools = request["tools"].as_array().unwrap();
            assert!(!tools.iter().any(|t| t["function"]["name"] == "work_run"));
            assert!(
                tools
                    .iter()
                    .any(|t| t["function"]["name"] == "messenger_send_message_to_user")
            );
            return (
                Phase::Delegate,
                Some(json!({
                    "user":format!("agent:{peer}"),"message":QUESTION,"service_code":"chat",
                    "channel":"internal","wait_for_reply":true
                })),
            );
        }
        assert!(
            request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["function"]["name"] == "work_run")
        );
        (
            Phase::Delegate,
            Some(
                json!({"agent_id":agent["agent_id"],"label":"Shell specialist","objective":format!("<p>{QUESTION}</p>")}),
            ),
        )
    } else {
        assert!(prompt.contains(SUBMIT_DEMAND));
        assert!(
            request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["function"]["name"] == "agent_list")
        );
        (
            Phase::Directory,
            Some(json!({"team_name":format!("Synthetic lighthouse team {}",room.simple())})),
        )
    }
}
