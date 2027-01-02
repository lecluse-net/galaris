use super::*;

fn request(operation: Operation, args: Value) -> Result<Request, InferenceError> {
    Request::new(
        Op::Generation(operation),
        args,
        [0; 32],
        uuid::Uuid::new_v4(),
    )
}

#[test]
fn multimedia_generation_binds_specialist_managed_files_and_principal() {
    for (operation, name, options) in [
        (
            Operation::SoundGenerate,
            "sound_generate",
            json!({"loop":true,"duration":2}),
        ),
        (
            Operation::MusicGenerate,
            "music_generate",
            json!({"composition":{"sections":[{"name":"intro","duration_ms":3000}]}}),
        ),
    ] {
        let mut args = options;
        args["prompt"] = json!("Synthetic storm");
        args["destination"] = json!("file://");
        args["invocation_key"] = json!(format!("private-retry-key\n{}", "x".repeat(350)));
        let change = request(operation, args.clone()).unwrap();
        assert_eq!(change.op.tool().name, name);
        let declared = caps::for_configuration("multimedia", false)
            .find(|tool| tool.name == name)
            .expect("multimedia policy");
        assert!(!declared.conversation);
        assert_eq!(
            declared.capability().default,
            crate::app::connection::capabilities::State::Ask
        );
        let (spec, key) = change.generation().unwrap();
        assert_eq!(spec.operation, operation);
        assert_eq!(spec.model, "configured");
        assert_eq!(key.as_deref(), args["invocation_key"].as_str());
        assert!(!change.preview().contains("private-retry-key"));
        assert!(change.for_work(uuid::Uuid::new_v4()).generation().is_err());
        for (field, value) in [
            ("destination", "file:///subdirectory"),
            ("first_frame_uri", "file:///frame.png"),
            ("resolution", "720p"),
            ("aspect_ratio", "16:9"),
            ("invocation_key", "  "),
            ("model", "external"),
            ("operation", "image_read"),
            ("prompt", "   "),
        ] {
            let mut invalid = args.clone();
            invalid[field] = json!(value);
            assert!(request(operation, invalid).is_err());
        }
    }
    assert!(caps::for_configuration("multimedia", false).all(|tool| tool.name != "video_generate"));
    assert!(
        request(
            Operation::MusicGenerate,
            json!({"prompt":"storm","destination":"file://","loop":true})
        )
        .is_err()
    );
    assert!(
        request(
            Operation::MusicGenerate,
            json!({"prompt":"storm","destination":"file://","composition":{
        "sections":[{"name":"part[title]","duration_ms":0}]}})
        )
        .is_err()
    );
}
