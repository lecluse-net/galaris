//! Observe the admitted Rig Responses exchange without a second HTTP send.

use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

use futures_util::StreamExt;
use rig_core::{
    driver::{Exchange, Opening, Transport},
    error::ProviderError,
    providers::openai::responses_api::wire::Responses,
    wire::{Encoded, WireFrame},
};
use rig_reqwest::ReqwestClient;
use serde_json::Value;
use tokio::sync::mpsc;

use super::PhysicalEvidence;
mod functions;
#[cfg(test)]
mod tests;
use functions::Function;

const MAX_FRAME: usize = 2 * 1024 * 1024;
const MAX_NATIVE_BYTES: usize = 32 * 1024 * 1024;
const MAX_NATIVE_EVENTS: usize = 50_000;

#[derive(Clone)]
pub(super) struct ResponsesRelay {
    transport: ReqwestClient,
    sender: mpsc::Sender<Value>,
    evidence: Arc<PhysicalEvidence>,
    validate_before_publication: bool,
}

impl ResponsesRelay {
    pub(super) fn new(
        transport: ReqwestClient,
        sender: mpsc::Sender<Value>,
        evidence: Arc<PhysicalEvidence>,
        validate_before_publication: bool,
    ) -> Self {
        Self {
            transport,
            sender,
            evidence,
            validate_before_publication,
        }
    }
}

impl Transport<Responses> for ResponsesRelay {
    fn send(&self, payload: Encoded, exchange: Exchange) -> Opening<WireFrame> {
        let opened = Transport::<Responses>::send(&self.transport, payload, exchange);
        let sender = self.sender.clone();
        let evidence = self.evidence.clone();
        let validate_before_publication = self.validate_before_publication;
        Opening::new(async move {
            let opened = opened.await?;
            Ok(opened.map_frames(move |mut frames| async_stream::try_stream! {
                let mut fence = Fence::default();
                let mut terminal = None;
                let mut pending = Vec::new();
                let mut pending_bytes = 0usize;
                let mut inserted=0u64;
                while let Some(frame) = frames.next().await {
                    let frame = frame?;
                    let bytes = frame.as_bytes();
                    fence.charge(bytes.len())?;
                    if bytes == b"[DONE]" {
                        if terminal.is_none() {
                            Err(ProviderError::Truncated)?;
                        }
                        continue;
                    }
                    if terminal.is_some() {
                        Err(invalid("Data followed the terminal Responses event"))?;
                    }
                    let mut event = serde_json::from_slice::<Value>(bytes)
                        .map_err(|_| invalid("Invalid JSON in the Responses stream"))?;
                    let suffix=event["output_index"].as_u64().and_then(|index|fence.items.get(&index))
                        .and_then(|item|item.function.as_ref()?.suffix(&event));
                    let kind=fence.classify(&event,evidence.tools.get())?;
                    if let Some(mut extra)=suffix{
                        let before=event["sequence_number"].as_u64()
                            .unwrap_or_else(||fence.last_sequence.unwrap_or_default().saturating_add(1));
                        extra["sequence_number"]=adjusted(before,inserted)?;
                        let len=extra.to_string().len();
                        fence.charge(len)?;
                        pending_bytes+=len;
                        pending.push(extra);
                        inserted+=1;
                    }
                    if inserted>0 && let Some(number)=event["sequence_number"].as_u64(){
                        event["sequence_number"]=adjusted(number,inserted)?;
                    }
                    match kind {
                        FrameKind::Progress => {
                            if fence.calls.is_empty() && !validate_before_publication{
                                sender.send(event).await.map_err(|_| invalid("The Responses reader closed"))?;
                            }else{
                                pending_bytes+=bytes.len();
                                if pending_bytes>MAX_FRAME {
                                    Err(invalid("Responses functions exceeded their delivery budget"))?;
                                }
                                pending.push(event);
                            }
                            yield frame;
                        }
                        FrameKind::Terminal => {
                            // Rig can stop reading at a provider terminal. Hold it
                            // back so an extra terminal or stream error cannot
                            // produce a successful durable result.
                            terminal = Some((frame, event));
                        }
                        FrameKind::Failure => {
                            // The decoder classifies failure, but the client gets
                            // only the gateway's sanitized terminal error.
                            yield frame;
                            return;
                        }
                        FrameKind::KeepAlive => {}
                    }
                }
                if let Some((frame, event)) = terminal {
                    if !pending.is_empty(){
                        evidence.hold_until_validated(pending)?;
                    }
                    evidence.record_native_responses_terminal(event);
                    yield frame;
                } else {
                    Err(ProviderError::Truncated)?;
                }
            }))
        })
    }
}

#[derive(Default)]
struct Fence {
    id: Option<String>,
    last_sequence: Option<u64>,
    items: BTreeMap<u64, Item>,
    item_ids: HashSet<String>,
    calls: HashSet<String>,
    bytes: usize,
    count: usize,
}

struct Item {
    id: String,
    kind: String,
    done: bool,
    text: BTreeMap<u64, String>,
    function: Option<Function>,
}

#[derive(Clone, Copy)]
enum FrameKind {
    Progress,
    Terminal,
    Failure,
    KeepAlive,
}

impl Fence {
    fn charge(&mut self, length: usize) -> Result<(), ProviderError> {
        self.bytes = self.bytes.saturating_add(length);
        self.count += 1;
        if length > MAX_FRAME || self.bytes > MAX_NATIVE_BYTES || self.count > MAX_NATIVE_EVENTS {
            return Err(invalid("The Responses stream exceeded its journal budget"));
        }
        Ok(())
    }

    fn classify(
        &mut self,
        event: &Value,
        tools: Option<&super::ToolTurn>,
    ) -> Result<FrameKind, ProviderError> {
        let kind = event["type"]
            .as_str()
            .ok_or_else(|| invalid("Responses event type is missing"))?;
        if kind == "keepalive" {
            return Ok(FrameKind::KeepAlive);
        }
        if !event["sequence_number"].is_null() {
            let sequence = event["sequence_number"]
                .as_u64()
                .filter(|sequence| self.last_sequence.is_none_or(|last| *sequence > last))
                .ok_or_else(|| invalid("Responses events are out of sequence"))?;
            self.last_sequence = Some(sequence);
        }
        let document = &event["response"];
        if kind == "response.created" {
            let id = bounded_id(&document["id"])
                .ok_or_else(|| invalid("Native Responses identity is missing"))?;
            if self.id.is_some()
                || !document["output"].as_array().is_none_or(Vec::is_empty)
                || !matches!(
                    document["status"].as_str(),
                    None | Some("in_progress" | "queued")
                )
            {
                return Err(invalid("Invalid initial Responses event"));
            }
            self.id = Some(id.to_owned());
            return Ok(FrameKind::Progress);
        }
        if matches!(kind, "response.failed" | "error") {
            return Ok(FrameKind::Failure);
        }
        let id = self
            .id
            .as_deref()
            .ok_or_else(|| invalid("Responses data preceded its identity"))?;
        for value in [&document["id"], &event["response_id"]] {
            if !value.is_null() && value.as_str() != Some(id) {
                return Err(invalid("Responses identity changed during streaming"));
            }
        }
        match kind {
            "response.in_progress" | "response.queued" => {
                if document["id"].as_str() != Some(id)
                    || !document["output"].as_array().is_none_or(Vec::is_empty)
                    || !matches!(
                        document["status"].as_str(),
                        None | Some("in_progress" | "queued")
                    )
                {
                    return Err(invalid("Responses lifecycle event lost its identity"));
                }
            }
            "response.completed" | "response.incomplete" => {
                if document["id"].as_str() != Some(id) {
                    return Err(invalid("Responses terminal lost its identity"));
                }
                if !self.calls.is_empty()
                    && (kind != "response.completed"
                        || document["status"] != "completed"
                        || self.items.iter().any(|(index, seen)| {
                            seen.function.is_some()
                                && (!seen.done
                                    || usize::try_from(*index)
                                        .ok()
                                        .and_then(|i| document["output"].get(i))
                                        .is_none())
                        }))
                {
                    return Err(invalid("Responses terminal omitted a client function"));
                }
                for (offset, item) in document["output"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    if item["type"] == "function_call" && !self.items.contains_key(&(offset as u64))
                    {
                        return Err(invalid("Undeclared Responses function item"));
                    }
                    if let Some(seen) = self.items.get(&(offset as u64))
                        && (item["id"].as_str() != Some(seen.id.as_str())
                            || item["type"].as_str() != Some(seen.kind.as_str())
                            || !seen.matches_text(item))
                    {
                        return Err(invalid("Responses terminal changed an output item"));
                    }
                }
                return Ok(FrameKind::Terminal);
            }
            "response.output_item.added" | "response.output_item.done" => {
                self.item(kind, event, tools)?
            }
            "response.function_call_arguments.delta" | "response.function_call_arguments.done" => {
                self.subject(event, "function_call")?;
                self.items
                    .get_mut(&event["output_index"].as_u64().unwrap())
                    .and_then(|item| item.function.as_mut())
                    .ok_or_else(|| invalid("Unexpected Responses function fragments"))?
                    .fragment(event, kind.ends_with(".done"))?;
            }
            "response.content_part.added" | "response.content_part.done" => {
                if event["part"]["type"] != "output_text" {
                    return Err(invalid("Unexpected nontext Responses content"));
                }
                self.text(event, event["part"]["text"].as_str(), true)?;
            }
            "response.output_text.delta" => self.text(event, event["delta"].as_str(), false)?,
            "response.output_text.done" => self.text(event, event["text"].as_str(), true)?,
            "response.output_text.annotation.added" => {
                self.subject(event, "message")?;
            }
            "response.reasoning_summary_part.added"
            | "response.reasoning_summary_part.done"
            | "response.reasoning_summary_text.delta"
            | "response.reasoning_summary_text.done" => {
                self.subject(event, "reasoning")?;
            }
            _ => return Err(invalid("Unsupported event in the text Responses stream")),
        }
        Ok(FrameKind::Progress)
    }

    fn item(
        &mut self,
        kind: &str,
        event: &Value,
        tools: Option<&super::ToolTurn>,
    ) -> Result<(), ProviderError> {
        let item = &event["item"];
        let id =
            bounded_id(&item["id"]).ok_or_else(|| invalid("Responses item identity is missing"))?;
        let item_kind = item["type"]
            .as_str()
            .filter(|kind| matches!(*kind, "message" | "reasoning" | "function_call"))
            .ok_or_else(|| invalid("Unsupported item in the text Responses stream"))?;
        let index = event["output_index"]
            .as_u64()
            .ok_or_else(|| invalid("Responses item index is missing"))?;
        if kind == "response.output_item.added" {
            if self.items.contains_key(&index) || !self.item_ids.insert(id.to_owned()) {
                return Err(invalid("Duplicate item in the Responses stream"));
            }
            self.items.insert(
                index,
                Item {
                    id: id.to_owned(),
                    kind: item_kind.to_owned(),
                    done: false,
                    text: BTreeMap::new(),
                    function: (item_kind == "function_call")
                        .then(|| Function::new(item, tools, &mut self.calls))
                        .transpose()?,
                },
            );
        } else {
            let seen = self
                .items
                .get_mut(&index)
                .filter(|item| !item.done && item.id == id && item.kind == item_kind)
                .ok_or_else(|| invalid("Responses item ended with a different identity"))?;
            if let Some(function) = &mut seen.function {
                function.finish_item(item)?;
            }
            if !seen.matches_text(item) {
                return Err(invalid("Responses item disagrees with its streamed text"));
            }
            seen.done = true;
        }
        Ok(())
    }

    fn subject(&self, event: &Value, kind: &str) -> Result<(), ProviderError> {
        let item = event["output_index"]
            .as_u64()
            .and_then(|index| self.items.get(&index));
        if !item.is_some_and(|item| {
            !item.done && item.kind == kind && event["item_id"].as_str() == Some(item.id.as_str())
        }) {
            return Err(invalid("Responses fragment has no matching output item"));
        }
        Ok(())
    }

    fn text(
        &mut self,
        event: &Value,
        text: Option<&str>,
        snapshot: bool,
    ) -> Result<(), ProviderError> {
        self.subject(event, "message")?;
        let content = event["content_index"]
            .as_u64()
            .ok_or_else(|| invalid("Responses content index is missing"))?;
        let text = text.ok_or_else(|| invalid("Responses text content is missing"))?;
        let item = self
            .items
            .get_mut(&event["output_index"].as_u64().unwrap())
            .expect("subject verified");
        let prefix = item.text.entry(content).or_default();
        if snapshot {
            if !text.starts_with(prefix.as_str()) {
                return Err(invalid("Responses text disagrees with its streamed prefix"));
            }
            *prefix = text.to_owned();
        } else {
            prefix.push_str(text);
        }
        Ok(())
    }
}

impl Item {
    fn matches_text(&self, item: &Value) -> bool {
        if let Some(function) = &self.function {
            return function.matches(item);
        }
        self.text.iter().all(|(index, prefix)| {
            usize::try_from(*index)
                .ok()
                .and_then(|index| item["content"].get(index))
                .and_then(|part| part["text"].as_str())
                .is_some_and(|text| text.starts_with(prefix.as_str()))
        })
    }
}

fn bounded_id(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|id| !id.is_empty() && id.chars().count() <= 300 && !id.contains('\0'))
}

fn invalid(message: &'static str) -> ProviderError {
    ProviderError::Response(message.into())
}

fn adjusted(sequence: u64, inserted: u64) -> Result<Value, ProviderError> {
    sequence
        .checked_add(inserted)
        .map(Value::from)
        .ok_or_else(|| invalid("Invalid Responses sequence"))
}
