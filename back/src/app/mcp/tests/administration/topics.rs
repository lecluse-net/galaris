use super::*;

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    role: i32,
    session: &str,
    approvals: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('topic','Topics','','{}') ON CONFLICT(code) DO NOTHING").execute(pool).await?;
    let account:i32=sqlx::query_scalar("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='topic' RETURNING id").bind(agent).fetch_one(pool).await?;
    let inserted:Vec<i32>=sqlx::query_scalar("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='TOPIC_EDIT' ON CONFLICT DO NOTHING RETURNING privilege_id").bind(role).fetch_all(pool).await?;
    let title = format!("Synthetic topic {}", Uuid::new_v4());
    let mut ids = Vec::new();
    for label in [title.as_str(), "Target"] {
        let created = response(
            legacy(
                client,
                url,
                token,
                "tools/call",
                json!({"name":"topic_create","arguments":{"title":label,"keywords":null}}),
            ),
            StatusCode::OK,
        )
        .await;
        assert_eq!(created["result"]["isError"], false, "{created}");
        ids.push(created["result"]["structuredContent"]["id"].clone());
    }
    let source: Uuid = serde_json::from_value(ids[0].clone()).unwrap();
    let target: Uuid = serde_json::from_value(ids[1].clone()).unwrap();
    let page = response(
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"topic_list","arguments":{"search":title}}),
        ),
        StatusCode::OK,
    )
    .await;
    let item = &page["result"]["structuredContent"]["items"][0];
    assert_eq!(item["id"], json!(source), "{page}");
    let work = Uuid::new_v4();
    sqlx::query("INSERT INTO work(id,label,objective,ai,cost,topic_id,agent_id) VALUES($1,'Topic work','Fixture',TRUE,0,$2,$3)").bind(work).bind(source).bind(agent).execute(pool).await?;
    let members = response(
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"topic_items_list","arguments":{"topic_id":source}}),
        ),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        members["result"]["structuredContent"]["items"][0]["item_id"],
        json!(work),
        "{members}"
    );
    for (name, args) in [
        (
            "topic_update",
            json!({"topic_id":source,"expected_revision":item["revision"],"title":"Edited","keywords":["one","one"]}),
        ),
        (
            "topic_item_move",
            json!({"source_topic_id":source,"target_topic_id":target,"item_type":"work","item_id":work}),
        ),
        (
            "topic_split",
            json!({"source_topic_id":target,"title":"Split","items":[{"item_type":"work","item_id":work}]}),
        ),
        (
            "topic_merge",
            json!({"source_topic_id":source,"target_topic_id":target}),
        ),
    ] {
        let call = |meta: Value| {
            legacy(
                client,
                url,
                token,
                "tools/call",
                json!({"name":name,"arguments":args,"_meta":meta}),
            )
        };
        let pending = response(call(json!({})), StatusCode::OK).await;
        let meta = &pending["result"]["_meta"];
        let ticket = meta["galaris.authorization/v1"]["request_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{name} {pending}"));
        assert_eq!(
            response(
                client
                    .post(format!("{approvals}/{ticket}/answer"))
                    .bearer_auth(session)
                    .json(&json!({"approved":true})),
                StatusCode::OK
            )
            .await["accepted"],
            true
        );
        let done = response(call(meta.clone()), StatusCode::OK).await;
        assert_eq!(done["result"]["isError"], false, "{name} {done}");
        let result = &done["result"]["structuredContent"];
        if name == "topic_update" {
            assert_eq!(result["title"], "Edited");
            assert_eq!(result["keywords"], json!(["one"]));
        } else if name == "topic_item_move" {
            assert_eq!(result["item"]["topic_id"], json!(target));
        } else if name == "topic_split" {
            assert_eq!(result["reassigned_work_items"], 1);
            let attached: Uuid = sqlx::query_scalar("SELECT topic_id FROM work WHERE id=$1")
                .bind(work)
                .fetch_one(pool)
                .await?;
            assert_eq!(result["topic"]["id"], json!(attached));
        } else {
            assert_eq!(result["topic"]["id"], json!(target));
            assert!(
                sqlx::query_scalar::<_, bool>(
                    "SELECT deleted_at IS NOT NULL FROM topics WHERE id=$1"
                )
                .bind(source)
                .fetch_one(pool)
                .await?
            );
        }
        assert_eq!(
            response(call(meta.clone()), StatusCode::OK).await["result"],
            done["result"]
        );
    }
    sqlx::query("DELETE FROM work WHERE id=$1")
        .bind(work)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM service_action_authorizations WHERE connection_id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM connections WHERE id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM role_privileges WHERE role_id=$1 AND privilege_id=ANY($2)")
        .bind(role)
        .bind(inserted)
        .execute(pool)
        .await?;
    Ok(())
}
