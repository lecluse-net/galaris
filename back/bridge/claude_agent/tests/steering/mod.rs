use super::*;

#[tokio::test]
async fn only_the_acknowledged_interrupt_and_exact_session_confirm_steering() {
    let session = Uuid::new_v4();
    let interrupted = json!({
        "type": "result",
        "subtype": "error_during_execution",
        "is_error": true,
        "session_id": session,
    });
    for accepted in [true, false] {
        let signal = SteeringSignal::default();
        let mut interrupt = Interrupt::new(Some(signal.clone()));
        let mut input = Vec::new();
        signal.request();
        interrupt.requested().await;
        interrupt.send(&mut input).await.unwrap();
        let sent: Value = serde_json::from_slice(&input).unwrap();
        assert_eq!(sent["type"], "control_request");
        assert_eq!(sent["request"]["subtype"], "interrupt");
        assert!(interrupt.blocks_callbacks());
        interrupt.observe_acknowledgement(&json!({
            "type":"control_response",
            "response":{"request_id":Uuid::new_v4(),"subtype":"success"},
        }));
        assert!(!interrupt.confirm_terminal(&interrupted, session));
        interrupt.observe_acknowledgement(&json!({
            "type":"control_response",
            "response":{
                "request_id":sent["request_id"],
                "subtype":if accepted {"success"} else {"error"},
            },
        }));
        assert!(!signal.confirmed());
        assert!(!interrupt.confirm_terminal(&interrupted, Uuid::new_v4()));
        let mut failed = interrupted.clone();
        failed["api_error_status"] = json!(503);
        assert!(!interrupt.confirm_terminal(&failed, session));
        let mut normal = interrupted.clone();
        normal["subtype"] = json!("success");
        normal["is_error"] = json!(false);
        assert!(!interrupt.confirm_terminal(&normal, session));
        assert_eq!(interrupt.confirm_terminal(&interrupted, session), accepted);
        assert_eq!(signal.confirmed(), accepted);
        assert_eq!(interrupt.blocks_callbacks(), accepted);
    }
}

#[tokio::test]
async fn a_normal_terminal_wins_when_the_interrupt_cannot_be_written() {
    let signal = SteeringSignal::default();
    let mut interrupt = Interrupt::new(Some(signal.clone()));
    let (mut input, child_input) = tokio::io::duplex(1024);
    drop(child_input);
    let (mut child_output, output) = tokio::io::duplex(1024);
    let mut output = FrameReader::new(tokio::io::BufReader::new(output));
    signal.request();
    let mut event = Box::pin(interrupt.next_frame(&mut input, &mut output));
    // The rejected write happens before the child's final stdout bytes arrive.
    assert!(futures_util::poll!(event.as_mut()).is_pending());
    let terminal = json!({"type":"result","subtype":"success","is_error":false,
        "result":"Synthetic completed answer"});
    send_frame(&mut child_output, &terminal).await.unwrap();
    assert_eq!(event.await.unwrap(), Some(terminal));
    assert!(!signal.confirmed());
}

#[tokio::test]
async fn closed_input_drains_delayed_output_and_reports_real_eof() {
    let (mut child, output) = tokio::io::duplex(1024);
    let mut reader = FrameReader::new(tokio::io::BufReader::new(output));
    let error = InferenceError::Protocol("Synthetic closed input");
    let terminal = json!({"type":"result","subtype":"success","result":"Synthetic late reply"});
    let send = async {
        send_frame(&mut child, &json!({"type":"progress"}))
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(2_050)).await;
        send_frame(&mut child, &terminal).await.unwrap();
        drop(child);
    };
    let (result, ()) = tokio::join!(terminal_after_closed_input(&mut reader, error), send);
    assert_eq!(result.unwrap(), Some(terminal));
    assert_eq!(
        terminal_after_closed_input(&mut reader, error).await,
        Err(error)
    );
}
