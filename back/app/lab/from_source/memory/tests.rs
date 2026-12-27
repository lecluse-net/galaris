use super::*;

#[test]
fn memory_extraction_numbers_all_distinct_nonempty_hits() {
    let ids: Vec<_> = (0..11).map(|_| Uuid::new_v4()).collect();
    let hits: Vec<_> = ids
        .iter()
        .map(|id| {
            json!({
                "item":{"id":id,"title":"Fixture","keywords":["synthetic"],"revision":3},
                "excerpt":"  line  one\n next ","score":0.65
            })
        })
        .collect();
    let (memories, identities) = corpus(hits.clone()).unwrap();
    assert_eq!(memories.len(), 11);
    assert_eq!(memories[10]["id"], "memory-011");
    assert_eq!(memories[9]["id"], "memory-010");
    assert_eq!(memories[9]["content"], "line one next");
    assert_eq!(memories[9]["can_enrich"], false);
    assert_eq!(
        identities[9],
        json!({"local_id":"memory-010","production_memory_id":ids[9]})
    );
    let mut duplicates = hits;
    duplicates[1] = duplicates[0].clone();
    duplicates[2]["excerpt"] = json!("\n ");
    let (memories, identities) = corpus(duplicates).unwrap();
    assert_eq!(memories.len(), 9);
    assert_eq!(identities[1]["production_memory_id"], json!(ids[3]));
    assert_eq!(memories[1]["id"], "memory-002");
}

#[test]
fn memory_extraction_keeps_tool_evidence_separate_from_generated_instructions() {
    let id = Uuid::new_v4();
    let mut record = json!({"id":id,"agent_id":4,"message_platform":"chat","ai":false,
    "objective":"Generated plan","data":{"sender.display_name":"Reader","sender.id":7,
        "_original_demand":"Human request"},
    "execution_result":{"result":"AI outcome","messages":[
        {"type":"tool","tool_name":"mcp__galaris__reply","content":"not evidence"},
        {"type":"tool","tool_name":"mcp_galaris_galaris_lookup","content":"empty","success":false}
    ]}});
    let input = work::context(&record, "2026-01-02T03:04:05Z");
    assert_eq!(input["current"][0]["speaker_name"], "Reader");
    assert_eq!(input["current"][0]["text"], "Human request");
    assert_eq!(
        input["work_trace"]["work_uri"],
        format!("galaris://work/{id}")
    );
    assert_eq!(
        input["work_trace"]["tool_evidence"],
        json!([{"event_index":1,"name":"lookup","success":false,"result":"empty"}])
    );
    record["requester_agent_id"] = json!(9);
    let generated = work::context(&record, "2026-01-02T03:04:05Z");
    assert_eq!(generated["current"][0]["speaker_name"], "Agent 9");
    assert_eq!(generated["current"][0]["text"], "Generated plan");
    assert_eq!(generated["work_trace"]["contact"], "");
}

#[test]
fn memory_extraction_binds_audio_and_text_to_the_same_journal_entry() {
    let file = Uuid::new_v4();
    let id = Uuid::new_v4();
    let message = conversation::Message {
        current_message: true,
        ai: false,
        id,
        created_at: Utc::now(),
        text: "Written".into(),
        context: json!({"room":"sample/room","service":"chat","display":"Guest",
            "transcripts":{file.to_string():"  Test transcript "}}),
        files: json!([{"id":file,"kind":"audio","name":"voice.ogg"}]),
    }
    .extract()
    .unwrap();
    assert_eq!(message["speaker_kind"], "human");
    assert_eq!(message["evidence"][0]["kind"], "written");
    assert_eq!(message["evidence"][1]["kind"], "transcription");
    assert_eq!(message["evidence"][1]["message_id"], json!(id));
    assert_eq!(
        message["evidence"][1]["uri"],
        format!("chat://sample%2Froom/{file}")
    );
    assert_eq!(message["evidence"][1]["text"], "Test transcript");
}
