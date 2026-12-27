use super::*;
use std::time::Duration;
use tokio::time::timeout;

async fn tone(output: &Audio, input: &mut Audio, hz: f32) {
    let frame: Vec<i16> = (0..480)
        .map(|i| {
            let phase = std::f32::consts::TAU * hz * i as f32 / 24000.;
            (phase.sin() * 8000.) as i16
        })
        .collect();
    for _ in 0..15 {
        output.outgoing.send(frame.clone()).await.unwrap();
    }
    loop {
        let decoded = input.incoming.recv().await.expect("remote audio closed");
        assert_eq!(decoded.len(), 480);
        // Ignore initial silence and Opus delay. Measure energy at the
        // injected frequency independently of decoder phase.
        let (mut real, mut imaginary) = (0., 0.);
        for (i, sample) in decoded.into_iter().enumerate() {
            let phase = std::f32::consts::TAU * hz * i as f32 / 24000.;
            real += phase.cos() * sample as f32;
            imaginary += phase.sin() * sample as f32;
        }
        if real.hypot(imaginary) / 480. > 500. {
            break;
        }
    }
    output.drained().await;
}

#[tokio::test]
async fn local_call_trickles_ice_and_carries_opus_in_both_directions() {
    timeout(Duration::from_secs(18), async {
        let (caller, offer, mut microphone) = offer_for_test().await;
        let mut trickle = Vec::new();
        let mut initial = String::new();
        for line in offer.lines() {
            if let Some(candidate) = line.strip_prefix("a=candidate:") {
                trickle.push(format!("candidate:{candidate}"));
            } else if line != "a=end-of-candidates" {
                initial.push_str(line);
                initial.push_str("\r\n");
            }
        }
        assert!(!trickle.is_empty());
        let (callee, answer, mut speaker) = accept(&initial, vec![]).await.unwrap();
        assert!(answer.contains("a=candidate:"));
        assert_eq!(
            callee
                .candidate(Some("candidate:invalid"), None, Some(0))
                .await,
            Err(Error::InvalidCandidate)
        );
        for candidate in trickle {
            callee
                .candidate(Some(&candidate), None, Some(0))
                .await
                .unwrap();
        }
        callee.candidate(None, None, None).await.unwrap();
        caller.answer_for_test(&answer).await;
        assert!(caller.connected().await && callee.connected().await);
        tone(&microphone, &mut speaker, 400.).await;
        tone(&speaker, &mut microphone, 800.).await;
        let copy = callee.clone();
        tokio::join!(callee.close(), copy.ended(), caller.close());
        assert_eq!(copy.candidate(None, None, None).await, Err(Error::Closed));
        copy.close().await;
    })
    .await
    .expect("local WebRTC call timed out");
}

#[tokio::test]
async fn reject_unsupported_media_and_drop_only_unplayed_audio() {
    let pcmu = "m=audio 9 UDP/TLS/RTP/SAVPF 0\r\na=rtpmap:0 PCMU/8000\r\n";
    assert!(matches!(
        accept(pcmu, vec![]).await,
        Err(Error::InvalidOffer)
    ));
    let (mut audio, _sender, mut playback) = pair(3);
    for sample in 1..=3 {
        audio.outgoing.try_send(vec![sample; 480]).unwrap();
    }
    assert_eq!(playback.try_recv().unwrap()[0], 1);
    let mut remaining = std::collections::VecDeque::from([4; 480]);
    audio.pause(&mut remaining);
    assert!(playback.try_recv().is_err());
    assert_eq!(remaining.into_iter().collect::<Vec<_>>(), [vec![2;480], vec![3;480], vec![4;480]].concat());
    for sample in 5..=6 {
        audio.outgoing.try_send(vec![sample; 480]).unwrap();
    }
    assert_eq!(audio.clear(), 2);
    audio.drained().await;
    assert!(playback.try_recv().is_err());
    drop(playback);
    assert!(audio.outgoing.is_closed());
}

#[tokio::test]
async fn separate_publisher_and_subscriber_deliver_opus_with_status_channel() {
    timeout(Duration::from_secs(12), async {
        let (publisher, offer, output) = publish(vec![]).await.unwrap();
        assert!(offer.contains("m=application "));
        assert!(offer.contains("a=sendonly"));
        let (subscriber, answer, mut input) = subscribe(&offer, vec![]).await.unwrap();
        assert!(answer.contains("a=recvonly"));
        publisher.apply_answer(&answer).await.unwrap();
        assert!(subscriber.connected().await && publisher.connected().await);
        tone(&output, &mut input, 400.).await;
        tokio::join!(publisher.close(), subscriber.close());
    })
    .await
    .expect("separate peer audio timed out");
}
