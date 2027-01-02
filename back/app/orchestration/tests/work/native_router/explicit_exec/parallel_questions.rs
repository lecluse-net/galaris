//! Two independent runs share one authenticated participant and one private
//! room. Each test owns a disposable database and restarts the real workers.
use super::*;
use crate::app::messenger::{
    interaction_answer,
    native_input::{self, PendingInteraction},
    questions::{self, ApprovalNotice, Routing, classify},
};
use crate::core::user::Actor;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Case {
    Implicit,
    Clicks,
    Attachment,
    Cancel,
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and local HTTP"]
async fn postgres_ask_question_routes_overlapping_choices_after_restart() {
    Box::pin(explicit_journey(Journey::ParallelQuestions(Case::Implicit))).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and local HTTP"]
async fn postgres_ask_question_racing_clicks_invalidate_a_stale_decision() {
    Box::pin(explicit_journey(Journey::ParallelQuestions(Case::Clicks))).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and local HTTP"]
async fn postgres_ask_question_separates_approval_attachment_and_open_text_in_one_room() {
    Box::pin(explicit_journey(Journey::ParallelQuestions(
        Case::Attachment,
    )))
    .await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and local HTTP"]
async fn postgres_ask_question_cancel_one_work_rejects_late_answers() {
    Box::pin(explicit_journey(Journey::ParallelQuestions(Case::Cancel))).await;
}

#[derive(sqlx::FromRow)]
struct Prompt {
    work: Uuid,
    room: Uuid,
    id: Uuid,
    message: Uuid,
    reference: String,
}

impl Prompt {
    async fn wait(pool: &PgPool, work: Uuid) -> Self {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let (status,error):(String,Option<String>)=sqlx::query_as(
                    "SELECT status::text,last_error FROM work WHERE id=$1")
                    .bind(work).fetch_one(pool).await.unwrap();
                assert_ne!(status,"ERROR","{error:?}");
                if let Some(prompt)=sqlx::query_as(
                    "SELECT w.id AS work,i.room_id::uuid AS room,i.id,i.prompt_message_id::uuid AS message,i.reference
                     FROM work w JOIN messenger_interactions i ON i.metadata->'work_id'=to_jsonb(w.id)
                     WHERE w.id=$1 AND w.data->'parked_question'=to_jsonb(i.id) AND w.lease_token IS NULL
                       AND i.kind='question' AND i.status='PENDING'")
                    .bind(work).fetch_optional(pool).await.unwrap(){return prompt}
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.expect("Work released its lease with one pending question")
    }

    async fn pending(&self, pool: &PgPool) {
        let waiting:bool=sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM work w JOIN work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
             JOIN messenger_interactions i ON i.id=$2 AND i.status='PENDING'
             WHERE w.id=$1 AND w.lease_token IS NULL AND w.data->'parked_question'=to_jsonb(i.id)
               AND a.data->'pending_question'=to_jsonb(i.id) AND NOT a.data ? 'question_answer')")
            .bind(self.work).bind(self.id).fetch_one(pool).await.unwrap();
        assert!(waiting, "Sibling question unexpectedly changed");
    }

    async fn answer(&self, pool: &PgPool) -> Value {
        process_wait::finished(pool, self.work).await;
        let results:Vec<(Uuid,Value)>=sqlx::query_as(
            "SELECT id,resolution->'answer' FROM messenger_interactions
             WHERE kind='question' AND metadata->'work_id'=to_jsonb($1::uuid) AND status='RESOLVED'")
            .bind(self.work).fetch_all(pool).await.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].0, self.id);
        results.into_iter().next().unwrap().1
    }

    async fn check_stale(&self, pool: &PgPool, actor: &Actor, decision: Routing, text: &str) {
        let mut tx = pool.begin().await.unwrap();
        let target = native_input::lock_target(&mut tx, self.room, actor.user.id)
            .await
            .unwrap()
            .unwrap();
        let stale = Box::pin(decision.resolve(&mut tx, &target, None, text, false, &[]))
            .await
            .unwrap();
        assert!(matches!(stale, Some(PendingInteraction::Unresolved)));
        tx.rollback().await.unwrap();
    }

    async fn click(&self, state: &AppState, actor: &Actor, option: &str) -> bool {
        let mut tx = state.pool.begin().await.unwrap();
        let target = native_input::lock_target(&mut tx, self.room, actor.user.id)
            .await
            .unwrap()
            .unwrap();
        let result = Box::pin(interaction_answer::capture(
            &mut tx,
            state.encryption.as_deref(),
            actor,
            &target,
            self.id,
            option,
            None,
        ))
        .await;
        match result {
            Ok(None) => {
                tx.commit().await.unwrap();
                true
            }
            Ok(Some(_)) => panic!("A question cannot trigger a mail operation"),
            Err(error) => {
                assert!(matches!(
                    error.status(),
                    StatusCode::CONFLICT | StatusCode::NOT_FOUND
                ));
                tx.rollback().await.unwrap();
                false
            }
        }
    }
}

pub(super) async fn exercise<T>(
    case: Case,
    state: &AppState,
    actor: &Actor,
    client: &reqwest::Client,
    base: &str,
    agent: i32,
    token: &str,
    other_token: &str,
    restart: impl std::future::Future<Output = T>,
) -> T {
    let pool = &state.pool;
    let (a, b) = if case == Case::Attachment {
        ("Ask for the city", "Ask for a document")
    } else {
        ("Ask for the background", "Ask for the cover")
    };
    let first = Prompt::wait(
        pool,
        process_wait::start(pool, client, base, agent, token, a).await,
    )
    .await;
    let second = Prompt::wait(
        pool,
        process_wait::start(pool, client, base, agent, token, b).await,
    )
    .await;
    assert_eq!(first.room, second.room);
    assert_ne!(first.id, second.id);
    assert_ne!(first.message, second.message);
    // Deliver a button-only approval through the same event as service notices.
    // The linked operation and actual consent are covered by the authorization suite.
    let approval = if case == Case::Attachment {
        let mut tx = pool.begin().await.unwrap();
        let notice = ApprovalNotice {
            agent,
            user: actor.user.id,
            id: Uuid::new_v4(),
            work: None,
            room: Some(first.room),
            language: "fr".into(),
            capability: "Read a document".into(),
            preview: "Synthetic attachment".into(),
            scope: "Once",
            can_remember: false,
        };
        let id = questions::publish(&mut tx, questions::Prompt::Authorization(notice))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        Some(id)
    } else {
        None
    };
    let restarted = restart.await;
    first.pending(pool).await;
    second.pending(pool).await;
    let room = first.room;
    let url = format!(
        "{}/api/chat/rooms/{room}",
        base.trim_end_matches("/api/work")
    );
    let post = |body: Value| {
        client
            .post(format!("{url}/messages"))
            .bearer_auth(token)
            .json(&body)
    };
    match case {
        Case::Implicit => {
            for text in ["blue", "1", "What time is it?"] {
                let result = Box::pin(classify(
                    state,
                    actor,
                    room,
                    Uuid::new_v4(),
                    None,
                    text,
                    false,
                ))
                .await
                .unwrap();
                assert!(
                    matches!(result, Routing::Independent),
                    "Ambiguous or unrelated message: {text}"
                );
            }
            let foreign=client.post(format!("{url}/messages")).bearer_auth(other_token)
                .json(&json!({"client_message_id":Uuid::new_v4(),"reply_to_message_id":second.message,"text":"red"}))
                .send().await.unwrap();
            assert!(
                matches!(
                    foreign.status(),
                    StatusCode::NOT_FOUND | StatusCode::FORBIDDEN
                ),
                "{}",
                foreign.status()
            );
            first.pending(pool).await;
            second.pending(pool).await;
            // Both questions have identical options. Only the subject disambiguates this message.
            let text = "For the cover I want the color of the ocean";
            let body = json!({"client_message_id":Uuid::new_v4(),"text":text});
            for _ in 0..2 {
                response(post(body.clone()), StatusCode::CREATED).await;
            }
            let answer = second.answer(pool).await;
            assert_eq!(answer["text"], text);
            assert_eq!(answer["option_id"], "1");
        }
        Case::Clicks => {
            let text = "Make the cover the color of the ocean";
            let old = Box::pin(classify(
                state,
                actor,
                room,
                Uuid::new_v4(),
                None,
                text,
                false,
            ))
            .await
            .unwrap();
            assert!(matches!(&old,Routing::Selected(_,Some(id)) if id=="1"));
            let (blue, red) = tokio::join!(
                Box::pin(second.click(state, actor, "1")),
                Box::pin(second.click(state, actor, "2"))
            );
            assert_ne!(blue, red, "Only one conflicting click can win");
            second.check_stale(pool, actor, old, text).await;
            let answer = second.answer(pool).await;
            assert_eq!(answer["option_id"], if blue { "1" } else { "2" });
            assert_eq!(answer["text"], if blue { "blue" } else { "red" });
        }
        Case::Attachment => {
            use reqwest::multipart::{Form, Part};
            let text_only = Box::pin(classify(
                state,
                actor,
                room,
                Uuid::new_v4(),
                Some(second.message),
                "Lisbon",
                false,
            ))
            .await
            .unwrap();
            assert!(matches!(text_only, Routing::Independent));
            let form = Form::new()
                .text("client_message_id", Uuid::new_v4().to_string())
                .part(
                    "files",
                    Part::bytes(b"synthetic content".to_vec()).file_name("example.txt"),
                );
            response(
                client
                    .post(format!("{url}/attachments"))
                    .bearer_auth(token)
                    .multipart(form),
                StatusCode::CREATED,
            )
            .await;
            let file = second.answer(pool).await;
            assert_eq!(file["attachments"].as_array().unwrap().len(), 1);
            assert!(
                file["attachments"][0]
                    .as_str()
                    .unwrap()
                    .starts_with("chat://")
            );
            first.pending(pool).await;
            let text = format!("#{}: Lisbon", first.reference);
            response(
                post(json!({"client_message_id":Uuid::new_v4(),"text":text})),
                StatusCode::CREATED,
            )
            .await;
            let answer = first.answer(pool).await;
            assert!(answer["text"].as_str().unwrap().contains("Lisbon"));
            assert_eq!(answer["attachments"], json!([]));
            let untouched: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM messenger_interactions
                 WHERE id=$1 AND room_id=$2 AND kind='tool_action_authorization'
                   AND status='PENDING' AND NOT free_text AND prompt_message_id IS NOT NULL)",
            )
            .bind(approval.unwrap())
            .bind(room.to_string())
            .fetch_one(pool)
            .await
            .unwrap();
            assert!(untouched, "Neither the file nor the city is consent");
            return restarted;
        }
        Case::Cancel => {
            let text = "Make the cover the color of the ocean";
            let delayed = Box::pin(classify(
                state,
                actor,
                room,
                Uuid::new_v4(),
                None,
                text,
                false,
            ))
            .await
            .unwrap();
            assert!(matches!(&delayed, Routing::Selected(_, Some(id)) if id == "1"));
            let revision: i32 = sqlx::query_scalar("SELECT revision FROM work WHERE id=$1")
                .bind(second.work)
                .fetch_one(pool)
                .await
                .unwrap();
            let stopped = response(
                client
                    .post(format!("{base}/{}/cancel", second.work))
                    .bearer_auth(token)
                    .json(&json!({"expected_revision":revision})),
                StatusCode::OK,
            )
            .await;
            assert_eq!(stopped["status"], "ERROR");
            second.check_stale(pool, actor, delayed, text).await;
            assert!(!Box::pin(second.click(state, actor, "1")).await);
            let closed:bool=sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM messenger_interactions i JOIN work_attempts a ON i.metadata->'attempt_id'=to_jsonb(a.id)
                 JOIN llm_inferences l ON a.data#>'{native_text,inference_id}'=to_jsonb(l.id)
                 WHERE i.id=$1 AND i.status='CANCELLED' AND a.status='CANCELLED'
                   AND NOT a.data ? 'question_answer' AND l.status='stopped')")
                .bind(second.id).fetch_one(pool).await.unwrap();
            assert!(
                closed,
                "Cancellation must close the question, attempt and inference"
            );
        }
    }
    first.pending(pool).await;
    response(post(json!({"client_message_id":Uuid::new_v4(),"reply_to_message_id":first.message,"text":"red"})),StatusCode::CREATED).await;
    let answer = first.answer(pool).await;
    assert_eq!(answer["option_id"], "2");
    assert_eq!(answer["text"], "red");
    restarted
}
