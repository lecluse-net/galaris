//! Cross-owner contract on a disposable Atlas-converged PostgreSQL database.

use std::{future::Future, pin::Pin, time::Duration};

use galaris_conversation::document_presentation::{self as presentation, Round};
use galaris_database::{
    Connection, Error, PgConnection, Postgres, Settings, Transaction, notifications::Notifications,
    query_scalar, raw_sql,
};
use galaris_document::conversation_tools::{self as documents, Caller, OwnerScope, SharingArgs};
use galaris_services::document_tool_scope::{self as service, Kind, Scope};
use galaris_share::runtime::{Collaborator, Kind as Recipient};
use serde_json::{Value, json};

const OWNER: i32 = 9251;
const ROOM: &str = "90000000-0000-4000-8000-000000000001";
const ROUND: &str = "90000000-0000-4000-8000-000000000002";
const LEASE: &str = "90000000-0000-4000-8000-000000000003";
const DOC: &str = "90000000-0000-4000-8000-000000000004";
const OTHER: &str = "90000000-0000-4000-8000-000000000005";

fn caller(agent: i32, authority: Scope) -> Caller {
    let owner_scope = match authority {
        Scope::Personal => OwnerScope::Personal,
        Scope::Team => OwnerScope::Team,
        Scope::All => OwnerScope::All,
    };
    Caller { agent, owner_scope }
}

fn directory(
    db: &mut PgConnection,
) -> Pin<Box<dyn Future<Output = Result<Vec<Collaborator>, Error>> + Send + '_>> {
    Box::pin(async move {
        galaris_agent::sharing_directory::collaborators(db)
            .await?
            .into_iter()
            .map(|entry| {
                serde_json::from_value(entry).map_err(|error| Error::Decode(Box::new(error)))
            })
            .collect()
    })
}

fn source<'a, 'db>(
    tx: &'a mut Transaction<'db, Postgres>,
    agent: i32,
    id: &'a str,
) -> Pin<Box<dyn Future<Output = Result<bool, Error>> + Send + 'a>> {
    Box::pin(async move {
        let Some(authority) = service::lock(tx, agent, Kind::Show, None).await? else {
            return Ok(false);
        };
        Ok(
            documents::authorize_show(tx, caller(agent, authority.scope), id)
                .await?
                .is_ok(),
        )
    })
}

async fn show(
    tx: &mut Transaction<'_, Postgres>,
    round: &Round<'_>,
    id: &str,
) -> Result<Result<presentation::Requested, presentation::Rejection>, Error> {
    galaris_document::conversation_access::DocumentAccess::lock_sharing(tx).await?;
    presentation::present(tx, round, id, source).await
}

fn args(id: &str) -> SharingArgs {
    SharingArgs {
        document_id: format!("document://{id}"),
        kind: Some(Recipient::User),
        search: "  STRASSE  ".into(),
        offset: 1,
        limit: 1,
    }
}

fn rec(kind: &str, id: i32, label: &str, can_write: bool) -> Value {
    json!({"kind":kind,"id":id,"label":label,"group_ids":[],"avatar_url":null,"has_avatar":false,"can_write":can_write})
}

#[test]
fn display_references_can_only_name_the_local_document() {
    let host = "https://galaris.example.test";
    for locator in [
        DOC.to_owned(),
        format!("document://{DOC}"),
        format!("/documents?document_id={DOC}"),
        format!("{host}/memory/documents?%64ocument_id={DOC}"),
    ] {
        assert_eq!(documents::display_identity(&locator, host), Ok(DOC.into()));
    }
    for locator in [
        format!("https://elsewhere.example.test/documents?document_id={DOC}"),
        format!("//elsewhere.example.test/documents?document_id={DOC}"),
        format!("/documents?document_id={DOC}&document_id={OTHER}"),
        format!("/documents?document_id={DOC}#fragment"),
        format!("{host}/chat?document_id={DOC}"),
    ] {
        assert_eq!(
            documents::display_identity(&locator, host),
            Err(documents::Rejection::InvalidReference)
        );
    }
}

#[tokio::test]
#[ignore = "requires an isolated Atlas-converged PostgreSQL database"]
async fn real_pg_chat_document_sharing_and_presentation_keep_owner_boundaries() {
    assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
    let settings = Settings::from_environment().unwrap();
    let mut db = settings
        .connect_for_write("chat_document_owner_probe")
        .await
        .unwrap();
    let database: String = query_scalar("SELECT current_database()")
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert!(database == "chat_document_owner_probe" || database.starts_with("test_concurrency_"));

    raw_sql(r#"
      INSERT INTO public.users(id,email,display_name,hashed_password,is_active)
      VALUES(9241,'owner@example.test','Synthetic Owner User','no-credential',true),
            (9242,'street-one@example.test','Straße One','no-credential',true),
            (9243,'street-two@example.test','Straße Two','no-credential',true);
      INSERT INTO public.titles(id,label,gender) VALUES(9244,'Synthetic','X');
      INSERT INTO public.agents(id,user_id,title_id,code,first_name,last_name)
      VALUES(9251,9241,9244,'chat-owner-probe-author','Synthetic','Author'),
            (9252,9241,9244,'chat-owner-probe-peer','Synthetic','Peer');
      INSERT INTO public.services(code,label,description,can_disable,connection_schema,messenger_config)
      VALUES('chat','Synthetic Chat','',false,'{}','{"service":"internal"}'),
            ('document','Synthetic Documents','',false,'{}',NULL)
      ON CONFLICT(code) DO NOTHING;
      INSERT INTO public.connections(id,agent_id,service_id,active,singleton_key)
      SELECT CASE s.code WHEN 'chat' THEN 9261 ELSE 9262 END,9251,s.id,true,0
      FROM public.services s WHERE s.code IN ('chat','document');
      INSERT INTO public.connection_params(connection_id,param_name,param_value)
      VALUES(9261,'chat.channel_enabled','true');
      INSERT INTO public.messenger_users(id,service_id,galaris_user_id,agent_id,external_id,is_ai)
      SELECT '90000000-0000-4000-8000-000000000011'::uuid,id,9241,NULL,'user:9241',false FROM public.services WHERE code='chat'
      UNION ALL SELECT '90000000-0000-4000-8000-000000000012'::uuid,id,NULL,9251,'agent:9251',true FROM public.services WHERE code='chat';
      INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
      VALUES('90000000-0000-4000-8000-000000000001',9261,'synthetic-document-room','Synthetic Room','direct','text');
      INSERT INTO public.messenger_room_users(room_id,user_id,role)
      VALUES('90000000-0000-4000-8000-000000000001','90000000-0000-4000-8000-000000000011','owner'),
            ('90000000-0000-4000-8000-000000000001','90000000-0000-4000-8000-000000000012','member');
      INSERT INTO public.conversation_rounds(id,room_id,requester_user_id,status,lease_owner,lease_token,lease_expires_at)
      VALUES('90000000-0000-4000-8000-000000000002','90000000-0000-4000-8000-000000000001',9241,
             'RUNNING','synthetic-test-owner','90000000-0000-4000-8000-000000000003',clock_timestamp()+interval '10 minutes');
      INSERT INTO public.share_configs(id,resource_kind)
      VALUES('90000000-0000-4000-8000-000000000014','document'),
            ('90000000-0000-4000-8000-000000000015','document');
      INSERT INTO public.documents(id,title,provider_code,resource_id,content_hash,owner_agent_id,share_id,share_kind)
      VALUES ('90000000-0000-4000-8000-000000000004','Synthetic Report','native','inline','synthetic',9251,
              '90000000-0000-4000-8000-000000000014','document'),
             ('90000000-0000-4000-8000-000000000005','Synthetic Peer Report','native','inline','synthetic',9252,
              '90000000-0000-4000-8000-000000000015','document');
      INSERT INTO public.share_grants(id,share_id,agent_id,can_write)
      VALUES(gen_random_uuid(),'90000000-0000-4000-8000-000000000014',9252,false);
    "#).execute(&mut db).await.unwrap();

    let mut tx = db.begin().await.unwrap();
    let bound = service::lock(&mut tx, OWNER, Kind::Sharing, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bound.account.connection, 9262);
    assert_eq!(bound.scope, Scope::Personal);
    let view = documents::sharing(&mut tx, caller(OWNER, bound.scope), args(DOC), directory)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_value(view).unwrap(),
        json!({
            "owner": rec("agent",9251,"Synthetic Author",false), "can_manage": true,
            "grants":[rec("agent",9252,"Synthetic Peer",false)], "owner_groups":[],
            "level":"private","lock_version":1,"can_write":false,
            "options":[rec("user",9243,"Straße Two",false)],"total":2,"has_more":false
        })
    );
    assert!(matches!(
        documents::sharing(&mut tx, caller(OWNER, bound.scope), args(OTHER), directory)
            .await
            .unwrap(),
        Err(documents::Rejection::OutsideScope)
    ));
    tx.rollback().await.unwrap();

    let mut tx = db.begin().await.unwrap();
    raw_sql(
        "INSERT INTO public.agent_groups(id,name) VALUES(9270,'Synthetic Team');
         INSERT INTO public.agent_teams(agent_id,team_id) VALUES(9251,9270),(9252,9270);
         INSERT INTO public.connection_params(connection_id,param_name,param_value)
           VALUES(9262,'services.management_scope','team')",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let bound = service::lock(&mut tx, OWNER, Kind::Sharing, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bound.scope, Scope::Team);
    let actor = caller(OWNER, bound.scope);
    assert_eq!(
        documents::authorize_show(&mut tx, actor, OTHER)
            .await
            .unwrap(),
        Err(documents::Rejection::CannotRead)
    );
    assert!(matches!(
        documents::sharing(&mut tx, actor, args(OTHER), directory)
            .await
            .unwrap(),
        Err(documents::Rejection::CannotManage)
    ));
    raw_sql(
        "INSERT INTO public.share_grants(id,share_id,agent_id,can_write)
        VALUES(gen_random_uuid(),'90000000-0000-4000-8000-000000000015',9251,false)",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(
        documents::authorize_show(&mut tx, actor, OTHER)
            .await
            .unwrap()
            .is_ok()
    );
    assert!(matches!(
        documents::sharing(&mut tx, actor, args(OTHER), directory)
            .await
            .unwrap(),
        Err(documents::Rejection::CannotManage)
    ));
    raw_sql(
        "UPDATE public.share_grants SET can_write=true
        WHERE share_id='90000000-0000-4000-8000-000000000015' AND agent_id=9251",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(
        documents::sharing(&mut tx, actor, args(OTHER), directory)
            .await
            .unwrap()
            .is_ok()
    );
    tx.rollback().await.unwrap();

    let mut notifications = Notifications::connect(&settings, "galaris_chat_commit")
        .await
        .unwrap();
    let round = Round {
        id: ROUND,
        room: ROOM,
        lease: LEASE,
        requester: 9241,
        agent: OWNER,
        chat_connection: 9261,
    };
    let mut tx = db.begin().await.unwrap();
    assert!(matches!(
        show(&mut tx, &round, OTHER).await.unwrap(),
        Err(presentation::Rejection::AccessDenied)
    ));
    tx.commit().await.unwrap();

    let mut tx = db.begin().await.unwrap();
    raw_sql("UPDATE public.conversation_rounds SET control_action='stop' WHERE id='90000000-0000-4000-8000-000000000002'")
        .execute(&mut *tx).await.unwrap();
    assert!(matches!(
        show(&mut tx, &round, DOC).await.unwrap(),
        Err(presentation::Rejection::Stale)
    ));
    tx.rollback().await.unwrap();

    let mut tx = db.begin().await.unwrap();
    raw_sql(
        "INSERT INTO public.conversation_rounds(id,room_id,requester_user_id,status)
         VALUES('90000000-0000-4000-8000-000000000013','90000000-0000-4000-8000-000000000001',9241,'FROZEN')",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(matches!(
        show(&mut tx, &round, DOC).await.unwrap(),
        Err(presentation::Rejection::Stale)
    ));
    tx.rollback().await.unwrap();

    let mut tx = db.begin().await.unwrap();
    raw_sql(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
         VALUES(9262,'document_show',false,'disabled')",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(matches!(
        show(&mut tx, &round, DOC).await.unwrap(),
        Err(presentation::Rejection::AccessDenied)
    ));
    tx.rollback().await.unwrap();

    let mut tx = db.begin().await.unwrap();
    assert!(show(&mut tx, &round, DOC).await.unwrap().is_ok());
    tx.rollback().await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), notifications.receive())
            .await
            .is_err()
    );
    assert!(
        !presentation::committed_room(&mut db, ROOM, ROUND)
            .await
            .unwrap()
    );

    let mut tx = db.begin().await.unwrap();
    let receipt = show(&mut tx, &round, DOC).await.unwrap().unwrap();
    assert_eq!(
        serde_json::to_value(receipt).unwrap(),
        json!({"status":"requested","room_id":ROOM,"uri":format!("document://{DOC}")})
    );
    tx.commit().await.unwrap();
    let event = tokio::time::timeout(Duration::from_secs(2), notifications.receive())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        event.payload(),
        format!("document-show:{ROOM}:{ROUND}:{DOC}")
    );
    let display = presentation::project_committed(&mut db, event.payload())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_value(display).unwrap(),
        json!({"room_id":ROOM,"document_id":DOC})
    );
    assert!(
        presentation::project_committed(&mut db, &format!("document-show:{OTHER}:{ROUND}:{DOC}"))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        presentation::committed_room(&mut db, ROOM, ROUND)
            .await
            .unwrap()
    );
    let unchanged: bool = query_scalar("SELECT revision=1 AND lock_version=1 AND visibility='private' FROM public.documents WHERE id=$1::text::uuid")
        .bind(DOC).fetch_one(&mut db).await.unwrap();
    assert!(unchanged);
    assert_eq!(query_scalar::<_, i64>("SELECT count(*) FROM public.share_grants WHERE share_id='90000000-0000-4000-8000-000000000014'")
        .fetch_one(&mut db).await.unwrap(), 1);
}
