use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use sqlx::PgPool;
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
