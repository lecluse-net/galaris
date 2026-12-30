use super::*;

pub(in crate::app::process) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    api: &str,
    agent: i32,
    other: i32,
    [owner, editor, stranger]: [&str; 3],
) {
    let base = format!("{api}/processes/internal/definitions");
    let code = format!("write-{}", Uuid::new_v4());
    let endpoint = format!("{base}/{code}");
    let xml = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:prior">
        <process id="example" isExecutable="true">
            <startEvent id="begin"/><endEvent id="finish"/>
            <sequenceFlow id="go" sourceRef="begin" targetRef="finish"/>
        </process></definitions>"#;
    let create =
        |token: &str, data: &Value| client.post(&base).bearer_auth(token).json(data).send();
    let update =
        |token: &str, data: Value| client.put(&endpoint).bearer_auth(token).json(&data).send();
    let mut payload = json!({"agent_id":agent,"title":"  New process  ","description":"Draft","code":code,
        "xml":xml,"imports":{},"location":"first.bpmn"});
    for token in [editor, stranger] {
        assert_eq!(
            create(token, &payload).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    payload["owner_id"] = json!(other);
    assert_eq!(
        create(owner, &payload).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    payload["owner_id"] = Value::Null;
    let (a, b) = tokio::join!(create(owner, &payload), create(owner, &payload));
    let (a, b) = (a.unwrap(), b.unwrap());
    let (created, duplicate) = if a.status().is_success() {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(created.status(), StatusCode::CREATED);
    assert_eq!(duplicate.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let initial = created.json::<Value>().await.unwrap();
    assert_eq!(initial["title"], "New process");
    assert_eq!(initial["owner"]["is_current_user"], true);
    assert_eq!(initial["lock_version"], 1);
    assert_eq!(initial["revision"], 1);
    assert_eq!(initial["xml"], xml);
    let id = initial["id"].as_i64().unwrap() as i32;
    let metadata = json!({"title":"Renamed","expected_revision":1,"xml":xml});
    assert_eq!(
        update(editor, metadata.clone()).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,user_id,can_write)
        SELECT gen_random_uuid(),share_id,$2,true FROM public.process_definitions WHERE id=$1",
    )
    .bind(id)
    .bind(other)
    .execute(pool)
    .await
    .unwrap();
    let renamed = update(editor, metadata)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(renamed["revision"], 1);
    assert_eq!(renamed["lock_version"], 2);
    assert_eq!(renamed["description"], "Draft");
    assert_eq!(renamed["location"], "first.bpmn");
    assert_eq!(renamed["can_manage"], false);
    assert_eq!(
        update(
            editor,
            json!({"expected_revision":1,"xml":"<broken/>","title":"Lost"})
        )
        .await
        .unwrap()
        .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let graph = json!({"nodes":[{"id":"s","kind":"start","title":"Begin"},{"id":"e","kind":"end"}],
        "flows":[{"id":"link","source":"s","target":"e"}]});
    let save = json!({"expected_revision":1,"graph":graph});
    let saved = update(editor, save.clone())
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(saved["revision"], 2);
    assert_eq!(saved["lock_version"], 3);
    assert_eq!(saved["title"], "Renamed");
    assert_eq!(saved["target_namespace"], "urn:prior");
    assert_eq!(saved["location"], "first.bpmn");
    assert_eq!(saved["graph"]["nodes"][0]["title"], "Begin");
    assert_eq!(
        update(owner, save).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let first:(String,Option<i32>)=sqlx::query_as("SELECT bpmn_xml,author_agent_id FROM public.process_definition_revisions WHERE process_id=$1 AND revision=1")
        .bind(id).fetch_one(pool).await.unwrap();
    assert_eq!(first, (xml.to_owned(), None));

    let imported=xml.replace("<process ",r#"<import namespace="urn:dependency" location="dependency.bpmn" importType="http://www.omg.org/spec/BPMN/20100524/MODEL"/><process "#);
    let sources = json!({"location":"first.bpmn","imports":{"dependency.bpmn":xml.replace("urn:prior","urn:dependency")}});
    sqlx::query("WITH saved AS (UPDATE public.process_definitions SET bpmn_xml=$2,revision=3 WHERE id=$1 RETURNING id)
        INSERT INTO public.process_definition_revisions(id,process_id,revision,bpmn_xml,bpmn_sources)
        SELECT gen_random_uuid(),id,3,$2,$3 FROM saved").bind(id).bind(&imported).bind(&sources).execute(pool).await.unwrap();
    for change in [
        json!({"expected_revision":3,"graph":graph}),
        json!({"expected_revision":3,"xml":imported,"imports":{}}),
    ] {
        assert_eq!(
            update(owner, change).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let preserved = update(
        owner,
        json!({"expected_revision":3,"xml":imported,"description":"Preserved"}),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json::<Value>()
    .await
    .unwrap();
    assert_eq!(preserved["imports"], sources["imports"]);
    assert_eq!(preserved["xml"], imported);
    assert_eq!(preserved["revision"], 3);
    assert_eq!(preserved["description"], "Preserved");
    let unchanged = update(
        owner,
        json!({"expected_revision":3,"xml":imported,"description":"Preserved","title":"Renamed"}),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json::<Value>()
    .await
    .unwrap();
    assert_eq!(unchanged["revision"], 3);
    assert_eq!(unchanged["imports"], sources["imports"]);
    let edited = imported.replace("<process ", "<process name=\"Updated\" ");
    let updated = update(owner, json!({"expected_revision":3,"xml":edited}))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(updated["revision"], 4);
    assert_eq!(updated["imports"], sources["imports"]);
    assert_eq!(updated["xml"], edited);

    let owned = create(
        owner,
        &json!({"title":"Agent draft","graph":graph,"agent_id":agent,"owner":"agent"}),
    )
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json::<Value>()
    .await
    .unwrap();
    assert!(owned["code"].as_str().unwrap().starts_with("proc_"));
    assert_eq!(owned["owner"]["id"], agent);
    let author:Option<i32>=sqlx::query_scalar("SELECT author_agent_id FROM public.process_definition_revisions WHERE process_id=$1 AND revision=1")
        .bind(owned["id"].as_i64().unwrap() as i32).fetch_one(pool).await.unwrap();
    assert_eq!(author, Some(agent));
    verify_calls(pool, client, api, agent, owner, editor).await;
}

async fn verify_calls(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    api: &str,
    agent: i32,
    owner: &str,
    editor: &str,
) {
    let base = format!("{api}/processes/internal/definitions");
    let child = format!("child_{}", Uuid::new_v4().simple());
    let parent = format!("parent_{}", Uuid::new_v4().simple());
    let mut graph = json!({
        "schema_version":"galaris.bpmn/v2",
        "variables":[{"name":"amount","type":"int","nullable":false}],
        "nodes":[{"id":"begin","kind":"start","inputs":["amount"]},
                 {"id":"finish","kind":"end","outputs":["amount"]}],
        "flows":[{"id":"done","source":"begin","target":"finish"}]
    });
    let create = |code: &str, diagram: &Value| {
        client
            .post(&base)
            .bearer_auth(owner)
            .json(&json!({
                "title":"Private calculation","agent_id":agent,"code":code,"graph":diagram,
            }))
            .send()
    };
    assert_eq!(
        create(&child, &graph).await.unwrap().status(),
        StatusCode::CREATED
    );
    let call = json!({"id":"invoke","kind":"call","title":"Calculate",
        "inputs":["amount"],"outputs":["amount"],"config":{"process_code":child,"direct_call":true}});
    graph["nodes"].as_array_mut().unwrap().insert(1, call);
    graph["flows"] = json!([{"id":"enter","source":"begin","target":"invoke"},
                           {"id":"done","source":"invoke","target":"finish"}]);
    let validate = |token: &str, diagram: &Value| {
        client
            .post(format!("{api}/processes/internal/validate"))
            .bearer_auth(token)
            .json(&json!({"graph":diagram}))
            .send()
    };
    let mut missing = graph.clone();
    missing["nodes"][1]["config"]["process_code"] = json!("absent_private_target");
    let inaccessible = validate(editor, &graph).await.unwrap();
    let absent = validate(editor, &missing).await.unwrap();
    assert_eq!(inaccessible.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(absent.status(), inaccessible.status());
    assert_eq!(
        absent.json::<Value>().await.unwrap(),
        inaccessible.json::<Value>().await.unwrap()
    );
    assert_eq!(
        validate(owner, &graph).await.unwrap().status(),
        StatusCode::OK
    );
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM public.process_definitions WHERE code=$1 FOR UPDATE")
        .bind(&child)
        .fetch_one(&mut *lock)
        .await
        .unwrap();
    assert_eq!(
        create(&parent, &graph).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    lock.rollback().await.unwrap();
    assert_eq!(
        create(&parent, &graph).await.unwrap().status(),
        StatusCode::CREATED
    );
    for code in [&child, &parent] {
        graph["nodes"][1]["config"]["process_code"] = json!(code);
        let response = client
            .put(format!("{base}/{child}"))
            .bearer_auth(owner)
            .json(&json!({"graph":graph,"expected_revision":1}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            response
                .text()
                .await
                .unwrap()
                .contains("Circular process call")
        );
    }
    let revision: i32 =
        sqlx::query_scalar("SELECT revision FROM public.process_definitions WHERE code=$1")
            .bind(&child)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(revision, 1);
}
