use super::*;
use crate::app::document::agent_library::tests::{agent, user};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_work_amends_shared_documents_only_under_both_current_grants()
-> Result<(), Box<dyn std::error::Error>> {
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let mut tx = pool.begin().await?;
    let (human, _) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
    let (observer, _) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
    let actor = agent(&mut tx, human, "Shared editor", false).await;
    let work = Uuid::new_v4();
    let id = Uuid::new_v4();
    let share: Uuid = sqlx::query_scalar(
        "WITH cfg AS (
           INSERT INTO public.share_configs(id,resource_kind)
             VALUES(gen_random_uuid(),'document') RETURNING id
         )
         INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,provider_code,
             resource_id,content,content_hash,content_profile_version,search_text,deletion_protected)
         SELECT $1,id,'document','Managed title',$2,'native',$1::uuid::text,$3,
             encode(sha256(convert_to($3,'UTF8')),'hex'),1,'Before',true FROM cfg RETURNING share_id",
    ).bind(id).bind(human).bind("<p>Before</p>").fetch_one(&mut *tx).await?;
    let uri = format!("document://{id}");
    let args = json!({"uri":uri,"expected_revision":1,"content":"<p>After</p>"});
    assert!(
        lock(&mut tx, actor, human, Some(work), &args)
            .await
            .is_err()
    );
    let grant = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,agent_id,can_write)
                 VALUES($1,$2,$3,true)",
    )
    .bind(grant)
    .bind(share)
    .bind(actor)
    .execute(&mut *tx)
    .await?;
    assert!(
        lock(&mut tx, actor, observer, Some(work), &args)
            .await
            .is_err()
    );
    let operation = Uuid::new_v4();
    let proof = snapshot(
        &mut tx,
        actor,
        human,
        Some(work),
        Op::Write,
        &args,
        operation,
    )
    .await
    .unwrap();
    assert_eq!(proof["owner"], json!([null, human]));
    let result = apply(
        &mut tx,
        actor,
        human,
        Some(work),
        Op::Write,
        &args,
        operation,
    )
    .await
    .unwrap();
    assert_eq!(result["revision"], 2);
    assert!(
        artifact(&mut tx, actor, work, &uri)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        apply(
            &mut tx,
            actor,
            human,
            Some(work),
            Op::Write,
            &args,
            operation
        )
        .await
        .is_err()
    );
    let rename = json!({"uri":uri,"expected_lock_version":2,"name":"Forbidden"});
    assert!(
        snapshot(
            &mut tx,
            actor,
            human,
            Some(work),
            Op::Rename,
            &rename,
            operation
        )
        .await
        .is_err()
    );
    sqlx::query("UPDATE public.share_grants SET can_write=false WHERE id=$1")
        .bind(grant)
        .execute(&mut *tx)
        .await?;
    assert!(
        lock(&mut tx, actor, human, Some(work), &args)
            .await
            .is_err()
    );
    let denied_destination = json!({"source":uri,"destination":"file://"});
    assert!(
        snapshot(
            &mut tx,
            actor,
            human,
            Some(work),
            Op::Copy,
            &denied_destination,
            operation
        )
        .await
        .is_err()
    );
    let copy = json!({"source":uri,"destination":"document://","overwrite":true});
    assert!(lock(&mut tx, actor, human, Some(work), &copy).await.is_ok());
    sqlx::query("DELETE FROM public.share_grants WHERE id=$1")
        .bind(grant)
        .execute(&mut *tx)
        .await?;
    assert!(
        lock(&mut tx, actor, human, Some(work), &copy)
            .await
            .is_err()
    );
    tx.rollback().await?;
    Ok(())
}
