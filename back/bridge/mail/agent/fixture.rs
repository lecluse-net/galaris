use super::*;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

pub(crate) async fn account(
    pool: &PgPool,
    key: &Encryption,
    agent: i32,
    port: u16,
    smtp_port: u16,
    start_tls: bool,
) -> Result<(String, i32, i32), sqlx::Error> {
    let security = if start_tls { "starttls" } else { "tls" };
    let code = format!("mail-{}", Uuid::new_v4().simple());
    let protocol = json!({"settings":{"imap_host":"127.0.0.1","imap_port":port.to_string(),"smtp_host":"127.0.0.1","smtp_port":smtp_port.to_string(),"smtp_security":security},
            "param_map":{"email_address":"email","imap_username":"email","smtp_username":"email","imap_password":"password","smtp_password":"password"}});
    let service:i32=sqlx::query_scalar("INSERT INTO services(code,label,description,connection_schema,mail_config) VALUES($1,'Mailbox','','{}',$2) RETURNING id")
            .bind(&code).bind(protocol).fetch_one(pool).await?;
    sqlx::query("UPDATE services SET connection_schema=$2 WHERE id=$1")
            .bind(service).bind(json!({"params":{"email":{"type":"string"},"password":{"type":"password"},"allowed_mailboxes":{"type":"string"}}}))
            .execute(pool).await?;
    let account: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,agent_id,active) VALUES($1,$2,true) RETURNING id",
    )
    .bind(service)
    .bind(agent)
    .fetch_one(pool)
    .await?;
    sqlx::query("INSERT INTO connection_params(connection_id,param_name,param_value) VALUES
          ($1,'email','fixture@example.test'),($1,'password',$2),($1,'allowed_mailboxes','[\"inbox\"]')")
          .bind(account).bind(key.encrypt("synthetic secret")).execute(pool).await?;
    Ok((code, service, account))
}
pub(crate) async fn cleanup(pool: &PgPool, service: i32, account: i32) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM connection_params WHERE connection_id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM connections WHERE id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM services WHERE id=$1")
        .bind(service)
        .execute(pool)
        .await?;
    Ok(())
}
