use axum::{http::HeaderMap, response::IntoResponse};
use serde_json::json;
use sqlx::{Acquire, PgPool};

use super::*;
use crate::{
    app::agent::manager_transfer::transfer_in,
    core::user::{Actor, PROFILE_COLUMNS, Profile},
};

async fn human(db: &mut PgConnection, label: &str) -> i32 {
    sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active)
        VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("{label}-{}@example.invalid", Uuid::new_v4()))
    .fetch_one(db)
    .await
    .unwrap()
}

async fn admin(db: &mut PgConnection) -> Actor {
    let user = human(db, "manager-transfer-admin").await;
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("manager-transfer-{}", Uuid::new_v4()))
        .fetch_one(&mut *db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code IN ('AGENT_EDIT','AGENT_MANAGE_ALL')",
    )
    .bind(role)
    .execute(&mut *db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(&mut *db)
        .await
        .unwrap();
    let profile = sqlx::query_as::<_, Profile>(&format!(
        "SELECT {PROFILE_COLUMNS} FROM public.users WHERE id=$1"
    ))
    .bind(user)
    .fetch_one(db)
    .await
    .unwrap();
    Actor {
        user: profile,
        role_id: Some(role),
        web_session: false,
        session_family: None,
        auth_version: 0,
        api_token_label: None,
        api_token_hash: None,
    }
}

async fn policy(db: &mut PgConnection, grants: &[(i32, bool)]) -> Uuid {
    let share = Uuid::new_v4();
    sqlx::query("INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'document')")
        .bind(share)
        .execute(&mut *db)
        .await
        .unwrap();
    let intent = grants
        .iter()
        .map(|(id, write)| json!({"kind":"user","id":id,"can_write":write}))
        .collect::<Vec<_>>();
    sqlx::query("INSERT INTO public.document_sharing_intents(share_id,grants) VALUES($1,$2)")
        .bind(share)
        .bind(Json(intent))
        .execute(&mut *db)
        .await
        .unwrap();
    for (id, write) in grants {
        sqlx::query(
            "INSERT INTO public.share_grants(id,share_id,user_id,can_write)
            VALUES(gen_random_uuid(),$1,$2,$3)",
        )
        .bind(share)
        .bind(id)
        .bind(write)
        .execute(&mut *db)
        .await
        .unwrap();
    }
    share
}

async fn folder(db: &mut PgConnection, owner: i32, grants: &[(i32, bool)]) -> Uuid {
    let id = Uuid::new_v4();
    let share = policy(db, grants).await;
    sqlx::query(
        "INSERT INTO public.document_tags(id,share_id,share_kind,user_id,name)
        VALUES($1,$2,'document',$3,'Synthetic folder')",
    )
    .bind(id)
    .bind(share)
    .bind(owner)
    .execute(db)
    .await
    .unwrap();
    id
}

async fn document(
    db: &mut PgConnection,
    owner: Principal,
    format: &str,
    read_only: bool,
    grants: &[(i32, bool)],
) -> Uuid {
    let id = Uuid::new_v4();
    let share = policy(db, grants).await;
    sqlx::query("INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,owner_agent_id,
        document_format,provider_code,resource_id,content,media_type,content_hash,read_only,visibility)
        VALUES($1,$2,'document','Synthetic placement',$3,$4,$5,'native',$6,$7,$8,'fixture',$9,$10)")
        .bind(id).bind(share).bind((owner.0==Kind::User).then_some(owner.1))
        .bind((owner.0==Kind::Agent).then_some(owner.1)).bind(format).bind(id.to_string())
        .bind(if format=="data" {"{}"} else {"<p>Synthetic placement</p>"})
        .bind(if format=="data" {"application/json"} else {"text/html"}).bind(read_only)
        .bind(if grants.is_empty() {"private"} else {"shared"}).execute(db).await.unwrap();
    id
}

async fn assign(db: &mut PgConnection, folder: Uuid, child: Uuid) {
    sqlx::query(
        "INSERT INTO public.document_tag_assignments(id,tag_id,document_id)
        VALUES(gen_random_uuid(),$1,$2)",
    )
    .bind(folder)
    .bind(child)
    .execute(db)
    .await
    .unwrap();
}

async fn nest(db: &mut PgConnection, owner: i32, parent: Uuid, child: Uuid) {
    sqlx::query(
        "INSERT INTO public.document_nesting(id,user_id,parent_document_id,document_id)
        VALUES(gen_random_uuid(),$1,$2,$3)",
    )
    .bind(owner)
    .bind(parent)
    .bind(child)
    .execute(db)
    .await
    .unwrap();
}

async fn live(db: &mut PgConnection, id: Uuid, reader: i32) -> Option<bool> {
    let (read, write): (bool, bool) = sqlx::query_as(concat!(
        include_str!("../access.sql"),
        " SELECT allowed,can_write FROM access"
    ))
    .bind(id)
    .bind(reader)
    .bind(None::<i32>)
    .bind(false)
    .bind(false)
    .bind(false)
    .fetch_one(db)
    .await
    .unwrap();
    read.then_some(write)
}

async fn effective(db: &mut PgConnection, id: Uuid, reader: i32) -> Option<bool> {
    sqlx::query_scalar(
        "SELECT e.can_write FROM public.share_effective_access e
        JOIN public.documents d USING (share_id) WHERE d.id=$1 AND e.user_id=$2",
    )
    .bind(id)
    .bind(reader)
    .fetch_optional(db)
    .await
    .unwrap()
}

#[track_caller]
fn rights(
    db: &mut PgConnection,
    id: Uuid,
    reader: i32,
    expected: Option<bool>,
) -> impl Future<Output = ()> + '_ {
    let location = std::panic::Location::caller();
    async move {
        assert_eq!(
            live(db, id, reader).await,
            expected,
            "live reader {reader} document {id}, checked at {location}"
        );
        assert_eq!(
            effective(db, id, reader).await,
            expected,
            "projected reader {reader} document {id}, checked at {location}"
        );
    }
}

async fn identity(db: &mut PgConnection, agent: i32) -> (i32, i32) {
    sqlx::query_as("SELECT user_id,authorization_version FROM public.agents WHERE id=$1")
        .bind(agent)
        .fetch_one(db)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_document_manager_transfer_rebuilds_placements_and_rolls_back() {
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
    let mut db = pool.begin().await.unwrap();
    lock_account_sharing(&mut db).await.unwrap();
    let editor = admin(&mut db).await;
    let old = human(&mut db, "old-manager").await;
    let new = human(&mut db, "new-manager").await;
    let third = human(&mut db, "third-owner").await;
    let both = human(&mut db, "direct-reader").await;
    let old_only = human(&mut db, "old-folder-reader").await;
    let new_only = human(&mut db, "new-folder-reader").await;
    let from_root = human(&mut db, "root-recipient").await;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id",
    )
    .fetch_one(&mut *db)
    .await
    .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(user_id,title_id,code,first_name,last_name,authorization_version)
         VALUES($1,$2,$3,'Synthetic','Managed',7) RETURNING id",
    ).bind(old).bind(title).bind(format!("projection-{}",Uuid::new_v4()))
        .fetch_one(&mut *db).await.unwrap();
    let before = folder(&mut db, old, &[(both, true), (old_only, true)]).await;
    let after = folder(&mut db, new, &[(new_only, true)]).await;
    let middle = document(&mut db, (Kind::User, old), "html", true, &[]).await;
    let root = document(
        &mut db,
        (Kind::Agent, agent),
        "data",
        false,
        &[(both, false), (from_root, false)],
    )
    .await;
    let old_child = document(&mut db, (Kind::User, old), "html", false, &[]).await;
    let new_child = document(&mut db, (Kind::User, new), "html", false, &[]).await;
    let third_child = document(
        &mut db,
        (Kind::User, third),
        "html",
        false,
        &[(old_only, false)],
    )
    .await;
    assign(&mut db, before, middle).await;
    assign(&mut db, after, root).await;
    nest(&mut db, old, middle, root).await;
    nest(&mut db, old, root, old_child).await;
    nest(&mut db, old, root, third_child).await;
    nest(&mut db, new, root, new_child).await;

    // Both personal trees already existed before the transfer. Rebuild their
    // starting policies with the Agent row still owned by the old manager.
    rebuild(&mut db, agent, old, Some(new)).await.unwrap();
    rights(&mut db, root, both, Some(true)).await;
    rights(&mut db, root, old_only, Some(true)).await;
    rights(&mut db, root, new_only, None).await;
    rights(&mut db, old_child, from_root, Some(false)).await;
    rights(&mut db, new_child, from_root, None).await;
    rights(&mut db, new_child, new_only, Some(true)).await;
    rights(&mut db, middle, old_only, None).await;
    assert_eq!(live(&mut db, third_child, old_only).await, Some(false));

    let mut transfer = db.begin().await.unwrap();
    transfer_in(
        &mut transfer,
        &editor,
        &HeaderMap::new(),
        agent,
        new,
        project_agent_manager_transfer,
    )
    .await
    .map_err(|e| e.into_response().status())
    .unwrap();
    assert_eq!(identity(&mut transfer, agent).await, (new, 8));
    rights(&mut transfer, root, both, Some(false)).await;
    rights(&mut transfer, root, old_only, None).await;
    rights(&mut transfer, root, new_only, Some(true)).await;
    rights(&mut transfer, old_child, from_root, None).await;
    rights(&mut transfer, old_child, old_only, Some(true)).await;
    rights(&mut transfer, new_child, from_root, Some(false)).await;
    rights(&mut transfer, new_child, new_only, Some(true)).await;
    rights(&mut transfer, middle, old_only, None).await;
    assert_eq!(
        live(&mut transfer, third_child, old_only).await,
        Some(false)
    );
    transfer.rollback().await.unwrap();
    assert_eq!(identity(&mut db, agent).await, (old, 7));
    rights(&mut db, root, old_only, Some(true)).await;
    rights(&mut db, root, new_only, None).await;

    // Missing historical intent must not promote an inherited grant to a
    // permanent explicit grant. The authority edit and any ACL writes roll back.
    let mut invalid = db.begin().await.unwrap();
    sqlx::query(
        "DELETE FROM public.document_sharing_intents USING public.documents
        WHERE document_sharing_intents.share_id=documents.share_id AND documents.id=$1",
    )
    .bind(root)
    .execute(&mut *invalid)
    .await
    .unwrap();
    assert_eq!(
        transfer_in(
            &mut invalid,
            &editor,
            &HeaderMap::new(),
            agent,
            new,
            project_agent_manager_transfer
        )
        .await
        .unwrap_err()
        .into_response()
        .status(),
        axum::http::StatusCode::INTERNAL_SERVER_ERROR
    );
    invalid.rollback().await.unwrap();
    assert_eq!(identity(&mut db, agent).await, (old, 7));
    rights(&mut db, root, old_only, Some(true)).await;
    rights(&mut db, root, new_only, None).await;

    transfer_in(
        &mut db,
        &editor,
        &HeaderMap::new(),
        agent,
        new,
        project_agent_manager_transfer,
    )
    .await
    .map_err(|e| e.into_response().status())
    .unwrap();
    rights(&mut db, root, new_only, Some(true)).await;
    transfer_in(
        &mut db,
        &editor,
        &HeaderMap::new(),
        agent,
        old,
        project_agent_manager_transfer,
    )
    .await
    .map_err(|e| e.into_response().status())
    .unwrap();
    assert_eq!(identity(&mut db, agent).await, (old, 9));
    rights(&mut db, root, old_only, Some(true)).await;
    rights(&mut db, root, new_only, None).await;
    // The returned root no longer contributes its own grant in the new
    // manager's tree, but the folder still reaches that manager's own child.
    rights(&mut db, new_child, from_root, None).await;
    rights(&mut db, new_child, new_only, Some(true)).await;
    assert_eq!(
        sqlx::query_as::<_, (String, i32)>(
            "SELECT content,revision FROM public.documents WHERE id=$1"
        )
        .bind(root)
        .fetch_one(&mut *db)
        .await
        .unwrap(),
        ("{}".into(), 1)
    );
    db.rollback().await.unwrap();
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_document_archive_revokes_only_derived_access_and_preserves_history() {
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
    let mut db = pool.begin().await.unwrap();
    lock_account_sharing(&mut db).await.unwrap();
    let owner = human(&mut db, "fixture-archive-manager").await;
    let outer_reader = human(&mut db, "fixture-archive-folder-reader").await;
    let direct = human(&mut db, "fixture-archive-direct-reader").await;
    let inherited = human(&mut db, "fixture-archive-inherited-reader").await;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id",
    )
    .fetch_one(&mut *db)
    .await
    .unwrap();
    let agents: Vec<i32> = sqlx::query_scalar(
        "INSERT INTO public.agents(user_id,title_id,code,first_name,last_name)
         SELECT $1,$2,'doc-arc-' || gen_random_uuid(),'Synthetic','Archived'
         FROM generate_series(1,2) RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .fetch_all(&mut *db)
    .await
    .unwrap();
    let [agent, survivor] = agents.as_slice() else {
        panic!("expected two synthetic Agents");
    };
    let folder = folder(&mut db, owner, &[(outer_reader, true)]).await;
    let root = document(
        &mut db,
        (Kind::Agent, *agent),
        "data",
        false,
        &[(direct, true), (inherited, true)],
    )
    .await;
    let child = document(
        &mut db,
        (Kind::User, owner),
        "html",
        false,
        &[(direct, false)],
    )
    .await;
    assign(&mut db, folder, root).await;
    nest(&mut db, owner, root, child).await;
    let historic_revision: Uuid = sqlx::query_scalar(
        "INSERT INTO public.document_revisions(id,document_id,revision,provider_code,resource_id,
           content,content_hash,content_type,media_type,title)
         SELECT gen_random_uuid(),id,revision,provider_code,resource_id,
           content,content_hash,content_type,media_type,title FROM public.documents WHERE id=$1
         RETURNING id",
    )
    .bind(root)
    .fetch_one(&mut *db)
    .await
    .unwrap();
    let snapshot = |revision: Uuid| {
        sqlx::query_scalar::<_, serde_json::Value>(
            "SELECT to_jsonb(r) FROM public.document_revisions r WHERE id=$1",
        )
        .bind(revision)
    };
    let original = snapshot(historic_revision)
        .fetch_one(&mut *db)
        .await
        .unwrap();

    let public_doc = document(&mut db, (Kind::User, owner), "html", false, &[]).await;
    let public_share: Uuid = sqlx::query_scalar(
        "UPDATE public.share_configs c SET global_access=2 FROM public.documents d
         WHERE d.id=$1 AND c.id=d.share_id RETURNING c.id",
    )
    .bind(public_doc)
    .fetch_one(&mut *db)
    .await
    .unwrap();
    let archived_share: Uuid = sqlx::query_scalar(
        "INSERT INTO public.share_configs(id,resource_kind,deleted_at)
         VALUES(gen_random_uuid(),'document',now()) RETURNING id",
    )
    .fetch_one(&mut *db)
    .await
    .unwrap();
    let process_share: Uuid = sqlx::query_scalar(
        "INSERT INTO public.share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process') RETURNING id",
    ).fetch_one(&mut *db).await.unwrap();
    sqlx::query(
        "INSERT INTO public.share_effective_access(share_id,agent_id,can_write)
         VALUES($1,$4,true),($1,$5,true),($2,$4,false),($3,$4,true)",
    )
    .bind(public_share)
    .bind(archived_share)
    .bind(process_share)
    .bind(agent)
    .bind(survivor)
    .execute(&mut *db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,agent_id,can_write)
         VALUES(gen_random_uuid(),$1,$2,true)",
    )
    .bind(public_share)
    .bind(agent)
    .execute(&mut *db)
    .await
    .unwrap();
    let count = |agent: i32| {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.share_effective_access e JOIN public.share_configs c
             ON c.id=e.share_id WHERE e.agent_id=$1 AND c.resource_kind='document'",
        )
        .bind(agent)
    };
    let excluded_projection =
        |share: Uuid| {
            sqlx::query_scalar::<_, bool>(
            "SELECT can_write FROM public.share_effective_access WHERE share_id=$1 AND agent_id=$2",
        ).bind(share).bind(*agent)
        };
    let live_agent = |doc: Uuid| {
        sqlx::query_scalar::<_, bool>(concat!(
            include_str!("../access.sql"),
            " SELECT allowed FROM access"
        ))
        .bind(doc)
        .bind(owner)
        .bind(*agent)
        .bind(false)
        .bind(false)
        .bind(false)
    };
    let archive_marker = "UPDATE public.agents SET deleted_at=clock_timestamp() WHERE id=$1";
    rebuild(&mut db, *agent, owner, Some(owner)).await.unwrap();
    let agent_rights_before = count(*agent).fetch_one(&mut *db).await.unwrap();
    assert!(agent_rights_before >= 3);
    assert!(live_agent(public_doc).fetch_one(&mut *db).await.unwrap());
    rights(&mut db, root, outer_reader, Some(true)).await;
    rights(&mut db, child, direct, Some(true)).await;
    rights(&mut db, child, inherited, Some(true)).await;

    // Fail after projection, as a sibling domain can do in the same archive.
    let mut aborted = db.begin().await.unwrap();
    sqlx::query(archive_marker)
        .bind(agent)
        .execute(&mut *aborted)
        .await
        .unwrap();
    project_agent_archive(&mut aborted, *agent).await.unwrap();
    assert_eq!(count(*agent).fetch_one(&mut *aborted).await.unwrap(), 0);
    rights(&mut aborted, child, inherited, None).await;
    aborted.rollback().await.unwrap();
    assert_eq!(
        count(*agent).fetch_one(&mut *db).await.unwrap(),
        agent_rights_before
    );
    assert!(live_agent(public_doc).fetch_one(&mut *db).await.unwrap());
    rights(&mut db, child, inherited, Some(true)).await;

    sqlx::query(archive_marker)
        .bind(agent)
        .execute(&mut *db)
        .await
        .unwrap();
    project_agent_archive(&mut db, *agent).await.unwrap();
    assert_eq!(count(*agent).fetch_one(&mut *db).await.unwrap(), 0);
    assert_eq!(count(*survivor).fetch_one(&mut *db).await.unwrap(), 1);
    assert!(
        excluded_projection(process_share)
            .fetch_one(&mut *db)
            .await
            .unwrap()
    );
    assert!(!live_agent(public_doc).fetch_one(&mut *db).await.unwrap());
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.share_grants WHERE share_id=$1 AND agent_id=$2",
        )
        .bind(public_share)
        .bind(agent)
        .fetch_one(&mut *db)
        .await
        .unwrap(),
        1
    );
    rights(&mut db, root, direct, Some(true)).await;
    rights(&mut db, root, outer_reader, None).await;
    rights(&mut db, child, outer_reader, Some(true)).await;
    rights(&mut db, child, direct, Some(false)).await;
    rights(&mut db, child, inherited, None).await;
    assert_eq!(
        snapshot(historic_revision)
            .fetch_one(&mut *db)
            .await
            .unwrap(),
        original
    );

    let versions = || {
        sqlx::query_as::<_, (i32, i32, i32, i32)>(
            "SELECT r.revision,r.lock_version,c.lock_version,s.revision
         FROM public.documents r JOIN public.share_configs s ON s.id=r.share_id
           CROSS JOIN public.documents c WHERE r.id=$1 AND c.id=$2",
        )
        .bind(root)
        .bind(child)
    };
    let projected = versions().fetch_one(&mut *db).await.unwrap();
    assert_eq!(projected.0, 1);
    project_agent_archive(&mut db, *agent).await.unwrap();
    assert_eq!(versions().fetch_one(&mut *db).await.unwrap(), projected);
    assert_eq!(
        snapshot(historic_revision)
            .fetch_one(&mut *db)
            .await
            .unwrap(),
        original
    );
    assert_eq!(count(*agent).fetch_one(&mut *db).await.unwrap(), 0);
    db.rollback().await.unwrap();
}
