use super::*;
use galaris_database::Settings;

const DATABASE: &str = "galaris_contact_qualification";
const MAIL: &str = "synthetic.elie@example.org";
const OTHER: &str = "synthetic.nina@example.org";

fn settings() -> Settings {
    let raw = std::env::var("GALARIS_CONTACT_QUALIFICATION_DB")
        .expect("provide settings for the isolated Contact test database");
    let value: Value = serde_json::from_str(&raw).expect("invalid test settings");
    assert_eq!(value["database"].as_str(), Some(DATABASE));
    serde_json::from_value(value).expect("invalid test settings")
}

struct Fixture {
    agent: i32,
    peer: i32,
    user: i32,
    room: String,
    person: String,
    service: i32,
    connection: i32,
}

async fn fixture(db: &mut PgConnection) -> Fixture {
    let users: Vec<i32> = query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active) VALUES
            ('contact-worker-owner@example.invalid','synthetic',true),
            ('contact-worker-peer@example.invalid','synthetic',true) RETURNING id",
    )
    .fetch_all(&mut *db)
    .await
    .unwrap();
    let title: i32 = query_scalar(
        "INSERT INTO public.titles (label,gender) VALUES ('Contact worker witness','X') RETURNING id",
    ).fetch_one(&mut *db).await.unwrap();
    let agents: Vec<i32> = query_scalar(
        "INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
         VALUES($1,$3,'Contact','Owner','contact-worker-owner'),
               ($2,$3,'Contact','Peer','contact-worker-peer') RETURNING id",
    )
    .bind(users[0])
    .bind(users[1])
    .bind(title)
    .fetch_all(&mut *db)
    .await
    .unwrap();
    let service: i32 = query_scalar("SELECT id FROM public.services WHERE code='chat'")
        .fetch_one(&mut *db)
        .await
        .unwrap();
    let connection: i32 = query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,active) VALUES ($1,$2,true) RETURNING id",
    ).bind(service).bind(agents[0]).fetch_one(&mut *db).await.unwrap();
    let room: String = query_scalar(
        "INSERT INTO public.messenger_rooms (id,connection_id,external_id,label,kind,conversation_type)
         VALUES (gen_random_uuid(),$1,'synthetic-contact-worker','Synthetic Contact','direct','text') RETURNING id::text",
    ).bind(connection).fetch_one(&mut *db).await.unwrap();
    let person: String = query_scalar(
        "INSERT INTO public.messenger_users (id,service_id,galaris_user_id,external_id,display_name)
         VALUES(gen_random_uuid(),$1,$2,'user:'||$2::int::text,'Canonical human') RETURNING id::text",
    ).bind(service).bind(users[0]).fetch_one(&mut *db).await.unwrap();
    query(
        "INSERT INTO public.messenger_room_users (room_id,user_id,role)
         VALUES ($1::text::uuid,$2::text::uuid,'owner')",
    )
    .bind(&room)
    .bind(&person)
    .execute(&mut *db)
    .await
    .unwrap();
    Fixture {
        agent: agents[0],
        peer: agents[1],
        user: users[0],
        room,
        person,
        service,
        connection,
    }
}

async fn card(db: &mut PgConnection, agent: i32, email: &str) -> String {
    let id: String = query_scalar(
        "INSERT INTO public.memory_items (id,owner_agent_id,resource_id,title,content_hash,read_only,
                 source_managed,managed_source_kind,managed_source_ref,metadata,media_type)
            VALUES(gen_random_uuid(),$1,gen_random_uuid()::text,'Contact — Synthetic','synthetic',true,
                   true,'messenger_contact','address-book:'||gen_random_uuid()::text,'{}','application/json') RETURNING id::text",
    ).bind(agent).fetch_one(&mut *db).await.unwrap();
    query(
        "INSERT INTO public.memory_contact_identities (id,owner_agent_id,contact_item_id,identity_kind,namespace,external_id)
         VALUES(gen_random_uuid(),$1,$2::text::uuid,'messenger','mail',$3)",
    ).bind(agent).bind(&id).bind(email).execute(&mut *db).await.unwrap();
    id
}

async fn admit(db: &mut PgConnection, fixture: &Fixture, body: &str) -> Candidate {
    let mut tx = db.begin().await.unwrap();
    let round: String = query_scalar(
        "INSERT INTO public.conversation_rounds (id,room_id,requester_user_id,status)
         VALUES(gen_random_uuid(),$1::text::uuid,$2,'SUCCEEDED') RETURNING id::text",
    )
    .bind(&fixture.room)
    .bind(fixture.user)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let input: String = query_scalar(
        "INSERT INTO public.messenger_messages (id,connection_id,service_id,platform,remote_message_id,
           direction,messenger_room_id,messenger_user_id,sender_messenger_user_id,requester_user_id,text,status,metadata)
         VALUES (gen_random_uuid(),$1,$2,'internal',gen_random_uuid()::text,'inbound',$3::text::uuid,
           $4::text::uuid,$4::text::uuid,$5,$6,'admitted','{\"standalone_conversation_text\":{\"capture\":true}}') RETURNING id::text",
    ).bind(fixture.connection).bind(fixture.service).bind(&fixture.room).bind(&fixture.person)
      .bind(fixture.user).bind(body).fetch_one(&mut *tx).await.unwrap();
    query(
        "INSERT INTO public.conversation_round_messages (round_id,message_id,role,sequence,consumed_at)
         VALUES ($1::text::uuid,$2::text::uuid,'input',1,clock_timestamp())",
    ).bind(&round).bind(&input).execute(&mut *tx).await.unwrap();
    let Preparation::Observations(prepared) =
        capture::prepare(&mut tx, &[body.to_owned()]).await.unwrap()
    else {
        panic!("the witness must produce a supported email")
    };
    assert_eq!(
        capture::stage(&mut tx, fixture.agent, &round, &prepared, &[])
            .await
            .unwrap(),
        1
    );
    let id: String =
        query_scalar("SELECT id::text FROM public.contact_discovery_jobs WHERE source_ref=$1")
            .bind(&round)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    tx.commit().await.unwrap();
    Candidate {
        id,
        agent: fixture.agent,
    }
}

async fn state(db: &mut PgConnection, candidate: &Candidate) -> Value {
    query_scalar("SELECT to_jsonb(j) - 'context' FROM public.contact_discovery_jobs j WHERE j.id=$1::text::uuid")
        .bind(&candidate.id).fetch_one(db).await.unwrap()
}

#[tokio::test]
#[ignore = "requires an isolated, converged synthetic PostgreSQL database"]
async fn known_worker_completes_only_its_canonical_receipt_after_expiry_and_rollback() {
    let settings = settings();
    let mut first = settings
        .connect_for_write("contact-known-test-a")
        .await
        .unwrap();
    assert_eq!(
        query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut first)
            .await
            .unwrap(),
        DATABASE
    );
    let fixture = fixture(&mut first).await;
    let contact = card(&mut first, fixture.agent, MAIL).await;
    let _peer = card(&mut first, fixture.peer, OTHER).await;
    let known = admit(
        &mut first,
        &fixture,
        "Adresse complète avec accents : Synthetic.Elie@EXAMPLE.ORG.",
    )
    .await;
    let unknown = admit(
        &mut first,
        &fixture,
        "Adresse de l’autre personne : synthetic.nina@example.org.",
    )
    .await;
    let before_unknown = state(&mut first, &unknown).await;
    assert_eq!(
        complete_known(&mut first, &unknown).await.unwrap(),
        Outcome::Deferred
    );
    assert_eq!(state(&mut first, &unknown).await, before_unknown);

    let page = due(&mut first, None, 1).await.unwrap();
    assert_eq!(page.len(), 1);
    let next = due(&mut first, Some(page[0].cursor()), 1).await.unwrap();
    assert_eq!(next.len(), 1);
    assert!(page[0].cursor() < next[0].cursor());

    let pending = state(&mut first, &known).await;
    let genuine_key = pending["observation_key"].as_str().unwrap();
    query("UPDATE public.contact_discovery_jobs SET observation_key=repeat('a',64) WHERE id=$1::text::uuid")
        .bind(&known.id).execute(&mut first).await.unwrap();
    let altered = state(&mut first, &known).await;
    assert_eq!(
        complete_known(&mut first, &known).await.unwrap(),
        Outcome::Deferred
    );
    assert_eq!(state(&mut first, &known).await, altered);
    query("UPDATE public.contact_discovery_jobs SET observation_key=$2 WHERE id=$1::text::uuid")
        .bind(&known.id)
        .bind(genuine_key)
        .execute(&mut first)
        .await
        .unwrap();

    query("UPDATE public.params SET value='false' WHERE name='CONTACT_CAPTURE_ENABLED'")
        .execute(&mut first)
        .await
        .unwrap();
    assert_eq!(
        complete_known(&mut first, &known).await.unwrap(),
        Outcome::Deferred
    );
    assert_eq!(state(&mut first, &known).await, pending);
    query("UPDATE public.params SET value='true' WHERE name='CONTACT_CAPTURE_ENABLED'")
        .execute(&mut first)
        .await
        .unwrap();

    // Two live contacts that normalize to the same mail key do not produce
    // a known-person result (even if one has the byte-exact observed key).
    let ambiguous = card(&mut first, fixture.agent, "SYNTHETIC.ELIE@example.org").await;
    assert_eq!(
        complete_known(&mut first, &known).await.unwrap(),
        Outcome::Deferred
    );
    assert_eq!(state(&mut first, &known).await, pending);
    query("UPDATE public.memory_items SET deleted_at=clock_timestamp() WHERE id=$1::text::uuid")
        .bind(ambiguous)
        .execute(&mut first)
        .await
        .unwrap();

    let readdress = "UPDATE public.memory_contact_identities SET external_id=$2 WHERE contact_item_id=$1::text::uuid";
    query(readdress)
        .bind(&contact)
        .bind("Synthetic.Elie@EXAMPLE.ORG")
        .execute(&mut first)
        .await
        .unwrap();
    assert_eq!(
        complete_known(&mut first, &known).await.unwrap(),
        Outcome::Deferred
    );
    assert_eq!(state(&mut first, &known).await, pending);
    query(readdress)
        .bind(&contact)
        .bind(MAIL)
        .execute(&mut first)
        .await
        .unwrap();

    query("INSERT INTO public.llm_user_budgets (user_id,weekly_limit) VALUES ($1,1)")
        .bind(fixture.user)
        .execute(&mut first)
        .await
        .unwrap();
    assert_eq!(
        complete_known(&mut first, &known).await.unwrap(),
        Outcome::Deferred
    );
    assert_eq!(state(&mut first, &known).await, pending);
    query("DELETE FROM public.llm_user_budgets WHERE user_id=$1")
        .bind(fixture.user)
        .execute(&mut first)
        .await
        .unwrap();

    query("UPDATE public.contact_discovery_jobs SET status='running', attempts=1, cost=0.25,
           lease_token=gen_random_uuid(), lease_expires_at=clock_timestamp()+interval '1 minute', last_error='Interrupted'
           WHERE id=$1::text::uuid")
        .bind(&known.id).execute(&mut first).await.unwrap();
    let leased = state(&mut first, &known).await;
    assert_eq!(
        complete_known(&mut first, &known).await.unwrap(),
        Outcome::Deferred
    );
    assert_eq!(state(&mut first, &known).await, leased);
    query("UPDATE public.contact_discovery_jobs SET lease_expires_at=clock_timestamp()-interval '1 minute' WHERE id=$1::text::uuid")
        .bind(&known.id).execute(&mut first).await.unwrap();
    let expired = state(&mut first, &known).await;
    let before_card: Value =
        query_scalar("SELECT to_jsonb(m) FROM public.memory_items m WHERE m.id=$1::text::uuid")
            .bind(&contact)
            .fetch_one(&mut first)
            .await
            .unwrap();

    // Simulate process loss after SQL succeeds but before commit.
    let mut uncommitted = first.begin().await.unwrap();
    assert_eq!(
        complete(&mut uncommitted, &known).await.unwrap(),
        Outcome::Completed
    );
    uncommitted.rollback().await.unwrap();
    drop(first);

    let mut resumed = settings
        .connect_for_write("contact-known-test-resume")
        .await
        .unwrap();
    let mut contender = settings
        .connect_for_write("contact-known-test-contender")
        .await
        .unwrap();
    assert_eq!(state(&mut resumed, &known).await, expired);
    let (a, b) = tokio::join!(
        complete_known(&mut resumed, &known),
        complete_known(&mut contender, &known)
    );
    let outcomes = [a.unwrap(), b.unwrap()];
    assert!(outcomes.contains(&Outcome::Completed) && outcomes.contains(&Outcome::Deferred));
    assert_eq!(
        complete_known(&mut resumed, &known).await.unwrap(),
        Outcome::Deferred
    );

    let result = state(&mut resumed, &known).await;
    assert_eq!(result["status"], "success");
    assert_eq!(result["attempts"], 2);
    assert_eq!(result["cost"], 0.25);
    assert_eq!(result["contact_item_id"], contact);
    assert_eq!(result["prepared"]["action"], "known");
    assert_eq!(result["prepared"]["contact_item_id"], contact);
    for cleared in ["lease_token", "lease_expires_at", "last_error"] {
        assert!(result[cleared].is_null());
    }
    let after_card: Value =
        query_scalar("SELECT to_jsonb(m) FROM public.memory_items m WHERE m.id=$1::text::uuid")
            .bind(&contact)
            .fetch_one(&mut resumed)
            .await
            .unwrap();
    assert_eq!(before_card, after_card);
    assert_eq!(state(&mut resumed, &unknown).await, before_unknown);
}
