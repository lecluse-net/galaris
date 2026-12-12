use super::*;
use sha2::{Digest, Sha256};

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    session: &str,
    approvals: &str,
) -> Result<(), sqlx::Error> {
    for text in [false, true] {
        Box::pin(change(
            pool, client, url, token, agent, session, approvals, text,
        ))
        .await?;
    }
    Ok(())
}

async fn change(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    session: &str,
    approvals: &str,
    text: bool,
) -> Result<(), sqlx::Error> {
    let id = Uuid::new_v4();
    let (scheme, format, media, initial) = if text {
        ("document", "text", "text/html", "<p>First</p>")
    } else {
        ("data", "data", "application/json", "[]")
    };
    let uri = format!("{scheme}://{id}");
    sqlx::query("INSERT INTO share_configs(id,resource_kind) VALUES($1,'document')")
        .bind(id)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO documents(id,share_id,share_kind,title,owner_agent_id,provider_code,resource_id,content,content_hash,size_bytes,
        document_format,content_type,media_type,content_profile_version) VALUES($1,$1,'document','Numbers',$2,'native',$3,$4,$5,$6,$7,'text',$8,$9)")
        .bind(id).bind(agent).bind(id.to_string()).bind(initial).bind(hex::encode(Sha256::digest(initial))).bind(initial.len() as i64)
        .bind(format).bind(media).bind(text.then_some(1i32)).execute(pool).await?;
    let request = |name: &str, args: Value, meta: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":name,"arguments":args,"_meta":meta}),
        )
    };
    let read = |name: &str| request(name, json!({"uri":uri}), json!({}));
    for name in ["file_read", "file_info"] {
        assert_eq!(
            response(read(name), StatusCode::OK).await["result"]["isError"],
            true
        );
    }
    if !text {
        let empty = response(
            request("file_list", json!({"uri":"data://"}), json!({})),
            StatusCode::OK,
        )
        .await;
        assert!(!empty.to_string().contains(&uri));
    }
    let replace = json!({"uri":uri,"expected_revision":1,"content":if text{"<p>Alpha</p><p>First</p>"}else{"[\r\n1\r\n]"}});
    assert_eq!(
        response(
            request("file_write", replace.clone(), json!({})),
            StatusCode::OK
        )
        .await["result"]["isError"],
        true
    );
    sqlx::query("INSERT INTO share_grants(id,share_id,user_id,can_write) SELECT gen_random_uuid(),$1,user_id,true FROM agents WHERE id=$2")
        .bind(id).bind(agent).execute(pool).await?;
    for name in ["file_read", "file_info"] {
        let response = response(read(name), StatusCode::OK).await;
        assert_eq!(response["result"]["isError"], false, "{response}");
        let file: Value =
            serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(file["revision"], 1);
        if name == "file_info" {
            assert_eq!(file["lock_version"], 1);
        } else {
            assert_eq!(file["content"], initial);
        }
    }
    if !text {
        for (name, args) in [
            ("file_list", json!({"uri":"data://"})),
            ("file_search", json!({"uri":"data://","query":"Numbers"})),
        ] {
            let found = response(request(name, args, json!({})), StatusCode::OK).await;
            assert!(found.to_string().contains(&uri), "{name} {found}");
        }
    }
    for (name, args, revision) in [
        ("file_write", replace.clone(), 2),
        (
            "file_edit",
            json!({"uri":uri,"expected_revision":2,"content":if text{"<p>Été</p>"}else{"17"},"start_line":2,"end_line":2}),
            3,
        ),
        (
            "file_append",
            json!({"uri":uri,"expected_revision":3,"content":if text{"<p>End</p>"}else{"\n"}}),
            4,
        ),
        (
            "file_rename",
            json!({"uri":uri,"expected_lock_version":4,"name":"New title"}),
            4,
        ),
        (
            "file_copy",
            json!({"source":uri,"destination":"document://"}),
            1,
        ),
    ] {
        let pending = response(request(name, args.clone(), json!({})), StatusCode::OK).await;
        let meta = &pending["result"]["_meta"];
        let ticket = meta["galaris.authorization/v1"]["request_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{name} {pending}"));
        let accepted = response(
            client
                .post(format!("{approvals}/{ticket}/answer"))
                .bearer_auth(session)
                .json(&json!({"approved":true})),
            StatusCode::OK,
        )
        .await;
        assert_eq!(accepted["accepted"], true, "{accepted}");
        let done = response(request(name, args.clone(), meta.clone()), StatusCode::OK).await;
        assert_eq!(done["result"]["isError"], false, "{name} {done}");
        let out: Value =
            serde_json::from_str(done["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        if name != "file_copy" {
            assert_eq!(out["revision"], revision);
        }
        assert_eq!(
            response(request(name, args, meta.clone()), StatusCode::OK).await["result"],
            done["result"]
        );
        if name == "file_copy" {
            assert_eq!(out["source_uri"], uri);
            assert_eq!(out["moved"], false);
            let copy = Uuid::parse_str(
                out["uri"]
                    .as_str()
                    .unwrap()
                    .strip_prefix(&format!("{scheme}://"))
                    .unwrap(),
            )
            .unwrap();
            assert_ne!(copy, id);
            let share:Uuid=sqlx::query_scalar("SELECT share_id FROM documents d WHERE id=$1 AND owner_agent_id=$2 AND revision=$3 AND content=(SELECT content FROM documents WHERE id=$4) AND NOT EXISTS(SELECT 1 FROM share_grants g WHERE g.share_id=d.share_id)")
                .bind(copy).bind(agent).bind(revision).bind(id).fetch_one(pool).await?;
            for stmt in [
                "DELETE FROM document_revisions WHERE document_id=$1",
                "DELETE FROM documents WHERE id=$1",
            ] {
                sqlx::query(stmt).bind(copy).execute(pool).await?;
            }
            sqlx::query("DELETE FROM share_configs WHERE id=$1")
                .bind(share)
                .execute(pool)
                .await?;
        }
        sqlx::query("DELETE FROM service_action_authorizations WHERE id=$1")
            .bind(Uuid::parse_str(ticket).unwrap())
            .execute(pool)
            .await?;
    }
    for args in [
        replace,
        json!({"uri":uri,"expected_revision":4,"content":if text{"<iframe>"}else{"["}}),
    ] {
        assert_eq!(
            response(request("file_write", args, json!({})), StatusCode::OK).await["result"]["isError"],
            true
        );
    }
    let row = sqlx::query_as::<_, (String, String, i32, i32)>(
        "SELECT title,content,revision,lock_version FROM documents WHERE id=$1",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        row,
        (
            "New title".to_owned(),
            if text {
                "<p>Alpha</p><p>Été</p><p>End</p>"
            } else {
                "[\r\n17\r\n]\n"
            }
            .to_owned(),
            4,
            5
        )
    );
    if !text {
        let chunk = response(
            request(
                "file_read",
                json!({"uri":uri,"offset":3,"max_chars":3}),
                json!({}),
            ),
            StatusCode::OK,
        )
        .await;
        let part: Value =
            serde_json::from_str(chunk["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(part["start_line"], 2);
        assert_eq!(part["end_line"], 2);
        assert_eq!(part["start_line_complete"], true);
        assert_eq!(part["end_line_complete"], false);
        assert_eq!(part["total_lines"], 3);
    }
    let payload: Value = sqlx::query_scalar(
        "DELETE FROM document_automation_jobs WHERE idempotency_key=$1 RETURNING payload",
    )
    .bind(format!("document_revision:{id}"))
    .fetch_one(pool)
    .await?;
    assert_eq!(payload["author_agent_id"], agent);
    assert_eq!(payload["revision"], 4);
    assert_eq!(payload["document_append"], true);
    sqlx::query("DELETE FROM dataset_write_budgets WHERE dataset_id=$1")
        .bind(id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM share_grants WHERE share_id=$1")
        .bind(id)
        .execute(pool)
        .await?;
    assert_eq!(
        response(read("file_read"), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("DELETE FROM documents WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM share_configs WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}
