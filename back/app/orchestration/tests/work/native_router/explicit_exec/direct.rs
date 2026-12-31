use super::*;
use crate::app::inference::embedded_anthropic::fixture;

pub(super) async fn configure(pool: &PgPool, provider: i32, standard: i32, key: &Encryption) {
    // Both effort levels use a single private endpoint. Revoking ownership
    // must invalidate a draft even when the profile has a fallback.
    sqlx::query(
        "UPDATE public.llm_providers SET catalog_code='anthropic-api',api_key=$2 WHERE id=$1",
    )
    .bind(provider)
    .bind(key.encrypt(fixture::SECRET))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE public.llms SET llm_provider_id=$1 WHERE id=$2")
        .bind(provider)
        .bind(standard)
        .execute(pool)
        .await
        .unwrap();
}

pub(super) async fn serve(
    State(provider): State<Arc<Provider>>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(headers.get("x-api-key").unwrap(), fixture::SECRET);
    let model = request["model"].as_str().unwrap();
    assert!(matches!(model, STANDARD | HIGH));
    assert_eq!(request["stream"], true);
    assert!(request["messages"].to_string().contains("Answer the synthetic explicit work"));
    let turn = {
        let mut models = provider.models.lock().unwrap();
        models.push(model.to_owned());
        models.len() as u64
    };
    // Keep an incomplete answer truncated until the Work attempt settles,
    // including any continuation requested by the pinned client.
    if !provider.refuse.load(Ordering::SeqCst) {
        provider.started.add_permits(1);
        provider.release.acquire().await.unwrap().forget();
    }
    let (text, reason) = if provider.refuse.load(Ordering::SeqCst) {
        ("An incomplete report", "max_tokens")
    } else {
        (ANSWER, "end_turn")
    };
    fixture::message(
        model,
        turn,
        json!({"type":"text","text":""}),
        json!({"type":"text_delta","text":text}),
        reason,
        (7, 3),
    )
}
