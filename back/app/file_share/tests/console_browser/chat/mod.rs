use super::*;
use axum::http::StatusCode;
use crate::app::file_share::{
    console_browser, downloads::tests::StoreFixture, managed,
    test_support::{agent, user},
};
use sqlx::postgres::PgPoolOptions;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[test]
fn legacy_names_are_decoded_once_and_cannot_escape_the_room() {
    assert_eq!(
        locator("chat://chat:direct:1/R%C3%A9sum%C3%A9%2520v2.pdf").as_deref(),
        Some("chat:direct:1/Résumé%20v2.pdf")
    );
    for uri in [
        "chat://", "file://chat:direct:1/a", "chat://room/%2e%2e/a",
        "chat://room/a?signature=untrusted", "chat://room/a%00b", "chat://room/a%5cb",
    ] {
        assert!(locator(uri).is_none());
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a disposable file store"]
async fn postgres_chat_browser_scopes_deduplicates_and_preserves_old_attachment_ids()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPoolOptions::new().max_connections(5)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT current_database()")
        .fetch_one(&pool).await?, "rust_test");
    let (owner, token) = user(&pool, &["FILE_ACCESS"]).await;
    let (_, outsider) = user(&pool, &["FILE_ACCESS"]).await;
    let (_, denied) = user(&pool, &[]).await;
    let agent_id = agent(&pool, owner).await;
    let fixture = StoreFixture::new(&pool).await;
    let mut db = pool.begin().await?;
    let (connection, service): (i32,i32) = sqlx::query_as(
        "INSERT INTO public.connections(agent_id,service_id,active)
         SELECT $1,id,true FROM public.services WHERE code='chat' RETURNING id,service_id"
    ).bind(agent_id).fetch_one(&mut *db).await?;
    let room = Uuid::new_v4();
    let local = format!("chat:direct:{agent_id}:{owner}:{room}");
    sqlx::query(
        "INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
         VALUES($1,$2,$3,'Synthetic attachment room','direct','text')"
    ).bind(room).bind(connection).bind(&local).execute(&mut *db).await?;
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let pending = Uuid::new_v4();
    for file in [first, second, pending] {
        managed::create(&mut db, &fixture.0, managed::Create{
            id:file, agent_id, name:"Résumé.txt", media_type:"text/plain", content:b"sample".to_vec()
        }).await.unwrap();
        sqlx::query(
            "INSERT INTO public.messenger_files(id,connection_id,name,mime_type,size_bytes)
             VALUES($1,$2,'prior.txt','text/plain',6)"
        ).bind(file).bind(connection).execute(&mut *db).await?;
    }
    for (position, file) in [first,second,first,pending].into_iter().enumerate() {
        sqlx::query(
            "WITH message AS (
               INSERT INTO public.messenger_messages(id,connection_id,service_id,platform,remote_message_id,
                    direction,messenger_room_id,room_id,metadata,created_at)
               VALUES(gen_random_uuid(),$1,$2,'internal',$3,'outbound',$4,$5,$6,
                      statement_timestamp()+$7::int*interval '1 second') RETURNING id
             ) INSERT INTO public.messenger_message_files(message_id,position,file_id)
               SELECT id,0,$8 FROM message"
        ).bind(connection).bind(service).bind(format!("item-{position}")).bind(room)
            .bind(&local).bind(json!({"conversation_output_pending":file==pending}))
            .bind(position as i32).bind(file).execute(&mut *db).await?;
    }
    // A published source must be readable through the cache even without ownership.
    sqlx::query("INSERT INTO file_aliases(id,file_id,uri) VALUES(gen_random_uuid(),$1,$2)")
        .bind(first).bind(format!("chat://{local}/{first}")).execute(&mut *db).await?;
    sqlx::query("DELETE FROM file_owners WHERE file_id=$1").bind(first).execute(&mut *db).await?;
    db.commit().await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let router = console_browser::read_routes().with_state(AppState {
        pool: pool.clone(), encryption:None, secure_cookies:false, shutdown:CancellationToken::new()
    });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let transport = crate::app::inference::transport::provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let get = |op: &str, reference: &str, bearer: &str| {
        let mut endpoint = url::Url::parse(&format!("http://{address}/api/file-share/browser/{op}")).unwrap();
        endpoint.query_pairs_mut()
            .append_pair("agent_id", &agent_id.to_string())
            .append_pair("uri", reference);
        client.get(endpoint).bearer_auth(bearer)
    };
    let managed_uri = format!("file://{first}");
    assert_eq!(get("info", &managed_uri, &token).send().await?.status(), StatusCode::OK);
    let mut tx = pool.begin().await?;
    let item = crate::app::file_share::open_managed_file(&mut tx, &fixture.0, agent_id, first)
        .await.unwrap();
    assert_eq!(item.size, 6);
    tx.commit().await?;
    sqlx::query("DELETE FROM file_agent_access WHERE file_id=$1").bind(first).execute(&pool).await?;
    assert_eq!(get("info", &managed_uri, &token).send().await?.status(), StatusCode::NOT_FOUND);
    assert_eq!(get("info", &format!("chat://{local}/{first}"), &token).send().await?.status(),
        StatusCode::NOT_FOUND);
    sqlx::query("SELECT refresh_file_access(ARRAY[$1::uuid])").bind(first).execute(&pool).await?;
    let folder = format!("chat://{room}/");
    let parent = format!("chat://{local}/");
    let uri = format!("{parent}{first}");
    let listing: Value = get("entries", &folder, &token).send().await?.error_for_status()?.json().await?;
    assert_eq!(listing["uri"], parent);
    assert_eq!(listing["entries"].as_array().unwrap().len(), 2);
    assert_eq!(listing["entries"][0]["uri"], uri);
    assert_eq!(listing["entries"][1]["entry_name"], second.to_string());
    let filename = format!("{folder}Résumé.txt");
    let described: Value = get("info", &filename, &token).send().await?.error_for_status()?.json().await?;
    assert_eq!(described["uri"], uri);
    assert_eq!(described["name"], "Résumé.txt");
    let search: Value = get("search?query=R%C3%89SUM%C3%89", &parent, &token)
        .send().await?.error_for_status()?.json().await?;
    assert_eq!(search["hits"].as_array().unwrap().len(), 2);
    let page: Value = get("entries?limit=1", &parent, &token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(page["entries"], json!([listing["entries"][0]]));
    assert_eq!(page["next_cursor"], "1");
    let next: Value = get("entries?cursor=1", &parent, &token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(next["entries"], json!([listing["entries"][1]]));
    assert!(next["next_cursor"].is_null());
    assert_eq!(get("entries?cursor=invalid", &parent, &token).send().await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(get("info", &uri, &outsider).send().await?.status(), StatusCode::NOT_FOUND);
    assert_eq!(get("info", &uri, &denied).send().await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(get("content", &format!("{parent}{pending}"), &token).send().await?.status(),
        StatusCode::NOT_FOUND);
    sqlx::query(
        "INSERT INTO public.messenger_messages(id,connection_id,service_id,platform,remote_message_id,
            direction,messenger_room_id,room_id,created_at)
         SELECT gen_random_uuid(),$1,$2,'internal','later-'||n,'outbound',$3,$4,
                statement_timestamp()+interval '1 minute' FROM generate_series(1,30) n"
    ).bind(connection).bind(service).bind(room).bind(&local).execute(&pool).await?;
    let historical: Value = get("info", &filename, &token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(historical["uri"], uri);
    assert_eq!(get("info", &uri, &token).send().await?.status(), StatusCode::OK);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection).execute(&pool).await?;
    assert_eq!(get("content", &uri, &token).send().await?.status(), StatusCode::NOT_FOUND);
    assert_eq!(get("info", &managed_uri, &token).send().await?.status(), StatusCode::NOT_FOUND);
    server.abort();
    Ok(())
}
