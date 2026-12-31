use super::*;
use crate::app::inference::decision::DecisionResult;

#[test]
fn dispatch_context_keeps_all_candidates_and_route_independent() {
    let choices = [DispatchChoice {
        route: Route::Exec,
        effort: Effort::Standard,
    }];
    let mut questions = decision::questions(&choices, false).unwrap();
    let base = serde_json::to_vec(&questions).unwrap().len();
    Hints::default().questions(&mut questions);
    assert_eq!(base, serde_json::to_vec(&questions).unwrap().len());
    let rows = KINDS
        .into_iter()
        .flat_map(|k| {
            (0..12).map(move |i| {
                (
                    k.to_string(),
                    format!("item-{i}"),
                    format!("Synthetic proposal {i}"),
                    "active".into(),
                    false,
                )
            })
        })
        .collect();
    let hints = rank(rows, "Continue synthetic proposal");
    hints.questions(&mut questions);
    assert!(valid(&questions));
    assert_eq!(questions["work"].criteria.len(), 13);
    assert!(questions["task"].criteria["11"].contains("Synthetic proposal 11"));
    assert_eq!(questions.len(), 8);
    let answers = questions
        .keys()
        .map(|k| {
            (
                k.clone(),
                match k.as_str() {
                    "dispatch" => "EXEC:standard",
                    "language" => "fr",
                    "organization" => "direct",
                    "work" => "11",
                    _ => "none",
                }
                .to_owned(),
            )
        })
        .collect();
    let output = json!(DecisionResult::from_text(
        "synthetic".into(),
        answers,
        "test".into()
    ));
    let route = decision::decode(output.clone(), &questions, &choices).unwrap();
    assert_eq!(route.choice, choices[0]);
    let links = hints.selected(Some(&questions), &output);
    assert_eq!(links.as_object().unwrap().len(), 1);
    assert_eq!(links["work"], json!(["item-11"]));
    assert!(!json!(questions).to_string().contains("item-0"));
    questions.insert("unexpected".into(), questions["work"].clone());
    assert!(!valid(&questions));
}

#[test]
fn exact_links_after_long_input_preserve_all_references() {
    let rows = (0..5)
        .map(|i| {
            (
                "task".into(),
                format!("task-{i}"),
                "Go".into(),
                "active".into(),
                false,
            )
        })
        .collect();
    let hints = rank(
        rows,
        &format!("{} Go task-2 task-3 task-4", "padding ".repeat(600)),
    );
    assert_eq!(
        hints.selected(None, &json!({})),
        json!({"task":["task-2", "task-3", "task-4"]})
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_dispatch_context_filters_disabled_and_revoked_sources()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let mut tx = pool.begin().await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut *tx)
            .await?,
        "rust_test"
    );
    let id = Uuid::new_v4();
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active)
        VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("{id}@example.invalid"))
    .fetch_one(&mut *tx)
    .await?;
    let agent:i32 = sqlx::query_scalar("WITH t AS (INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id)
        INSERT INTO agents(code,user_id,title_id,first_name,last_name) SELECT $1,$2,id,'Synthetic','Agent' FROM t RETURNING id")
        .bind(format!("context-{id}")).bind(user).fetch_one(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO work(id,label,ai,cost,agent_id,requester_user_id)
        VALUES ($1,'Current',false,0,$2,$3),(gen_random_uuid(),'Proposal',false,0,$2,$3)",
    )
    .bind(id)
    .bind(agent)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    let input = "Continue proposal";
    assert!(for_work(&mut tx, agent, user, id, input).await?.is_empty());
    sqlx::query("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='work'")
        .bind(agent).execute(&mut *tx).await?;
    let hints = for_work(&mut tx, agent, user, id, input).await?;
    assert_eq!(hints.0.len(), 1);
    assert!(hints.0[0].summary.contains("Proposal"));
    let mut questions = DecisionQuestions::new();
    hints.questions(&mut questions);
    let links = hints.selected(
        Some(&questions),
        &json!({"answers":{"work":{"choice":"0"}}}),
    );
    let mut prompt = String::new();
    append_live(&mut tx, agent, user, id, input, Some(&links), &mut prompt).await?;
    assert!(prompt.contains("Proposal"));
    sqlx::query("UPDATE connections SET active=false WHERE agent_id=$1")
        .bind(agent)
        .execute(&mut *tx)
        .await?;
    prompt.clear();
    append_live(&mut tx, agent, user, id, input, Some(&links), &mut prompt).await?;
    assert!(prompt.is_empty());
    sqlx::query("WITH role AS (INSERT INTO roles(code) VALUES($1) RETURNING id),
        rights AS (INSERT INTO role_privileges(role_id,privilege_id) SELECT role.id,p.id FROM role,privileges p WHERE p.code='PROJECT_ACCESS')
        INSERT INTO assignments(user_id,role_id,is_default) SELECT $2,id,true FROM role")
        .bind(format!("context-{id}")).bind(user).execute(&mut *tx).await?;
    immediate(&mut tx, Prepare::Work(id), agent, user, input, |_| true).await?;
    let room = Uuid::new_v4();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(agent_id,service_id,active)
        SELECT $1,id,true FROM services WHERE code='chat' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
        VALUES($1,$2,$1::uuid::text,'Synthetic','direct','text')",
    )
    .bind(room)
    .bind(connection)
    .execute(&mut *tx)
    .await?;
    sqlx::query("WITH m AS (INSERT INTO messenger_messages(id,messenger_room_id,connection_id,remote_message_id,
        direction,platform,requester_user_id,text,status) VALUES(gen_random_uuid(),$1,$2,$1::uuid::text,
        'inbound','internal',$3,'Continue proposal','admitted') RETURNING id),
        r AS (INSERT INTO conversation_rounds(id,room_id,requester_user_id,status)
        VALUES($4,$1,$3,'RUNNING') RETURNING id)
        INSERT INTO conversation_round_messages(round_id,message_id,role,sequence) SELECT r.id,m.id,'input',1 FROM r,m")
        .bind(room).bind(connection).bind(user).bind(id).execute(&mut *tx).await?;
    assert!(
        immediate(&mut tx, Prepare::Message(id), agent, user, input, |_| true)
            .await?
            .is_empty()
    );
    sqlx::query("UPDATE work SET messenger_connection_id=$1,message_group_id=$2,message_platform='internal'
        WHERE agent_id=$3 AND id<>$4").bind(connection).bind(room.to_string()).bind(agent).bind(id).execute(&mut *tx).await?;
    let chat = immediate(&mut tx, Prepare::Message(id), agent, user, input, |_| true).await?;
    assert_eq!(chat.0.len(), 1);
    assert!(chat.0[0].summary.contains("Proposal"));
    tx.rollback().await?;
    Ok(())
}
