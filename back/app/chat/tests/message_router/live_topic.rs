use super::*;
use crate::app::{
    dream::live,
    llm::fixture_catalog::with_catalog_slot, inference::store::InferenceStore,
    messenger::native_input::{self as journal, TextInput},
};
use std::sync::atomic::{AtomicUsize, Ordering};

async fn publish(pool: &PgPool, room: Uuid, user: i32, text: &str) -> Uuid {
    let mut tx = pool.begin().await.unwrap();
    let target = journal::lock_target(&mut tx, room, user)
        .await
        .unwrap()
        .unwrap();
    let id = journal::insert(
        &mut tx,
        &target,
        &TextInput {
            client_id: Uuid::new_v4(),
            text,
            format: None,
            expected_deep: None,
            reply: None,
            language: "en",
            resource_uris: &[],
            displayed_repository: None,
            project_task_id: None,
            context_hash: None,
            context_service: None,
        },
        None,
    )
    .await
    .unwrap()
    .unwrap();
    sqlx::query(
        "WITH t AS(INSERT INTO conversation_rounds(id,room_id,requester_user_id,status,finished_at)
            VALUES(gen_random_uuid(),$1,$2,'SUCCEEDED',clock_timestamp()) RETURNING id)
         INSERT INTO conversation_round_messages(round_id,message_id,role,sequence)
            SELECT id,$3,'input',1 FROM t",
    )
    .bind(room)
    .bind(user)
    .bind(id)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn classify_chat_work(
    pool: &PgPool,
    store: &InferenceStore,
    room: Uuid,
    owner: i32,
    agent: i32,
    topic: Uuid,
    manual: Uuid,
) {
    use crate::app::messenger::native_reply::{Reply, ReplySource, publish_reply};

    for (action, status) in [("submit", "ERROR"), ("direct-submit", "SUCCESS")] {
        let message = publish(pool, room, owner, "Prepare a plan for the seedlings.").await;
        let work = Uuid::new_v4();
        let link = Uuid::new_v4();
        let mut tx = pool.begin().await.unwrap();
        if action == "direct-submit" {
            sqlx::query("UPDATE messenger_messages SET metadata=metadata||'{\"work_requested\":true}' WHERE id=$1")
                .bind(message).execute(&mut *tx).await.unwrap();
        }
        let round: Uuid = sqlx::query_scalar(
            "WITH created AS (
                INSERT INTO work(id,label,status,agent_id,requester_user_id,ai,cost,attempt_count,
                    messenger_message_id,messenger_connection_id,message_platform,message_group_id)
                SELECT $2,'Synthetic planting plan',$3::text::workstatus,$4,requester_user_id,false,0,2,
                    id,connection_id,platform,messenger_room_id::text FROM messenger_messages WHERE id=$1
                RETURNING id)
             INSERT INTO conversation_work_links(id,round_id,work_id,action_key)
             SELECT $5,x.round_id,created.id,$6 FROM conversation_round_messages x CROSS JOIN created
             WHERE x.message_id=$1 RETURNING round_id",
        )
        .bind(message).bind(work).bind(status).bind(agent).bind(link)
        .bind(format!("{action}:{}", work.simple()))
        .fetch_one(&mut *tx).await.unwrap();
        let notification = publish_reply(&mut tx, Reply {
            room_id: room, agent_id: agent, anchor_id: message, text: "Seedlings report.",
            source: ReplySource::Work { link_id: link, round_id: round, work_id: work, attempt_count: 2 },
        }).await.unwrap();
        sqlx::query("UPDATE conversation_work_links SET notification_state='DELIVERED',
            notification_message_id=$2,notification_work_attempt_count=2 WHERE id=$1")
            .bind(link).bind(notification).execute(&mut *tx).await.unwrap();
        let child = Uuid::new_v4();
        let chosen = Uuid::new_v4();
        sqlx::query("INSERT INTO work(id,parent_id,label,status,agent_id,requester_user_id,ai,cost,topic_id)
            VALUES ($1,$2,'Seedling schedule','SUCCESS',$3,$4,false,0,NULL),
                   ($5,$2,'Separate subject','SUCCESS',$3,$4,false,0,$6)")
            .bind(child).bind(work).bind(agent).bind(owner).bind(chosen).bind(manual)
            .execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();

        live::tick(pool, store, None).await.unwrap();
        let id: Uuid = sqlx::query_scalar("SELECT lease_token FROM dream_receipts
            WHERE mechanism_key='topic.classify_message' AND subject_id=$1 AND status='running'")
            .bind(message.to_string()).fetch_one(pool).await.expect("classify the source of a Chat Work");
        worker::execute(id, store, pool, None, &CancellationToken::new()).await.unwrap();
        for _ in 0..2 {
            live::tick(pool, store, None).await.unwrap();
        }
        let projected: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM work w JOIN conversation_work_links l ON l.work_id=w.id
             JOIN conversation_rounds r ON r.id=l.round_id
             JOIN messenger_messages m ON m.id=w.messenger_message_id
             JOIN messenger_messages n ON n.id=l.notification_message_id
             JOIN dream_receipts d ON d.subject_id=m.id::text AND d.mechanism_key='topic.classify_message'
             WHERE w.id=$1 AND w.status::text=$2 AND w.attempt_count=2
               AND w.topic_id=$3 AND r.topic_id=$3 AND m.topic_id=$3 AND n.topic_id=$3
               AND NOT n.topic_overridden AND d.status='success' AND d.result_count=1
               AND d.prepared_payload->'round_ids' ? r.id::text
               AND d.prepared_payload#>'{decision,topic_id}'=to_jsonb(w.topic_id)
               AND (SELECT topic_id FROM work WHERE id=$4)=$3
               AND (SELECT topic_id FROM work WHERE id=$5)=$6
               AND NOT EXISTS(SELECT FROM dream_receipts WHERE subject_id=w.id::text))",
        )
        .bind(work).bind(status).bind(topic).bind(child).bind(chosen).bind(manual)
        .fetch_one(pool).await.unwrap();
        assert!(projected, "one classification should reach the {action} Work and its replies");
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_chat_live_topic_keeps_manual_overrides_and_one_paid_decision() {
    crate::core::tls::install_default();
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    with_catalog_slot(&pool,"openrouter",async{
        let sent=Arc::new(AtomicUsize::new(0));
        let calls=sent.clone();
        let app=Router::new().route("/api/alpha/decisions",post(move|Json(body):Json<Value>|async move{
            assert!(body["state"].as_str().unwrap().contains("seedlings"));
            calls.fetch_add(1,Ordering::SeqCst);
            let answers=if let Some(options)=body["questions"]["topic"]["criteria"].as_object(){
                let selected=options.iter().find(|(_,value)|value.as_str().unwrap().contains("Synthetic gardening")).unwrap().0;
                let scores=options.keys().map(|key|(key.clone(),json!(if key==selected{1.}else{0.}))).collect::<serde_json::Map<String,Value>>();
                json!({"topic":{"choice":selected,"probabilities":scores,"confidence":1.}})
            }else{
                assert!(body["questions"]["continuity"]["criteria"]["same"].is_string());
                if body["state"].as_str().unwrap().contains("Change subject"){
                    json!({"continuity":{"choice":"different","probabilities":{"same":0.05,"different":0.95},"confidence":0.95}})
                }else{json!({"continuity":{"choice":"same","probabilities":{"same":0.95,"different":0.05},"confidence":0.95}})}
            };
            Json(json!({"model":"synthetic-continuity","id":"synthetic-id",
                "answers":answers,
                "usage":{"input_tokens":8,"output_tokens":2,"cost":0.0002}}))
        }));
        let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint=format!("http://{}/api/v1",listener.local_addr().unwrap());
        let server=tokio::spawn(async move{axum::serve(listener,app).await.unwrap()});
        let room=Uuid::new_v4();
        let (owner,_)=new_user(&pool,&format!("topic-{room}")).await;
        let (agent,_,_,_)=create_room(&pool,room,owner,&endpoint).await;
        let role:i32=sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
            .bind(format!("topic-{room}")).fetch_one(&pool).await.unwrap();
        // A historical account can have a single active role without a default flag.
        sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,false)")
            .bind(owner).bind(role).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code IN ('CHAT_SEND','CHAT_ACCESS')")
            .bind(role).execute(&pool).await.unwrap();
        let topic=Uuid::new_v4();
        let replacement=Uuid::new_v4();
        sqlx::query("INSERT INTO topics(id,title) VALUES($1,'Synthetic gardening'),($2,'Synthetic manual choice')")
            .bind(topic).bind(replacement).execute(&pool).await.unwrap();
        let prior=publish(&pool,room,owner,"Planting seedlings").await;
        sqlx::query("UPDATE messenger_messages SET topic_id=$2 WHERE id=$1")
            .bind(prior).bind(topic).execute(&pool).await.unwrap();
        let first=publish(&pool,room,owner,"Do seedlings need shade?").await;
        let store=InferenceStore::new(pool.clone());
        live::tick(&pool,&store,None).await.unwrap();
        let no_receipt:bool=sqlx::query_scalar("SELECT NOT EXISTS(SELECT FROM dream_receipts WHERE subject_id=$1)")
            .bind(first.to_string()).fetch_one(&pool).await.unwrap();
        assert!(no_receipt);
        sqlx::query("WITH provider AS(INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,api_key)
            VALUES($1,'openrouter','openai_compatible',$2,'synthetic-key') RETURNING id),
            decision AS(INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
            SELECT id,$1,'synthetic-continuity','Synthetic decision','decision','[\"decision\"]' FROM provider RETURNING id)
            UPDATE llm_profiles SET decision_llm_id=(SELECT id FROM decision),text_ultra_low_llm_id=text_low_llm_id,updated_at=clock_timestamp()
            WHERE id=(SELECT profile_id FROM agents WHERE id=$3)")
            .bind(format!("decision-{room}")).bind(endpoint).bind(agent).execute(&pool).await.unwrap();
        live::tick(&pool,&store,None).await.unwrap();
        assert!(sqlx::query_scalar::<_,bool>("SELECT NOT EXISTS(SELECT FROM dream_receipts WHERE subject_id=$1)")
            .bind(first.to_string()).fetch_one(&pool).await.unwrap(), "enabling a model must not bill an earlier message");
        sqlx::query("UPDATE messenger_messages SET topic_id=$2,topic_overridden=true WHERE id=$1")
            .bind(first).bind(topic).execute(&pool).await.unwrap();
        for scenario in 0..6{
            if scenario==1{
                sqlx::query("UPDATE assignments SET is_default=true WHERE user_id=$1 AND role_id=$2")
                    .bind(owner).bind(role).execute(&pool).await.unwrap();
            }
            if scenario==3{
                // A disabled fallback must neither block the primary nor reserve a second call.
                sqlx::query("UPDATE llm_providers SET is_active=false WHERE id=(
                    SELECT m.llm_provider_id FROM agents a JOIN llm_profiles p ON p.id=a.profile_id
                    JOIN llms m ON m.id=p.text_ultra_low_llm_id WHERE a.id=$1)")
                    .bind(agent).execute(&pool).await.unwrap();
                let unclassified=publish(&pool,room,owner,"Unclassified prior message").await;
                sqlx::query("UPDATE messenger_messages SET topic_id=NULL,topic_overridden=true WHERE id=$1")
                    .bind(unclassified).execute(&pool).await.unwrap();
            }
            let message=if scenario==2{publish(&pool,room,owner,"Change subject to gardening seedlings.").await}else{publish(&pool,room,owner,"Water the seedlings?").await};
            if scenario==0{
                // A slow conversation may take more than ten minutes. Age the model
                // activation and the whole room equally to preserve admission order.
                sqlx::query("UPDATE llm_profiles SET updated_at=updated_at-interval '1 day'
                    WHERE id=(SELECT profile_id FROM agents WHERE id=$1)")
                    .bind(agent).execute(&pool).await.unwrap();
                sqlx::query("UPDATE messenger_messages SET created_at=created_at-interval '1 day'
                    WHERE messenger_room_id=$1")
                    .bind(room).execute(&pool).await.unwrap();
                sqlx::query("UPDATE conversation_rounds SET status='FROZEN',finished_at=NULL
                    WHERE id IN (SELECT round_id FROM conversation_round_messages WHERE message_id=$1)")
                    .bind(message).execute(&pool).await.unwrap();
                live::tick(&pool,&store,None).await.unwrap();
                assert!(sqlx::query_scalar::<_,bool>("SELECT NOT EXISTS(SELECT FROM dream_receipts WHERE subject_id=$1)")
                    .bind(message.to_string()).fetch_one(&pool).await.unwrap(),"a pending turn may still delegate work");
                sqlx::query("UPDATE conversation_rounds SET status='SUCCEEDED',finished_at=clock_timestamp()
                    WHERE id IN (SELECT round_id FROM conversation_round_messages WHERE message_id=$1)")
                    .bind(message).execute(&pool).await.unwrap();
                let restricted:i32=sqlx::query_scalar("WITH r AS (INSERT INTO roles(code) VALUES($1) RETURNING id)
                    INSERT INTO assignments(user_id,role_id,is_default) SELECT $2,id,true FROM r RETURNING id")
                    .bind(format!("restricted-{room}")).bind(owner).fetch_one(&pool).await.unwrap();
                live::tick(&pool,&store,None).await.unwrap();
                assert!(sqlx::query_scalar::<_,bool>("SELECT NOT EXISTS(SELECT FROM dream_receipts WHERE subject_id=$1)")
                    .bind(message.to_string()).fetch_one(&pool).await.unwrap(),"a restricted default role must take precedence");
                sqlx::query("DELETE FROM assignments WHERE id=$1").bind(restricted).execute(&pool).await.unwrap();
            }
            if matches!(scenario,0|3){
                sqlx::query("WITH reply AS (
                    INSERT INTO messenger_messages(id,connection_id,service_id,platform,remote_message_id,
                        direction,messenger_room_id,sender_messenger_user_id,status,text)
                    SELECT gen_random_uuid(),m.connection_id,m.service_id,'internal',gen_random_uuid()::text,
                        'outbound',m.messenger_room_id,u.id,'accepted','Keep the seedlings moist.'
                    FROM messenger_messages m JOIN messenger_users u ON u.service_id=m.service_id AND u.agent_id=$2
                    WHERE m.id=$1 RETURNING id)
                    INSERT INTO conversation_round_messages(round_id,message_id,role,response_sequence,sequence)
                    SELECT x.round_id,reply.id,'output',1,1 FROM conversation_round_messages x CROSS JOIN reply
                    WHERE x.message_id=$1")
                    .bind(message).bind(agent).execute(&pool).await.unwrap();
            }
            live::tick(&pool,&store,None).await.unwrap();
            let id:Uuid=sqlx::query_scalar("SELECT lease_token FROM dream_receipts WHERE subject_id=$1 AND status='running'")
                .bind(message.to_string()).fetch_one(&pool).await.unwrap();
            if scenario==0{
                // The linked inference remains in charge beyond the old local cutoff.
                sqlx::query("UPDATE dream_receipts SET lease_expires_at=now()-interval '1 day'
                    WHERE lease_token=$1").bind(id).execute(&pool).await.unwrap();
                let queued=publish(&pool,room,owner,"Wait for the first classification.").await;
                live::tick(&pool,&store,None).await.unwrap();
                assert!(sqlx::query_scalar::<_,bool>("SELECT NOT EXISTS(SELECT FROM dream_receipts WHERE subject_id=$1)")
                    .bind(queued.to_string()).fetch_one(&pool).await.unwrap(),"a second message must not overtake an owned inference");
                sqlx::query("UPDATE messenger_messages SET topic_overridden=true WHERE id=$1")
                    .bind(queued).execute(&pool).await.unwrap();
            }
            if scenario==3{
                let limit:Value=sqlx::query_scalar("SELECT request #> '{api_request,request_limit}' FROM llm_inferences WHERE id=$1")
                    .bind(id).fetch_one(&pool).await.unwrap();
                assert_eq!(limit,json!(1));
            }
            assert!(!store.can_access(id,Some(owner),None).await.unwrap());
            if scenario==5{
                sqlx::query("DELETE FROM role_privileges WHERE role_id=$1").bind(role).execute(&pool).await.unwrap();
            }
            for _ in 0..2{worker::execute(id,&store,&pool,None,&CancellationToken::new()).await.unwrap();}
            assert!(sqlx::query_scalar::<_, bool>(
                "SELECT NOT EXISTS(SELECT FROM service_action_authorizations WHERE agent_id=$1)
                    AND NOT EXISTS(SELECT FROM messenger_interactions
                        WHERE agent_id=$1 AND status IN ('PENDING','PROCESSING'))"
            ).bind(agent).fetch_one(&pool).await.unwrap(), "background classification must not ask the user");
            let original=if scenario==4{
                // The paid choice is no longer readable. Release the live queue
                // without assigning a topic or asking the provider a second time.
                let receipt:(Uuid,Value)=sqlx::query_as("SELECT id,result FROM llm_inference_attempts
                    WHERE inference_id=$1 AND status='completed' AND result ? 'run_file'")
                    .bind(id).fetch_one(&pool).await.unwrap();
                sqlx::query("UPDATE llm_inference_attempts
                    SET result=jsonb_set(result,'{run_file}',to_jsonb(repeat('0',64))) WHERE id=$1")
                    .bind(receipt.0).execute(&pool).await.unwrap();
                Some(receipt)
            }else{None};
            if scenario==1{
                sqlx::query("UPDATE messenger_messages SET topic_id=$2,topic_overridden=true WHERE id=$1")
                    .bind(message).bind(replacement).execute(&pool).await.unwrap();
            }
            if scenario==2{
                live::tick(&pool,&store,None).await.unwrap();
                let next:Uuid=sqlx::query_scalar("SELECT lease_token FROM dream_receipts WHERE subject_id=$1 AND status='running'")
                    .bind(message.to_string()).fetch_one(&pool).await.unwrap();
                assert_ne!(id,next);
                worker::execute(next,&store,&pool,None,&CancellationToken::new()).await.unwrap();
            }
            for _ in 0..2{live::tick(&pool,&store,None).await.unwrap();}
            let (selected,manual,applied,cost):(Option<Uuid>,bool,i32,f64)=sqlx::query_as(
                "SELECT m.topic_id,m.topic_overridden,d.result_count,d.cost FROM messenger_messages m
                 JOIN dream_receipts d ON d.subject_id=m.id::text WHERE m.id=$1")
                .bind(message).fetch_one(&pool).await.unwrap();
            assert_eq!(selected,[Some(topic),Some(replacement),Some(topic),Some(topic),None,None][scenario]);
            assert_eq!(manual,scenario==1);
            let round_topic:Option<Uuid>=sqlx::query_scalar("SELECT r.topic_id FROM conversation_rounds r
                JOIN conversation_round_messages l ON l.round_id=r.id WHERE l.message_id=$1")
                .bind(message).fetch_one(&pool).await.unwrap();
            assert_eq!(round_topic,selected.filter(|_|!manual));
            if matches!(scenario,0|3){
                let reply_topic:Option<Uuid>=sqlx::query_scalar("SELECT m.topic_id FROM conversation_round_messages x
                    JOIN conversation_round_messages o ON o.round_id=x.round_id AND o.role='output'
                    JOIN messenger_messages m ON m.id=o.message_id WHERE x.message_id=$1")
                    .bind(message).fetch_one(&pool).await.unwrap();
                assert_eq!(reply_topic,Some(topic));
            }
            assert_eq!(applied,i32::from(matches!(scenario,0|2|3)));
            assert_eq!(cost,[0.0002,0.0002,0.0004,0.0002,0.0002,0.][scenario]);
            if scenario==3 {
                classify_chat_work(&pool,&store,room,owner,agent,topic,replacement).await;
            }
            if let Some((attempt,original))=original{
                sqlx::query("UPDATE llm_inference_attempts SET result=$2 WHERE id=$1")
                    .bind(attempt).bind(original).execute(&pool).await.unwrap();
                let failed:bool=sqlx::query_scalar("SELECT status='error' AND lease_token IS NULL
                    FROM dream_receipts WHERE subject_id=$1")
                    .bind(message.to_string()).fetch_one(&pool).await.unwrap();
                assert!(failed);
            }
        }
        assert_eq!(sent.load(Ordering::SeqCst),8);
        server.abort();
    }).await;
}
