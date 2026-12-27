use super::*;
use crate::app::{chat::calls::transport::pair, voice::realtime::Settings};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_tungstenite::{WebSocketStream, accept_async, tungstenite::Message};

type Socket = WebSocketStream<TcpStream>;

async fn emit(socket: &mut Socket, event: Value) {
    socket
        .send(Message::Text(event.to_string().into()))
        .await
        .unwrap();
}
async fn read(socket: &mut Socket) -> Value {
    serde_json::from_slice(&socket.next().await.unwrap().unwrap().into_data()).unwrap()
}
async fn delta(socket: &mut Socket, response: &str, item: &str, sample: i16, count: usize) {
    let delta = STANDARD.encode(sample.to_le_bytes().repeat(count));
    emit(socket,json!({"type":"response.output_audio.delta","response_id":response,"item_id":item,"delta":delta})).await;
}

#[tokio::test]
async fn realtime_duplex_interrupts_a_full_speaker_without_replaying_old_deltas() {
    timeout(Duration::from_secs(8),async{
        let listener=TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base=format!("http://{}/v1",listener.local_addr().unwrap());
        let provider=async {
            let (stream,_)=listener.accept().await.unwrap();
            let mut socket=accept_async(stream).await.unwrap();
            emit(&mut socket,json!({"type":"session.created"})).await;
            let update=read(&mut socket).await;
            assert_eq!(update["session"]["tools"],json!([]));
            emit(&mut socket,json!({"type":"session.updated"})).await;
            socket
        };
        let open=Session::open(&base,"fixture",Settings{
            model:"synthetic",voice:None,instructions:"Synthetic call",tools:&[],output_audio:true,input_transcription:None
        });
        let (mut socket,session)=tokio::join!(provider,open);
        let (audio,mic,mut speaker)=pair(1);
        let occupancy=audio.outgoing.clone();
        let playback=tokio::spawn(run(audio,session.unwrap(),None));
        emit(&mut socket,json!({"type":"response.created","response":{"id":"a"}})).await;
        delta(&mut socket,"a","first",-7,13).await;
        delta(&mut socket,"a","first",-7,FRAME*3).await;
        while occupancy.capacity()!=0 {tokio::task::yield_now().await;}
        assert_eq!(speaker.try_recv().unwrap(),vec![-7;FRAME]);
        while occupancy.capacity()!=0 {tokio::task::yield_now().await;}
        mic.send(vec![-123i16;FRAME]).await.unwrap();
        assert_eq!(read(&mut socket).await,json!({"type":"input_audio_buffer.append",
            "audio":STANDARD.encode((-123i16).to_le_bytes().repeat(FRAME))}));
        emit(&mut socket,json!({"type":"input_audio_buffer.speech_started"})).await;
        assert_eq!(read(&mut socket).await,json!({"type":"conversation.item.truncate",
            "item_id":"first","content_index":0,"audio_end_ms":20}));
        assert!(speaker.try_recv().is_err());
        delta(&mut socket,"a","first",-8,FRAME).await;
        emit(&mut socket,json!({"type":"response.done","response":{"id":"a","status":"cancelled"}})).await;
        emit(&mut socket,json!({"type":"response.created","response":{"id":"b"}})).await;
        delta(&mut socket,"b","next",2345,35).await;
        emit(&mut socket,json!({"type":"response.done","response":{"id":"b","status":"completed"}})).await;
        while occupancy.capacity()!=0 {tokio::task::yield_now().await;}
        let last=speaker.try_recv().unwrap();
        assert_eq!(&last[..35],&[2345;35]);
        assert_eq!(&last[35..],&[0;FRAME-35]);
        emit(&mut socket,json!({"type":"response.created","response":{"id":"c"}})).await;
        emit(&mut socket,json!({"type":"response.done","response":{"id":"c","status":"completed",
            "output":[{"type":"function_call","id":"i","call_id":"c","name":"test","arguments":"{}"}]}})).await;
        assert_eq!(playback.await.unwrap(),Err(Error::Protocol));
        assert!(matches!(socket.next().await,Some(Ok(Message::Close(_)))));
    }).await.expect("speaker congestion must not delay microphone or interruption");
}

#[tokio::test]
async fn realtime_queues_long_audio_and_truncates_each_unheard_item() {
    let mut queue = Playback::default();
    queue.append("a".into(), &vec![1; FRAME * 2 + 2]).unwrap();
    queue.0.front_mut().unwrap().frame();
    queue.append("b".into(), &[2, 0]).unwrap();
    queue.finish();
    let (tx, mut rx) = mpsc::channel(2);
    queue.interrupt(0, &tx).await.unwrap();
    assert_eq!(rx.try_recv().unwrap(), ("a".into(), 20));
    assert_eq!(rx.try_recv().unwrap(), ("b".into(), 0));
    queue.interrupt(0, &tx).await.unwrap();
    assert!(rx.try_recv().is_err());
    let chunk = vec![0; FRAME * 2 * 200];
    for _ in 0..21 {
        queue.append("c".into(), &chunk).unwrap();
    }
    assert_eq!(queue.0[0].samples.len(), 4200 * FRAME);
    for id in 0..33 {
        queue.append(id.to_string(), &[1, 2]).unwrap();
    }
    let receive = async {
        assert_eq!(rx.recv().await, Some(("c".into(), 0)));
        for id in 0..33 {
            assert_eq!(rx.recv().await, Some((id.to_string(), 0)));
        }
    };
    let (result, _) = tokio::join!(queue.interrupt(0, &tx), receive);
    result.unwrap();
}
