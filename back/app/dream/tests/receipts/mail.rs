//! One real owner command, two account scopes and the leased Dream effect.
//! Only the provider's header and body responses are synthetic.
use super::*;
use crate::{
    app::{dream::events::queue, services::native_capabilities::mail::Read},
    bridge::mail::agent::{Plan, fixture},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

async fn observe(
    pool: &PgPool, key: &Encryption, agent: i32, code: &str, account: i32, uid: i32,
) -> Result<Uuid, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let identity = json!({"mailbox":"INBOX","uid_validity":203,"uid":uid});
    let reference = format!("m1_{}", URL_SAFE_NO_PAD.encode(identity.to_string()));
    let mut selector = json!({"service_code":code,"account_email":"fixture@example.test"});
    let page = json!({"mailbox":"INBOX","messages":[{"ref":reference,
        "subject":"Synthetic private subject","from_address":"sender@example.test",
        "to_addresses":["fixture@example.test"]}]});
    let search = Plan::prepare(&mut tx, key, agent, Read::Search, &selector).await.unwrap();
    search.record(&mut tx, &page).await?;
    selector["message_ref"] = json!(reference);
    let get = Plan::prepare(&mut tx, key, agent, Read::Get, &selector).await.unwrap();
    get.record(&mut tx, &json!({"ref":reference,"body_start":0,"body_end":4,"body":"text"})).await?;
    let id = sqlx::query_scalar(
        "SELECT id FROM mail_inbound_receipts WHERE connection_id=$1 AND message_ref=$2
         AND status='authorized' AND read_at IS NOT NULL AND NOT dispatch_requested AND admitted_at IS NULL",
    ).bind(account).bind(reference).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(id)
}

pub(super) async fn exercise(
    pool: &PgPool, client: &reqwest::Client, url: &str, token: &str, role: i32, user: i32, key: &Encryption,
) -> Result<(), Box<dyn std::error::Error>> {
    let name = Uuid::new_v4().simple().to_string();
    let old: Option<Option<String>> = sqlx::query_scalar("SELECT value FROM params WHERE name='llm_profile_id'")
        .fetch_optional(pool).await?;
    let (provider, model, profile, title, agent): (i32,i32,i32,i32,i32) = sqlx::query_as(
        "WITH p AS (INSERT INTO llm_providers(name,base_url,max_concurrent_calls)
           VALUES($1,'http://127.0.0.1:1/v1',1) RETURNING id),
         m AS (INSERT INTO llms(llm_provider_id,code,llm_name,label)
           SELECT id,$1,'synthetic-mail','Synthetic Mail' FROM p RETURNING id),
         f AS (INSERT INTO llm_profiles(code,label,created_at,updated_at,text_standard_llm_id)
           SELECT $1,'Synthetic Mail',now(),now(),id FROM m RETURNING id),
         t AS (INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id),
         a AS (INSERT INTO agents(code,user_id,title_id,first_name,last_name,agent_driver)
           SELECT $1,$2,id,'Synthetic','Mailbox','internal' FROM t RETURNING id)
         SELECT p.id,m.id,f.id,t.id,a.id FROM p,m,f,t,a",
    ).bind(&name).bind(user).fetch_one(pool).await?;
    sqlx::query("INSERT INTO params(name,value) VALUES('llm_profile_id',$1)
        ON CONFLICT(name) DO UPDATE SET value=excluded.value")
        .bind(profile.to_string()).execute(pool).await?;
    let (code, service, account) = fixture::account(pool,key,agent,993,465,false).await?;
    let (other_code, other_service, other) = fixture::account(pool,key,agent,993,465,false).await?;
    sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
        SELECT id,'mail_process',true,'enabled' FROM connections WHERE id IN ($1,$2)")
        .bind(account).bind(other).execute(pool).await?;
    let read = || client.get(url).bearer_auth(token);
    let catalog: Value = read().send().await?.error_for_status()?.json().await?;
    let rule = json!({"key":"mail.monitor","enabled":true,"event":"mail.inbound.admitted",
        "source":"mail","connection_id":account,"actions":["refresh_dream"],"level":"high"});
    let mut draft = json!({"revision":catalog["registry"]["revision"],"rules":[rule]});
    let publish = |body: &Value| client.put(url).bearer_auth(token).json(body);
    for (field, invalid) in [("level",json!("immediate")),
            ("connection_id",Value::Null),("connection_id",json!(0)),("actions",json!(["revalidate_files"]))] {
        let mut bad = draft.clone();
        bad["rules"][0][field] = invalid;
        assert_eq!(publish(&bad).send().await?.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    for level in ["high", "normal", "low"] {
        let mut valid = draft.clone();
        valid["rules"][0]["level"] = json!(level);
        let result: Value = client.post(format!("{url}/simulate")).bearer_auth(token)
            .json(&json!({"draft":valid,"event":"mail.inbound.admitted","source":"mail","connection_id":account}))
            .send().await?.error_for_status()?.json().await?;
        assert_eq!(result["actions"][0]["level"], level);
        assert_eq!(result["actions"][0]["action"], "refresh_dream");
    }
    for (connection, count) in [(account,1),(other,0)] {
        let simulated: Value = client.post(format!("{url}/simulate")).bearer_auth(token)
            .json(&json!({"draft":draft,"event":"mail.inbound.admitted","source":"mail","connection_id":connection}))
            .send().await?.error_for_status()?.json().await?;
        assert_eq!(simulated["actions"].as_array().unwrap().len(), count);
    }
    let published: Value = publish(&draft).send().await?.error_for_status()?.json().await?;
    draft["revision"] = published["revision"].clone();
    let first = observe(pool,key,agent,&code,account,1).await?;
    let second = observe(pool,key,agent,&code,account,2).await?;
    let blocked = observe(pool,key,agent,&code,account,3).await?;
    let reserved = observe(pool,key,agent,&code,account,4).await?;
    let elsewhere = observe(pool,key,agent,&other_code,other,1).await?;
    let journal = format!("{}/mail/inbound",url.strip_suffix("/dream/events").unwrap());
    let admit = |id: Uuid| client.post(format!("{journal}/{id}/admit")).bearer_auth(token)
        .json(&json!({"paused":true}));
    for privilege in ["MAIL_EDIT","WORK_EDIT"] {
        assert_eq!(admit(first).send().await?.status(),StatusCode::FORBIDDEN);
        sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code=$2")
            .bind(role).bind(privilege).execute(pool).await?;
    }
    sqlx::query("UPDATE mail_inbound_receipts SET status='blocked' WHERE id=$1")
        .bind(blocked).execute(pool).await?;
    assert_eq!(admit(blocked).send().await?.status(),StatusCode::NOT_FOUND);
    sqlx::query("UPDATE mail_inbound_receipts SET dispatch_requested=true WHERE id=$1")
        .bind(reserved).execute(pool).await?;
    assert_eq!(admit(reserved).send().await?.status(),StatusCode::CONFLICT);
    sqlx::query("ALTER TABLE dream_event_deliveries ADD CONSTRAINT test_mail_reject
        CHECK(rule_key <> 'mail.monitor') NOT VALID").execute(pool).await?;
    assert_eq!(admit(first).send().await?.status(),StatusCode::INTERNAL_SERVER_ERROR);
    sqlx::query("ALTER TABLE dream_event_deliveries DROP CONSTRAINT test_mail_reject").execute(pool).await?;
    let counts = || sqlx::query_as::<_, (i64,i64,i64)>(
        "SELECT (SELECT count(*) FROM work WHERE agent_id=$1),
         (SELECT count(*) FROM mail_inbound_receipts WHERE agent_id=$1 AND status='admitted'),
         (SELECT count(*) FROM dream_event_occurrences WHERE agent_id=$1)",
    ).bind(agent).fetch_one(pool);
    assert_eq!(counts().await?,(0,0,0));
    let (a,b) = tokio::join!(admit(first).send(),admit(first).send());
    let (a,b) = (a?,b?);
    let mut statuses = [a.status().as_u16(),b.status().as_u16()];
    statuses.sort();
    assert_eq!(statuses,[200,201]);
    let confirmed: Value = a.json().await?;
    assert_eq!(confirmed,b.json::<Value>().await?);
    let detail: Value = client.get(format!("{journal}/{first}")).bearer_auth(token)
        .send().await?.error_for_status()?.json().await?;
    assert_eq!(detail["work_uri"],confirmed["work_uri"]);
    assert!(detail["admitted_at"].is_string());
    assert_eq!(counts().await?,(1,1,1));
    assert_eq!(admit(elsewhere).send().await?.status(),StatusCode::CREATED);
    assert_eq!(counts().await?,(2,2,1));
    sqlx::query("UPDATE work SET deleted_at=clock_timestamp()
        WHERE id=(SELECT work_id FROM mail_inbound_receipts WHERE id=$1)")
        .bind(elsewhere).execute(pool).await?;
    assert_eq!(admit(elsewhere).send().await?.status(),StatusCode::NOT_FOUND);
    assert_eq!(counts().await?,(2,2,1));
    // Retargeting the same rule key must freeze the old delivery.
    draft["rules"][0]["connection_id"] = json!(other);
    let published: Value = publish(&draft).send().await?.error_for_status()?.json().await?;
    let mut tx = pool.begin().await?;
    assert!(queue::claim(&mut tx,Uuid::new_v4(),30).await?.is_none());
    tx.rollback().await?;
    draft["revision"] = published["revision"].clone();
    draft["rules"][0]["connection_id"] = json!(account);
    publish(&draft).send().await?.error_for_status()?;
    for (id, expected) in [(first,"success"),(second,"skipped")] {
        if id == second {
            assert_eq!(admit(id).send().await?.status(),StatusCode::CREATED);
        }
        let mut tx = pool.begin().await?;
        let lease = Uuid::new_v4();
        let delivery = queue::claim(&mut tx,lease,30).await?.unwrap();
        tx.commit().await?;
        if id == second {
            sqlx::query("UPDATE connection_function_state SET enabled=false,state='disabled'
                WHERE connection_id=$1 AND function_name='mail_process'").bind(account).execute(pool).await?;
        }
        let mut tx = pool.begin().await?;
        assert!(queue::apply(&mut tx,&delivery,lease,Some(key),
            &mut crate::app::dream::events::Batch::new(None)).await.unwrap());
        tx.commit().await?;
        let status: (String,Option<String>) = sqlx::query_as(
            "SELECT d.status,d.reason FROM dream_event_deliveries d JOIN dream_event_occurrences e
             ON e.id=d.occurrence_id WHERE e.resource_key=$1 AND e.connection_id=$2 AND d.priority=1 AND d.attempts=1",
        ).bind(id).bind(account).fetch_one(pool).await?;
        assert_eq!(status,(expected.to_owned(),(id==second).then(||"access_lost".to_owned())));
    }
    assert_eq!(admit(first).send().await?.status(),StatusCode::NOT_FOUND);
    assert_eq!(counts().await?,(3,3,2));
    let history = client.get(format!("{url}/deliveries")).bearer_auth(token)
        .send().await?.error_for_status()?.text().await?;
    for private in ["Synthetic private subject","fixture@example.test","m1_", &first.to_string()] {
        assert!(!history.contains(private));
    }
    sqlx::query("DELETE FROM dream_event_deliveries d USING dream_event_occurrences e
        WHERE d.occurrence_id=e.id AND e.agent_id=$1").bind(agent).execute(pool).await?;
    sqlx::query("DELETE FROM dream_event_occurrences WHERE agent_id=$1").bind(agent).execute(pool).await?;
    sqlx::query("DELETE FROM mail_inbound_receipts WHERE agent_id=$1").bind(agent).execute(pool).await?;
    sqlx::query("DELETE FROM work WHERE agent_id=$1").bind(agent).execute(pool).await?;
    sqlx::query("DELETE FROM connection_function_state WHERE connection_id IN ($1,$2)")
        .bind(account).bind(other).execute(pool).await?;
    fixture::cleanup(pool,service,account).await?;
    fixture::cleanup(pool,other_service,other).await?;
    sqlx::query("DELETE FROM agents WHERE id=$1").bind(agent).execute(pool).await?;
    sqlx::query("DELETE FROM titles WHERE id=$1").bind(title).execute(pool).await?;
    if let Some(value) = old {
        sqlx::query("UPDATE params SET value=$1 WHERE name='llm_profile_id'").bind(value).execute(pool).await?;
    } else {
        sqlx::query("DELETE FROM params WHERE name='llm_profile_id'").execute(pool).await?;
    }
    sqlx::query("DELETE FROM llm_profiles WHERE id=$1").bind(profile).execute(pool).await?;
    sqlx::query("DELETE FROM llms WHERE id=$1").bind(model).execute(pool).await?;
    sqlx::query("DELETE FROM llm_providers WHERE id=$1").bind(provider).execute(pool).await?;
    sqlx::query("DELETE FROM role_privileges rp USING privileges p WHERE rp.role_id=$1
        AND rp.privilege_id=p.id AND p.code IN ('MAIL_EDIT','WORK_EDIT')")
        .bind(role).execute(pool).await?;
    Ok(())
}
