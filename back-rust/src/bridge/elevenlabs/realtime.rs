//! Duplex ElevenLabs PCM transports. The consumer owns the stream. Dropping
//! it cancels both directions without detached audio tasks or a reconnect.
use super::speech::{Options, language};
use crate::app::{llm::provider_resources, voice::realtime::Error};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, Stream, StreamExt};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
    tungstenite::{
        Message, client::IntoClientRequest, http::HeaderValue, protocol::WebSocketConfig,
    },
};
use url::Url;

pub(crate) const SAMPLE_RATE: u32 = 24000;
pub(crate) const CHANNELS: u16 = 1;
const MAX_MESSAGE: usize = 1024 * 1024;
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn endpoint(base: &str) -> Result<Url, Error> {
    let mut url = provider_resources::safe_endpoint(base).map_err(|_| Error::Configuration)?;
    let scheme = match url.scheme() {
        "https" => "wss",
        "http"
            if url.host_str().is_some_and(|s| {
                s == "localhost"
                    || s.trim_matches(['[', ']'])
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
            }) =>
        {
            "ws"
        }
        _ => return Err(Error::Configuration),
    };
    url.set_scheme(scheme).map_err(|_| Error::Configuration)?;
    Ok(url)
}

async fn connect(url: Url, key: &str) -> Result<Socket, Error> {
    let mut req = url
        .as_str()
        .into_client_request()
        .map_err(|_| Error::Configuration)?;
    if !key.is_empty() {
        let mut secret = HeaderValue::from_str(key).map_err(|_| Error::Configuration)?;
        secret.set_sensitive(true);
        req.headers_mut().insert("xi-api-key", secret);
    }
    provider_resources::client().map_err(|_| Error::Unavailable)?;
    let limits = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE))
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_MESSAGE * 2);
    let (ws, _) = timeout(
        Duration::from_secs(10),
        connect_async_tls_with_config(req, Some(limits), true, None),
    )
    .await
    .map_err(|_| Error::Unavailable)?
    .map_err(|_| Error::Unavailable)?;
    Ok(ws)
}

async fn send(
    sink: &mut (impl futures_util::Sink<Message> + Unpin),
    value: Value,
) -> Result<(), Error> {
    let data = value.to_string();
    if data.len() > MAX_MESSAGE {
        return Err(Error::Protocol);
    }
    timeout(
        Duration::from_secs(10),
        sink.send(Message::Text(data.into())),
    )
    .await
    .map_err(|_| Error::Unavailable)?
    .map_err(|_| Error::Unavailable)
}

async fn read(
    source: &mut (impl Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin),
) -> Result<Value, Error> {
    while let Some(frame) = source.next().await {
        let frame = frame.map_err(|_| Error::Unavailable)?;
        match frame {
            Message::Close(_) => return Err(Error::Closed),
            Message::Text(_) | Message::Binary(_) => {}
            _ => continue,
        }
        let event: Value =
            serde_json::from_slice(&frame.into_data()).map_err(|_| Error::Protocol)?;
        if !event.is_object() {
            return Err(Error::Protocol);
        }
        let kind = event["message_type"].as_str().unwrap_or("");
        if !(event["error"].is_null()
            || event["error"].as_str().is_some_and(|s| s.trim().is_empty()))
            || kind.ends_with("_error")
            || matches!(
                kind,
                "rate_limited"
                    | "quota_exceeded"
                    | "resource_exhausted"
                    | "session_time_limit_exceeded"
            )
        {
            return Err(Error::Unavailable);
        }
        return Ok(event);
    }
    Err(Error::Closed)
}

pub(crate) fn synthesize<'a>(
    base: &'a str,
    key: &'a str,
    voice: &'a str,
    options: Options<'a>,
    segments: impl Stream<Item = String> + Send + 'a,
) -> impl Stream<Item = Result<Vec<u8>, Error>> + Send + 'a {
    async_stream::try_stream! {
        let mut url=endpoint(base)?;
        if key.is_empty(){Err(Error::Configuration)?;}
        let (model,settings)=options.configure(&mut url,voice,true).ok_or(Error::Configuration)?;
        url.path_segments_mut().map_err(|_|Error::Configuration)?.push("stream-input");
        let locale=language(options.language);
        url.query_pairs_mut().extend_pairs([("model_id",model.as_str()),("output_format","pcm_24000"),("auto_mode","true"),("inactivity_timeout","180"),("apply_text_normalization","auto")]);
        if !locale.is_empty(){url.query_pairs_mut().append_pair("language_code",&locale);}
        let (mut sink,mut source)=connect(url,key).await?.split();
        let sending=async {
            send(&mut sink,json!({"text":" ","voice_settings":settings})).await?;
            tokio::pin!(segments);
            while let Some(segment)=segments.next().await{
                if !segment.trim().is_empty(){
                    send(&mut sink,json!({"text":format!("{} ",segment.trim())})).await?;
                }
            }
            send(&mut sink,json!({"text":""})).await
        };
        tokio::pin!(sending);
        let mut done=false;
        loop {
            let frame=tokio::select!{
                result=&mut sending,if !done=>{done=true;result.map(|_|None)},
                received=timeout(Duration::from_secs(180),read(&mut source))=>received.unwrap_or(Err(Error::Unavailable)).map(Some)
            };
            let Some(frame)=frame? else{continue};
            if let Some(encoded)=frame["audio"].as_str().filter(|s|!s.is_empty()){
                let bytes=STANDARD.decode(encoded).map_err(|_|Error::Protocol)?;
                yield bytes;
            }
            if frame["is_final"]==true || frame["isFinal"]==true{
                if !done{timeout(Duration::from_secs(10),&mut sending).await.map_err(|_|Error::Unavailable)??;}
                break;
            }
        }
    }
}

pub(crate) enum Input {
    Audio { pcm: Vec<u8>, speech_detected: bool },
    Commit,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Transcript {
    Partial(String),
    Committed(String),
}

struct Segment {
    bytes: usize,
    speech: bool,
    pending: Vec<u8>,
}
impl Segment {
    fn new() -> Self {
        Self {
            bytes: 0,
            speech: false,
            pending: Vec::new(),
        }
    }
    async fn flush(&mut self, ws: &mut Socket, commit: bool) -> Result<(), Error> {
        let mut payload = json!({"message_type":"input_audio_chunk","audio_base_64":STANDARD.encode(&self.pending)});
        if commit {
            payload["commit"] = json!(true);
        }
        send(ws, payload).await?;
        self.pending.clear();
        Ok(())
    }
}

/// Only the consumer's manual commit ends a turn. Flush long utterances at
/// twenty seconds so that provider commits never leak into the next turn.
pub(crate) fn transcribe<'a>(
    base: &'a str,
    key: &'a str,
    model: &'a str,
    locale: &'a str,
    sample_rate: u32,
    channels: u16,
    audio: impl Stream<Item = Input> + Send + 'a,
) -> Option<impl Stream<Item = Result<Transcript, Error>> + Send + 'a> {
    if !model.ends_with("_realtime") {
        return None;
    }
    Some(async_stream::try_stream! {
        let mut url=endpoint(base)?;
        if !(8000..=192000).contains(&sample_rate)||!(1..=2).contains(&channels){Err(Error::Configuration)?;}
        url.path_segments_mut().map_err(|_|Error::Configuration)?.pop_if_empty().extend(["speech-to-text","realtime"]);
        let locale=language(locale);
        url.query_pairs_mut().extend_pairs([("model_id",model),("audio_format",&format!("pcm_{sample_rate}")),("commit_strategy","manual")]);
        if !locale.is_empty(){url.query_pairs_mut().append_pair("language_code",&locale);}
        let mut socket=connect(url,key.trim()).await?;
        let first=timeout(Duration::from_secs(10),read(&mut socket)).await.map_err(|_|Error::Unavailable)??;
        if first["message_type"]!="session_started"{Err(Error::Protocol)?;}
        let byte_rate=sample_rate as usize*channels as usize*2;
        let mut segment=Segment::new();
        let mut committed=String::new();
        let mut previous=String::new();
        let mut awaiting=None;
        tokio::pin!(audio);
        enum Action{Input(Option<Input>),Event(Result<Value,Error>)}
        loop {
            let action=if let Some((deadline,_))=awaiting{
                Action::Event(tokio::time::timeout_at(deadline,read(&mut socket)).await.unwrap_or(Err(Error::Unavailable)))
            }else{
                tokio::select!{
                    input=audio.next()=>Action::Input(input),
                    frame=read(&mut socket)=>Action::Event(frame),
                }
            };
            match action{
                Action::Input(None)=>{
                    let _=timeout(Duration::from_secs(2),socket.close(None)).await;
                    break;
                }
                Action::Input(Some(input))=>{
                    let manual=matches!(input,Input::Commit);
                    if let Input::Audio{pcm,speech_detected}=input{
                        if pcm.is_empty(){continue;}
                        if pcm.len()>MAX_MESSAGE/2{Err(Error::Protocol)?;}
                        segment.bytes+=pcm.len();
                        segment.speech|=speech_detected;
                        segment.pending.extend_from_slice(&pcm);
                        if segment.pending.len()>=byte_rate/10 {
                            segment.flush(&mut socket,false).await?;
                        }
                    }
                    if manual&&segment.bytes==0{
                        previous.clear();
                        yield Transcript::Committed(std::mem::take(&mut committed));
                    }else if manual||segment.bytes>=byte_rate*20{
                        segment.flush(&mut socket,true).await?;
                        awaiting=Some((tokio::time::Instant::now()+Duration::from_secs(15),manual));
                    }
                }
                Action::Event(frame)=>{
                    let frame=frame?;
                    let complete=match frame["message_type"].as_str(){
                        Some("partial_transcript")=>false,
                        Some("committed_transcript")=>true,
                        _=>continue,
                    };
                    if complete&&awaiting.is_none(){Err(Error::Protocol)?;}
                    let text=frame["text"].as_str().ok_or(Error::Protocol)?.trim();
                    if segment.speech{
                        if committed.len()+text.len()+1>MAX_MESSAGE{Err(Error::Protocol)?;}
                        let partial=format!("{committed} {text}").trim().to_owned();
                        if partial!=previous{
                            previous.clone_from(&partial);
                            yield Transcript::Partial(partial.clone());
                        }
                        if complete{committed=partial;}
                    }
                    if complete{
                        segment=Segment::new();
                        if awaiting.take().is_some_and(|(_,manual)|manual){
                            previous.clear();
                            yield Transcript::Committed(std::mem::take(&mut committed));
                        }
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests;
