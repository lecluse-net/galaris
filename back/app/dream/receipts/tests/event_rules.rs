use super::*;
use axum::response::IntoResponse;
use crate::app::dream::events::{Batch, Engine, FILE_CREATED, FILE_RENAMED, queue};

pub(super) async fn journey(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    token: &str,
    role: i32,
    user: i32,
    events: &Engine,
    key: &Encryption,
) -> Result<(), Box<dyn std::error::Error>> {
    let url = format!("{}/events", base.split("/receipts").next().unwrap());
    let read = || client.get(&url).bearer_auth(token);
    let diagnostics = || client.get(format!("{url}/diagnostics?page_size=500")).bearer_auth(token);
    let trace = |query: &str| client.get(format!("{url}/trace?{query}")).bearer_auth(token);
    let publish = |rules: &Value| client.put(&url).bearer_auth(token).json(rules);
    assert_eq!(read().send().await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(diagnostics().send().await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(trace("errors_only=true").send().await?.status(), StatusCode::FORBIDDEN);
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code='DREAM_CONFIG_ACCESS'",
    )
    .bind(role)
    .execute(pool)
    .await?;
    let original: Value = read().send().await?.error_for_status()?.json().await?;
    let initial: Value = diagnostics().send().await?.error_for_status()?.json().await?;
    assert_eq!(initial["items"], json!([]));
    for level in ["high", "normal", "low"] {
        assert_eq!(initial["queue"][level]["total"], 0);
        assert!(initial["queue"][level]["p95_ms"].is_null());
    }
    let revision = original["registry"]["revision"].as_i64().unwrap();
    // Each optional SQL predicate can be used without the others. All
    // routes, including unfiltered traces, require the same admin grants.
    for query in ["page=1", "rule_key=refresh", "event_type=file.created",
        "rule_key=refresh&event_type=file.created&action=refresh_dream", "errors_only=true&page_size=501",
        "source=file_share&page_size=3", "level=immediate"] {
        let response: Value = trace(query).send().await?.error_for_status()?.json().await?;
        assert_eq!(response["total"], 0);
        assert_eq!(response["items"], json!([]));
    }
    assert_eq!(
        trace("level=invalid").send().await?.status(),
        StatusCode::BAD_REQUEST
    );
    for query in [
        "page=0",
        "page_size=-1",
        "page=9223372036854775807&page_size=3",
    ] {
        assert_eq!(
            trace(query).send().await?.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{query}"
        );
    }
    let mut draft = json!({"revision":revision,"rules":[
        {"key":"wake","event":"file.created","level":"immediate","enabled":true,"actions":["wake_dream"]},
        {"key":"refresh","event":"file.created","level":"high","enabled":true,
         "source":"file_share","actions":["revalidate_files","refresh_dream"]},
        {"key":"rename","event":"file.renamed","level":"immediate","enabled":true,"actions":["wake_dream"]},
        {"key":"observer","event":"file.created","level":"low","enabled":true,
         "observe_only":true,"actions":["refresh_dream"]}
    ]});
    assert_eq!(
        publish(&draft).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    let simulation: Value = client
        .post(format!("{url}/simulate"))
        .bearer_auth(token)
        .json(&json!({"draft":draft,"event":"file.created","source":"file_share"}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(simulation["actions"].as_array().unwrap().len(), 4);
    assert_eq!(simulation["actions"][3]["observe_only"], true);
    let unchanged: Value = read().send().await?.error_for_status()?.json().await?;
    assert_eq!(unchanged, original);
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code='DREAM_EDIT'",
    )
    .bind(role)
    .execute(pool)
    .await?;
    let mut invalid = draft.clone();
    invalid["rules"][1]["actions"] = json!(["wake_dream"]);
    assert_eq!(
        publish(&invalid).send().await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // A malformed revision must never be acknowledged by a renewal.
    let broken: i32 = sqlx::query_scalar(
        "INSERT INTO dream_event_rulesets(id,rules) VALUES($1,$2) RETURNING id",
    ).bind(revision as i32 + 1).bind(&invalid["rules"]).fetch_one(pool).await?;
    assert!(events.refresh(pool).await.is_err());
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM dream_event_instances WHERE revision=$1)",
    ).bind(broken).fetch_one(pool).await?);
    sqlx::query("DELETE FROM dream_event_rulesets WHERE id=$1").bind(broken).execute(pool).await?;

    // A peer that missed the notice catches up on its normal renewal.
    let peer = Engine::load(pool).await?;
    assert_eq!(publish(&draft).send().await?.status(), StatusCode::ACCEPTED);
    peer.refresh(pool).await?;
    let synced: Value = read().send().await?.error_for_status()?.json().await?;
    assert_eq!(synced["propagation"]["state"], "active");
    assert_eq!(synced["propagation"]["instances"], 2);
    let stopped = CancellationToken::new();
    stopped.cancel();
    peer.maintain(pool.clone(), stopped).await;
    assert_eq!(publish(&draft).send().await?.status(), StatusCode::CONFLICT);
    let file = Uuid::new_v4();
    let prepare = |kind: &str| {
        let mut batch = Batch::new(Some(axum::Extension(events.clone())));
        batch.record(kind, "file_share", file, Some(file), Some(user));
        batch
    };
    prepare(FILE_RENAMED).commit(pool.begin().await?).await.unwrap();
    let mut failed = pool.begin().await?;
    assert!(
        sqlx::query("SELECT 1/0")
            .execute(&mut *failed)
            .await
            .is_err()
    );
    let mut published = false;
    let admission = prepare(FILE_CREATED)
        .commit_with(failed, |tx| {
            published = true;
            async { Ok(tx.commit().await?) }
        })
        .await;
    assert!(admission.is_err());
    assert!(!published);
    let mut cancelled = prepare(FILE_CREATED);
    cancelled.record(FILE_CREATED, "file_share", file, Some(file), Some(user));
    let publication = cancelled
        .commit_with(pool.begin().await?, |_tx| async {
            Err(ApiError::new(StatusCode::INSUFFICIENT_STORAGE, "Synthetic storage failure"))
        })
        .await;
    assert_eq!(publication.unwrap_err().into_response().status(), StatusCode::INSUFFICIENT_STORAGE);
    let state: Value = read().send().await?.error_for_status()?.json().await?;
    assert_eq!(state["direct"]["launched"], 1);
    assert_eq!(state["observations"][0]["count"], 0);
    let history = || {
        client
            .get(format!("{url}/deliveries?page_size=500"))
            .bearer_auth(token)
    };
    let empty: Value = history().send().await?.error_for_status()?.json().await?;
    assert_eq!(empty["total"], 0);
    let rolled_back: Value = diagnostics().send().await?.error_for_status()?.json().await?;
    assert_eq!(rolled_back["duplicates_local"], 0);
    for _ in 0..2 {
        prepare(FILE_CREATED).commit(pool.begin().await?).await.unwrap();
    }
    let pending: Value = history().send().await?.error_for_status()?.json().await?;
    assert_eq!(pending["total"], 2);
    assert_eq!(pending["queue"]["high"]["ready"], 2);
    assert_eq!(pending["queue"]["low"]["ready"], 0);
    let stats: Value = diagnostics().send().await?.error_for_status()?.json().await?;
    assert_eq!(stats["duplicates_local"], 1);
    assert_eq!(stats["total"], 2);
    assert_eq!(stats["queue"]["high"]["ready"], 2);
    assert_eq!(stats["items"][0]["action"], "refresh_dream");
    assert_eq!(stats["items"][1]["action"], "revalidate_files");
    assert!(stats["items"].as_array().unwrap().iter().all(|row| row["metrics"]["ready"] == 1));
    assert!(!stats.to_string().contains(&file.to_string()));
    let state: Value = read().send().await?.error_for_status()?.json().await?;
    assert_eq!(state["observations"][0]["count"], 2);
    for item in pending["items"].as_array().unwrap() {
        assert_eq!(item["level"], "high");
        assert_eq!(item["status"], "pending");
        assert!(item.get("recipient_id").is_none());
        assert!(item.get("resource_key").is_none());
    }
    let stale = prepare(FILE_RENAMED);
    draft["revision"] = json!(revision + 1);
    draft["rules"][1]["enabled"] = json!(false);
    draft["rules"][2]["observe_only"] = json!(true);
    publish(&draft).send().await?.error_for_status()?;
    stale.commit(pool.begin().await?).await.unwrap();
    let state: Value = read().send().await?.error_for_status()?.json().await?;
    assert_eq!(state["direct"]["launched"], 3);
    assert_eq!(state["observations"][0]["count"], 0);
    assert_eq!(state["observations"][1]["count"], 0);
    let mut tx = pool.begin().await?;
    assert!(queue::claim(&mut tx, Uuid::new_v4(), 60).await?.is_none());
    tx.rollback().await?;
    draft["revision"] = json!(revision + 2);
    draft["rules"][1]["enabled"] = json!(true);
    publish(&draft).send().await?.error_for_status()?;
    let lease = Uuid::new_v4();
    let claimed = queue::claim(&mut *pool.acquire().await?, lease, 60).await?.unwrap();
    assert!(!claimed.retry_due);
    draft["revision"] = json!(revision + 3);
    draft["rules"][1]["observe_only"] = json!(true);
    publish(&draft).send().await?.error_for_status()?;
    let mut tx = pool.begin().await?;
    assert!(!queue::apply(&mut tx, &claimed, lease, None, &mut Batch::new(None)).await.unwrap());
    queue::settle(&mut tx, claimed.id, lease, 1, true).await?;
    assert!(queue::claim(&mut tx, Uuid::new_v4(), 60).await?.is_none());
    tx.commit().await?;
    prepare(FILE_RENAMED).commit(pool.begin().await?).await.unwrap();
    let state: Value = read().send().await?.error_for_status()?.json().await?;
    assert_eq!(state["observations"][2]["count"], 1);
    assert_eq!(state["direct"]["launched"], 3);
    let frozen: Value = history().send().await?.error_for_status()?.json().await?;
    assert_eq!(frozen["queue"]["high"]["suspended"], 2);
    let stats: Value = diagnostics().send().await?.error_for_status()?.json().await?;
    assert_eq!(stats["queue"]["high"]["suspended"], 2);
    assert_eq!(stats["queue"]["high"]["oldest_ready_seconds"], Value::Null);
    assert!(frozen["items"].as_array().unwrap().iter().all(|d| d["suspended"] == true && d["attempts"] == 0));
    draft["revision"] = json!(revision + 4);
    draft["rules"][1]["observe_only"] = json!(false);
    draft["rules"][1]["source"] = json!("project");
    publish(&draft).send().await?.error_for_status()?;
    assert!(queue::claim(&mut *pool.acquire().await?, Uuid::new_v4(), 60).await?.is_none());
    draft["revision"] = json!(revision + 5);
    draft["rules"][1]["source"] = json!("file_share");
    draft["rules"][1]["level"] = json!("low");
    publish(&draft).send().await?.error_for_status()?;
    let resumed: Value = history().send().await?.error_for_status()?.json().await?;
    assert_eq!(resumed["queue"]["high"]["ready"], 2);
    assert_eq!(resumed["queue"]["low"]["ready"], 0);
    let occurrence = resumed["items"][0]["occurrence_id"].as_str().unwrap();
    let siblings: Value = trace(&format!("occurrence_id={occurrence}&page_size=500"))
        .send().await?.error_for_status()?.json().await?;
    assert_eq!(siblings["total"], 2);
    assert_eq!(siblings["items"].as_array().unwrap().len(), 2);
    for row in siblings["items"].as_array().unwrap() {
        assert_eq!(row["ruleset_id"], revision + 1);
        assert_eq!(row["level"], "high");
        assert_eq!(row["original"]["source"], "file_share");
        assert_eq!(row["original"]["actions"], draft["rules"][1]["actions"]);
        assert!(row.get("recipient_id").is_none());
    }
    assert!(!siblings.to_string().contains(&file.to_string()));
    let branch = "rule_key=refresh&event_type=file.created&action=refresh_dream&level=high&source=file_share";
    let single: Value = trace(branch).send().await?.error_for_status()?.json().await?;
    assert_eq!(single["total"], 1);
    assert_eq!(single["items"][0]["action"], "refresh_dream");
    let filtered: Value = trace("action=refresh_dream&page_size=501")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(filtered["page_size"], 501);
    assert_eq!(filtered["items"], single["items"]);
    let immediate: Value = trace("level=immediate")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(immediate["total"], 0);
    for query in [branch.replace("high","low"), branch.replace("file_share","project"),
        format!("receipt_id={}", Uuid::new_v4()), format!("occurrence_id={}", Uuid::new_v4())]
    {
        let absent: Value = trace(&query).send().await?.error_for_status()?.json().await?;
        assert_eq!(absent["total"], 0);
        assert_eq!(absent["items"], json!([]));
    }
    let second: Value = trace("event_type=file.created&rule_key=refresh&page=2&page_size=10")
        .send().await?.error_for_status()?.json().await?;
    assert_eq!(second["total"], 2);
    assert_eq!(second["items"], json!([]));
    let mut tx = pool.begin().await?;
    let lease = Uuid::new_v4();
    let id = queue::claim(&mut tx, lease, 60).await?.unwrap().id;
    queue::settle(&mut tx, id, lease, 1, false).await?;
    tx.commit().await?;
    let errors: Value = trace("errors_only=true").send().await?.error_for_status()?.json().await?;
    assert_eq!(errors["total"], 1);
    assert_eq!(errors["items"][0]["id"], json!(id));
    let retry = || {
        client
            .post(format!("{url}/deliveries/{id}/retry"))
            .bearer_auth(token)
    };
    // Editing settings elsewhere does not confer access to the event registry.
    // Revoke only configuration access under the same token, leaving edit intact.
    let current: Value = read().send().await?.error_for_status()?.json().await?;
    let registry = &current["registry"];
    sqlx::query("DELETE FROM role_privileges rp USING privileges p
        WHERE rp.role_id=$1 AND p.id=rp.privilege_id AND p.code='DREAM_CONFIG_ACCESS'")
        .bind(role).execute(pool).await?;
    for request in [
        read(),
        history(),
        diagnostics(),
        trace("errors_only=true"),
        publish(registry),
        retry(),
        client.post(format!("{url}/rules/refresh/suspend")).bearer_auth(token)
            .json(&json!({"revision":registry["revision"]})),
        client.post(format!("{url}/rules/refresh/resume")).bearer_auth(token)
            .json(&json!({"revision":registry["revision"]})),
    ] {
        assert_eq!(request.send().await?.status(), StatusCode::FORBIDDEN);
    }
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code='DREAM_CONFIG_ACCESS'")
        .bind(role).execute(pool).await?;
    let restored: Value = read().send().await?.error_for_status()?.json().await?;
    assert_eq!(&restored["registry"], registry);
    retry().send().await?.error_for_status()?;
    assert_eq!(retry().send().await?.status(), StatusCode::CONFLICT);
    let cleared: Value = trace("errors_only=true").send().await?.error_for_status()?.json().await?;
    assert_eq!(cleared["total"], 0);
    let mut tx = pool.begin().await?;
    for _ in 0..2 {
        let lease = Uuid::new_v4();
        let delivery = queue::claim(&mut tx, lease, 60).await?.unwrap();
        assert!(!delivery.retry_due, "A manual retry or interruption has no timer");
        assert!(queue::apply(&mut tx, &delivery, lease, None, &mut Batch::new(None)).await.unwrap());
    }
    assert!(queue::claim(&mut tx, Uuid::new_v4(), 60).await?.is_none());
    tx.commit().await?;
    let complete: Value = history().send().await?.error_for_status()?.json().await?;
    assert!(
        complete["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["status"] == "success")
    );
    super::mail::exercise(pool, client, &url, token, role, user, key).await?;
    let mut tx = pool.begin().await?;
    sqlx::query(
        "DELETE FROM dream_event_deliveries d USING dream_event_occurrences e
        WHERE d.occurrence_id=e.id AND e.resource_key=$1",
    )
    .bind(file)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM dream_event_occurrences WHERE resource_key=$1")
        .bind(file)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM dream_event_rulesets WHERE published_by=$1")
        .bind(user)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}
