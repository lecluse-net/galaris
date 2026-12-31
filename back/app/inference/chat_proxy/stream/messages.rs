use super::super::anthropic::{Protocol, error};
use super::*;

// Anthropic counts uncached input separately. The durable ledger keeps
// the provider's inclusive total for accounting and pricing.
fn terminal_usage(result: &AIResult, estimated: Option<u64>) -> Value {
    let usage = &result.usage;
    let mut value = json!({"output_tokens":usage.output_tokens});
    if usage.input_tokens > 0 || usage.cache_read_tokens > 0 || usage.cache_write_tokens > 0 {
        value["input_tokens"] = json!(
            usage
                .input_tokens
                .saturating_sub(usage.cache_read_tokens)
                .saturating_sub(usage.cache_write_tokens)
        );
        value["cache_read_input_tokens"] = json!(usage.cache_read_tokens);
        value["cache_creation_input_tokens"] = json!(usage.cache_write_tokens);
    } else if let Some(estimate) = estimated {
        value["input_tokens"] = json!(estimate);
    }
    value
}

fn reason(result: &AIResult) -> &'static str {
    match finish_reason(result) {
        "length" => "max_tokens",
        "tool_calls" => "tool_use",
        _ => "end_turn",
    }
}

fn tools(result: &AIResult) -> impl Iterator<Item = Value> + '_ {
    result.messages.iter().filter_map(|message| {
        Some(json!({
            "type":"tool_use","id":message.tool_call_external_id,"name":message.tool_name,
            "input":message.tool_arguments.as_ref()?,
        }))
    })
}

fn event(kind: &'static str, mut data: Value) -> Event {
    data["type"] = json!(kind);
    Event::default().event(kind).data(data.to_string())
}

fn text_delta(text: &str) -> Event {
    event(
        "content_block_delta",
        json!({"index":0,"delta":{"type":"text_delta","text":text}}),
    )
}

fn fault() -> Event {
    event(
        "error",
        json!({"error":{"type":"api_error","message":"Provider stream failed"}}),
    )
}

pub(in crate::app::inference::chat_proxy) async fn respond_messages(
    state: AppState,
    id: Uuid,
    request: Value,
    authority: InferenceAuthority,
    streaming: bool,
    api: Protocol,
) -> Result<Response, ApiError> {
    let mut message = json!({"id":format!("msg_{}",id.simple()),"type":"message","role":"assistant","model":api.model,
        "content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":api.estimated_tokens,"output_tokens":0}});
    if !streaming {
        let result = complete(state, id, request, authority, "Provider stream failed").await?;
        let mut response = if unsuccessful(&result) {
            error(terminal_error_status(&result))
        } else {
            let mut blocks = Vec::new();
            if !result.result.is_empty() {
                blocks.push(json!({"type":"text","text":result.result}));
            }
            blocks.extend(tools(&result));
            message["content"] = Value::Array(blocks);
            message["stop_reason"] = json!(reason(&result));
            message["usage"] = terminal_usage(&result, Some(api.estimated_tokens));
            Json(message).into_response()
        };
        set_correlation(&mut response, id, call_id(&result));
        return Ok(response);
    }

    let (mut reader, lifetime) = open_reader(state, id, request, authority).await?;
    let first = reader
        .next()
        .await
        .map_err(|()| ApiError::new(StatusCode::BAD_GATEWAY, "Provider stream failed"))?;
    let call = match &first {
        Reply::Text { call, .. } => Some(*call),
        Reply::Terminal(result) => call_id(result),
    };
    if let Reply::Terminal(result) = &first
        && unsuccessful(result)
    {
        lifetime.finished.cancel();
        let mut response = error(terminal_error_status(result));
        set_correlation(&mut response, id, call);
        return Ok(response);
    }

    let frames = async_stream::stream! {
        let lifetime=lifetime;
        let mut first=Some(first);
        let mut emitted=String::new();
        let mut text=false;
        yield Ok::<_,Infallible>(event("message_start",json!({"message":message})));
        loop{
            let reply=if let Some(value)=first.take(){Ok(value)}else{reader.next().await};
            match reply{
                Ok(Reply::Text{call:physical,delta}) if Some(physical)==call=>{
                    if !text{
                        yield Ok(event("content_block_start",json!({"index":0,"content_block":{"type":"text","text":""}})));
                        text=true;
                    }
                    emitted.push_str(&delta);
                    yield Ok(text_delta(&delta));
                }
                Ok(Reply::Terminal(result))=>{
                    lifetime.finished.cancel();
                    let Some(tail)=result.result.strip_prefix(emitted.as_str()).filter(|_|!unsuccessful(&result)) else {
                        yield Ok(fault());return;
                    };
                    if !tail.is_empty(){
                        if !text{
                            yield Ok(event("content_block_start",json!({"index":0,"content_block":{"type":"text","text":""}})));
                            text=true;
                        }
                        yield Ok(text_delta(tail));
                    }
                    if text{yield Ok(event("content_block_stop",json!({"index":0})));}
                    for (n,mut block) in tools(&result).enumerate(){
                        let index=n+usize::from(text);
                        let input=block["input"].to_string();
                        block["input"]=json!({});
                        yield Ok(event("content_block_start",json!({"index":index,"content_block":block})));
                        yield Ok(event("content_block_delta",json!({"index":index,"delta":{"type":"input_json_delta","partial_json":input}})));
                        yield Ok(event("content_block_stop",json!({"index":index})));
                    }
                    yield Ok(event("message_delta",json!({"delta":{"stop_reason":reason(&result),"stop_sequence":null},"usage":terminal_usage(&result,None)})));
                    yield Ok(event("message_stop",json!({})));
                    return;
                }
                _=>{yield Ok(fault());return;}
            }
        }
    };
    let mut response = Sse::new(frames).into_response();
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    set_correlation(&mut response, id, call);
    Ok(response)
}
