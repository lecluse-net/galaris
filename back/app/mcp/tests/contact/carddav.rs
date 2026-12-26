//! Exercise the real contact adapter with an isolated provider. A successful
//! PUT must not depend on a second request or a subsequent response body.
use super::*;
use crate::{
    app::{
        connection::runtime::carddav_stamp,
        contact::mcp::{ReadError, Tool, authorize},
    },
    bridge::calendar::transport::fixture,
    core::params::crypto::Encryption,
};

pub(super) async fn exercise(pool: &PgPool, agent: i32) -> Result<(), Box<dyn std::error::Error>> {
    let mut db = pool.begin().await?;
    let key = Encryption::from_master_key(Some("synthetic contacts passphrase 01"), false)?;
    let code = format!("fixture_{}", Uuid::new_v4().simple());
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema,carddav_config)
         VALUES($1,'Address book fixture','Synthetic account',$2,$3) RETURNING id",
    )
    .bind(&code)
    .bind(json!({"params":{"login":{"type":"string"},"password":{"type":"password"}}}))
    .bind(json!({"param_map":{"login":"login","password":"password"},
            "settings":{"base_url":"https://private.example.test/book/"}}))
    .fetch_one(&mut *db)
    .await?;
    let book: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active) VALUES ($1,$2,true) RETURNING id"
    ).bind(agent).bind(service).fetch_one(&mut *db).await?;
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
        VALUES ($1,'login','fixture'),($1,'password',$2)",
    )
    .bind(book)
    .bind(key.encrypt("synthetic"))
    .execute(&mut *db)
    .await?;
    let stamp = carddav_stamp(&mut db, book, &code).await?.unwrap();
    assert!(
        carddav_stamp(&mut db, book, "another_service")
            .await?
            .is_none()
    );

    const CARD: &str = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Example\r\nEND:VCARD\r\n";
    let args = json!({"address_book_connection_id":book,"service_code":code,
        "contact_id":"A%20One.vcf","vcard":CARD});
    let mut step = 0;
    fixture::exercise(
        move |request| {
            assert_eq!(request.method(), reqwest::Method::PUT);
            assert_eq!(request.url().path(), "/book/A%20One.vcf");
            assert_eq!(
                request.body().and_then(reqwest::Body::as_bytes),
                Some(CARD.as_bytes())
            );
            step += 1;
            match step {
                1 => {
                    assert_eq!(request.headers()[header::IF_NONE_MATCH], "*");
                    fixture::reply(201, "")
                }
                2 => {
                    assert_eq!(request.headers()[header::IF_MATCH], "\"stale\"");
                    fixture::reply(412, "")
                }
                3 => fixture::reply(503, ""),
                _ => panic!("a receipt or an invalid request must not call the provider"),
            }
        },
        async {
            let mut input = args.as_object().unwrap().clone();
            input.insert("query".into(), json!("not a write option"));
            let create = authorize(&mut db, agent, Tool::Create).await.unwrap();
            assert!(matches!(
                create
                    .call_with_key(&mut db, input.clone(), Some(&key))
                    .await,
                Err(ReadError::InvalidArguments)
            ));
            input.remove("query");
            let create = authorize(&mut db, agent, Tool::Create).await.unwrap();
            let receipt = create
                .call_with_key(&mut db, input.clone(), Some(&key))
                .await
                .ok()
                .unwrap();
            assert_eq!(
                receipt,
                json!({"locator":"A%20One.vcf","etag":null,"vcard":CARD})
            );
            let get = authorize(&mut db, agent, Tool::Get).await.unwrap();
            let mut target = input.clone();
            target.remove("vcard");
            get.authorize_observation(&mut db, &target, &receipt, Some(&key))
                .await
                .unwrap();
            target.insert("contact_id".into(), json!("Other.vcf"));
            assert!(
                get.authorize_observation(&mut db, &target, &receipt, Some(&key))
                    .await
                    .is_err()
            );
            input.insert("etag".into(), json!("\"stale\""));
            let update = authorize(&mut db, agent, Tool::Update).await.unwrap();
            assert!(matches!(
                update
                    .call_with_key(&mut db, input.clone(), Some(&key))
                    .await,
                Err(ReadError::BookConflict)
            ));
            input.insert("etag".into(), json!("\"next\""));
            let update = authorize(&mut db, agent, Tool::Update).await.unwrap();
            assert!(matches!(
                update.call_with_key(&mut db, input, Some(&key)).await,
                Err(ReadError::Unconfirmed)
            ));
        },
    )
    .await;
    sqlx::query(
        "UPDATE public.connection_params SET param_value='another-account'
        WHERE connection_id=$1 AND param_name='login'",
    )
    .bind(book)
    .execute(&mut *db)
    .await?;
    assert_ne!(carddav_stamp(&mut db, book, &code).await?.unwrap(), stamp);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(book)
        .execute(&mut *db)
        .await?;
    assert!(carddav_stamp(&mut db, book, &code).await?.is_none());
    db.rollback().await?;
    Ok(())
}
