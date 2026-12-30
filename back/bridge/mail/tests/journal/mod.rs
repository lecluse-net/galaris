use std::{sync::Arc, time::Duration};

use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::json;
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::core::params::{self, crypto::Encryption};

#[tokio::test]
#[ignore = "requires a synchronized disposable rust_test PostgreSQL database"]
async fn postgres_mail_journal_projects_scoped_receipts_review_and_work_without_provider() {
    crate::core::tls::install_default();
    let _ = tracing_subscriber::fmt()
        .with_test_writer()
        .with_max_level(tracing::Level::ERROR)
        .try_init();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let label = Uuid::new_v4().simple().to_string();
    let key = Arc::new(
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap(),
    );
    let signing = params::auth_key(&pool, &key).await.unwrap();
    let mail_role = create_role(&pool, &format!("mail-local-{label}"), &["MAIL_ACCESS"]).await;
    let denied_role = create_role(&pool, &format!("mail-denied-{label}"), &[]).await;
    let global_role = create_role(
        &pool,
        &format!("mail-global-{label}"),
        &[
            "MAIL_ACCESS",
            "AGENT_MANAGE_ALL",
            "WORK_ACCESS",
            "PROCESS_READ",
            "CONNECTION_ACCESS",
        ],
    )
    .await;
    let (owner, owner_jwt) = user(
        &pool,
        format!("own-{label}@example.test"),
        mail_role,
        &signing,
    )
    .await;
    let (other, other_jwt) = user(
        &pool,
        format!("other-{label}@example.test"),
        mail_role,
        &signing,
    )
    .await;
    let (admin, admin_jwt) = user(
        &pool,
        format!("admin-{label}@example.test"),
        global_role,
        &signing,
    )
    .await;
    let (denied, denied_jwt) = user(
        &pool,
        format!("denied-{label}@example.test"),
        denied_role,
        &signing,
    )
    .await;
    let title: i32 =
        sqlx::query_scalar("INSERT INTO public.titles (label,gender) VALUES($1,'N') RETURNING id")
            .bind(format!("Journal {label}"))
            .fetch_one(&pool)
            .await
            .unwrap();
    let agent = insert_agent(&pool, title, owner, &format!("journal-own-{label}")).await;
    let other_agent = insert_agent(&pool, title, other, &format!("journal-other-{label}")).await;
    let service: i32 = sqlx::query_scalar("INSERT INTO public.services(code,label,description,connection_schema) VALUES($1,'Synthetic mail journal','','{\"params\":{}}') RETURNING id")
        .bind(format!("journal-{label}")).fetch_one(&pool).await.unwrap();
    let connection = account(&pool, service, agent).await;
    let other_connection = account(&pool, service, other_agent).await;

    let admitted = receipt(
        &pool,
        connection,
        agent,
        "synthetic-admitted",
        "JOURNAL 100%_complete",
        "admitted",
        Some(json!({"body":"Synthetic approved body"})),
    )
    .await;
    let pending = receipt(
        &pool,
        connection,
        agent,
        "synthetic-pending",
        "JOURNAL 100xxcomplete",
        "pending_approval",
        None,
    )
    .await;
    let expired = receipt(
        &pool,
        connection,
        agent,
        "synthetic-expired",
        "JOURNAL expired",
        "pending_approval",
        None,
    )
    .await;
    let unrelated = receipt(
        &pool,
        other_connection,
        other_agent,
        "synthetic-admitted",
        "JOURNAL different account",
        "admitted",
        Some(json!({"body":"Synthetic confidential distinct account"})),
    )
    .await;
    let permit = review(&pool, agent, owner, connection, pending, false).await;
    let old_permit = review(&pool, agent, owner, connection, expired, true).await;
    let work = link(
        &pool,
        connection,
        agent,
        "synthetic-admitted",
        "inbound",
        false,
    )
    .await;
    let archived_work = link(
        &pool,
        connection,
        agent,
        "synthetic-expired",
        "inbound",
        true,
    )
    .await;
    let wrong_direction = link(
        &pool,
        connection,
        agent,
        "synthetic-pending",
        "outbound",
        false,
    )
    .await;
    let other_work = link(
        &pool,
        other_connection,
        other_agent,
        "synthetic-admitted",
        "inbound",
        false,
    )
    .await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let url = format!("http://{address}/api/mail/inbound");
    let cancellation = CancellationToken::new();
    let stop = cancellation.clone();
    let app = crate::app::messenger::mail::routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(key),
        shutdown: cancellation.clone(),
    });
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
            .unwrap();
    });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let list = |token: &str, query: &[(&str, &str)]| {
        let mut endpoint = url::Url::parse(&url).unwrap();
        if !query.is_empty() {
            endpoint.query_pairs_mut().extend_pairs(query);
        }
        client.get(endpoint).bearer_auth(token)
    };
    let detail = |token: &str, id| client.get(format!("{url}/{id}")).bearer_auth(token);
    let availability = |token: &str| {
        client
            .get(format!("http://{address}/api/mail/status"))
            .bearer_auth(token)
    };
    assert_eq!(
        availability(&denied_jwt).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        successful(availability(&owner_jwt)).await,
        json!({"enabled":false})
    );
    sqlx::query("UPDATE public.services SET mail_config='null'::jsonb WHERE id=$1")
        .bind(service)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        successful(availability(&owner_jwt)).await,
        json!({"enabled":false})
    );
    sqlx::query("UPDATE public.services SET mail_config='{}'::jsonb WHERE id=$1")
        .bind(service)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(other_connection)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        successful(availability(&owner_jwt)).await,
        json!({"enabled":true})
    );
    assert_eq!(
        successful(availability(&other_jwt)).await,
        json!({"enabled":false})
    );
    assert_eq!(
        successful(availability(&admin_jwt)).await,
        json!({"enabled":true})
    );
    let agent_string = agent.to_string();
    let delivery = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.mail_outbound_deliveries
         (id,connection_id,agent_id,agent_label,body,html_body,idempotency_key,payload_fingerprint,
          rfc_message_id,ai_disclosure_version,status,approval_required,authorization_id,
          approver_user_id,accepted_recipients,rejected_recipients)
         VALUES($1,$2,$3,'Synthetic Journal',$4,'<p>private</p>',$5,'private-fingerprint',
                'synthetic@example.test','1','claimed',true,$6,$7,0,0)",
    )
    .bind(delivery)
    .bind(connection)
    .bind(agent)
    .bind("  Synthetic\n  message ")
    .bind(delivery.to_string())
    .bind(permit)
    .bind(owner)
    .execute(&pool)
    .await
    .unwrap();
    let mail = |token: &str, path: &str| {
        client
            .get(format!("http://{address}/api/mail/{path}"))
            .bearer_auth(token)
    };
    assert_eq!(
        mail(&owner_jwt, "approvers").send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let approvers = successful(mail(&admin_jwt, "approvers")).await;
    assert!(
        approvers
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("email").is_some())
    );
    assert_eq!(
        successful(mail(&owner_jwt, "outbound/agents")).await,
        json!([{"id":agent, "label":"Synthetic Journal"}])
    );
    let target = format!("outbound/{delivery}");
    assert_eq!(
        mail(&other_jwt, &target).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        mail(&denied_jwt, "outbound").send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(successful(mail(&owner_jwt, "outbound")).await["total"], 0);
    let page = successful(mail(&owner_jwt, "outbound?scope=pending&search=message")).await;
    assert_eq!(page["total"], 1);
    let summary = &page["items"][0];
    assert_eq!(summary["body_preview"], "Synthetic message");
    assert_eq!(summary["status"], "pending_approval");
    assert_eq!(summary["can_review"], true);
    assert!(summary.get("body").is_none());
    assert!(summary.get("html_body").is_none());
    let delivery_detail = successful(mail(&admin_jwt, &target)).await;
    assert_eq!(delivery_detail["can_review"], false);
    assert_eq!(delivery_detail["html_body"], "<p>private</p>");
    assert!(!delivery_detail.to_string().contains("private-fingerprint"));
    sqlx::query("UPDATE public.mail_outbound_deliveries SET authorization_id=$1 WHERE id=$2")
        .bind(old_permit)
        .bind(delivery)
        .execute(&pool)
        .await
        .unwrap();
    let history = successful(mail(&owner_jwt, "outbound")).await;
    assert_eq!(history["items"][0]["status"], "error");
    assert_eq!(history["items"][0]["can_review"], false);
    let filter_agent = [("agent_id", agent_string.as_str())];
    assert_eq!(
        list(&denied_jwt, &[]).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        list(&other_jwt, &filter_agent)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        detail(&other_jwt, admitted).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        detail(&owner_jwt, unrelated).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let page = successful(list(&owner_jwt, &filter_agent)).await;
    assert_eq!(page["total"], 3);
    assert_eq!(page["limit"], 50);
    assert_eq!(page["offset"], 0);
    let page_items = page["items"].as_array().unwrap();
    assert!(
        page_items
            .iter()
            .all(|row| row.get("content").is_none() && row["work_uri"].is_null())
    );
    let waiting = page_items
        .iter()
        .find(|row| row["id"] == pending.to_string())
        .unwrap();
    assert_eq!(waiting["status"], "pending_approval");
    assert_eq!(waiting["authorization_status"], "pending");
    assert_eq!(waiting["can_review"], true);
    let elapsed = page_items
        .iter()
        .find(|row| row["id"] == expired.to_string())
        .unwrap();
    assert_eq!(elapsed["status"], "rejected");
    assert_eq!(elapsed["authorization_status"], "expired");
    assert_eq!(elapsed["can_review"], false);
    let literal_search = successful(list(&owner_jwt, &[("search", "100%_"), ("limit", "1")])).await;
    assert_eq!(literal_search["total"], 1);
    assert_eq!(literal_search["items"][0]["id"], admitted.to_string());
    assert_eq!(
        literal_search["items"][0]["to_addresses"],
        json!(["receiver@example.test"])
    );
    let tail = successful(list(&owner_jwt, &[("offset", "2"), ("limit", "2")])).await;
    assert_eq!(tail["total"], 3);
    assert_eq!(tail["items"], json!([page_items[2]]));
    let empty = successful(list(&owner_jwt, &[("search", "no such receipt")])).await;
    assert_eq!(empty["total"], 0);
    assert_eq!(empty["items"], json!([]));
    let beyond = successful(list(&owner_jwt, &[("offset", "5"), ("limit", "1")])).await;
    assert_eq!(beyond["total"], 3);
    assert_eq!(beyond["items"], json!([]));
    let expanded = successful(list(&owner_jwt, &[("limit", "501")])).await;
    assert_eq!(expanded["items"].as_array().unwrap().len(), 3);
    assert_eq!(expanded["total"], 3);
    assert_eq!(
        list(&owner_jwt, &[("limit", "0")])
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let granted = successful(detail(&owner_jwt, admitted)).await;
    assert_eq!(granted["content"]["body"], "Synthetic approved body");
    assert!(granted["work_uri"].is_null());
    let first = successful(detail(&admin_jwt, admitted)).await;
    let second = successful(detail(&admin_jwt, unrelated)).await;
    assert_eq!(first["work_uri"], format!("galaris://work/{work}"));
    let operations = |jwt: &str| {
        client
            .get(format!(
                "http://{address}/api/mail/operations?receipt_id={admitted}"
            ))
            .bearer_auth(jwt)
    };
    assert_eq!(operations(&owner_jwt).send().await.unwrap().status(), 403);
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code IN ('WORK_ACCESS','PROCESS_READ')",
    )
    .bind(mail_role)
    .execute(&pool)
    .await
    .unwrap();
    // A definition owned by another agent is invisible to the mailbox owner
    // until shared. The global manager can already act for the owning agent.
    let run = Uuid::new_v4();
    sqlx::query("WITH sharing AS (
        INSERT INTO share_configs(id,resource_kind) VALUES($1,'process') RETURNING id
    ), definition AS (
        INSERT INTO process_definitions(agent_id,service_id,engine_process_id,label,code,share_id,share_kind)
        SELECT $5,$3,$1::uuid::text,'Mail follow-up',$1::uuid::text,id,'process' FROM sharing RETURNING id
    )
    INSERT INTO process_runs(id,process_id,launcher_agent_id,work_id,engine_code,correlation_id,callback_token,status)
    SELECT $1,id,$2,$4,'galaris',$1::uuid::text,'synthetic','success' FROM definition")
        .bind(run).bind(agent).bind(service).bind(work).bind(other_agent).execute(&pool).await.unwrap();
    let related = successful(operations(&owner_jwt)).await;
    assert_eq!(related.as_array().unwrap().len(), 1);
    assert_eq!(related[0]["id"], json!(work));
    let from_mail=successful(client.get(format!("http://{address}/api/mail/operations?connection_id={connection}&message_ref=synthetic-admitted")).bearer_auth(&owner_jwt)).await;
    assert_eq!(from_mail, related);
    let global_access = successful(operations(&admin_jwt)).await;
    assert_eq!(global_access[1]["id"], json!(run));
    sqlx::query("INSERT INTO share_grants(id,share_id,user_id) VALUES(gen_random_uuid(),$1,$2)")
        .bind(run)
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
    let accessible = successful(operations(&owner_jwt)).await;
    assert_eq!(accessible[1]["kind"], "process");
    assert_eq!(accessible[1]["id"], json!(run));
    for statement in [
        "DELETE FROM share_grants WHERE share_id=$1",
        "DELETE FROM process_runs WHERE id=$1",
        "DELETE FROM process_definitions WHERE share_id=$1",
        "DELETE FROM share_configs WHERE id=$1",
    ] {
        sqlx::query(statement)
            .bind(run)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "DELETE FROM role_privileges WHERE role_id=$1 AND privilege_id IN
        (SELECT id FROM privileges WHERE code IN ('WORK_ACCESS','PROCESS_READ'))",
    )
    .bind(mail_role)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(second["work_uri"], format!("galaris://work/{other_work}"));
    assert!(successful(detail(&admin_jwt, expired)).await["work_uri"].is_null());
    let other_waiting = successful(detail(&admin_jwt, pending)).await;
    assert_eq!(other_waiting["can_review"], false);
    assert!(other_waiting["work_uri"].is_null());
    assert!(other_waiting["content"].is_null());
    assert!(
        !other_waiting
            .to_string()
            .contains("SYNTHETIC_PRIVATE_AUTH_PAYLOAD")
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT status FROM public.service_action_authorizations WHERE id=$1"
        )
        .bind(old_permit)
        .fetch_one(&pool)
        .await
        .unwrap(),
        "pending"
    );
    let decision = |jwt: &str, action: &str| {
        client
            .post(format!(
                "http://{address}/api/mail/outbound/{delivery}/{action}"
            ))
            .bearer_auth(jwt)
            .json(&json!({"reason":"  declined  "}))
    };
    assert_eq!(
        decision(&owner_jwt, "approve")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code IN ('MAIL_EDIT','PERMISSION_DECIDE')",
    )
    .bind(mail_role)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        decision(&other_jwt, "reject")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        decision(&owner_jwt, "approve")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE public.mail_inbound_receipts SET authorization_id=NULL WHERE id=$1")
        .bind(pending)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE public.service_action_authorizations SET source='domain',
        capability_name='mail_send',service_id=$2 WHERE id=$1",
    )
    .bind(permit)
    .bind(service)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE public.mail_outbound_deliveries SET authorization_id=$1 WHERE id=$2")
        .bind(permit)
        .bind(delivery)
        .execute(&pool)
        .await
        .unwrap();
    let interaction = Uuid::new_v4();
    sqlx::query("INSERT INTO public.messenger_interactions(id,reference,kind,agent_id,user_id,
        title,options,metadata) VALUES($1,$2,'tool_action_authorization',$3,$4,'Synthetic decision',$5,$6)")
        .bind(interaction).bind(&label[..12]).bind(agent).bind(format!("user:{owner}"))
        .bind(json!([{"id":"deny","label":"No"},{"id":"allow","label":"Yes"}]))
        .bind(json!({"idempotency_key":format!("authorization:{permit}"),"authorization_request_id":permit}))
        .execute(&pool).await.unwrap();
    let rejected = successful(decision(&owner_jwt, "reject")).await;
    assert_eq!(rejected["status"], "rejected");
    assert_eq!(rejected["rejection_reason"], "declined");
    assert_eq!(
        successful(decision(&owner_jwt, "reject")).await["status"],
        "rejected"
    );
    assert_eq!(
        decision(&owner_jwt, "approve")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT status='denied' AND wake_due_at IS NOT NULL
        AND encrypted_arguments IS NULL FROM public.service_action_authorizations WHERE id=$1"
        )
        .bind(permit)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "DELETE FROM public.messenger_interactions
        WHERE id=$1 RETURNING resolution->>'option_id'"
        )
        .bind(interaction)
        .fetch_one(&pool)
        .await
        .unwrap(),
        "deny"
    );
    cancellation.cancel();
    server.await.unwrap();

    for (table, field, keys) in [
        ("mail_outbound_deliveries", "id", vec![delivery]),
        (
            "mail_inbound_receipts",
            "id",
            vec![admitted, pending, expired, unrelated],
        ),
        (
            "service_action_authorizations",
            "id",
            vec![permit, old_permit],
        ),
        (
            "work",
            "id",
            vec![work, archived_work, wrong_direction, other_work],
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM public.{table} WHERE {field}=ANY($1)")))
            .bind(keys)
            .execute(&pool)
            .await
            .unwrap();
    }
    for (table, field, keys) in [
        (
            "messenger_messages",
            "connection_id",
            vec![connection, other_connection],
        ),
        ("connections", "id", vec![connection, other_connection]),
        ("services", "id", vec![service]),
        ("agents", "id", vec![agent, other_agent]),
        ("titles", "id", vec![title]),
        (
            "assignments",
            "role_id",
            vec![mail_role, denied_role, global_role],
        ),
        (
            "role_privileges",
            "role_id",
            vec![mail_role, denied_role, global_role],
        ),
        ("roles", "id", vec![mail_role, denied_role, global_role]),
        ("users", "id", vec![owner, other, admin, denied]),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM public.{table} WHERE {field}=ANY($1)")))
            .bind(keys)
            .execute(&pool)
            .await
            .unwrap();
    }
}

async fn successful(request: reqwest::RequestBuilder) -> Value {
    request
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn create_role(pool: &PgPool, code: &str, privileges: &[&str]) -> i32 {
    let role = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(code)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(sqlx::query("INSERT INTO public.role_privileges (role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code=ANY($2)")
        .bind(role).bind(privileges).execute(pool).await.unwrap().rows_affected(), privileges.len() as u64);
    role
}

async fn user(pool: &PgPool, email: String, role: i32, key: &str) -> (i32, String) {
    let id: i32 = sqlx::query_scalar("INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id")
        .bind(&email).fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(id)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    let token = encode(
        &Header::default(),
        &json!({"sub":email,"user_id":id,"role_id":role,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )
    .unwrap();
    (id, token)
}

async fn insert_agent(pool: &PgPool, title: i32, owner: i32, code: &str) -> i32 {
    sqlx::query_scalar("INSERT INTO public.agents(user_id,title_id,code,first_name,last_name) VALUES($1,$2,$3,'Synthetic','Journal') RETURNING id")
        .bind(owner).bind(title).bind(code).fetch_one(pool).await.unwrap()
}

async fn account(pool: &PgPool, service: i32, agent: i32) -> i32 {
    sqlx::query_scalar("INSERT INTO public.connections(service_id,agent_id,active) VALUES($1,$2,true) RETURNING id")
        .bind(service).bind(agent).fetch_one(pool).await.unwrap()
}

async fn receipt(
    pool: &PgPool,
    connection: i32,
    agent: i32,
    reference: &str,
    subject: &str,
    status: &str,
    content: Option<Value>,
) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO public.mail_inbound_receipts
       (id,connection_id,agent_id,agent_label,message_ref,sender_address,subject,summary,content,known_contact,dispatch_requested,status,waiting_contexts)
       VALUES($1,$2,$3,'Synthetic Journal',$4,'sender@example.test',$5,'{\"to_addresses\":[\"receiver@example.test\"]}',$6,false,false,$7,'[]')")
        .bind(id).bind(connection).bind(agent).bind(reference).bind(subject).bind(content).bind(status)
        .execute(pool).await.unwrap();
    id
}

async fn review(
    pool: &PgPool,
    agent: i32,
    approver: i32,
    connection: i32,
    receipt: Uuid,
    expired: bool,
) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO public.service_action_authorizations
        (id,operation_key,agent_id,approver_user_id,connection_id,source,capability_kind,capability_name,
         runtime,context_key,fingerprint,configuration_fingerprint,policy_source,mode,status,policy_version,encrypted_arguments,preview,expires_at)
         VALUES($1,$2,$3,$4,$5,'mcp','tool','mail_process','internal',$6,'fixture','fixture','software','ask','pending',1,
         'SYNTHETIC_PRIVATE_AUTH_PAYLOAD','synthetic', now() + $7*interval '1 minute')")
        .bind(id).bind(id.to_string()).bind(agent).bind(approver).bind(connection)
        .bind(format!("mail-inbound:{receipt}")).bind(if expired { -1_f64 } else { 60_f64 }).execute(pool).await.unwrap();
    sqlx::query("UPDATE public.mail_inbound_receipts SET authorization_id=$1 WHERE id=$2")
        .bind(id)
        .bind(receipt)
        .execute(pool)
        .await
        .unwrap();
    id
}

async fn link(
    pool: &PgPool,
    connection: i32,
    agent: i32,
    room: &str,
    direction: &str,
    archived: bool,
) -> Uuid {
    let message = Uuid::new_v4();
    let work = Uuid::new_v4();
    sqlx::query("INSERT INTO public.messenger_messages(id,connection_id,platform,remote_message_id,direction,room_id)
        VALUES($1,$2,'mail',$3,$4,$5)")
        .bind(message).bind(connection).bind(message.to_string()).bind(direction).bind(room).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO public.work(id,label,ai,cost,agent_id,messenger_message_id,deleted_at)
        VALUES($1,'Synthetic Work',true,0,$2,$3,CASE WHEN $4 THEN now() END)",
    )
    .bind(work)
    .bind(agent)
    .bind(message)
    .bind(archived)
    .execute(pool)
    .await
    .unwrap();
    work
}
