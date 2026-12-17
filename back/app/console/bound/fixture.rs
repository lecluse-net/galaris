use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use sqlx::PgPool;

/// Register one disposable SSH account and its real signed command helper.
pub(crate) async fn signed(
    pool: &PgPool,
    key: &Encryption,
    agent: i32,
) -> (i32, std::path::PathBuf) {
    use crate::app::console::native;
    use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};
    use uuid::Uuid;
    let root = PathBuf::from(std::env::var("GALARIS_TEST_SFTP_FIXTURE").unwrap());
    let home = root.join("code-home");
    let read = |file: &str| fs::read_to_string(root.join(file)).unwrap();
    let mut db = pool.begin().await.unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active)
         SELECT $1,id,true FROM public.services WHERE code='console' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&mut *db)
    .await
    .unwrap();
    for (name, value) in [
        ("host", "127.0.0.1".into()),
        ("port", read("port").trim().into()),
        ("username", "fixture-code".into()),
        ("private_key", key.encrypt(&read("client"))),
        ("private_key_passphrase", key.encrypt("synthetic-secret")),
        ("known_host_key", key.encrypt(&read("server.pub"))),
    ] {
        sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,$2,$3)")
            .bind(connection).bind(name).bind(value).execute(&mut *db).await.unwrap();
    }
    let account = BoundConsole::resolve(&mut db, connection, agent, key)
        .await
        .unwrap();
    let stored = native::StoredKey {
        id: Uuid::new_v4(),
        connection_scope: native::scope(connection, &account.credentials),
        encrypted_signing_key: key.encrypt(&hex::encode([42_u8; 32])),
    };
    sqlx::query("INSERT INTO public.console_exec_credentials(id,connection_id,connection_scope,phase,encrypted_signing_key)
                 VALUES($1,$2,$3,'active',$4)")
        .bind(stored.id).bind(connection).bind(&stored.connection_scope)
        .bind(&stored.encrypted_signing_key).execute(&mut *db).await.unwrap();
    let installation = stored.decrypt(key).unwrap();
    let executable = installation.executable(&home);
    fs::create_dir_all(executable.parent().unwrap()).unwrap();
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        _ => panic!("fixture requires a packaged architecture"),
    };
    let mut bytes = fs::read(Path::new("/opt/galaris-exec").join(arch)).unwrap();
    bytes.extend(installation.identity());
    fs::write(&executable, bytes).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        installation.directory(&home).join("active-release"),
        installation.id.to_string(),
    )
    .unwrap();
    assert!(
        std::process::Command::new("chown")
            .args(["-R", "fixture-code:fixture-code"])
            .arg(home.join(".galaris"))
            .status()
            .unwrap()
            .success()
    );
    db.commit().await.unwrap();
    (connection, home)
}

pub(crate) struct Fixture {
    pub server: tokio::net::TcpListener,
    pub account: i32,
    service: i32,
    original: Option<(Value, Option<Value>)>,
}
impl Fixture {
    pub(crate) async fn open(
        pool: &PgPool,
        key: &Encryption,
        agent: i32,
    ) -> Result<Self, sqlx::Error> {
        let original: Option<(Value, Option<Value>)> = sqlx::query_as(
            "SELECT connection_schema,global_params FROM services WHERE code='console'",
        )
        .fetch_optional(pool)
        .await?;
        let schema = json!({"params":{"host":{"type":"string"},"port":{"type":"integer"},"username":{"type":"string"},"known_host_key":{"type":"string"},"private_key":{"type":"password"}}});
        let service:i32=sqlx::query_scalar("INSERT INTO services(code,label,description,connection_schema) VALUES('console','Console','',$1) ON CONFLICT(code) DO UPDATE SET connection_schema=EXCLUDED.connection_schema,global_params=NULL RETURNING id")
        .bind(schema).fetch_one(pool).await?;
        let account: i32 = sqlx::query_scalar(
            "INSERT INTO connections(agent_id,service_id,active) VALUES($1,$2,true) RETURNING id",
        )
        .bind(agent)
        .bind(service)
        .fetch_one(pool)
        .await?;
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let pin = format!(
            "ssh-ed25519 {}",
            STANDARD.encode(b"\x00\x00\x00\x0bssh-ed25519fixture")
        );
        sqlx::query("INSERT INTO connection_params(connection_id,param_name,param_value) VALUES
        ($1,'host','127.0.0.1'),($1,'port',$2),($1,'username','fixture'),($1,'known_host_key',$3),($1,'private_key',$4)")
        .bind(account).bind(server.local_addr().unwrap().port().to_string()).bind(pin).bind(key.encrypt("synthetic-key")).execute(pool).await?;
        Ok(Self {
            account,
            service,
            server,
            original,
        })
    }
    pub(crate) async fn close(self, pool: &PgPool) -> Result<(), sqlx::Error> {
        let Self {
            account,
            service,
            original,
            ..
        } = self;
        sqlx::query("DELETE FROM connection_params WHERE connection_id=$1")
            .bind(account)
            .execute(pool)
            .await?;
        sqlx::query("DELETE FROM connections WHERE id=$1")
            .bind(account)
            .execute(pool)
            .await?;
        if let Some((schema, globals)) = original {
            sqlx::query("UPDATE services SET connection_schema=$2,global_params=$3 WHERE id=$1")
                .bind(service)
                .bind(schema)
                .bind(globals)
                .execute(pool)
                .await?;
        } else {
            sqlx::query("DELETE FROM services WHERE id=$1")
                .bind(service)
                .execute(pool)
                .await?;
        }
        Ok(())
    }
}
