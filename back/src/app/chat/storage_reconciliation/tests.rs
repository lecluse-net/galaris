use super::reconcile;
use crate::app::chat::push_delivery::tests::test_pool;
use std::{
    fs::{self, File},
    os::unix::fs::{DirBuilderExt, symlink},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use uuid::Uuid;

struct Store(PathBuf);

impl Store {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("chat-reconcile-{}", Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn blob(root: &Path, id: Uuid, compact: bool) -> PathBuf {
    let name = if compact {
        id.simple().to_string()
    } else {
        id.to_string()
    };
    root.join("attachments").join(&name[..2]).join(name)
}

fn seed(path: &Path, age_minutes: u64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"synthetic contents").unwrap();
    File::open(path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(age_minutes * 60))
        .unwrap();
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_chat_storage_reconciliation_keeps_registered_files_and_isolates_links() {
    let pool = test_pool().await;
    let store = Store::new();
    let root = store.0.join("chat");
    fs::create_dir(&root).unwrap();
    let lock = root.join(".capacity.lock");
    let held = File::create(&lock).unwrap();

    let live = Uuid::new_v4();
    let archived = Uuid::new_v4();
    let other = Uuid::new_v4();
    let code = format!("blob-{}", Uuid::new_v4().simple());
    // An inactive Chat account still owns its historical files. A canonical
    // file in another service is not evidence that a local Chat blob is live.
    let rows=sqlx::query(
        "WITH owner AS (
           INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id
         ), title AS (
           INSERT INTO titles(label,gender) VALUES('Synthetic','N') RETURNING id
         ), agent AS (
           INSERT INTO agents(code,user_id,title_id,first_name,last_name)
           SELECT $2,owner.id,title.id,'Synthetic','Storage' FROM owner CROSS JOIN title RETURNING id
         ), external_service AS (
           INSERT INTO services(code,label,description,connection_schema)
           VALUES($2,'Synthetic archive','','{}') RETURNING id
         ), chat AS (
           INSERT INTO connections(agent_id,service_id,active)
           SELECT agent.id,s.id,false FROM agent JOIN services s ON s.code='chat' RETURNING id
         ), external_account AS (
           INSERT INTO connections(agent_id,service_id,active)
           SELECT agent.id,s.id,true FROM agent CROSS JOIN external_service s RETURNING id
         )
         INSERT INTO messenger_files(id,connection_id,deleted_at)
         SELECT $3::uuid,id,NULL::timestamptz FROM chat
         UNION ALL SELECT $4::uuid,id,now() FROM chat
         UNION ALL SELECT $5::uuid,id,NULL::timestamptz FROM external_account",
    ).bind(format!("{code}@example.invalid")).bind(&code).bind(live).bind(archived).bind(other)
      .execute(&pool).await.unwrap();
    assert_eq!(rows.rows_affected(), 3);

    let expired = [
        root.join("staging/old.part"),
        root.join(".staging/old.part"),
        blob(&root, Uuid::new_v4(), true),
        blob(&root, Uuid::new_v4(), false),
        blob(&root, other, true),
    ];
    for path in &expired[..2] {
        seed(path, 65);
    }
    for path in &expired[2..] {
        seed(path, 24 * 60 + 5);
    }
    let preserved = [
        (root.join(".staging/recent.part"), 55),
        (root.join("staging/recent.part"), 55),
        (blob(&root, Uuid::new_v4(), true), 23 * 60 + 55),
        (blob(&root, live, true), 1500),
        (blob(&root, archived, false), 1500),
        (root.join("staging/note.txt"), 1500),
        (root.join("attachments/ab/not-a-uuid"), 1500),
        (root.join("drafts/old.part"), 1500),
    ];
    for (path, age) in &preserved {
        seed(path, *age);
    }
    let outside = store.0.join("outside/file.part");
    seed(&outside, 1500);
    let links = [
        root.join(".staging/external.part"),
        blob(&root, Uuid::new_v4(), false),
    ];
    let hard = [
        root.join("staging/shared.part"),
        blob(&root, Uuid::new_v4(), true),
    ];
    for link in &links {
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(&outside, link).unwrap();
    }
    for link in &hard {
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        fs::hard_link(&outside, link).unwrap();
    }

    held.try_lock().unwrap();
    assert!(reconcile(&pool, &root).await.is_err());
    drop(held);
    fs::remove_file(&lock).unwrap();
    let fake_lock = store.0.join("outside/fake.lock");
    File::create(&fake_lock).unwrap();
    symlink(&fake_lock, &lock).unwrap();
    assert!(reconcile(&pool, &root).await.is_err());
    assert!(expired.iter().all(|path| path.is_file()));
    fs::remove_file(&lock).unwrap();
    File::create(&lock).unwrap();
    assert_eq!(reconcile(&pool, &root).await.unwrap(), expired.len());
    assert_eq!(reconcile(&pool, &root).await.unwrap(), 0);
    for path in expired {
        assert!(!path.try_exists().unwrap());
    }
    for (path, _) in preserved {
        assert_eq!(fs::read(path).unwrap(), b"synthetic contents");
    }
    for link in links {
        assert!(link.is_symlink());
    }
    for link in hard {
        assert_eq!(fs::read(link).unwrap(), b"synthetic contents");
    }

    // A linked staging directory or shard must not permit traversal.
    let isolated = store.0.join("second");
    fs::create_dir_all(isolated.join("attachments")).unwrap();
    File::create(isolated.join(".capacity.lock")).unwrap();
    let shard_id = Uuid::new_v4();
    let hidden = outside.with_file_name(shard_id.simple().to_string());
    seed(&hidden, 1500);
    let private = outside.with_file_name("private.part");
    seed(&private, 1500);
    symlink(outside.parent().unwrap(), isolated.join("staging")).unwrap();
    symlink(
        outside.parent().unwrap(),
        blob(&isolated, shard_id, true).parent().unwrap(),
    )
    .unwrap();
    assert_eq!(reconcile(&pool, &isolated).await.unwrap(), 0);
    assert_eq!(fs::read(hidden).unwrap(), b"synthetic contents");
    assert_eq!(fs::read(private).unwrap(), b"synthetic contents");
    assert_eq!(fs::read(outside).unwrap(), b"synthetic contents");
}
