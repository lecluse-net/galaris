use super::*;

fn malformed() -> ApiError {
    invalid("Unsupported Anthropic content")
}

fn blocks(value: &Value) -> Result<Vec<Value>, ApiError> {
    match value {
        Value::String(_) => Ok(vec![json!({"type":"text","text":value})]),
        Value::Array(values) => Ok(values.clone()),
        _ => Err(malformed()),
    }
}

fn text(value: &Value) -> Result<String, ApiError> {
    blocks(value)?
        .into_iter()
        .map(|block| {
            if block["type"] != "text" {
                return Err(malformed());
            }
            block["text"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(malformed)
        })
        .collect()
}

fn media_block(block: &Value, estimate: &mut u64) -> Result<Value, ApiError> {
    let source = &block["source"];
    if source["type"] != "base64" {
        return Err(malformed());
    }
    let mime = source["media_type"].as_str().ok_or_else(malformed)?;
    let data = source["data"].as_str().ok_or_else(malformed)?;
    let url = format!("data:{mime};base64,{data}");
    match (block["type"].as_str(), mime) {
        (Some("document"), "application/pdf" | "text/plain") => {
            *estimate += 4096;
            Ok(json!({"type":"file","file":{"file_data":url}}))
        }
        (Some("image"), "image/png" | "image/jpeg" | "image/gif" | "image/webp") => {
            *estimate += 300;
            Ok(json!({"type":"image_url","image_url":{"url":url}}))
        }
        _ => Err(malformed()),
    }
}

fn tokens(value: &str) -> u64 {
    value
        .chars()
        .map(|c| match c as u32 {
            0x3400..=0x4dbf
            | 0x4e00..=0x9fff
            | 0xf900..=0xfaff
            | 0x3040..=0x30ff
            | 0xac00..=0xd7af => 4u64,
            _ => 1,
        })
        .sum::<u64>()
        .div_ceil(4)
}

pub(in crate::app::llm) fn translate(body: Map<String, Value>) -> Result<(Value, Protocol), ApiError> {
    let source = Value::Object(body);
    let model = source["model"].as_str().unwrap_or_default().to_owned();
    let mut messages = Vec::new();
    let mut estimate = 3;
    if !source["system"].is_null() {
        let instructions = text(&source["system"])?;
        if !instructions.is_empty() {
            messages.push(json!({"role":"system","content":instructions}));
        }
    }
    let input = source["messages"].as_array().ok_or_else(malformed)?;
    for message in input {
        let role = message["role"]
            .as_str()
            .filter(|v| matches!(*v, "user" | "assistant"))
            .ok_or_else(malformed)?;
        let mut content = String::new();
        let mut parts = Vec::new();
        let mut calls = Vec::new();
        let mut answered = false;
        for block in blocks(&message["content"])? {
            match block["type"].as_str() {
                Some("text") => content.push_str(block["text"].as_str().ok_or_else(malformed)?),
                Some("image" | "document") if role == "user" => {
                    if !content.is_empty() {
                        parts.push(json!({"type":"text","text":std::mem::take(&mut content)}));
                    }
                    parts.push(media_block(&block, &mut estimate)?);
                }
                Some("tool_use") if role == "assistant" && block["input"].is_object() => {
                    let name = block["name"].as_str().ok_or_else(malformed)?;
                    let arguments = block["input"].to_string();
                    estimate += 5 + tokens(&format!("{name}{arguments}"));
                    calls.push(json!({"type":"function","id":block["id"],"function":{"name":name,"arguments":arguments}}));
                }
                Some("tool_result") if role == "user" => {
                    let mut value = Vec::new();
                    if block["is_error"] == true {
                        value.push(json!({"type":"text","text":"[tool_error] "}));
                    }
                    for part in blocks(&block["content"])? {
                        match part["type"].as_str() {
                            Some("text") if part["text"].is_string() => {
                                value.push(json!({"type":"text", "text":part["text"]}))
                            }
                            Some("image") => value.push(media_block(&part, &mut estimate)?),
                            _ => return Err(malformed()),
                        }
                    }
                    let value = if value.iter().all(|v| v["type"] == "text") {
                        Value::String(text(&Value::Array(value))?)
                    } else {
                        Value::Array(value)
                    };
                    messages.push(
                        json!({"role":"tool","tool_call_id":block["tool_use_id"],"content":value}),
                    );
                    answered = true;
                }
                Some("thinking" | "redacted_thinking") if role == "assistant" => {}
                _ => return Err(malformed()),
            }
        }
        if !answered || !content.is_empty() || !parts.is_empty() {
            let content = if parts.is_empty() {
                Value::String(content)
            } else {
                parts.push(json!({"type":"text","text":content}));
                Value::Array(parts)
            };
            let mut item = json!({"role":role,"content":content});
            if !calls.is_empty() {
                item["tool_calls"] = Value::Array(calls);
            }
            messages.push(item);
        }
    }
    for message in &messages {
        estimate += 4 + match &message["content"] {
            Value::String(value) => tokens(value),
            Value::Array(parts) => parts
                .iter()
                .filter_map(|part| part["text"].as_str())
                .map(tokens)
                .sum(),
            _ => 0,
        };
    }
    let mut raw = json!({"model":model,"messages":messages});
    for key in ["temperature", "top_p", "stream", "max_tokens"] {
        if !source[key].is_null() {
            raw[key] = source[key].clone();
        }
    }
    if !source["stop_sequences"].is_null() {
        raw["stop"] = source["stop_sequences"].clone();
    }
    if !source["tools"].is_null() {
        let mut tools = Vec::new();
        for tool in source["tools"].as_array().ok_or_else(malformed)? {
            let name = tool["name"].as_str().ok_or_else(malformed)?;
            let description = tool["description"].as_str().unwrap_or_default();
            let schema = &tool["input_schema"];
            estimate += tokens(&format!("{name}{description}{schema}"));
            tools.push(json!({"type":"function","function":{"name":name,"description":description,"parameters":schema}}));
        }
        raw["tools"] = Value::Array(tools);
    }
    if !source["tool_choice"].is_null() {
        let choice = &source["tool_choice"];
        raw["tool_choice"] = match choice["type"].as_str().or(choice.as_str()) {
            Some("tool") => json!({"type":"function","function":{"name":choice["name"]}}),
            Some("any" | "required") => json!("required"),
            Some("auto") => json!("auto"),
            Some("none") => json!("none"),
            _ => return Err(malformed()),
        };
        if let Some(disabled) = choice["disable_parallel_tool_use"].as_bool() {
            raw["parallel_tool_calls"] = json!(!disabled);
        }
    }
    Ok((
        raw,
        Protocol {
            model,
            estimated_tokens: estimate,
        },
    ))
}
