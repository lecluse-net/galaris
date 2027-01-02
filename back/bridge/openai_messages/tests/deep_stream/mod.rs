use super::*;

#[tokio::test]
async fn unset_harness_deadlines_do_not_expire() {
    let start = std::time::Instant::now();
    let settings = test_policy();
    for seconds in [
        settings.execution_timeout_seconds,
        settings.idle_timeout_seconds,
    ] {
        let at = super::super::deadline(start, seconds);
        assert!(at.is_none());
        assert_eq!(super::super::before(at, async { 7 }).await, Some(7));
    }
    let at = super::super::deadline(start, Some(0.001));
    assert!(at.is_some());
    assert_eq!(
        super::super::before(at, std::future::pending::<()>()).await,
        None
    );
}

#[test]
fn external_deep_stream_requires_a_single_complete_text_result() {
    let start = ": online\r\n\r\ndata: {\"choices\":[\r\ndata: {\"delta\":{\"content\":\"été\"}}]}\r\n\r\n";
    let stop = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";
    let usage = "data: {\"choices\":[],\"usage\":{\"completion_tokens\":1}}\n\n";
    let end = "data: [DONE]\n\n";
    let decode = |body: String, policy: ExecutionPolicy| {
        let mut stream = Stream::default();
        for byte in body.as_bytes().chunks(1) {
            stream.push(byte, &policy)?;
        }
        stream.finish().map(|(text, usage, _)| (text, usage))
    };
    let complete = format!("{start}{stop}{usage}{end}");
    assert_eq!(
        decode(complete.clone(), test_policy()),
        Some(("été".into(), json!({"completion_tokens":1})))
    );
    let partial = complete.replace("stop", "length");
    let mut stream = Stream::default();
    stream
        .push(
            format!("extension: 1\n{partial}").as_bytes(),
            &test_policy(),
        )
        .unwrap();
    let (text, _, trace) = stream.finish().unwrap();
    assert_eq!(text, "été");
    assert!(trace.length_limited);
    for body in [
        format!("{start}{end}"),
        format!("{start}{stop}"),
        format!("{start}{stop}{start}{end}"),
        format!("{complete}{end}"),
        format!("{complete}data: partial"),
        format!("{start}data: {{\"error\":\"failed\"}}\n\n{stop}{end}"),
        format!(
            "{start}data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{}}]}}}}]}}\n\n{stop}{end}"
        ),
    ] {
        assert!(decode(body, test_policy()).is_none());
    }
    assert!(
        decode(
            complete.clone(),
            ExecutionPolicy {
                max_stream_bytes: complete.len() as u64 - 1,
                ..test_policy()
            }
        )
        .is_none()
    );
    assert!(
        decode(
            complete,
            ExecutionPolicy {
                max_message_bytes: 4,
                ..test_policy()
            }
        )
        .is_none()
    );
}

#[test]
fn semantic_result_supersedes_progress_without_accepting_late_effects() {
    let mut frames =
        String::from("data: {\"choices\":[{\"delta\":{\"content\":\"Working\"}}]}\n\n");
    for text in ["Inspect", "ing"] {
        let message =
            json!({"type":"tool","tool_name":"thinking","stream_id":"r1","content":text});
        frames.push_str(&format!(
            "event: galaris.agent-message/v1\ndata: {message}\n\n"
        ));
    }
    let terminal = "event: galaris.agent-result/v1\ndata: {\"result\":\"Done\",\"success\":true,\"usage\":{\"requests\":2}}\n\n";
    let decode = |frames: String| {
        let mut stream = Stream::default();
        for chunk in frames.as_bytes().chunks(3) {
            stream.push(chunk, &test_policy())?;
        }
        stream.finish()
    };
    let end = "data: [DONE]\n\n";
    let (text, _, trace) = decode(format!("{frames}{terminal}{end}")).unwrap();
    assert_eq!(text, "Done");
    assert_eq!(trace.messages.len(), 1);
    assert_eq!(trace.messages[0].content, "Inspecting");
    assert_eq!(trace.terminal.unwrap()["usage"]["requests"], 2);
    assert!(decode(format!("{frames}{terminal}{terminal}{end}")).is_none());
    assert!(decode(format!("{frames}{terminal}{frames}{end}")).is_none());
    assert!(decode(format!("{frames}{terminal}{end}").replace("true", "false")).is_none());
}

fn test_policy() -> ExecutionPolicy {
    ExecutionPolicy {
        stream_close_timeout_seconds: 5.0,
        execution_timeout_seconds: None,
        idle_timeout_seconds: None,
        max_message_bytes: 1_000_000,
        max_result_bytes: 16_000_000,
        max_stream_bytes: 64_000_000,
    }
}
