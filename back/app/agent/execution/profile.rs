//! A profile is issued in the business transaction after the owner has
//! authorized and frozen the exact Work step, Conversation round or Deep turn.
use super::*;

pub(crate) struct Profile<'a, 'db> {
    store: &'a InferenceStore,
    tx: &'a mut Tx<'db>,
    run: Uuid,
    frozen: &'a Value,
    authority: &'a InferenceAuthority,
    deadline: Option<DateTime<Utc>>,
    dispatch: Value,
    binding: [u8; 32],
}

fn parts(text: &Value) -> Value {
    json!([{"kind":"text","format":"plain","text":text}])
}

fn output(output: &Value) -> Result<Value, StoreError> {
    let spec = &output["spec"];
    Ok(match output["kind"].as_str() {
        Some("text") => json!({"kind":"text","format":"plain"}),
        Some(kind @ ("json" | "tool_json")) => {
            json!({"kind":"json","name":output["name"],"schema":output["schema"],
            "mode":if kind=="json" {"native"} else {"tool"}})
        }
        Some("registered") => {
            json!({"kind":"registered","mode":spec["mode"],"contract":spec["contract"],"context":spec["context"]})
        }
        Some("decision") => {
            let questions = output["questions"]
                .as_object()
                .ok_or(StoreError::InvalidRequest("Missing questions"))?;
            json!({"kind":"decision","questions":questions.iter().map(|(key,q)|json!({
                "key":key,"instructions":q["instructions"],"criteria":q["criteria"]
            })).collect::<Vec<_>>()})
        }
        _ => return Err(StoreError::InvalidRequest("Invalid profile output")),
    })
}

impl<'a, 'db> Profile<'a, 'db> {
    pub(crate) fn bind(
        store: &'a InferenceStore,
        tx: &'a mut Tx<'db>,
        run: Uuid,
        frozen: &'a Value,
        authority: &'a InferenceAuthority,
        deadline: Option<DateTime<Utc>>,
        dispatch: Value,
    ) -> Result<(Self, wire::Submit), StoreError> {
        let invalid = StoreError::InvalidRequest("Unbound profile route");
        let proof = authority
            .origin_claim
            .as_ref()
            .ok_or(StoreError::InvalidRequest("Missing owner proof"))?;
        let origin = authority
            .source_kind
            .as_deref()
            .ok_or(StoreError::InvalidRequest("Missing owner"))?;
        let contract = &frozen["origin"];
        let claim = match (origin, contract["kind"].as_str()) {
            ("work", Some("work"))
                if proof["inference_id"] == json!(run)
                    && id(&contract["attempt_id"]).is_ok()
                    && id(&contract["work_id"]).is_ok()
                    && proof["claim"]["attempt_id"] == contract["attempt_id"]
                    && proof["claim"]["work_id"] == contract["work_id"]
                    && proof["claim"]["run_id"] == frozen["run_id"]
                    && match frozen["purpose"].as_str() {
                        Some("agent.dispatch") => dispatch.is_null(),
                        Some("agent.exec") => dispatch["route"] == "exec",
                        Some("agent.synthesis" | "agent.planning" | "agent.planning_recovery") => {
                            dispatch["route"] == "plan"
                        }
                        _ => false,
                    } =>
            {
                &proof["claim"]
            }
            ("conversation", Some("conversation"))
                if proof["kind"] == "work_objective"
                    && proof["round"]["attempt_id"] == json!(run)
                    && id(&contract["round_id"]).is_ok()
                    && proof["round"]["round_id"] == contract["round_id"]
                    && proof["round"]["round_id"] == frozen["run_id"]
                    && frozen["purpose"] == "conversation.work_objective"
                    && frozen["output"]["kind"] == "tool_json"
                    && dispatch["route"] == "exec"
                    && !authority.manual_driver
                    && authority.requester_user_id.is_some()
                    && authority
                        .conversation_input_id
                        .is_some_and(|input| json!(input) == proof["input_id"]) =>
            {
                &proof["round"]
            }
            ("conversation", Some("conversation"))
                if proof["kind"] == "round"
                    && proof["attempt_id"] == json!(run)
                    && id(&contract["round_id"]).is_ok()
                    && proof["round_id"] == contract["round_id"]
                    && proof["round_id"] == frozen["run_id"]
                    && frozen["purpose"] == "conversation.text"
                    && dispatch["route"] == "exec"
                    && !authority.manual_driver
                    && proof.get("driver").is_none() =>
            {
                proof
            }
            // Deep is a conversation purpose. Its private claim binds both
            // identifiers and the execution lease, never a new public origin.
            ("conversation", Some("deep"))
                if proof["kind"] == "deep"
                    && proof["lease_token"] == json!(run)
                    && id(&contract["session_id"]).is_ok()
                    && id(&contract["submission_id"]).is_ok()
                    && proof["session_id"] == contract["session_id"]
                    && proof["submission_id"] == contract["submission_id"]
                    && proof["submission_id"] == frozen["run_id"]
                    && frozen["purpose"] == "conversation.deep"
                    && dispatch["route"] == "exec"
                    && !authority.has_conversation_inputs() =>
            {
                proof
            }
            _ => return Err(invalid),
        };
        let driver_matches = match claim["driver"].as_str() {
            Some("internal") => !authority.manual_driver,
            Some("claude_embedded") => authority.manual_driver,
            Some(crate::app::harnesses::external::DRIVER) => {
                managed::is_managed(authority) && frozen.get("llm_id") == Some(&Value::Null)
            }
            None => {
                matches!(proof["kind"].as_str(), Some("round" | "work_objective"))
                    && origin == "conversation"
            }
            _ => false,
        };
        if !driver_matches
            || authority.authenticated_direct
            || authority.source_id.as_deref().is_none_or(str::is_empty)
            || claim["agent_id"] != frozen["agent_id"]
            || claim["model_id"] != frozen["llm_id"]
            || id(if proof["kind"] == "work_objective" {
                &claim["lease_token"]
            } else {
                &proof["lease_token"]
            })
            .is_err()
        {
            return Err(invalid);
        }
        let mut prompts = Vec::new();
        if frozen["system_prompt"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
        {
            prompts.push(json!({"kind":"system","parts":parts(&frozen["system_prompt"])}));
        }
        for item in frozen["history"].as_array().into_iter().flatten() {
            let role = match item["role"].as_str() {
                Some("user" | "output_retry_feedback") => "user",
                Some("assistant" | "output_retry_assistant") => "assistant",
                _ => return Err(StoreError::InvalidRequest("Invalid history role")),
            };
            // The native history identifies speakers by role within its owner.
            prompts.push(
                json!({"kind":"history","role":role,"author_ref":format!("{origin}:{role}"),
                "parts":parts(&item["content"])}),
            );
        }
        let mut current = Vec::new();
        if frozen["prompt"].as_str().is_some_and(|s| !s.is_empty()) {
            current.push(json!({"kind":"text","format":"plain","text":frozen["prompt"]}));
        }
        if let Some(image) = &authority.conversation_image {
            // The URI stays opaque. Authority over the original file and
            // message lives only in the private, rechecked owner binding.
            current.push(json!({"kind":"resource","resource":{"uri":image.uri}}));
        }
        prompts.push(json!({"kind":"current","parts":current}));
        // The wire ceiling expresses the caller's cap. A managed driver
        // still enforces the narrower catalogue, budgets and grant checks.
        const MAX_CALLS: u64 = 9_007_199_254_740_991;
        let ceiling = [
            claim["request_limit"].as_u64(),
            frozen["api_request"]["request_limit"].as_u64(),
        ]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(MAX_CALLS);
        let tools = frozen["native_tool_limit"]
            .as_u64()
            .unwrap_or(if authority.manual_driver {
                MAX_CALLS
            } else {
                0
            });
        let mut limits = json!({"model_calls":ceiling,"tool_calls":tools});
        if let Some(deadline) = deadline {
            limits["deadline_at"] = json!(deadline);
        }
        if let Some(seconds) = frozen["deadline_seconds"].as_f64() {
            limits["duration_ms"] = json!((seconds * 1000.).ceil() as u64);
        }
        let request = wire::Submit::try_from(json!({
            "version":1,"type":"submit","level":"agent_run","start":"immediate","request_id":run,
            "agent_id":frozen["agent_id"],"origin":origin,"purpose":frozen["purpose"],
            "content":{"prompts":prompts},"output":output(&frozen["output"])?,"limits":limits
        }))
        .map_err(|_| StoreError::InvalidRequest("Invalid profile request"))?;
        let binding = fingerprint(&request);
        Ok((
            Self {
                store,
                tx,
                run,
                frozen,
                authority,
                deadline,
                dispatch,
                binding,
            },
            request,
        ))
    }

    pub(super) async fn admit(self, request: &wire::Submit) -> Result<wire::Admission, Code> {
        if self.binding != fingerprint(request) {
            return Err("forbidden");
        }
        let origin = self.authority.source_kind.as_deref().ok_or("forbidden")?;
        let intent = Intent::new(
            self.authority.requester_user_id.unwrap_or(0),
            origin,
            self.run,
            &json!([
                request,
                self.frozen,
                self.authority,
                self.dispatch,
                self.deadline
            ]),
        );
        if let Some(previous) = intent.lookup(self.tx).await? {
            if previous["execution_id"] != json!(self.run) {
                return Err("conflict");
            }
            return wire::Admission::try_from(previous);
        }
        reserve(
            self.tx,
            self.store,
            self.run,
            request,
            self.frozen.clone(),
            self.authority,
            self.deadline,
            self.dispatch,
            &intent,
        )
        .await
        .map_err(error)?;
        admission(request, self.run)
    }
}

impl wire::Error {
    pub(crate) fn store_error(&self) -> StoreError {
        match self["problem"]["code"].as_str() {
            Some("conflict") => StoreError::Conflict("Profile admission changed"),
            Some("invalid_request" | "forbidden") => {
                StoreError::InvalidRequest("Unbound profile request")
            }
            _ => StoreError::storage(),
        }
    }
}
