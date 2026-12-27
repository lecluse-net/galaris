use sqlx::{PgPool, postgres::PgPoolOptions};

use super::*;
use crate::app::{
    agent::dialogue::lock_human_dialogue_for_role,
    chat::message_router::tests::new_user,
    messenger::{
        native_input::{self, TextInput},
        native_reply::{Reply, ReplySource, lock_text_room, publish_reply},
    },
};

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_push_observes_committed_messenger_reply_without_replay() {
    let pool = test_pool().await;
    let fixture = Fixture::new(&pool).await;
    let context = async {
        let mut input = pool.begin().await.unwrap();
        let target = native_input::lock_target(&mut input, fixture.room, fixture.viewer)
            .await
            .unwrap()
            .expect("the real Messenger account and human membership must be authorized");
        assert!(
            lock_human_dialogue_for_role(
                &mut input,
                target.agent_id,
                fixture.viewer,
                Some(fixture.role)
            )
            .await
            .unwrap()
        );
        let anchor = native_input::insert(
            &mut input,
            &target,
            &TextInput {
                client_id: Uuid::new_v4(),
                text: "Synthetic native question",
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
        input.commit().await.unwrap();
        assert!(
            fixture.deliveries(anchor).await.is_empty(),
            "the author's own message never pushes back to them"
        );

        let round = Uuid::new_v4();
        let reply = |anchor_id| Reply {
            room_id: fixture.room,
            agent_id: fixture.agent,
            anchor_id,
            text: "Synthetic native reply",
            source: ReplySource::Round {
                id: round,
                contact_id: None,
            },
        };
        let mut rejected = pool.begin().await.unwrap();
        assert!(
            publish_reply(&mut rejected, reply(Uuid::new_v4()))
                .await
                .is_err(),
            "a reply without a canonical inbound source cannot reach the outbox"
        );
        rejected.rollback().await.unwrap();

        let mut aborted = pool.begin().await.unwrap();
        assert!(lock_text_room(&mut aborted, fixture.room).await.unwrap());
        let discarded = publish_reply(&mut aborted, reply(anchor)).await.unwrap();
        assert!(fixture.deliveries(discarded).await.is_empty());
        let staged: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.chat_push_deliveries WHERE message_id=$1",
        )
        .bind(discarded)
        .fetch_one(&mut *aborted)
        .await
        .unwrap();
        assert_eq!(
            staged, 1,
            "the real publisher stages its durable push before commit"
        );
        aborted.rollback().await.unwrap();
        assert!(!message_exists(&pool, discarded).await);
        assert!(fixture.deliveries(discarded).await.is_empty());

        let mut accepted = pool.begin().await.unwrap();
        assert!(lock_text_room(&mut accepted, fixture.room).await.unwrap());
        let message = publish_reply(&mut accepted, reply(anchor)).await.unwrap();
        accepted.commit().await.unwrap();
        assert_ne!(message, discarded);
        assert!(message_exists(&pool, message).await);
        let queued = fixture.deliveries(message).await;
        assert_eq!(queued.len(), 1);

        let mut replay = pool.begin().await.unwrap();
        assert!(lock_text_room(&mut replay, fixture.room).await.unwrap());
        assert_eq!(
            publish_reply(&mut replay, reply(anchor)).await.unwrap(),
            message
        );
        replay.commit().await.unwrap();
        assert_eq!(fixture.deliveries(message).await, queued);
        // Leave the fixture terminal so the unrelated queue test has no work from this scenario.
        fixture.make_due(queued[0]).await;
        let claim = fixture.take(queued[0]).await;
        let mut dispatch = pool.begin().await.unwrap();
        let eligible = prepare(&mut dispatch, &claim).await.unwrap().unwrap();
        assert_eq!(
            (eligible.user_id, eligible.room_id, eligible.message_id),
            (fixture.viewer, fixture.room, message)
        );
        assert!(
            finish(&mut dispatch, &claim, Outcome::Cancelled)
                .await
                .unwrap()
        );
        dispatch.commit().await.unwrap();
    };
    native_events::with_test_observer(enqueue_native_message, context).await;
}

pub(in crate::app::chat) async fn test_pool() -> PgPool {
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    pool
}

async fn message_exists(pool: &PgPool, message: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.messenger_messages WHERE id=$1)")
        .bind(message)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_push_queue_fences_commits_authority_and_attempts() {
    let pool = test_pool().await;
    let fixture = Fixture::new(&pool).await;

    let mut producer = pool.begin().await.unwrap();
    let aborted = fixture.append(&mut producer, fixture.sender, true).await;
    assert_eq!(
        enqueue(&mut producer, fixture.room, aborted).await.unwrap(),
        1
    );
    assert!(
        fixture.deliveries(aborted).await.is_empty(),
        "the queue must not be visible before commit"
    );
    producer.rollback().await.unwrap();
    assert!(fixture.deliveries(aborted).await.is_empty());

    let mut producer = pool.begin().await.unwrap();
    let history = fixture.append(&mut producer, fixture.sender, false).await;
    assert_eq!(
        enqueue(&mut producer, fixture.room, history).await.unwrap(),
        0
    );
    let authored = fixture.append(&mut producer, fixture.member, true).await;
    assert_eq!(
        enqueue(&mut producer, fixture.room, authored)
            .await
            .unwrap(),
        0
    );
    let live = fixture.append(&mut producer, fixture.sender, true).await;
    assert_eq!(enqueue(&mut producer, fixture.room, live).await.unwrap(), 1);
    assert_eq!(enqueue(&mut producer, fixture.room, live).await.unwrap(), 0);
    producer.commit().await.unwrap();
    let delivery = fixture.deliveries(live).await[0];
    let grace: bool = sqlx::query_scalar(
        "SELECT available_at>created_at FROM public.chat_push_deliveries WHERE id=$1",
    )
    .bind(delivery)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(grace);
    sqlx::query("UPDATE public.chat_push_deliveries SET available_at=statement_timestamp()+interval '1 hour' WHERE id=$1")
        .bind(delivery).execute(&pool).await.unwrap();

    assert!(next_delay(&pool).await.unwrap().is_some_and(|delay| !delay.is_zero()));
    let mut waiting = pool.begin().await.unwrap();
    assert!(
        claim(&mut waiting).await.unwrap().is_empty(),
        "the configured grace period must elapse"
    );
    waiting.commit().await.unwrap();
    fixture.make_due(delivery).await;
    assert_eq!(next_delay(&pool).await.unwrap(), Some(std::time::Duration::ZERO));
    let mut replica1 = pool.begin().await.unwrap();
    let first = claim(&mut replica1)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.id == delivery)
        .unwrap();
    assert_eq!(first.attempts, 1);
    let mut replica2 = pool.begin().await.unwrap();
    assert!(
        claim(&mut replica2).await.unwrap().is_empty(),
        "an open attempt must not be claimed concurrently"
    );
    replica2.commit().await.unwrap();
    replica1.commit().await.unwrap();

    let mut dispatch = pool.begin().await.unwrap();
    let ready = prepare(&mut dispatch, &first).await.unwrap().unwrap();
    assert_eq!(
        (ready.user_id, ready.room_id, ready.message_id),
        (fixture.viewer, fixture.room, live)
    );
    assert!(
        !ready.show_preview,
        "the carrier may use only the room and author when previews are off"
    );
    assert!(
        finish(&mut dispatch, &first, Outcome::Retryable)
            .await
            .unwrap()
    );
    dispatch.commit().await.unwrap();
    assert_eq!(
        fixture.state(delivery).await,
        ("pending".to_owned(), 1, None)
    );

    fixture.make_due(delivery).await;
    let second = fixture.take(delivery).await;
    // Let the replica's lease expire without a terminal receipt.
    sqlx::query("UPDATE public.chat_push_deliveries SET locked_at=statement_timestamp()-interval '6 minutes' WHERE id=$1")
        .bind(delivery).execute(&pool).await.unwrap();
    let third = fixture.take(delivery).await;
    assert_eq!(third.attempts, 3);
    let mut stale = pool.begin().await.unwrap();
    assert!(prepare(&mut stale, &second).await.unwrap().is_none());
    assert!(!finish(&mut stale, &second, Outcome::Gone).await.unwrap());
    stale.commit().await.unwrap();

    fixture.grant("AGENT_MANAGE_ALL", false).await;
    fixture.cancel_denied(&third).await;
    assert_eq!(
        fixture.state(delivery).await,
        ("cancelled".to_owned(), 3, None)
    );
    fixture.grant("AGENT_MANAGE_ALL", true).await;
    let mut terminal = pool.begin().await.unwrap();
    assert_eq!(enqueue(&mut terminal, fixture.room, live).await.unwrap(), 0);
    assert!(!finish(&mut terminal, &third, Outcome::Sent).await.unwrap());
    assert!(claim(&mut terminal).await.unwrap().is_empty());
    terminal.commit().await.unwrap();

    let expired = fixture.next().await;
    sqlx::query("UPDATE public.chat_push_subscriptions SET expiration_time=statement_timestamp() WHERE id=$1")
        .bind(fixture.device).execute(&pool).await.unwrap();
    fixture.cancel_denied(&expired).await;
    sqlx::query("UPDATE public.chat_push_subscriptions SET expiration_time=NULL WHERE id=$1")
        .bind(fixture.device)
        .execute(&pool)
        .await
        .unwrap();

    let read = fixture.next().await;
    sqlx::query("UPDATE public.messenger_room_users m SET read_through_position=msg.journal_position
         FROM public.chat_push_deliveries d JOIN public.messenger_messages msg ON msg.id=d.message_id
         WHERE d.id=$1 AND m.room_id=d.room_id AND m.user_id=$2")
        .bind(read.id).bind(fixture.member).execute(&pool).await.unwrap();
    fixture.cancel_denied(&read).await;

    let no_access = fixture.next().await;
    fixture.grant("CHAT_ACCESS", false).await;
    fixture.cancel_denied(&no_access).await;
    fixture.grant("CHAT_ACCESS", true).await;

    let moved = fixture.next().await;
    sqlx::query("UPDATE public.chat_push_subscriptions SET user_id=$2 WHERE id=$1")
        .bind(fixture.device)
        .bind(fixture.manager)
        .execute(&pool)
        .await
        .unwrap();
    fixture.cancel_denied(&moved).await;
    let still_enabled: bool =
        sqlx::query_scalar("SELECT enabled FROM public.chat_push_subscriptions WHERE id=$1")
            .bind(fixture.device)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        still_enabled,
        "discarding the old user's delivery cannot mutate the new user's device"
    );
    sqlx::query("UPDATE public.chat_push_subscriptions SET user_id=$2 WHERE id=$1")
        .bind(fixture.device)
        .bind(fixture.viewer)
        .execute(&pool)
        .await
        .unwrap();

    let sent = fixture.next().await;
    sqlx::query("UPDATE chat_push_deliveries SET attempts=8,locked_at=now()-interval '6 minutes' WHERE id=$1")
        .bind(sent.id).execute(&pool).await.unwrap();
    let sent = fixture.take(sent.id).await;
    assert_eq!(sent.attempts, 9);
    let mut dispatch = pool.begin().await.unwrap();
    assert!(prepare(&mut dispatch, &sent).await.unwrap().is_some());
    assert!(finish(&mut dispatch, &sent, Outcome::Sent).await.unwrap());
    dispatch.commit().await.unwrap();
    let receipt = fixture.state(sent.id).await;
    assert_eq!(receipt.0, "sent");
    assert!(receipt.2.is_some());
    let mut duplicate = pool.begin().await.unwrap();
    assert!(
        !finish(&mut duplicate, &sent, Outcome::Rejected)
            .await
            .unwrap()
    );
    assert!(claim(&mut duplicate).await.unwrap().is_empty());
    duplicate.commit().await.unwrap();
    assert_eq!(fixture.state(sent.id).await, receipt);
}

pub(in crate::app::chat) struct Fixture<'a> {
    pool: &'a PgPool,
    pub viewer: i32,
    manager: i32,
    agent: i32,
    pub role: i32,
    pub room: Uuid,
    connection: i32,
    service: i32,
    pub sender: Uuid,
    member: Uuid,
    pub device: Uuid,
}

impl<'a> Fixture<'a> {
    pub(in crate::app::chat) async fn new(pool: &'a PgPool) -> Self {
        let master = std::env::var("ENCRYPTION_MASTER_KEY")
            .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
        let encryption =
            crate::core::params::crypto::Encryption::from_master_key(Some(&master), false).unwrap();
        assert!(
            super::super::push_service::identity(pool, &encryption)
                .await
                .is_some()
        );
        let stamp = Uuid::new_v4().simple().to_string()[..12].to_owned();
        let (viewer, _) = new_user(pool, &format!("queue-viewer-{stamp}")).await;
        let (manager, _) = new_user(pool, &format!("queue-manager-{stamp}")).await;
        let service = sqlx::query_scalar("SELECT id FROM public.services WHERE code='chat'")
            .fetch_one(pool)
            .await
            .unwrap();
        let title: i32 = sqlx::query_scalar(
            "INSERT INTO public.titles(label,gender) VALUES($1,'N') RETURNING id",
        )
        .bind(format!("Queue fixture {stamp}"))
        .fetch_one(pool)
        .await
        .unwrap();
        let agent: i32 = sqlx::query_scalar(
            "INSERT INTO public.agents(user_id,title_id,first_name,last_name,code)
             VALUES($1,$2,'Synthetic','Push agent',$3) RETURNING id",
        )
        .bind(manager)
        .bind(title)
        .bind(format!("push-agent-{stamp}"))
        .fetch_one(pool)
        .await
        .unwrap();
        let connection = sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active,singleton_key)
             VALUES($1,$2,true,0) ON CONFLICT(agent_id,service_id,singleton_key) DO UPDATE SET active=true RETURNING id")
            .bind(agent).bind(service).fetch_one(pool).await.unwrap();
        let role = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
            .bind(format!("queue-role-{stamp}"))
            .fetch_one(pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)",
        )
        .bind(viewer)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
        let (room, sender, member, device) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        sqlx::query("INSERT INTO public.messenger_rooms (id,connection_id,external_id,label,kind,conversation_type)
             VALUES($1,$2,$3,'Synthetic Push room','direct','text')")
            .bind(room).bind(connection).bind(format!("queue-room-{stamp}")).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO public.messenger_users (id,service_id,external_id,agent_id,galaris_user_id,is_ai)
             VALUES($1,$3,$4,$6,NULL,true),($2,$3,$5,NULL,$7,false)")
            .bind(sender).bind(member).bind(service).bind(format!("agent:{agent}")).bind(format!("user:{viewer}"))
            .bind(agent).bind(viewer).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO public.messenger_room_users (room_id,user_id,role,show_last_message) VALUES($1,$2,'owner',false),($1,$3,'member',true)")
            .bind(room).bind(member).bind(sender).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO public.chat_push_subscriptions (id,user_id,endpoint_hash,endpoint_encrypted,p256dh_encrypted,auth_encrypted)
             VALUES($1,$2,$3,'synthetic sealed endpoint','synthetic sealed key','synthetic sealed auth')")
            .bind(device).bind(viewer).bind(format!("fixture-{stamp}")).execute(pool).await.unwrap();
        let result = Self {
            pool,
            viewer,
            manager,
            agent,
            role,
            room,
            connection,
            service,
            sender,
            member,
            device,
        };
        result.grant("CHAT_ACCESS", true).await;
        result.grant("AGENT_MANAGE_ALL", true).await;
        result
    }

    pub(in crate::app::chat) async fn grant(&self, code: &str, granted: bool) {
        let command = if granted {
            "INSERT INTO public.role_privileges (role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code=$2"
        } else {
            "DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id=(SELECT id FROM public.privileges WHERE code=$2)"
        };
        assert_eq!(
            sqlx::query(command)
                .bind(self.role)
                .bind(code)
                .execute(self.pool)
                .await
                .unwrap()
                .rows_affected(),
            1
        );
    }

    pub(in crate::app::chat) async fn append(
        &self,
        db: &mut Tx<'_>,
        sender: Uuid,
        unread: bool,
    ) -> Uuid {
        let message = Uuid::new_v4();
        sqlx::query("INSERT INTO public.messenger_messages (id,connection_id,service_id,platform,remote_message_id,
             direction,messenger_room_id,sender_messenger_user_id,counts_as_unread,text,status)
             VALUES($1,$2,$3,'internal',$7,'outbound',$4,$5,$6,'Synthetic confidential text','accepted')")
            .bind(message).bind(self.connection).bind(self.service).bind(self.room).bind(sender).bind(unread)
            .bind(message.to_string()).execute(&mut **db).await.unwrap();
        message
    }

    async fn deliveries(&self, message: Uuid) -> Vec<Uuid> {
        sqlx::query_scalar("SELECT id FROM public.chat_push_deliveries WHERE message_id=$1")
            .bind(message)
            .fetch_all(self.pool)
            .await
            .unwrap()
    }

    pub(in crate::app::chat) async fn make_due(&self, id: Uuid) {
        sqlx::query("UPDATE public.chat_push_deliveries SET available_at=statement_timestamp() WHERE id=$1 AND status='pending'")
            .bind(id).execute(self.pool).await.unwrap();
    }

    pub(in crate::app::chat) async fn take(&self, id: Uuid) -> Claim {
        let mut db = self.pool.begin().await.unwrap();
        let outcome = claim(&mut db)
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.id == id)
            .unwrap();
        db.commit().await.unwrap();
        outcome
    }

    pub(in crate::app::chat) async fn next(&self) -> Claim {
        let mut producer = self.pool.begin().await.unwrap();
        let message = self.append(&mut producer, self.sender, true).await;
        assert_eq!(enqueue(&mut producer, self.room, message).await.unwrap(), 1);
        producer.commit().await.unwrap();
        let id = self.deliveries(message).await[0];
        self.make_due(id).await;
        self.take(id).await
    }

    async fn cancel_denied(&self, claim: &Claim) {
        let mut dispatch = self.pool.begin().await.unwrap();
        assert!(prepare(&mut dispatch, claim).await.unwrap().is_none());
        assert!(
            finish(&mut dispatch, claim, Outcome::Cancelled)
                .await
                .unwrap()
        );
        dispatch.commit().await.unwrap();
        assert_eq!(self.state(claim.id).await.0, "cancelled");
    }

    pub(in crate::app::chat) async fn state(
        &self,
        id: Uuid,
    ) -> (String, i32, Option<DateTime<Utc>>) {
        sqlx::query_as(
            "SELECT status,attempts,delivered_at FROM public.chat_push_deliveries WHERE id=$1",
        )
        .bind(id)
        .fetch_one(self.pool)
        .await
        .unwrap()
    }
}
