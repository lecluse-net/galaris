use super::*;

pub(in crate::app::process) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    url: &str,
    id: i32,
    xml: &str,
    [owner, editor, stranger]: [&str; 3],
) {
    let post = |path: &str, token: &str| client.post(format!("{url}/{path}")).bearer_auth(token);
    let restore = |token: &str, revision: i32, expected: i32| {
        post("restore", token)
            .json(&json!({"revision":revision,"expected_revision":expected}))
            .send()
    };
    let archive = |token: &str, query: &str| post(&format!("archive{query}"), token).send();

    assert_eq!(
        archive(stranger, "?archived=false").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        restore(stranger, 1, 2).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        archive(owner, "?confirm_call_impact=invalid")
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let reopened: Value = archive(editor, "?archived=false")
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reopened["archived"], false);
    assert_eq!(reopened["revision"], 2);
    assert!(reopened.get("imports").is_none());
    assert_eq!(
        archive(editor, "?archived=false").await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        restore(owner, 1, 2).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        restore(owner, 2, 2).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let child = xml.replace("<startEvent",r#"<extensionElements xmlns:g="https://galaris.ai/bpmn/v1">
        <g:workflow>{"schema_version":"galaris.bpmn/v2"}</g:workflow></extensionElements><startEvent"#);
    let sources = json!({"location":"saved.bpmn","imports":{}});
    sqlx::query("INSERT INTO public.process_definition_revisions(id,process_id,revision,bpmn_xml,bpmn_sources)
        VALUES(gen_random_uuid(),$1,1,$2,$3)").bind(id).bind(&child).bind(&sources).execute(pool).await.unwrap();
    let group = || {
        sqlx::query("INSERT INTO public.process_parallel_start_groups(id,process_id,revision,node_key,scope_key,receipts,correlation)
        SELECT gen_random_uuid(),id,revision,'start','test','[]','{}' FROM public.process_definitions WHERE id=$1").bind(id).execute(pool)
    };
    let pending = || {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.process_parallel_start_groups WHERE process_id=$1)",
        )
        .bind(id)
        .fetch_one(pool)
    };
    group().await.unwrap();
    assert_eq!(
        restore(owner, 1, 1).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert!(pending().await.unwrap());
    let (a, b) = tokio::join!(restore(editor, 1, 2), restore(owner, 1, 2));
    let (a, b) = (a.unwrap(), b.unwrap());
    let (saved, conflict) = if a.status().is_success() {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let saved: Value = saved.error_for_status().unwrap().json().await.unwrap();
    assert_eq!(saved["revision"], 3);
    assert_eq!(saved["lock_version"], 4);
    assert_eq!(saved["xml"], child);
    assert_eq!(saved["location"], sources["location"]);
    assert!(!pending().await.unwrap());
    group().await.unwrap();
    let unchanged: Value = restore(owner, 1, 3)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(unchanged["revision"], 3);
    assert_eq!(unchanged["lock_version"], 5);
    assert!(pending().await.unwrap());

    let code = saved["code"].as_str().unwrap();
    let caller = child.replace(r#"<sequenceFlow id="link" sourceRef="start" targetRef="end"/>"#,
        &format!(r#"<callActivity id="call" name="Review"><extensionElements xmlns:g="https://galaris.ai/bpmn/v1">
         <g:config>{{"process_code":"{code}","direct_call":true}}</g:config>
         </extensionElements></callActivity>
         <sequenceFlow id="enter" sourceRef="start" targetRef="call"/>
         <sequenceFlow id="leave" sourceRef="call" targetRef="end"/>"#));
    sqlx::query("WITH cfg AS (INSERT INTO public.share_configs(id,resource_kind)
        VALUES(gen_random_uuid(),'process') RETURNING id)
        INSERT INTO public.process_definitions(service_id,engine_process_id,label,code,bpmn_xml,owner_user_id,share_id,share_kind)
        SELECT d.service_id,d.code||'-caller','Caller',d.code||'-caller',$2,d.owner_user_id,cfg.id,'process'
        FROM public.process_definitions d,cfg WHERE d.id=$1")
        .bind(id).bind(caller).execute(pool).await.unwrap();
    let response = archive(owner, "").await.unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let impact = response.json::<Value>().await.unwrap();
    assert_eq!(impact["detail"]["callers"][0]["reason"], "archived");
    let review = impact["detail"]["review"].as_str().unwrap();
    assert_eq!(review.len(), 64);
    assert!(pending().await.unwrap());
    // The editor can write the target but has no access to this caller.
    let hidden = archive(editor, &format!("?confirm_call_impact={review}"))
        .await
        .unwrap();
    assert_eq!(hidden.status(), StatusCode::CONFLICT);
    assert_eq!(
        hidden.json::<Value>().await.unwrap()["detail"]["callers"],
        json!([])
    );
    sqlx::query("UPDATE public.process_definitions SET label='Renamed' WHERE code=$1")
        .bind(format!("{code}-caller"))
        .execute(pool)
        .await
        .unwrap();
    let stale = archive(owner, &format!("?confirm_call_impact={review}"))
        .await
        .unwrap();
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let fresh = stale.json::<Value>().await.unwrap();
    assert_eq!(fresh["detail"]["callers"][0]["title"], "Renamed");
    assert_ne!(fresh["detail"]["review"], review);
    let review = fresh["detail"]["review"].as_str().unwrap();
    assert!(pending().await.unwrap());
    let archived: Value = archive(owner, &format!("?confirm_call_impact={review}"))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(archived["archived"], true);
    assert!(!pending().await.unwrap());
    let history: Vec<i32> = sqlx::query_scalar("SELECT revision FROM public.process_definition_revisions WHERE process_id=$1 ORDER BY revision")
        .bind(id).fetch_all(pool).await.unwrap();
    assert_eq!(history, [1, 2, 3]);
}
