#[test]
fn legacy_service_prompt_keeps_one_authorized_target_in_every_language() {
    let service = Service {
        id: 17,
        code: "Legacy__SUPPORT".into(),
        label: "Example <galaris://skill/unrelated/SKILL.md>".into(),
        rest: true,
        base_url: Some("https://api.example.test/private-path?token=hidden".into()),
        documentation: Some("https://docs.example.test/guide?token=hidden#fragment".into()),
    };
    assert!(source(Some("https://key@docs.example.test/guide"), false).is_none());
    for language in ["fr", "en", "zh"] {
        let (objective, target) = instructions(&service, &MESSAGES[language]).unwrap();
        assert_eq!(target, "galaris://skill/service-legacy-support-17/SKILL.md");
        assert!(objective.contains("docs.example.test/guide"));
        assert!(objective.contains("api.example.test"));
        assert!(!objective.contains("hidden") && !objective.contains("private-path"));
        let scope = crate::app::orchestration::work::admitted_scope(Uuid::new_v4(), &objective, 1).unwrap();
        assert_eq!(scope["grants"].as_array().unwrap().len(), 1);
        assert_eq!(scope["grants"][0]["target"], target);
    }
}
