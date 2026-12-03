//! Link the private contact projections already established by Messenger replay.

use galaris_database::{Postgres, Settings, Transaction, query};
use galaris_dbadmin::native_action::sql_diagnostic;

pub(super) struct LinkCounts {
    pub rounds: u64,
    pub replies: u64,
    pub tasks: u64,
}

/// A subphase of `app.messenger.contact_memory`, not a catalogue entry.
pub(super) async fn apply(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<LinkCounts, String> {
    let mut counts = [0; 3];
    for (count, (stage, statement)) in counts.iter_mut().zip([
        ("link Messenger contacts to their conversation rounds", LINK_ROUNDS),
        ("link Messenger contacts to their conversation replies", LINK_REPLIES),
        ("link Messenger contacts to their conversation tasks", LINK_TASKS),
    ]) {
        *count = query(statement).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, stage, &error))?.rows_affected();
    }
    let [rounds, replies, tasks] = counts;
    Ok(LinkCounts { rounds, replies, tasks })
}

// First select the newest non-deleted inbound evidence, as in historical
// replay. Validate its identity after selection so an ineligible latest
// contact cannot cause a different older contact to be chosen instead.
const LINK_ROUNDS: &str = "
WITH eligible AS (
    SELECT round.id, contact.id AS contact_id, room.id AS room_id
    FROM public.conversation_rounds round
    JOIN public.messenger_rooms room ON room.id = round.room_id AND room.deleted_at IS NULL
    JOIN public.connections route ON route.id = room.connection_id
    JOIN public.agents owner ON owner.id = route.agent_id AND owner.deleted_at IS NULL
    JOIN LATERAL (
        SELECT message.id FROM public.conversation_round_messages member
        JOIN public.messenger_messages message ON message.id = member.message_id
        WHERE member.round_id = round.id AND member.role = 'input'
          AND message.deleted_at IS NULL AND message.contact_memory_item_id IS NOT NULL
        ORDER BY message.created_at DESC, message.id DESC LIMIT 1
    ) newest ON true
    JOIN public.messenger_messages input ON input.id = newest.id
    JOIN public.memory_items contact ON contact.id = input.contact_memory_item_id
       AND contact.owner_agent_id = owner.id AND contact.owner_user_id IS NULL
       AND contact.deleted_at IS NULL AND contact.node_kind = 'memory' AND contact.source_managed
       AND contact.managed_source_kind = 'messenger_contact'
    WHERE round.contact_memory_item_id IS NULL AND input.direction = 'inbound'
      AND input.connection_id = route.id
      AND (input.service_id IS NULL OR input.service_id = route.service_id)
      AND (input.messenger_room_id IS NULL OR input.messenger_room_id = room.id)
      AND NOT EXISTS (
          SELECT 1 FROM public.messenger_users sender
          WHERE (sender.id IN (input.messenger_user_id, input.sender_messenger_user_id)
                 OR (sender.service_id = route.service_id AND sender.external_id = input.user_id))
            AND (sender.deleted_at IS NOT NULL OR sender.is_ai
                 OR sender.service_id <> route.service_id)
      )
    FOR SHARE OF room, route, owner, input, contact
)
UPDATE public.conversation_rounds target SET contact_memory_item_id = eligible.contact_id
FROM eligible WHERE target.id = eligible.id AND target.room_id = eligible.room_id
  AND target.contact_memory_item_id IS NULL";

// A reply usually has one producing round. If damaged membership offers
// competing contacts, never turn an arbitrary first row into a persisted link.
const LINK_REPLIES: &str = "
WITH eligible AS (
    SELECT reply.id, contact.id AS contact_id, route.id AS connection_id, route.service_id, room.id AS room_id
    FROM public.conversation_round_messages member
    JOIN public.messenger_messages reply ON reply.id = member.message_id
    JOIN public.conversation_rounds round ON round.id = member.round_id
    JOIN public.messenger_rooms room ON room.id = round.room_id AND room.deleted_at IS NULL
    JOIN public.connections route ON route.id = room.connection_id
    JOIN public.agents owner ON owner.id = route.agent_id AND owner.deleted_at IS NULL
    JOIN public.memory_items contact ON contact.id = round.contact_memory_item_id
       AND contact.owner_agent_id = owner.id AND contact.owner_user_id IS NULL
       AND contact.deleted_at IS NULL AND contact.node_kind = 'memory' AND contact.source_managed
       AND contact.managed_source_kind = 'messenger_contact'
    WHERE member.role = 'output' AND reply.direction = 'outbound'
      AND reply.contact_memory_item_id IS NULL AND reply.deleted_at IS NULL
      AND reply.connection_id = route.id
      AND (reply.service_id IS NULL OR reply.service_id = route.service_id)
      AND (reply.messenger_room_id IS NULL OR reply.messenger_room_id = room.id)
      AND NOT EXISTS (
          SELECT 1 FROM public.conversation_round_messages other
          JOIN public.conversation_rounds other_round ON other_round.id = other.round_id
          WHERE other.message_id = reply.id AND other.role = 'output'
            AND other_round.contact_memory_item_id IS NOT NULL
            AND (other_round.contact_memory_item_id <> contact.id OR other_round.room_id <> round.room_id)
      )
    FOR SHARE OF round, room, route, owner, contact
)
UPDATE public.messenger_messages target SET contact_memory_item_id = eligible.contact_id, updated_at = pg_catalog.now()
FROM eligible WHERE target.id = eligible.id AND target.contact_memory_item_id IS NULL AND target.deleted_at IS NULL
  AND target.direction = 'outbound' AND target.connection_id = eligible.connection_id
  AND (target.service_id IS NULL OR target.service_id = eligible.service_id)
  AND (target.messenger_room_id IS NULL OR target.messenger_room_id = eligible.room_id)";

// The task link has a unique task_id. Even when live producers delegate a
// task, this maintenance pass never sends its original agent's private Memory
// to the new agent and does not infer a recipient for unassigned tasks.
const LINK_TASKS: &str = "
WITH eligible AS (
    SELECT task.id, contact.id AS contact_id, owner.id AS agent_id, route.id AS connection_id
    FROM public.conversation_task_links link
    JOIN public.tasks task ON task.id = link.task_id
    JOIN public.conversation_rounds round ON round.id = link.round_id
    JOIN public.messenger_rooms room ON room.id = round.room_id AND room.deleted_at IS NULL
    JOIN public.connections route ON route.id = room.connection_id AND task.agent_id = route.agent_id
    JOIN public.agents owner ON owner.id = route.agent_id AND owner.deleted_at IS NULL
    JOIN public.memory_items contact ON contact.id = round.contact_memory_item_id
       AND contact.owner_agent_id = owner.id AND contact.owner_user_id IS NULL
       AND contact.deleted_at IS NULL AND contact.node_kind = 'memory' AND contact.source_managed
       AND contact.managed_source_kind = 'messenger_contact'
    WHERE task.deleted_at IS NULL AND task.contact_memory_item_id IS NULL
      AND (task.messenger_connection_id IS NULL OR task.messenger_connection_id = route.id)
    FOR SHARE OF round, room, route, owner, contact
)
UPDATE public.tasks target SET contact_memory_item_id = eligible.contact_id, updated_at = pg_catalog.now()
FROM eligible WHERE target.id = eligible.id AND target.contact_memory_item_id IS NULL AND target.deleted_at IS NULL
  AND target.agent_id = eligible.agent_id
  AND (target.messenger_connection_id IS NULL OR target.messenger_connection_id = eligible.connection_id)";

#[tokio::test]
#[ignore = "requires GALARIS_CONTACT_QUALIFICATION_DB and a synthetic galaris_contact_qualification PostgreSQL database"]
async fn postgres_contact_linkage_privacy_replay_and_late_failure() {
    use galaris_database::{Acquire, Connection, query_scalar};
    use serde_json::Value;

    let raw = std::env::var("GALARIS_CONTACT_QUALIFICATION_DB").expect("provide the disposable contact database settings");
    let config: Value = serde_json::from_str(&raw).expect("invalid contact qualification settings");
    assert_eq!(config.get("database").and_then(Value::as_str), Some("galaris_contact_qualification"));
    let database: Settings = serde_json::from_value(config).expect("invalid contact qualification settings");
    let mut connection = database.connect_for_write("galaris-messenger-contact-link-test").await.unwrap();
    let mut tx = Connection::begin(&mut connection).await.unwrap();
    // The entire fixture and repair will roll back. The two agents do not share
    // a contact roster, even when a historical journal pointer is damaged.
    let owner: i32 = query_scalar("WITH person AS (
            INSERT INTO public.users (email,hashed_password,is_active)
              VALUES ('messenger-rust-probe@example.test','synthetic',true) RETURNING id
        ), title AS (INSERT INTO public.titles (label,gender) VALUES ('Messenger fixture','X') RETURNING id)
        INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
          SELECT person.id,title.id,'A','Messenger','messenger-rust-owner' FROM person,title RETURNING id")
        .fetch_one(&mut *tx).await.unwrap();
    let peer: i32 = query_scalar("INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
        SELECT user_id,title_id,'B','Messenger','messenger-rust-peer' FROM public.agents WHERE id=$1 RETURNING id")
        .bind(owner).fetch_one(&mut *tx).await.unwrap();
    let route: i32 = query_scalar("WITH service AS (
          INSERT INTO public.services (code,label,description,connection_schema,messenger_config) VALUES
            ('contact-rust-links-fixture','Synthetic contact linkage','','{}','{\"service\":\"matrix\"}') RETURNING id
        ) INSERT INTO public.connections (service_id,agent_id,active) SELECT id,$1,true FROM service RETURNING id")
        .bind(owner).fetch_one(&mut *tx).await.unwrap();
    let contact: String = query_scalar("INSERT INTO public.memory_items (id,owner_agent_id,resource_id,title,
           source_managed,managed_source_kind,managed_source_ref,read_only,content_hash,media_type)
        VALUES (gen_random_uuid(),$1,'synthetic-allowed','Synthetic contact',true,'messenger_contact',
                'synthetic-allowed',true,repeat('0',64),'application/json') RETURNING id::text")
        .bind(owner).fetch_one(&mut *tx).await.unwrap();
    let foreign: String = query_scalar("INSERT INTO public.memory_items (id,owner_agent_id,resource_id,title,
           source_managed,managed_source_kind,managed_source_ref,read_only,content_hash,media_type)
        VALUES (gen_random_uuid(),$1,'synthetic-foreign','Synthetic foreign contact',true,'messenger_contact',
                'synthetic-foreign',true,repeat('0',64),'application/json') RETURNING id::text")
        .bind(peer).fetch_one(&mut *tx).await.unwrap();
    let round: String = query_scalar("WITH room AS (
          INSERT INTO public.messenger_rooms (id,connection_id,external_id,label,conversation_type)
            VALUES (gen_random_uuid(),$1,'synthetic-room','Synthetic room','text') RETURNING id
        ) INSERT INTO public.conversation_rounds (id,room_id,status)
          SELECT gen_random_uuid(),id,'COMPLETED' FROM room RETURNING id::text")
        .bind(route).fetch_one(&mut *tx).await.unwrap();
    let reply: String = query_scalar("INSERT INTO public.messenger_messages
          (id,connection_id,platform,remote_message_id,direction)
        VALUES (gen_random_uuid(),$1,'matrix','synthetic-reply','outbound') RETURNING id::text")
        .bind(route).fetch_one(&mut *tx).await.unwrap();
    let task: String = query_scalar("INSERT INTO public.tasks (id,label,agent_id,ai,cost,paused)
          VALUES (gen_random_uuid(),'Task for private contact rehearsal',$1,false,0,true) RETURNING id::text")
        .bind(owner).fetch_one(&mut *tx).await.unwrap();
    let delegated: String = query_scalar("INSERT INTO public.tasks (id,label,agent_id,ai,cost,paused)
          VALUES (gen_random_uuid(),'Task for a different agent',$1,false,0,true) RETURNING id::text")
        .bind(peer).fetch_one(&mut *tx).await.unwrap();
    query("INSERT INTO public.conversation_task_links (id,round_id,task_id,action_key)
      VALUES (gen_random_uuid(),$1::text::uuid,$2::text::uuid,'ordinary'),
             (gen_random_uuid(),$1::text::uuid,$3::text::uuid,'delegated')")
        .bind(&round).bind(&task).bind(&delegated).execute(&mut *tx).await.unwrap();
    query("INSERT INTO public.conversation_round_messages (round_id,message_id,role,sequence,response_sequence)
      VALUES ($1::text::uuid,$2::text::uuid,'output',1,1)")
        .bind(&round).bind(&reply).execute(&mut *tx).await.unwrap();

    query("WITH inputs AS (
          INSERT INTO public.messenger_messages
              (id,connection_id,platform,remote_message_id,direction,contact_memory_item_id,created_at)
          VALUES (gen_random_uuid(),$2,'matrix','synthetic-valid','inbound',$3::text::uuid,'2020-01-01'),
                 (gen_random_uuid(),$2,'matrix','synthetic-foreign','inbound',$4::text::uuid,'2021-01-01')
          RETURNING id, created_at)
        INSERT INTO public.conversation_round_messages (round_id,message_id,role,sequence)
        SELECT $1::text::uuid,id,'input',row_number() OVER (ORDER BY created_at)::integer FROM inputs")
        .bind(&round).bind(route).bind(&contact).bind(foreign).execute(&mut *tx).await.unwrap();
    apply(&mut tx, &database).await.unwrap();
    assert_eq!(query_scalar::<_, Option<String>>("SELECT contact_memory_item_id::text FROM public.conversation_rounds WHERE id=$1::text::uuid")
        .bind(&round).fetch_one(&mut *tx).await.unwrap(), None);

    // The historized newest input does not inject another agent's private
    // contact. The retained inbound history still supplies an eligible link.
    query("UPDATE public.messenger_messages SET deleted_at=pg_catalog.now()
           WHERE connection_id=$1 AND remote_message_id='synthetic-foreign'")
        .bind(route).execute(&mut *tx).await.unwrap();
    query("ALTER TABLE public.tasks ADD CONSTRAINT synthetic_contact_link_failure
            CHECK (label <> 'Task for private contact rehearsal' OR contact_memory_item_id IS NULL)")
        .execute(&mut *tx).await.unwrap();
    let mut savepoint = tx.begin().await.unwrap();
    let cause = apply(&mut savepoint, &database).await.err().expect("the final Task update should fail");
    assert!(cause.contains("link Messenger contacts to their conversation tasks: SQLSTATE 23514"));
    assert!(!cause.contains("Task for private contact rehearsal"));
    savepoint.rollback().await.unwrap();

    let linked = "SELECT array[
        (SELECT contact_memory_item_id::text FROM public.conversation_rounds WHERE id=$1::text::uuid),
        (SELECT contact_memory_item_id::text FROM public.messenger_messages WHERE id=$2::text::uuid),
        (SELECT contact_memory_item_id::text FROM public.tasks WHERE id=$3::text::uuid),
        (SELECT contact_memory_item_id::text FROM public.tasks WHERE id=$4::text::uuid)]";
    let snapshot = || query_scalar::<_, Vec<Option<String>>>(linked).bind(&round).bind(&reply).bind(&task).bind(&delegated);
    assert_eq!(snapshot().fetch_one(&mut *tx).await.unwrap(), vec![None; 4]);
    query("ALTER TABLE public.tasks DROP CONSTRAINT synthetic_contact_link_failure").execute(&mut *tx).await.unwrap();
    apply(&mut tx, &database).await.unwrap();
    let expected = vec![Some(contact.clone()), Some(contact.clone()), Some(contact), None];
    assert_eq!(snapshot().fetch_one(&mut *tx).await.unwrap(), expected);
    apply(&mut tx, &database).await.unwrap();
    assert_eq!(snapshot().fetch_one(&mut *tx).await.unwrap(), expected);
    tx.rollback().await.unwrap();
}
