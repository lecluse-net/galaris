//! Version-bound one-action grants. Agent administration and Services share
//! connection mutations but authorize them through distinct delegations.
use super::{
    native_capabilities::{self as caps, ServiceChange as Op},
    service_reads::{account_version, references, version},
    team_directory::{self, PolicyMode, PolicyScope, approval::Action},
};
use crate::{
    app::{
        agent::directory::active_team_agent_ids,
        connection::{agent_change, delegated_catalogue::selected},
        inference::contracts::InferenceError,
    },
    core::{authorize::lock_granted_codes_in, crypto::Encryption},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use std::sync::LazyLock;
mod generation;
mod catalogue;
type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: InferenceError = InferenceError::Forbidden;
const INVALID: InferenceError =
    InferenceError::InvalidRequest("Invalid Service connection change.");
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}
pub(crate) fn schema(op: Op) -> Value {
    if let Op::Generation(operation) = op {
        return generation::schema(operation);
    }
    if let Op::File(change)=op{return crate::app::file_share::tools::change_schema(change);}
    if let Op::Calendar(change) = op { return crate::app::calendar::mcp::change::schema(change); }
    if let Op::Topic(change)=op{return crate::app::topic::change::schema(change);}
    if let Op::Lab(change)=op{return crate::app::lab::mcp::change::schema(change);}
    if op == Op::DocumentShare {
        return crate::app::document::mcp_share::schema();
    }
    #[cfg(target_os = "linux")]
    if op == Op::AudioMessage {
        return crate::app::mcp::native::audio_message::schema();
    }
    if op==Op::GenerateImage{
        return json!({"additionalProperties":false,"properties":{"prompt":{"type":"string"},"attachments":{"anyOf":[{"type":"string"},{"items":{"type":"string"},"type":"array"},{"type":"null"}],"default":null},"destination":{"default":"","title":"Destination"},"width":{"anyOf":[{"description":"Preferred output dimension in pixels; native size is chosen best effort. Supply both width and height.","minimum":1,"type":"integer"},{"type":"null"}],"default":null},"height":{"anyOf":[{"description":"Preferred output dimension in pixels; native size is chosen best effort. Supply both width and height.","minimum":1,"type":"integer"},{"type":"null"}],"default":null}},"required":["prompt"],"type":"object"});
    }
    if op==Op::PdfPage {
        return json!({"additionalProperties":false,"properties":{"file":{"type":"string"},"destination":{"type":"string"},"page":{"default":1,"description":"Physical PDF page number, starting at 1.","minimum":1,"type":"integer"}},"required":["file","destination"],"type":"object"});
    }
    if op == Op::AnalysisStart {
        return crate::app::orchestration::analysis_read::analyze::schema();
    }
    if op == Op::AnalysisCancel {
        return crate::app::orchestration::analysis_read::schema();
    }
    if let Op::Goal(change)=op{return crate::app::goal::mcp::schema(change);}
    if let Op::Skill(change) = op {
        return crate::app::skill::change::schema(change);
    }
    if let Op::Process(change) = op {
        return crate::app::process::mcp::change::schema(change);
    }
    static INPUTS: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("service_change_inputs.json"))
            .expect("Service change schemas")
    });
    INPUTS[op.tool().name].clone()
}
pub(crate) struct Grant {
    pub(crate) scope: PolicyScope,
    pub(crate) requires_approval: bool,
    pub(crate) manager: i32,
    pub(crate) hash: [u8; 32],
    level: String,
}
pub(crate) async fn grant(tx: &mut Tx<'_>, caller: i32, op: Op) -> Result<Grant, InferenceError> {
    if matches!(op, Op::Generation(_)) && !Op::ALL.contains(&op) {
        return Err(DENIED);
    }
    let manager = caps::lock_active_manager(tx, caller).await?;
    caps::lock_internal_execute(tx).await?;
    let (scope, mode, source) =
        team_directory::lock_policy_for(tx, caller, Action::Service(op)).await?;
    // A local allow uses the same sealed dispatch and live delegation checks.
    if mode != PolicyMode::Ask
        && !(mode == PolicyMode::Enabled && source == team_directory::PolicySource::Connection)
    {
        return Err(DENIED);
    }
    let owner = matches!(op,Op::AudioMessage | Op::Generation(_) | Op::GenerateImage | Op::PdfPage | Op::File(_) | Op::Topic(_) | Op::Lab(_) | Op::Calendar(_))||matches!(op,Op::Process(change) if change.owner())||matches!(op,Op::Goal(caps::GoalChange::RunNow|caps::GoalChange::Tracking));
    let privileges: &[&str] = match op {
        Op::AudioMessage => &["CHAT_SEND"],
        Op::Generation(_) | Op::GenerateImage | Op::PdfPage=>&["FILE_EDIT"],
        Op::Goal(_)=> &["GOAL_EDIT"],
        Op::Calendar(_) => &["CALENDAR_EDIT"],
        Op::Topic(_)=>&["TOPIC_EDIT"],
        Op::Lab(caps::LabChange::GenerateDataset|caps::LabChange::StartCampaign|caps::LabChange::CancelCampaign|caps::LabChange::ProcessDataset)=>&["PROCESS_EVALUATION_EDIT"],
        Op::Lab(_)=>&crate::app::lab::mcp::change::EDIT,
        Op::Skill(change) if change.assignment() => &["SKILL_ASSIGN"],
        Op::Skill(_) => &["SKILL_EDIT"],
        Op::File(_) => &["DOCUMENT_EDIT","DOCUMENT_ADMIN","FILE_EDIT"],
        Op::DocumentShare => &["DOCUMENT_EDIT","DOCUMENT_ADMIN"],
        Op::AnalysisStart | Op::AnalysisCancel => &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"],
        Op::Process(caps::ProcessChange::Analyze)=> &["PROCESS_READ","PROCESS_LAUNCH","PROCESS_ADMIN"],
        Op::Process(change) if owner && (change.run() || change.launch() || matches!(change,caps::ProcessChange::Retry|caps::ProcessChange::Signal)) => {
            &["PROCESS_LAUNCH", "PROCESS_ADMIN"]
        }
        Op::Process(_) if owner => &["PROCESS_EDIT", "PROCESS_ADMIN"],
        Op::Process(_) => &["PROCESS_ADMIN"],
        _ => &["CONNECTION_EDIT"],
    };
    let service_admin = op.account().is_none()
        && !matches!(
            op,
            Op::AudioMessage | Op::TestAccount | Op::RefreshCatalogue | Op::Process(_) | Op::Goal(_) | Op::Calendar(_) | Op::Topic(_) | Op::Lab(_) | Op::Skill(_) | Op::File(_) | Op::Generation(_) | Op::GenerateImage | Op::PdfPage | Op::DocumentShare | Op::AnalysisStart | Op::AnalysisCancel
        );
    let sync = op == Op::Process(caps::ProcessChange::Sync);
    let mut codes = privileges.to_vec();
    if service_admin {
        codes.push("SERVICE_EDIT");
    }
    if sync {
        codes.push("AGENT_MANAGE_ALL");
    }
    let granted = caps::manager_grants(tx, manager, &codes)
        .await
        .map_err(storage)?;
    if !privileges.iter().any(|code| granted.contains(*code))
        || service_admin && !granted.contains("SERVICE_EDIT")
        || sync && !granted.contains("AGENT_MANAGE_ALL")
    {
        return Err(DENIED);
    }
    // A File Sharing account authorizes the operation. Only the Skills
    // account may delegate administration of someone else's package.
    let skill_account=if matches!(op,Op::Skill(change) if change.auxiliary()) {
        Some(caps::lock_native_account(tx,caller,"skills").await?)
    }else{None};
    let level = caps::local_management_scope(tx, skill_account.map_or(scope.connection_id,|pair|pair.1))
        .await?
        .or_else(|| matches!(op, Op::Skill(_)).then(|| "personal".into()))
        .or_else(|| (owner).then(|| "usage".into()))
        .filter(|s| matches!(s.as_str(), "personal" | "team" | "all") || (s == "usage" && owner))
        .ok_or(DENIED)?;
    if (service_admin || sync || op == Op::Process(caps::ProcessChange::Create))
        && level != "all"
    {
        return Err(DENIED);
    }
    let mut authority=json!([
            op.tool().name,
            caller,
            manager,
            scope.service_id,
            scope.connection_id,
            level
        ]);
    if matches!(op, Op::Generation(_) | Op::GenerateImage | Op::PdfPage) {
        if (!cfg!(target_os = "linux") && !matches!(op, Op::Generation(_)))
            || crate::core::storage::configured_file_root().is_none()
        {
            return Err(DENIED);
        }
        let pair=caps::file_delivery_access(tx,caller).await?;
        authority.as_array_mut().ok_or(DENIED)?.push(json!(pair));
    }
    if op == Op::AudioMessage {
        #[cfg(not(target_os = "linux"))]
        return Err(DENIED);
        #[cfg(target_os = "linux")]
        {
            let proof = crate::app::mcp::native::audio_message::scope(tx, caller, manager).await?;
            authority.as_array_mut().ok_or(DENIED)?.push(proof);
        }
    }
    if let Some(pair)=skill_account{authority.as_array_mut().ok_or(DENIED)?.push(json!(pair))}
    let hash=Sha256::digest(authority.to_string()).into();
    Ok(Grant {
        scope,
        requires_approval: mode == PolicyMode::Ask,
        manager,
        hash,
        level,
    })
}

#[derive(Clone)]
pub(crate) struct Request {
    pub(super) op: Op,
    pub(super) args: Value,
    pub(super) copy_observation: Option<Value>,
    target: i32,
    pub(crate) work:Option<uuid::Uuid>,
    operation:uuid::Uuid,
    hash: [u8; 32],
}
impl Request {
    pub(crate) fn new(
        op: Op,
        mut args: Value,
        hash: [u8; 32],
        operation: uuid::Uuid,
    ) -> Result<Self, InferenceError> {
        if op == Op::Calendar(caps::calendar::Change::Create) && args.is_object() && args["uid"].is_null() {
            args["uid"]=json!(format!("{}@galaris.local",operation));
        }
        if op==Op::PdfPage && args.is_object() && args.get("page").is_none(){args["page"]=json!(1)}
        if op == Op::AnalysisStart && args.is_object() {
            if args["idempotency_key"].is_null() || args["idempotency_key"] == "" {
                args["idempotency_key"] = json!(operation);
            }
            if args.get("model_slot").is_none() {args["model_slot"]=json!("document");}
            if args.get("max_calls").is_none() {args["max_calls"]=json!(256);}
            if args.get("revision").is_none() {args["revision"]=Value::Null;}
        }
        if matches!(op,Op::Process(change) if change.launch())
            && args.is_object()
            && (args["idempotency_key"].is_null()
                || args["idempotency_key"]
                    .as_str()
                    .is_some_and(|s| s.trim().is_empty()))
        {
            args["idempotency_key"] = json!(format!("mcp-{}", operation.simple()));
        }
        if op == Op::Process(caps::ProcessChange::New) && args.is_object() && args["code"].is_null()
        {
            args["code"] = json!(format!("proc_{}", operation.simple()));
        }
        let input_schema = match op {
            Op::File(change) if !crate::app::file_share::tools::connected_change(&args) =>
                crate::app::document::file_change::schema(change),
            _ => schema(op),
        };
        if !jsonschema::validator_for(&input_schema)
            .map_err(|_| InferenceError::Storage)?
            .is_valid(&args)
            || !matches!(
                op,
                Op::Add
                    | Op::TestAccount
                    | Op::TestService
                    | Op::RefreshCatalogue
                    | Op::AudioMessage
                    | Op::Process(_)
                    | Op::Goal(_) | Op::Calendar(_) | Op::Topic(_) | Op::Lab(_) | Op::Skill(_)
                    | Op::File(_) | Op::Generation(_) | Op::GenerateImage | Op::PdfPage | Op::DocumentShare | Op::AnalysisStart | Op::AnalysisCancel
            ) && args["expected_version"]
                .as_str()
                .is_none_or(|v| v.len() != 64 || !v.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(INVALID);
        }
        if let Op::Generation(operation) = op {
            generation::decode(operation, &args)?;
        }
        let target = if op.account().is_none() {
            0
        } else {
            args["agent_id"]
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .filter(|n| *n > 0)
                .ok_or(INVALID)?
        };
        if op == Op::Add && super::delegated_definition::candidate(&args).is_some() {
            if !args["definition"].is_null() { return Err(INVALID); }
        } else if matches!(op, Op::Add | Op::Edit | Op::Remove) {
            super::delegated_definition::code(op, &args)?;
        }
        if let Some(local) = op.account() {
            agent_change::validate(local, &args)?;
        }
        if matches!(op, Op::Function | Op::Global)
            && !matches!(
                args["state"].as_str(),
                Some("enabled" | "disabled" | "ask" | "default")
            )
        {
            return Err(INVALID);
        }
        Ok(Self {
            op,
            args,
            target,
            work:None,
            copy_observation: None,
            operation,
            hash,
        })
    }
    pub(crate) fn for_work(mut self, work:uuid::Uuid)->Self{
        self.work=Some(work);
        self
    }
    pub(super) fn preview(&self) -> String {
        let fields = &self.args;
        let details = match self.op {
            Op::File(change)=>return format!("{} · {}",change.tool().name,fields),
            Op::Topic(change)=>return format!("{} · {}",change.tool().name,fields),
            Op::Lab(caps::LabChange::GenerateDataset)=>return format!("lab_process_dataset_generate · paid model call · {}",fields),
            Op::Lab(caps::LabChange::StartCampaign)=>return format!("lab_process_campaign_start · {} · {}",fields["mode"].as_str().unwrap_or("live"),fields),
            Op::Lab(change)=>return format!("{} · {} · {}",change.tool().name,fields["mechanism"],fields),
            Op::Calendar(_) => return format!("{} · {}",self.op.tool().name,fields),
            Op::Goal(change)=>return crate::app::goal::mcp::preview(change,fields),
            Op::Skill(change) => return crate::app::skill::change::preview(change, fields),
            Op::DocumentShare => return format!("document_share · {}",fields),
            Op::Generation(_) => return generation::preview(self.op.tool().name, fields),
            Op::AudioMessage => return format!("messenger_send_audio_message · Chat · {}",fields),
            Op::GenerateImage=>return format!("image_generate · {}",fields),
            Op::PdfPage=>return format!("image_from_pdf · {} · page {} → {}",fields["file"],fields["page"],fields["destination"]),
            Op::AnalysisStart => return format!("document_analyze · {} · {} · {} calls max", fields["uri"],fields["model_slot"],fields["max_calls"]),
            Op::AnalysisCancel => {
                return format!("document_analysis_cancel · {}", fields["run_id"]);
            }
            Op::Process(change) => {
                return crate::app::process::mcp::change::preview(change, fields);
            }
            Op::Params => fields["params"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.keys())
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
            Op::RemoveParam => fields["param_name"].to_string(),
            Op::Defaults => {
                return format!(
                    "{} · global · {}",
                    fields["service_code"],
                    fields["params"]
                        .as_object()
                        .into_iter()
                        .flat_map(|m| m.keys())
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                )
                .chars()
                .filter(|c| !c.is_control())
                .collect();
            }
            Op::Add | Op::TestService if super::delegated_definition::candidate(fields).is_some() => {
                return format!("{} · MCP · {}",self.op.tool().name,
                    super::mcp_preview::candidates::public_code(fields["candidate_reference"].as_str().unwrap_or_default()).unwrap_or_default());
            }
            Op::RefreshCatalogue => return format!("{} · {}", self.op.tool().name, fields),
            Op::TestAccount | Op::TestService => {
                return format!("{} · MCP", fields["service_code"]);
            }
            Op::Add => {
                return format!(
                    "{} · {}",
                    fields["definition"]["code"], fields["definition"]["label"]
                )
                .chars()
                .collect();
            }
            Op::Edit | Op::Remove => {
                return format!("{} · {}", fields["service_code"], self.op.tool().name);
            }
            Op::Global => {
                return format!(
                    "{} · global · {} → {}",
                    fields["service_code"], fields["function_name"], fields["state"]
                );
            }
            Op::Function => format!("{} → {}", fields["function_name"], fields["state"]),
            Op::Update => format!("active = {}", fields["active"]),
            _ => String::new(),
        };
        format!(
            "{} · agent {} · {} · {}",
            fields["service_code"],
            self.target,
            fields["account_email"].as_str().unwrap_or_default(),
            details
        )
        .chars()
        .filter(|c| !c.is_control())
        .collect()
    }
    async fn normalized(&self, tx: &mut Tx<'_>, service: i32) -> Result<Value, InferenceError> {
        let mut args = self.args.clone();
        if matches!(self.op, Op::Params | Op::RemoveParam) {
            let config = super::management_read::connection_configuration(tx, service)
                .await
                .map_err(storage)?
                .ok_or(DENIED)?;
            let parameters = if self.op == Op::Params {
                args["params"].as_object().ok_or(INVALID)?.clone()
            } else {
                let mut map = serde_json::Map::new();
                map.insert(
                    args["param_name"].as_str().ok_or(INVALID)?.into(),
                    Value::Null,
                );
                map
            };
            if parameters.is_empty() {
                return Err(INVALID);
            }
            for (name, write) in parameters {
                let def = &config.schema["params"][&name];
                if !def.is_object() || def["type"] == "password" {
                    return Err(DENIED);
                }
                if self.op == Op::Params {
                    let write = write.as_object().filter(|o| o.len() == 1).ok_or(INVALID)?;
                    args["params"][&name] = match write.get("value").and_then(Value::as_str) {
                        Some(s) if !s.contains('\0') => json!(s),
                        _ => return Err(INVALID),
                    };
                }
            }
        }
        Ok(args)
    }
    /// Called only after a completed mutation. Pending approvals still use
    /// the full precondition. Tombstones and provider accounts stay exact.
    pub(super) async fn receipt_scope(
        &self, tx: &mut Tx<'_>, state: &mut Value, content: &str,
    ) -> Result<(), InferenceError> {
        if let Op::Goal(change) = self.op
            && change != caps::GoalChange::Delete
        {
            return crate::app::goal::mcp::receipt_scope(tx, &mut state["reference_before"]).await;
        }
        if self.work.is_some() {
            match self.op {
                Op::File(change) if !crate::app::file_share::tools::connected_change(&self.args) => {
                    crate::app::document::file_change::receipt_scope(
                        &mut state["reference_before"], change, &self.args, content,
                    )?;
                }
                Op::Calendar(_) => {
                    crate::app::calendar::mcp::change::receipt_scope(&mut state["reference_before"])?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) async fn snapshot(
        &self,
        tx: &mut Tx<'_>,
        caller: i32,
        scope: PolicyScope,
        key: &Encryption,
    ) -> Result<Value, InferenceError> {
        let permit = grant(tx, caller, self.op).await?;
        if permit.scope != scope || permit.hash != self.hash {
            return Err(DENIED);
        }
        #[cfg(target_os = "linux")]
        if self.op == Op::AudioMessage {
            self.work.ok_or(DENIED)?;
            let target = crate::app::mcp::native::audio_message::scope(tx, caller, permit.manager).await?;
            if self.args["user"] != target["sender"] && self.args["user"] != format!("user:{}",permit.manager) {
                return Err(DENIED);
            }
            return Ok(json!({"authority":self.hash,"reference_before":{"eligible":true,"target":target}}));
        }
        if let Op::Generation(operation) = self.op {
            self.generation()?;
            let model = crate::app::multimedia::managed_model_in(
                tx, key, caller, permit.manager, operation,
            ).await.map_err(|error| match error {
                crate::app::multimedia::RunError::Database(_) => InferenceError::Storage,
                _ => DENIED,
            })?;
            return Ok(json!({"authority":self.hash,"reference_before":model}));
        }
        if let Op::File(change)=self.op {
            let proof = if crate::app::file_share::tools::connected_change(&self.args) {
                Box::pin(crate::app::file_share::tools::Change::prepare(
                    tx,caller,permit.manager,Some(change),&self.args,key,
                )).await?.proof()
            } else {
                if caps::manager_grants(tx,permit.manager,&["DOCUMENT_EDIT","DOCUMENT_ADMIN"])
                    .await.map_err(storage)?.is_empty() {return Err(DENIED)}
                Box::pin(crate::app::document::file_change::snapshot(tx,caller,permit.manager,self.work,change,&self.args,self.operation)).await?
            };
            return Ok(json!({"authority":self.hash,"reference_before":proof}));
        }
        if let Op::Topic(change)=self.op {
            let state=Box::pin(crate::app::topic::change::snapshot(tx,caller,permit.manager,change,&self.args)).await?;
            return Ok(json!({"authority":self.hash,"reference_before":state}));
        }
        if let Op::Lab(change)=self.op {
            let state=Box::pin(crate::app::lab::mcp::change::snapshot(tx,caller,permit.manager,change,&self.args)).await?;
            return Ok(json!({"authority":self.hash,"reference_before":state}));
        }
        if let Op::Calendar(change) = self.op {
            let state=Box::pin(crate::app::calendar::mcp::change::snapshot(
                tx,caller,scope.connection_id,change,&self.args,self.operation
            )).await?;
            return Ok(json!({"authority":self.hash,"reference_before":state}));
        }
        if let Op::Goal(change)=self.op{
            let state=crate::app::goal::mcp::snapshot(tx,caller,permit.manager,&permit.level,change,&self.args,self.operation).await?;
            return Ok(json!({"authority":self.hash,"reference_before":state}));
        }
        if let Op::Skill(change) = self.op {
            let state = crate::app::skill::change::snapshot(
                tx,
                caller,
                permit.manager,
                &permit.level,
                change,
                &self.args,
            )
            .await?;
            return Ok(json!({"authority":self.hash,"reference_before":state}));
        }
        if self.op==Op::DocumentShare {
            let change=crate::app::document::mcp_share::Change{
                agent:caller,user:permit.manager,scope:permit.level,work:self.work,
            };
            let state=change.snapshot(tx,&self.args).await?;
            return Ok(json!({"authority":self.hash,"reference_before":state}));
        }
        #[cfg(target_os="linux")]
        if self.op==Op::GenerateImage{
            let proof=Box::pin(crate::app::image::generation::delegated::snapshot(tx,caller,key,&self.args)).await?;
            return Ok(json!({"authority":self.hash,"reference_before":proof}));
        }
        #[cfg(target_os="linux")]
        if self.op==Op::PdfPage{
            let proof=crate::app::image::pdf::approval::snapshot(tx,caller,&self.args).await?;
            return Ok(json!({"authority":self.hash,"reference_before":proof}));
        }
        if self.op == Op::AnalysisStart {
            let state=crate::app::orchestration::analysis_read::analyze::snapshot(tx,caller,&self.args).await?;
            return Ok(json!({"authority":self.hash,"reference_before":state}));
        }
        if self.op == Op::AnalysisCancel {
            let state = crate::app::orchestration::analysis_read::cancel_snapshot(
                tx,
                caller,
                permit.manager,
                &permit.level,
                &self.args,
            )
            .await?;
            return Ok(json!({"authority": self.hash, "reference_before": state}));
        }
        if self.op == Op::RefreshCatalogue {
            let state = catalogue::targets(tx, caller, &permit.level, &self.args).await?;
            return Ok(json!({"authority": self.hash, "reference_before": state}));
        }
        if self.op==Op::Process(caps::ProcessChange::Sync){
            let config=crate::app::process::mcp::change::discovery::Discovery::prepare(tx,key,&self.args).await?;
            return Ok(json!({"authority": self.hash,"reference_before":config.snapshot}));
        }
        if let Op::Process(change) = self.op {
            let state = Box::pin(crate::app::process::mcp::change::snapshot(
                tx,
                caller,
                &permit.level,
                change,
                &self.args, self.operation, Some(key),
            ))
            .await?;
            return Ok(json!({"authority":self.hash,"reference_before":state}));
        }
        if matches!(self.op, Op::Function | Op::Global) {
            let required: &[&str] = if matches!(self.args["state"].as_str(), Some("disabled" | "ask")) {
                &["PERMISSION_DECIDE", "PERMISSION_REVOKE"]
            } else {
                &["PERMISSION_DECIDE"]
            };
            let granted = lock_granted_codes_in(tx, permit.manager, None, required)
                .await.map_err(storage)?;
            if !required.iter().all(|code| granted.contains(*code)) {
                return Err(DENIED);
            }
        }
        if matches!(self.op, Op::TestAccount | Op::TestService) {
            let test = super::external_mcp::diagnostic::Prepared::resolve(
                tx, key, caller, self.op, &self.args,
            )
            .await?;
            return Ok(json!({"authority":self.hash,"reference_before":test.snapshot()}));
        }
        if self.op.account().is_none() {
            let state = if matches!(self.op, Op::Add | Op::Edit | Op::Remove) {
                super::delegated_definition::snapshot(tx, caller, self.op, &self.args, key).await?
            } else {
                super::global_policy::snapshot(tx, &self.args, key).await?
            };
            return Ok(json!({"authority":self.hash,"reference_before":state}));
        }
        if self.target != caller
            && !(permit.level == "all"
                || permit.level == "team"
                    && active_team_agent_ids(tx, caller)
                        .await
                        .map_err(storage)?
                        .contains(&self.target))
        {
            return Err(DENIED);
        }
        if self.target != caller
            && !crate::app::agent::lock_managed(tx, self.target, permit.manager, false)
                .await
                .map_err(storage)?
        {
            return Err(DENIED);
        }
        let mut state = agent_change::snapshot(
            tx,
            self.target,
            self.op.account().ok_or(DENIED)?,
            &self.args,
        )
        .await?;
        let service: i32 = serde_json::from_value(state["service"].clone()).map_err(|_| DENIED)?;
        let code = self.args["service_code"].as_str().ok_or(INVALID)?;
        // No endpoint changes, listener lifecycle, remote runtime or message bridge
        // can be admitted until their post-commit reconciliation is available.
        if !sqlx::query_scalar::<_,bool>("SELECT NOT EXISTS(SELECT FROM public.services s WHERE s.id=$1 AND
   (jsonb_typeof(mcp_config)='object' OR jsonb_typeof(rest_config)='object' OR jsonb_typeof(file_share_config)='object'
    OR jsonb_typeof(listener_config)='object' OR jsonb_typeof(mail_config)='object' OR jsonb_typeof(work_config)='object'
    OR jsonb_typeof(messenger_config)='object'))").bind(service).fetch_one(&mut **tx).await.map_err(storage)?{return Err(DENIED)}
        self.normalized(tx, service).await?;
        if state["eligible"] == true {
            let stamp = if self.op == Op::Create {
                version(tx, code, key).await?
            } else {
                let id: i32 =
                    serde_json::from_value(state["account"].clone()).map_err(|_| DENIED)?;
                if self.op == Op::Delete && !references(tx, service, Some(id)).await?.is_empty() {
                    return Err(DENIED);
                }
                account_version(tx, service, id, key).await?
            };
            state["eligible"] = json!(self.args["expected_version"] == stamp);
        }
        Ok(json!({"authority":self.hash,"reference_before":state}))
    }
    pub(super) async fn apply(
        &self,
        tx: &mut Tx<'_>,
        caller: i32,
        scope: PolicyScope,
        key: &Encryption,
        work: Option<uuid::Uuid>,
    ) -> Result<Value, InferenceError> {
        if matches!(self.op, Op::Generation(_) | Op::AudioMessage) {
            // Generation admission requires the principal's bound ledger permit.
            return Err(DENIED);
        }
        let state = self.snapshot(tx, caller, scope, key).await?;
        let before = &state["reference_before"];
        if let Op::Calendar(change) = self.op {
            if before["eligible"] != true {return Err(DENIED);}
            return Box::pin(crate::app::calendar::mcp::change::apply(
                tx,key,scope.connection_id,change,self.args.clone(),self.operation,
            )).await;
        }
        if let Op::File(change)=self.op {
            if before["eligible"]!=true || self.work!=work{return Err(DENIED);}
            let permit=grant(tx,caller,self.op).await?;
            return Box::pin(crate::app::document::file_change::apply(tx,caller,permit.manager,work,change,&self.args,self.operation)).await;
        }
        if let Op::Topic(change)=self.op {
            if before["eligible"]!=true{return Err(DENIED);}
            let permit=grant(tx,caller,self.op).await?;
            return Box::pin(crate::app::topic::change::apply(tx,caller,permit.manager,change,&self.args)).await;
        }
        if let Op::Lab(change)=self.op {
            return Box::pin(crate::app::lab::mcp::change::apply(tx,caller,work,change,&self.args,before,key)).await;
        }
        if self.op==Op::DocumentShare {
            if self.work!=work{return Err(DENIED);}
            let permit=grant(tx,caller,self.op).await?;
            let change=crate::app::document::mcp_share::Change{
                agent:caller,user:permit.manager,scope:permit.level,work,
            };
            return change.apply(tx,&self.args,before).await;
        }
        if self.op == Op::AnalysisStart {
            return crate::app::orchestration::analysis_read::analyze::enqueue(tx,caller,&self.args,before,work).await;
        }
        if let Op::Goal(change)=self.op{
            return crate::app::goal::mcp::apply(tx,change,&self.args,before).await;
        }
        if let Op::Skill(change) = self.op {
            return crate::app::skill::change::apply(tx, change, &self.args, before).await;
        }
        if self.op == Op::AnalysisCancel {
            return crate::app::orchestration::analysis_read::cancel(tx, before).await;
        }
        if let Op::Process(change) = self.op {
            let manager = grant(tx, caller, self.op).await?.manager;
            return Box::pin(crate::app::process::mcp::change::apply(
                tx, manager, change, &self.args, before, work, self.operation, Some(key),
            ))
            .await;
        }
        if matches!(self.op, Op::Add | Op::Edit | Op::Remove) {
            return super::delegated_definition::apply(tx, caller, self.op, &self.args, before, key).await;
        }
        if matches!(self.op, Op::TestAccount | Op::TestService) {
            return Err(DENIED);
        }
        if self.op.account().is_none() {
            return super::global_policy::apply(tx, &self.args, before, key).await;
        }
        let service: i32 = serde_json::from_value(before["service"].clone()).map_err(|_| DENIED)?;
        let args = self.normalized(tx, service).await?;
        let result = agent_change::apply(
            tx,
            self.target,
            self.op.account().ok_or(DENIED)?,
            &args,
            before,
            key,
        )
        .await?;
        let code = &args["service_code"];
        let mut data = json!({"success":true,"agent_id":self.target,"service_code":code,"persisted":true,
    "refresh":{"complete":false,"message":"Native connections are read at invocation. External catalogues were not refreshed."}});
        if self.op == Op::Delete {
            data["deleted"] = json!(true);
            return Ok(data);
        }
        let (id, _, _) = selected(tx, self.target, service, args["account_email"].as_str())
            .await
            .map_err(storage)?
            .ok_or(DENIED)?;
        data["version"] = json!(account_version(tx, service, id, key).await?);
        data["references"] = json!(references(tx, service, Some(id)).await?);
        let mut row = if self.op == Op::Function {
            data["function"] = result;
            super::agent_connections::read(
                tx,
                caps::AccountRead::Get,
                self.target,
                json!({"agent_id":self.target,"service_code":code}),
            )
            .await?
        } else {
            result
        };
        row.as_object_mut().ok_or(DENIED)?.remove("resource_uri");
        data["connection"] = row;
        Ok(data)
    }
}
