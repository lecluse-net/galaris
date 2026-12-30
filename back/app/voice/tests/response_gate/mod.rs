use super::*;
#[test]
fn response_history_keeps_deduplicating_after_4096_distinct_turns() {
    let mut gate = ResponseGate::default();
    let mut queue = VecDeque::new();
    for n in 0..4097 {
        let response = format!("reply-{n}");
        gate.accept(
            Event::ResponseStarted {
                response: response.clone(),
            },
            &mut queue,
        )
        .unwrap();
        gate.accept(
            Event::Finished {
                response,
                outcome: Outcome::Completed,
            },
            &mut queue,
        )
        .unwrap();
    }
    gate.accept(
        Event::ResponseStarted {
            response: "reply-0".into(),
        },
        &mut queue,
    )
    .unwrap();
    assert_eq!(queue.len(), 4097 * 2);
}

#[test]
fn realtime_barge_in_discards_late_audio_and_tools_and_leaves_one_terminal() {
    let mut gate = ResponseGate::default();
    let mut queue = VecDeque::new();
    let start = |response: &str| Event::ResponseStarted {
        response: response.into(),
    };
    let finish = |response: &str| Event::Finished {
        response: response.into(),
        outcome: Outcome::Completed,
    };
    gate.accept(start("old"), &mut queue).unwrap();
    gate.accept(Event::SpeechStarted, &mut queue).unwrap();
    gate.accept(
        Event::Audio {
            response: "old".into(),
            item: "item".into(),
            pcm: vec![0, 0],
        },
        &mut queue,
    )
    .unwrap();
    gate.accept(start("new"), &mut queue).unwrap();
    gate.accept(finish("old"), &mut queue).unwrap();
    gate.accept(start("old"), &mut queue).unwrap();
    gate.accept(
        Event::ToolCall {
            response: "old".into(),
            item: "stale".into(),
            call: "stale".into(),
            name: "never_dispatch".into(),
            arguments: "{}".into(),
        },
        &mut queue,
    )
    .unwrap();
    gate.accept(finish("new"), &mut queue).unwrap();
    gate.accept(finish("new"), &mut queue).unwrap();
    assert_eq!(
        queue,
        VecDeque::from([
            start("old"),
            Event::SpeechStarted,
            Event::Finished {
                response: "old".into(),
                outcome: Outcome::Interrupted
            },
            start("new"),
            finish("new")
        ])
    );
}
