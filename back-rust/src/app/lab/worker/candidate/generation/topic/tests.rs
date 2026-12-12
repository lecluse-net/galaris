use super::*;

fn config() -> Value {
    json!({"prompts":{"continuity_system_prompt":"Frozen continuity",
        "resolution_system_prompt":"Frozen resolution"},"topics":[],
        "prior":{"version":"sample","fallback_probability":0.25},"continuity_threshold":0.8})
}

#[test]
fn topic_window_uses_prior_history_and_preserves_marked_unicode_text() {
    let messages = [100, 110, 130, 160].map(|time| json!({"timestamp":time,"text":"海洋🐬"}));
    let parameters = &config()["prior"];
    let result = window::prior(&messages, parameters);
    assert_eq!(result["local_median_gap_seconds"].as_f64(), Some(15.0));
    assert!((result["probability"].as_f64().unwrap() - 0.8543768175919811).abs() < 1e-12);
    let lines: Vec<Value> = window::render(&messages, 6)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(lines[0]["text"], "海洋");
    assert_eq!(lines[0]["context_truncated"], true);
    assert_eq!(lines[0]["time"]["utc"], "1970-01-01T00:01:40+00:00");
    assert_eq!(lines[3]["text"], "海洋🐬");
    assert_eq!(lines[3]["current_message"], true);
    assert_eq!(
        window::prior(&messages[..1], parameters)["probability"],
        0.25
    );
    for (time, quality) in [
        (0, "missing"),
        (99, "non_monotonic"),
        (100, "coarse_zero_gap"),
    ] {
        assert_eq!(
            window::prior(
                &[messages[0].clone(), json!({"timestamp":time})],
                parameters
            )["timestamp_quality"],
            quality
        );
    }
}

#[tokio::test]
async fn topic_exchange_inherits_per_room_and_reuses_only_the_portable_catalogue() {
    let input = json!({"messages":[
        {"room_external_id":"a","text":"Welcome","sender_is_ai":true},
        {"room_external_id":"a","text":"Roads"},
        {"room_external_id":"a","text":"More roads"},
        {"room_external_id":"b","text":"Hello","sender_is_ai":true},
        {"room_external_id":"b","text":"Roads here too"},
        {"room_external_id":"a","text":"Trees"},
        {"room_external_id":"b","text":"Thanks","sender_is_ai":true}
    ]});
    let id = "a961c881-4f60-5ef0-9664-df85c8aa3fae";
    let mut script = [
        (
            Stage::Creation,
            json!({"title":" Straße ","keywords":["Z"," a ","Z"]}),
        ),
        (Stage::Continuity, json!({"same_topic_probability":0.8})),
        (Stage::Reuse, json!({"topic_id":id})),
        (Stage::Continuity, json!({"same_topic_probability":0.79})),
        (Stage::Reuse, json!({"topic_id":Uuid::nil()})),
        (Stage::Creation, json!({"title":"Trees"})),
    ]
    .into_iter();
    let result = detect(&input, &config(), false, async |request: Request| {
        let (expected, answer) = script.next().unwrap();
        assert_eq!(request.stage, expected);
        assert!(request.questions.is_none());
        if expected == Stage::Reuse {
            assert!(request.prompt.contains(id));
        }
        Ok(answer)
    })
    .await
    .unwrap();
    assert!(script.next().is_none());
    assert_eq!(
        result["topics"],
        json!([null, "Straße", "Straße", null, "Straße", "Trees", "Straße"])
    );
}

#[tokio::test]
async fn topic_decision_uses_choice_then_separate_generation_and_stops_on_failure() {
    let input = json!({"initial_topic":{"title":"Forests"},"messages":[
        {"text":"Canopy"},{"text":"Glaciers"},{"text":"More ice"}]});
    let mut n = 0;
    let result = detect(&input, &config(), true, async |request: Request| {
        n += 1;
        match n {
            1 | 2 => {
                assert!(request.questions.unwrap()["continuity"].allows("same"));
                assert_eq!(request.system, "Frozen continuity");
                Ok(
                    json!({"answers":{"continuity":{"choice":if n==1{"same"}else{"different"},
                    "probabilities":{"same":0.01}}}}),
                )
            }
            3 => {
                assert!(request.questions.unwrap()["topic"].allows("new"));
                Ok(json!({"answers":{"topic":{"choice":"new"}}}))
            }
            4 => {
                assert_eq!(request.stage, Stage::Creation);
                assert!(request.questions.is_none());
                assert_eq!(request.system, "Frozen resolution");
                Err("writer unavailable".to_owned())
            }
            _ => panic!("unexpected inference after failure"),
        }
    })
    .await;
    assert_eq!(result.unwrap_err(), "writer unavailable");
    assert_eq!(n, 4);
}
