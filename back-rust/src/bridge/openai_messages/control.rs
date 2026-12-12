//! A managed Work actor is created once. Its status URL is derived locally
//! from the grant. No response may redirect execution or provide authority.
use super::*;
use sha2::{Digest, Sha256};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

fn actor(credential: &str) -> String {
    hex::encode(Sha256::digest(credential.as_bytes()))
}

impl Transport {
    pub(super) async fn exchange(
        &self,
        path: &str,
        grant: Option<&str>,
        body: Option<Value>,
    ) -> Option<Value> {
        let transport = provider_transport().ok()?;
        let client = transport.inner()?;
        let url = format!("{}/galaris/{path}", self.base);
        let mut req = match body {
            Some(value) => client.post(url).json(&value),
            None => client.get(url),
        }
        .timeout(Duration::from_secs(30));
        if let Some(token) = &self.token {
            req = req.bearer_auth(token);
        }
        if let Some(secret) = grant {
            req = req.header("X-Galaris-Run-Context", secret);
            if let Some(identity) = &self.work_identity {
                req = req
                    .header("X-Galaris-Agent-Run-Id", identity.run.to_string())
                    .header("X-Galaris-Work-Id", identity.work.to_string())
                    .header("X-Galaris-Agent-Id", identity.agent.to_string())
                    .header("X-Galaris-Model-Code", &self.model)
                    .header("X-Galaris-Model-Name", &self.model)
                    .header("X-Galaris-Approval-Action", "ask")
                    .header("X-Galaris-Effort", "standard");
            }
        }
        let mut response = req.send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if (bytes.len() + chunk.len()) as u64 > self.policy.max_result_bytes {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        let value = serde_json::from_slice::<Value>(&bytes).ok()?;
        if !value.is_object() || grant.is_some_and(|s| contains_token(&value, s)) {
            return None;
        }
        Some(value)
    }

    pub(crate) async fn stop(&self, grant: &str) -> bool {
        let path = format!("runs/{}", actor(grant));
        let cancel = async {
            self.exchange(&format!("{path}/cancel"), Some(grant), Some(json!({})))
                .await?;
            let state = self.exchange(&path, Some(grant), None).await?;
            (state["stopped"] == true
                && state
                    .get("runtime_run_id")
                    .is_none_or(|value| value == &actor(grant)))
            .then_some(())
        };
        matches!(
            tokio::time::timeout(Duration::from_secs(10), cancel).await,
            Ok(Some(()))
        )
    }

    pub(crate) fn managed(
        self: Arc<Self>,
        system: String,
        prompt: String,
        grant: Arc<str>,
        retry: Option<Value>,
        sent: Arc<AtomicBool>,
        continuation: Option<Value>,
    ) -> AgentStream {
        Box::pin(futures_util::stream::once(async move {
            let limit =
                Duration::from_secs_f64(self.policy.execution_timeout_seconds.unwrap_or(86400.0));
            let result = tokio::time::timeout(
                limit,
                self.control(system, prompt, &grant, retry, &sent, continuation),
            )
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| {
                let mut failed = AIResult::from_prompts(String::new(), String::new());
                failed.fail(InferenceError::Protocol(
                    "Managed Harness did not confirm completion.",
                ));
                failed
            });
            AgentEvent::Result {
                result: Box::new(result),
            }
        }))
    }

    async fn control(
        &self,
        system: String,
        prompt: String,
        grant: &str,
        retry: Option<Value>,
        sent: &AtomicBool,
        continuation: Option<Value>,
    ) -> Option<AIResult> {
        let started = Instant::now();
        let capabilities = self.exchange("capabilities", None, None).await?;
        if capabilities["authorization_protocol"] != "galaris.runtime-authorization/v1"
            || capabilities["resumable_runs"] != true
            || (self
                .work_identity
                .as_ref()
                .is_some_and(|identity| identity.run_scoped_llm)
                && capabilities["run_scoped_llm"] != true)
        {
            return None;
        }
        let id = actor(grant);
        if let Some(retry) = retry {
            let body = json!({"model":self.model,"messages":[{"role":"system","content":system},{"role":"user","content":prompt}],"galaris_network_retry":retry});
            sent.store(true, Ordering::Release);
            let created = self.exchange("runs", Some(grant), Some(body)).await?;
            if created["runtime_run_id"] != id {
                return None;
            }
        } else {
            // A previous observer committed the send marker. Even a missing
            // actor must never turn this GET into another creation request.
            sent.store(true, Ordering::Release);
        }
        let path = format!("runs/{id}");
        let idle = Duration::from_secs_f64(self.policy.idle_timeout_seconds.unwrap_or(600.));
        let mut deadline = tokio::time::Instant::now() + idle;
        let mut progress = (0, 0);
        let mut resumed = false;
        loop {
            let mut state =
                tokio::time::timeout_at(deadline, self.exchange(&path, Some(grant), None))
                    .await
                    .ok()??;
            if state
                .get("runtime_run_id")
                .is_some_and(|other| other != &id)
            {
                return None;
            }
            match state["status"].as_str()? {
                "running" | "waiting_for_children" if state["stopped"] != true => {
                    let next = (
                        state["messages"].as_array().map_or(0, Vec::len),
                        state["result"].as_str().map_or(0, str::len),
                    );
                    if next.0 > progress.0 || next.1 > progress.1 {
                        progress = (next.0.max(progress.0), next.1.max(progress.1));
                        deadline = tokio::time::Instant::now() + idle;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                "waiting_for_children" if state["stopped"] == true => {
                    // Only the Work owner can confirm delegated children.
                    // Remote messages are telemetry, never proof of a link.
                    if !state["error"].is_null()
                        || self
                            .token
                            .as_ref()
                            .is_some_and(|token| contains_token(&state, token))
                    {
                        return None;
                    }
                    let mut trace = trace::Trace::default();
                    if !state["messages"].is_null() {
                        for item in state["messages"].as_array_mut()? {
                            trace.append(item.take(), &self.policy)?;
                        }
                    }
                    let mut result = AIResult::from_prompts(prompt, system);
                    result.messages = trace.messages;
                    result.usage = usage(&state["usage"]);
                    result.cost = result.usage.cost;
                    result.execution_time = started.elapsed().as_secs_f64();
                    result
                        .metadata
                        .insert("runtime_children".into(), json!(true));
                    result.metadata.insert("runtime_run_id".into(), json!(id));
                    return Some(result);
                }
                "waiting_for_authorization" => {
                    let stopped = state["stopped"] == true;
                    if stopped && state["approval_parked"] != true {
                        return None;
                    }
                    let mut ids = serde_json::from_value::<Vec<uuid::Uuid>>(
                        state["authorization_requests"].take(),
                    )
                    .ok()?;
                    if ids.is_empty() || ids.len() > 50 {
                        return None;
                    }
                    ids.sort();
                    ids.dedup();
                    let ids = json!(ids);
                    if continuation.as_ref() != Some(&ids) {
                        let mut result = AIResult::from_prompts(prompt, system);
                        result.metadata.insert("runtime_wait".into(), ids);
                        return Some(result);
                    }
                    if stopped && !resumed {
                        let body = json!({"model":self.model,"messages":[{"role":"system","content":system},{"role":"user","content":prompt}]});
                        let response = self
                            .exchange(&format!("{path}/resume"), Some(grant), Some(body))
                            .await?;
                        if response.get("runtime_run_id").is_some_and(|v| v != &id) {
                            return None;
                        }
                        resumed = true;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                "completed" => {
                    let text = state["result"].as_str()?.to_owned();
                    state["metadata"] = json!({"runtime_run_id":id});
                    let mut trace = trace::Trace::default();
                    trace.conclude(state, &self.policy)?;
                    return self.result(system, prompt, text, Value::Null, trace, started);
                }
                _ => return None,
            }
        }
    }
}
