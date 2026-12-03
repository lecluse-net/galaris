use std::{
    collections::BTreeMap,
    env,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use fernet::Fernet;
use galaris_database::{Row, query, query_scalar};
use serde_json::{Value, json};

use super::*;
use crate::status::manager_client;

const MASTER: &str = "synthetic-managed-provisioning-encryption-passphrase";

#[derive(Default)]
struct Wire {
    seen: Mutex<Vec<String>>,
    receipts: Mutex<BTreeMap<String, Value>>,
    hold_post_reply: AtomicBool,
    stop: AtomicBool,
}

impl Wire {
    fn count(&self, method: &str, path: &str) -> usize {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|value| value.starts_with(&format!("{method} {path}")))
            .count()
    }

    async fn wait_for_posts(&self, count: usize) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.count("POST", "/managed/instances") < count {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    fn reply(&self, socket: &mut TcpStream, signer: &Fernet) -> (&'static str, Value) {
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reader = BufReader::new(socket);
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        let mut length = 0;
        let mut authenticated = false;
        loop {
            let mut field = String::new();
            assert!(reader.read_line(&mut field).unwrap() > 0);
            if field == "\r\n" {
                break;
            }
            if let Some((name, value)) = field.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse::<usize>().unwrap();
                } else if name.eq_ignore_ascii_case("x-harness-token") {
                    authenticated = signer.decrypt_with_ttl(value.trim(), 60).unwrap() == b"auth";
                }
            }
        }
        assert!(authenticated && length < 4_096);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        self.seen.lock().unwrap().push(line.trim().into());
        let line = line.trim();
        if line == "GET /managed/ HTTP/1.1" {
            (
                "200 OK",
                json!({
                    "status":"online","service":"bridge.harness","capabilities":["creation-receipt/v1"]
                }),
            )
        } else if line == "POST /managed/instances HTTP/1.1" {
            let body: Value = serde_json::from_slice(&body).unwrap();
            let name = body["name"].as_str().unwrap();
            assert!(body["template"].is_null());
            while self.hold_post_reply.load(Ordering::Acquire) && !self.stop.load(Ordering::Acquire)
            {
                thread::sleep(Duration::from_millis(2));
            }
            let result = json!({
                "status":"created","instance":name,"operation_id":body["operation_id"],
                "request_digest":body["request_digest"],
            });
            let mut receipts = self.receipts.lock().unwrap();
            if receipts.contains_key(name) {
                ("409 Conflict", json!({}))
            } else {
                receipts.insert(name.into(), result.clone());
                ("201 Created", result)
            }
        } else {
            let path = line.strip_prefix("GET /managed/instances/").unwrap();
            let (name, request) = path.split_once("/creation-receipt?").unwrap();
            let receipts = self.receipts.lock().unwrap();
            let Some(receipt) = receipts.get(name) else {
                return ("404 Not Found", json!({}));
            };
            let operation = receipt["operation_id"].as_str().unwrap();
            let digest = receipt["request_digest"].as_str().unwrap();
            if request == format!("operation_id={operation}&request_digest={digest} HTTP/1.1") {
                ("200 OK", receipt.clone())
            } else {
                ("409 Conflict", json!({}))
            }
        }
    }
}

struct ManagerProbe {
    wire: Arc<Wire>,
    origin: String,
    key: String,
    worker: Option<JoinHandle<()>>,
}

impl ManagerProbe {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin = format!("http://{}/managed", listener.local_addr().unwrap());
        let key = Fernet::generate_key();
        let signer = Arc::new(Fernet::new(&key).unwrap());
        let wire = Arc::new(Wire::default());
        let server = wire.clone();
        let worker = thread::spawn(move || {
            let mut requests = Vec::new();
            while !server.stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut socket, _)) => {
                        let (wire, signer) = (server.clone(), signer.clone());
                        requests.push(thread::spawn(move || {
                            let (status, data) = wire.reply(&mut socket, &signer);
                            let body = serde_json::to_string(&data).unwrap();
                            write!(socket, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                        }));
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(error) => panic!("manager fixture accept failed: {error}"),
                }
            }
            for worker in requests {
                worker.join().unwrap();
            }
        });
        Self {
            wire,
            origin,
            key,
            worker: Some(worker),
        }
    }
}

impl Drop for ManagerProbe {
    fn drop(&mut self) {
        self.wire.stop.store(true, Ordering::Release);
        let joining = self.worker.take().unwrap().join();
        if !thread::panicking() {
            joining.unwrap();
        }
    }
}

fn test_role<'a>(
    db: &'a mut Transaction<'_, Postgres>,
    user: i32,
    role: Option<i32>,
) -> GateFuture<'a, Option<bool>> {
    Box::pin(async move {
        let allowed: Option<i32> = query_scalar(
            "SELECT a.id FROM public.assignments a
              JOIN public.role_privileges rp ON a.role_id=rp.role_id
              JOIN public.privileges p ON p.id=rp.privilege_id
              WHERE a.user_id=$1 AND a.role_id=$2 AND a.deleted_at IS NULL AND p.code='AGENT_EDIT'
              FOR SHARE OF a,rp",
        )
        .bind(user)
        .bind(role)
        .fetch_optional(&mut **db)
        .await?;
        Ok(allowed.map(|_| false))
    })
}

fn test_task(db: &mut PgConnection, id: i32) -> GateFuture<'_, bool> {
    Box::pin(async move {
        query_scalar(
            "SELECT EXISTS(SELECT FROM public.tasks WHERE agent_id=$1 AND parent_id IS NULL
               AND deleted_at IS NULL AND status NOT IN ('SUCCESS','ERROR'))",
        )
        .bind(id)
        .fetch_one(db)
        .await
    })
}

const GATES: Gates = Gates {
    lock_role: test_role,
    has_task_blocker: test_task,
};

async fn seed(
    pool: &PgPool,
    manager: &ManagerProbe,
    encryption: &ParameterEncryption,
) -> Requester {
    let mut tx = pool.begin().await.unwrap();
    let settings = [
        ("HARNESS_MANAGER_URL", manager.origin.clone()),
        (
            "HARNESS_MANAGER_SECRET",
            encryption.seal_legacy_credential(&manager.key).unwrap(),
        ),
        ("harness.codex.enabled", "true".into()),
    ];
    for (name, value) in settings {
        query("INSERT INTO public.params(name,value) VALUES ($1,$2) ON CONFLICT(name) DO UPDATE SET value=excluded.value")
            .bind(name).bind(value).execute(&mut *tx).await.unwrap();
    }
    let user: i32 = query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
         VALUES ('synthetic-managed-provision@example.com','unused-authentication-fixture',true) RETURNING id",
    )
    .fetch_one(&mut *tx).await.unwrap();
    let role: i32 =
        query_scalar("INSERT INTO public.roles (code) VALUES ('synthetic-provision') RETURNING id")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    query("INSERT INTO public.role_privileges (role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='AGENT_EDIT'")
        .bind(role).execute(&mut *tx).await.unwrap();
    query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES ($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    Requester {
        user_id: user,
        role_id: Some(role),
        credential: BoundCredential::BrowserJwt {
            auth_version: 0,
            session_family: None,
        },
    }
}

async fn agent(pool: &PgPool, requester: &Requester, name: &str, legacy: bool) -> i32 {
    let mut tx = pool.begin().await.unwrap();
    let id: i32 = query_scalar(
        "INSERT INTO public.agents (code,user_id,title_id,first_name,last_name,agent_driver)
         VALUES ($1,$2,(SELECT min(id) FROM public.titles),'Synthetic','Provision','openai_messages') RETURNING id",
    )
    .bind(name).bind(requester.user_id).fetch_one(&mut *tx).await.unwrap();
    let (status, metadata) = if legacy {
        ("provisioning", json!({}))
    } else {
        ("absent", json!({"native_pending_preference":true}))
    };
    query("INSERT INTO public.agent_harnesses (id,agent_id,provider_code,lifecycle_status,provider_metadata)
      VALUES (gen_random_uuid(),$1,'codex',$2,$3)")
        .bind(id).bind(status).bind(metadata).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    id
}

async fn stage_known(
    pool: &PgPool,
    agent: i32,
    actor: &Requester,
    encryption: &ParameterEncryption,
) -> Uuid {
    let mut tx = pool.begin().await.unwrap();
    let Admission::Staged(operation) = stage(&mut tx, agent, actor.clone(), GATES, encryption)
        .await
        .unwrap()
    else {
        panic!("qualified cold preference was not staged");
    };
    tx.commit().await.unwrap();
    operation
}

async fn assert_phase(pool: &PgPool, id: i32, expected: &str) {
    let row = query(
        "SELECT lifecycle_status,provider_metadata,
                runtime_base_url IS NULL AND runtime_model IS NULL AND runtime_token_encrypted IS NULL AS hidden
         FROM public.agent_harnesses WHERE agent_id=$1",
    )
    .bind(id).fetch_one(pool).await.unwrap();
    assert_eq!(
        row.try_get::<&str, _>("lifecycle_status").unwrap(),
        "provisioning"
    );
    assert!(row.try_get::<bool, _>("hidden").unwrap());
    let metadata: Value = row.try_get("provider_metadata").unwrap();
    assert_eq!(metadata["native_codex_creation"]["phase"], expected);
    assert!(metadata.get("native_pending_preference").is_none());
    assert_eq!(
        metadata["native_codex_creation"]["identity"]["requester"]["credential"],
        json!({"kind":"browser_jwt","auth_version":0,"session_family":null})
    );
}

#[test]
#[ignore = "requires isolated PostgreSQL with the real schema in harness_provision_probe"]
fn real_pg_claims_only_once_and_rejects_recovery_under_revoked_authority() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            assert_eq!(env::var("APP_ENV").as_deref(), Ok("test"));
            let password = env::var("GALARIS_HARNESS_PROVISION_PROBE_PASSWORD").unwrap();
            assert!(
                password
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            );
            let pool = PgPool::connect(&format!(
                "postgresql://testuser:{password}@127.0.0.1:5432/harness_provision_probe"
            ))
            .await
            .unwrap();
            assert_eq!(
                query_scalar::<_, String>("SELECT current_database()")
                    .fetch_one(&pool)
                    .await
                    .unwrap(),
                "harness_provision_probe"
            );
            let encryption = Arc::new(ParameterEncryption::new(MASTER).unwrap());
            let manager = ManagerProbe::start();
            let actor = seed(&pool, &manager, &encryption).await;
            let client = manager_client().unwrap();

            let legacy = agent(&pool, &actor, "synthetic-legacy", true).await;
            assert_eq!(
                advance(&pool, &client, &encryption, GATES, legacy)
                    .await
                    .unwrap(),
                Progress::Ineligible
            );
            assert!(manager.wire.seen.lock().unwrap().is_empty());

            let first = agent(&pool, &actor, "synthetic-first-codex", false).await;
            let blocker: String = query_scalar(
                "INSERT INTO public.tasks (id,label,ai,cost,status,agent_id)
                 VALUES (gen_random_uuid(),'Synthetic blocker',true,0,'PAUSE',$1) RETURNING id::text",
            )
            .bind(first)
            .fetch_one(&pool)
            .await
            .unwrap();
            let mut denied = pool.begin().await.unwrap();
            assert_eq!(
                stage(&mut denied, first, actor.clone(), GATES, &encryption)
                    .await
                    .unwrap(),
                Admission::Rejected
            );
            denied.rollback().await.unwrap();
            query("UPDATE public.tasks SET status='ERROR' WHERE id=$1::text::uuid")
                .bind(blocker)
                .execute(&pool)
                .await
                .unwrap();
            stage_known(&pool, first, &actor, &encryption).await;
            assert_phase(&pool, first, "queued").await;
            assert_eq!(
                advance(&pool, &client, &encryption, GATES, first)
                    .await
                    .unwrap(),
                Progress::DirectoryCreated
            );
            assert_eq!(
                advance(&pool, &client, &encryption, GATES, first)
                    .await
                    .unwrap(),
                Progress::DirectoryCreated
            );
            assert_phase(&pool, first, "directory_created").await;
            assert_eq!(manager.wire.count("POST", "/managed/instances"), 1);

            // Simulate process loss after a claimed POST and before receiving or
            // storing the receiver's immutable proof. Only GET is legal now.
            let resumed = agent(&pool, &actor, "synthetic-resumed-codex", false).await;
            let operation = stage_known(&pool, resumed, &actor, &encryption).await;
            let mut tx = pool.begin().await.unwrap();
            let queued = storage::read(&mut tx, resumed, true)
                .await
                .unwrap()
                .unwrap();
            assert!(
                storage::advance(&mut tx, &queued, Phase::Submitted)
                    .await
                    .unwrap()
            );
            tx.commit().await.unwrap();
            let witnessed = ColdCreation::new("synthetic-resumed-codex", operation).unwrap();
            manager.wire.receipts.lock().unwrap().insert(
                witnessed.name().into(),
                json!({
                    "instance":witnessed.name(),"operation_id":operation.to_string(),
                    "request_digest":witnessed.request_digest(),"status":"created",
                }),
            );
            assert_eq!(
                advance(&pool, &client, &encryption, GATES, resumed)
                    .await
                    .unwrap(),
                Progress::DirectoryCreated
            );
            assert_phase(&pool, resumed, "directory_created").await;
            assert_eq!(manager.wire.count("POST", "/managed/instances"), 1);

            let policy_target = agent(&pool, &actor, "synthetic-policy-codex", false).await;
            let mut installing = pool.begin().await.unwrap();
            query(
                "INSERT INTO public.harness_execution_configurations (id,provider_code,revision,policy)
                 VALUES (gen_random_uuid(),'codex',1,'{\"disabled_capabilities\":[\"restart\"]}'::jsonb)",
            )
            .execute(&mut *installing)
            .await
            .unwrap();
            let mut racing = pool.begin().await.unwrap();
            let busy = tokio::time::timeout(
                Duration::from_secs(3),
                stage(&mut racing, policy_target, actor.clone(), GATES, &encryption),
            )
            .await
            .unwrap()
            .unwrap_err();
            assert_eq!(
                busy.as_database_error().and_then(|error| error.code()).as_deref(),
                Some("55P03")
            );
            racing.rollback().await.unwrap();
            installing.commit().await.unwrap();
            let mut denied = pool.begin().await.unwrap();
            assert_eq!(
                stage(&mut denied, policy_target, actor.clone(), GATES, &encryption)
                    .await
                    .unwrap(),
                Admission::Rejected
            );
            denied.rollback().await.unwrap();
            assert_eq!(manager.wire.count("POST", "/managed/instances"), 1);
            query(
                "UPDATE public.harness_execution_configurations SET revision=2,policy='{}'::jsonb
                 WHERE provider_code='codex'",
            )
            .execute(&pool)
            .await
            .unwrap();
            stage_known(&pool, policy_target, &actor, &encryption).await;
            manager.wire.hold_post_reply.store(true, Ordering::Release);
            let (worker_pool, worker_client, worker_crypto) =
                (pool.clone(), client.clone(), encryption.clone());
            let before_policy_change = tokio::spawn(async move {
                advance(&worker_pool, &worker_client, &worker_crypto, GATES, policy_target).await
            });
            manager.wire.wait_for_posts(2).await;
            tokio::time::timeout(
                Duration::from_secs(3),
                query(
                    "UPDATE public.harness_execution_configurations
                     SET revision=3,policy='{\"disabled_capabilities\":[\"restart\"]}'::jsonb
                     WHERE provider_code='codex'",
                )
                .execute(&pool),
            )
            .await
            .unwrap()
            .unwrap();
            manager.wire.hold_post_reply.store(false, Ordering::Release);
            assert_eq!(before_policy_change.await.unwrap().unwrap(), Progress::Ineligible);
            assert_phase(&pool, policy_target, "submitted").await;
            query(
                "UPDATE public.harness_execution_configurations SET revision=4,policy='{}'::jsonb
                 WHERE provider_code='codex'",
            )
            .execute(&pool)
            .await
            .unwrap();
            assert_eq!(
                advance(&pool, &client, &encryption, GATES, policy_target).await.unwrap(),
                Progress::Ineligible
            );
            assert_eq!(
                manager.wire.count("GET", "/managed/instances/synthetic-policy-codex/creation-receipt?"),
                0
            );

            let contested = agent(&pool, &actor, "synthetic-contested-codex", false).await;
            stage_known(&pool, contested, &actor, &encryption).await;
            manager.wire.hold_post_reply.store(true, Ordering::Release);
            let (worker_pool, worker_client, worker_crypto) =
                (pool.clone(), client.clone(), encryption.clone());
            let sending = tokio::spawn(async move {
                advance(
                    &worker_pool,
                    &worker_client,
                    &worker_crypto,
                    GATES,
                    contested,
                )
                .await
            });
            manager.wire.wait_for_posts(3).await;
            assert_phase(&pool, contested, "submitted").await;
            assert_eq!(
                advance(&pool, &client, &encryption, GATES, contested)
                    .await
                    .unwrap(),
                Progress::Unconfirmed(ReceiptFailure::Missing)
            );
            assert_phase(&pool, contested, "submitted").await;
            // No DB locks can survive the physical call. Revocation commits
            // before the receiver completes its creation.
            tokio::time::timeout(
                Duration::from_secs(3),
                query("UPDATE public.users SET auth_version=auth_version+1 WHERE id=$1")
                    .bind(actor.user_id)
                    .execute(&pool),
            )
            .await
            .unwrap()
            .unwrap();
            manager.wire.hold_post_reply.store(false, Ordering::Release);
            assert_eq!(sending.await.unwrap().unwrap(), Progress::Ineligible);
            assert_phase(&pool, contested, "submitted").await;
            assert_eq!(
                advance(&pool, &client, &encryption, GATES, contested)
                    .await
                    .unwrap(),
                Progress::Ineligible
            );
            assert_eq!(manager.wire.count("POST", "/managed/instances"), 3);
            assert_eq!(
                manager.wire.count(
                    "GET",
                    "/managed/instances/synthetic-contested-codex/creation-receipt?"
                ),
                1
            );
        });
}
