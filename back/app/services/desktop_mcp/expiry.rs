//! Orphaned desktop requests must expire even when no further MCP calls arrive.
use sqlx::PgPool;
use tokio::time::{Duration, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

const BATCH: i64 = 256;

async fn prune(pool: &PgPool) -> Result<(), sqlx::Error> {
    // Bound each transaction after a restart. Another worker, a delivery or
    // an offline notification may already own a row; retry it on the next tick.
    loop {
        let deleted = sqlx::query(
            "WITH expired AS (
                SELECT id FROM public.desktop_mcp_requests
                WHERE expires_at <= statement_timestamp()
                ORDER BY expires_at LIMIT $1 FOR UPDATE SKIP LOCKED
             )
             DELETE FROM public.desktop_mcp_requests r USING expired e WHERE r.id=e.id",
        )
        .bind(BATCH)
        .execute(pool)
        .await?;
        if deleted.rows_affected() < BATCH as u64 {
            return Ok(());
        }
    }
}

pub(crate) async fn serve_desktop_mcp_expiry(pool: PgPool, shutdown: CancellationToken) {
    let mut ticks = tokio::time::interval(Duration::from_secs(30));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return,
            _=ticks.tick()=>{}
        }
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>return,
            result=prune(&pool)=>if result.is_err(){
                tracing::warn!("Desktop MCP request expiry failed, retrying on next tick");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{sleep, timeout};
    use uuid::Uuid;

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL"]
    async fn postgres_services_desktop_mcp_expiry_reclaims_orphans_without_relay_traffic()
    -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()")
                .fetch_one(&pool)
                .await?,
            "rust_test"
        );
        let relay = Uuid::new_v4();
        let service: i32 = sqlx::query_scalar(
            "WITH s AS (
                INSERT INTO services(code,label,description,connection_schema)
                VALUES($1,'Synthetic desktop expiry','','{}') RETURNING id
             )
             INSERT INTO desktop_mcp_relays(id,service_id,desktop_digest,service_digest)
             SELECT $2,id,repeat('a',64),repeat('b',64) FROM s RETURNING service_id",
        )
        .bind(format!("expiry-{relay}"))
        .bind(relay)
        .fetch_one(&pool)
        .await?;
        let live = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO desktop_mcp_requests(id,relay_id,session_key,claimed,expires_at,response_ciphertext)
             SELECT gen_random_uuid(),$1,CASE WHEN n<0 THEN $2 ELSE gen_random_uuid() END,
               n%2=0,CASE WHEN n<0 THEN now()+interval '1 hour' ELSE now() END,
               CASE WHEN n%4=0 THEN 'synthetic-response' END
             FROM generate_series(-4,$3::bigint) n"
        ).bind(relay).bind(live).bind(BATCH+4).execute(&pool).await?;
        let mut held = pool.begin().await?;
        sqlx::query(
            "SELECT id FROM desktop_mcp_requests WHERE relay_id=$1 AND session_key<>$2 LIMIT 1 FOR UPDATE"
        ).bind(relay).bind(live).execute(&mut *held).await?;
        let counts = async || {
            sqlx::query_as::<_,(i64,i64)>(
                "SELECT count(*) FILTER(WHERE session_key=$2),count(*) FILTER(WHERE session_key<>$2)
                 FROM desktop_mcp_requests WHERE relay_id=$1"
            ).bind(relay).bind(live).fetch_one(&pool).await
        };
        let stop = CancellationToken::new();
        let task = tokio::spawn(serve_desktop_mcp_expiry(pool.clone(), stop.clone()));
        let observed = timeout(Duration::from_secs(5), async {
            loop {
                let remaining = counts().await?;
                if remaining.1 <= 1 {
                    return Ok::<_, sqlx::Error>(remaining);
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        stop.cancel();
        timeout(Duration::from_secs(2), task).await??;
        held.rollback().await?;
        assert_eq!(observed??, (4, 1));
        prune(&pool).await?;
        assert_eq!(counts().await?, (4, 0));
        sqlx::query("DELETE FROM services WHERE id=$1")
            .bind(service)
            .execute(&pool)
            .await?;
        Ok(())
    }
}
