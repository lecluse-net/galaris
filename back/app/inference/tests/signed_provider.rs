#[tokio::test]
#[ignore = "requires disposable rust_test and the synthetic signed publisher policy"]
async fn postgres_signed_chat_provider_follows_live_selection_without_falling_back() {
    crate::signed_provider::exercise_signed_chat_provider().await;
}
