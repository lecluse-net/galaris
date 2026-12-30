#[cfg(test)]
#[tokio::test]
async fn project_public_and_managed_calls_keep_separate_event_requirements() {
    let tool = crate::app::services::native_capabilities::PROJECT
        .iter()
        .find(|tool| tool.name == "project_create")
        .unwrap();
    let input = &INPUTS[tool.name];
    let draft = json!({"title":"Release checks","project_id":1});
    let (managed, public) = tokio::join!(input.validator(tool, false), input.validator(tool, true));
    assert!(managed.unwrap().is_valid(&draft));
    assert!(public.unwrap().is_valid(&draft));
    let invalid = json!({"title":"Release checks","project_id":1,"event_id":42});
    assert!(
        !input
            .validator(tool, true)
            .await
            .unwrap()
            .is_valid(&invalid)
    );
    let long = json!({"title":"Release checks","project_id":1,"description":"x".repeat(2_000_001)});
    assert!(input.validator(tool, true).await.unwrap().is_valid(&long));
    let tracked = json!({"title":"Release checks","parent_id":1,"event_id":Uuid::new_v4()});
    assert!(input.validator(tool, true).await.unwrap().is_valid(&tracked));
    assert!(input.validator(tool, false).await.unwrap().is_valid(&draft));
}
