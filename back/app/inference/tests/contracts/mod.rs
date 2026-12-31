use super::*;
use serde_json::json;

#[test]
fn historical_task_origin_deserializes_and_writes_only_the_work_wire() {
    let work_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let historical = json!({"kind":"task", "task_id":work_id, "attempt_id":attempt_id});
    let canonical = json!({"kind":"work", "work_id":work_id, "attempt_id":attempt_id});
    let origin = serde_json::from_value::<InferenceOrigin>(historical).unwrap();
    assert_eq!(origin, InferenceOrigin::Work { work_id, attempt_id });
    assert_eq!(serde_json::to_value(origin).unwrap(), canonical);
    assert!(serde_json::from_value::<InferenceOrigin>(json!({
        "kind":"work", "task_id":work_id, "work_id":Uuid::new_v4(), "attempt_id":attempt_id,
    })).is_err());
}

#[test]
fn agent_list_and_management_errors_preserve_their_meaning() {
    use crate::app::agent::directory::DirectoryError;

    for (error, expected) in [
        (DirectoryError::Forbidden, InferenceError::Forbidden),
        (DirectoryError::Storage, InferenceError::Storage),
        (
            DirectoryError::InvalidRequest("Invalid selection"),
            InferenceError::InvalidRequest("Invalid selection"),
        ),
        (
            DirectoryError::Unavailable("Open work"),
            InferenceError::Unavailable("Open work"),
        ),
    ] {
        assert_eq!(InferenceError::from(error), expected);
    }
}
