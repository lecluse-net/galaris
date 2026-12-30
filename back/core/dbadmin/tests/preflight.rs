use super::*;

#[tokio::test]
async fn preflight_stops_on_a_silent_postgres_server() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let env = json!({
        "POSTGRES_HOST":"127.0.0.1","POSTGRES_PORT":listener.local_addr().unwrap().port().to_string(),
        "POSTGRES_DB":"demo","POSTGRES_USER":"demo","POSTGRES_PASSWORD":"synthetic",
        "DB_PROBE_TIMEOUT_SECONDS":"1"
    });
    let result = tokio::time::timeout(std::time::Duration::from_secs(3), empty_database(Some(&env)))
        .await.unwrap();
    assert_eq!(result.unwrap_err(), "PostgreSQL preflight timed out");
    let unlimited = json!({"DB_PROBE_TIMEOUT_SECONDS":"0"});
    assert_eq!(preflight(Some(&unlimited), async {
        tokio::task::yield_now().await;
        Err("original failure".into())
    }).await.unwrap_err(), "original failure");
}
