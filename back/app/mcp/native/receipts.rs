//! Sealed results rechecked against their live scope before reuse.
use super::*;
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ToolReceipt {
    pub call: EffectCall,
    pub binding: Binding,
    pub content: Value,
    pub rejected: bool,
    pub approval: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalogue_change: Option<console::work::CatalogueChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_query: Option<memory_search::Evidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_references: Option<ObservedReferences>,
}

impl ToolReceipt {
    pub(crate) const SEPARATE_TURN: &'static str = "None of these tools ran. Retry the required calls in separate turns, one at a time. Reuse earlier results.";

    pub(crate) fn rejected_batch(&self) -> bool {
        self.rejected && self.content == Self::SEPARATE_TURN
    }

    pub(crate) fn rejection_code(&self) -> Option<&'static str> {
        if !self.rejected {
            return None;
        }
        if self.call.tool_name.starts_with("browser_") {
            let decoded = self.content.as_str().and_then(|text| serde_json::from_str::<Value>(text).ok());
            match decoded.as_ref().unwrap_or(&self.content)["error"].as_str() {
                Some("session_not_found") => return Some("session_not_found"),
                Some("dns_failed") => return Some("dns_failed"),
                Some("capacity_reached") => return Some("capacity_reached"),
                _ => {}
            }
        }
        match self.content.as_str()? {
            Self::SEPARATE_TURN => Some("invalid_batch"),
            INVALID_TOOL_ARGUMENTS => Some("invalid_arguments"),
            approval::TARGET_REFUSED => Some("permission_denied"),
            console::INVALID => Some("invalid_arguments"),
            conversation_approval::REFUSED if self.binding.ask => Some("permission_denied"),
            text if (self.binding.ask || self.binding.name == caps::FILE_CREATE.name)
                && approval::is_invalid_message(&self.binding, text) =>
            {
                Some("invalid_arguments")
            }
            text if self.binding.ask && approval::is_refused(&self.binding, text) => {
                Some("permission_denied")
            }
            team_directory::TEAM_NOT_FOUND_MESSAGE => Some("not_found"),
            READ_UNAVAILABLE => Some("resource_unavailable"),
            "Managed file unavailable." => Some("file_unavailable"),
            "Memory unavailable." => Some("memory_unavailable"),
            "Document or folder unavailable." => Some("document_unavailable"),
            "Galaris resource unavailable." | "Goal resource unavailable."
            | "Agent profile unavailable." => Some("resource_unavailable"),
            "Documentation source not found." | "Documentation source or collection unavailable."
            | "Documentation is unavailable." => Some("documentation_unavailable"),
            "Invalid tool arguments." | "Invalid Document request." => Some("invalid_arguments"),
            "Invalid or expired cursor." => Some("invalid_cursor"),
            contact::BOOK_CONFLICT => Some("conflict"),
            contact::PROVIDER_UNAVAILABLE => Some("unavailable"),
            contact::UNCONFIRMED => Some("outcome_unknown"),
            _ => None,
        }
    }

    pub(crate) async fn verify(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        context: &crate::app::mcp::native::Context,
        key: &Encryption,
    ) -> Result<(), InferenceError> {
        use crate::app::mcp::native;
        if let Some(references) = &self.observed_references {
            if self.rejected || self.memory_query.is_some() || self.attachment.is_some()
                || self.call.policy != EffectPolicy::Read
            {
                return Err(InferenceError::Forbidden);
            }
            match references {
                ObservedReferences::File(scope) if self.call.tool_name == "file_read" => {
                    Box::pin(scope.authorize(tx, self.binding.agent)).await?;
                }
                ObservedReferences::ProcessMetrics(ids) => {
                    let (_, Permit::Process(op @ caps::ProcessRead::Metrics, _)) =
                        admit(tx, context, &self.binding, &self.call).await?
                    else { return Err(InferenceError::Forbidden) };
                    Box::pin(crate::app::services::process_commands::authorize_observation(
                        tx, self.binding.agent, op, &self.call.arguments, &self.content,
                        self.binding.connection.filter(|_| self.binding.ask), Some(ids),
                    )).await?;
                    if !self.binding.ask && self.approval.is_none() {
                        return Ok(());
                    }
                }
                _ => return Err(InferenceError::Forbidden),
            }
        }
        // A pre-dispatch rejection contains no tool output or grant. Its
        // sealed call still belongs to this run, even after a worker restart.
        if self.rejected_batch() {
            if self.approval.is_some()
                || self.attachment.is_some()
                || self.memory_query.is_some()
                || self.catalogue_change.is_some()
                || self.call.tool_name != self.binding.name
                || context.lock(tx).await?.identity != (self.binding.agent, self.binding.run)
            {
                return Err(InferenceError::Forbidden);
            }
            return Ok(());
        }
        if desktop::is_tool(&self.call.tool_name) {
            if self.approval.is_some() || self.attachment.is_some() || self.memory_query.is_some() {
                return Err(InferenceError::Forbidden);
            }
            desktop::verify(tx, context, &self.binding, &self.call, key).await?;
            return Ok(());
        }
        if let Some(stamp) = self.attachment {
            if self.approval.is_some() || self.memory_query.is_some() {
                return Err(InferenceError::Forbidden);
            }
            if let Some(plan) = Box::pin(native::file_read_plan(tx, context, &self.binding, &self.call, key)).await? {
                return (plan.signature == stamp && (!self.rejected || self.content == READ_UNAVAILABLE))
                    .then_some(()).ok_or(InferenceError::Forbidden);
            }
            if self.rejected {
                return Err(InferenceError::Forbidden);
            }
            // Recheck the sealed journal and account without downloading the bytes again.
            let plan = Box::pin(native::attachment_plan(tx, context, &self.binding, &self.call)).await?;
            return plan.recognizes(stamp).then_some(()).ok_or(InferenceError::Forbidden);
        }
        if let Some(evidence) = &self.memory_query {
            if self.rejected || self.approval.is_some() {
                return Err(InferenceError::Forbidden);
            }
            evidence.validate(&self.call)?;
            if !memory_search::requested(&self.call) || self.binding.ask
                || !Box::pin(verify_files(tx, context, &self.binding, &self.call, &self.content)).await?
            {
                return Err(InferenceError::Forbidden);
            }
            return Ok(());
        }
        if self.rejected && self.approval.is_none() && browser::needs_observation(&self.binding)
            && self.content["error"] == "session_not_found"
        {
            // No page was observed and no approval was requested. Check the
            // original account and arguments without contacting the executor.
            let plan = Box::pin(browser::observation_plan(tx, context, &self.binding, &self.call)).await?;
            return (self.content == plan.missing_session()).then_some(()).ok_or(InferenceError::Forbidden);
        }
        #[cfg(target_os = "linux")]
        if self.call.tool_name == caps::IMAGE_READ.name && !matches!(context, Context::Work { .. }) {
            if self.approval.is_some() || !self.content.is_string() {
                return Err(InferenceError::Forbidden);
            }
            native::verify(tx, context, &self.binding, &self.call).await?;
            if self.rejected {
                return matches!(self.content.as_str(), Some(INVALID_TOOL_ARGUMENTS | approval::TARGET_REFUSED))
                    .then_some(()).ok_or(InferenceError::Forbidden);
            }
            // The sealed receipt authenticates the observation. A concurrent
            // reader may have cached a different description.
            let uri = self.call.arguments.get("file").and_then(Value::as_str)
                .ok_or(InferenceError::Forbidden)?;
            return crate::app::multimedia::analysis::authorize_image(tx, self.binding.agent, uri).await;
        }
        if let Some(request) = self.approval {
            Box::pin(native::verify_approved_receipt(
                tx,
                context,
                &self.binding,
                &self.call,
                request,
                key,
                &self.content,
            ))
            .await
        } else {
            Box::pin(native::verify_receipt_with_key(
                tx,
                context,
                &self.binding,
                &self.call,
                &self.content,
                Some(key),
            ))
            .await
        }
    }
}

/// Every successful read must have an explicit authorization path. The
/// receipt is authenticated by the caller. Never dispatch a tool here.
pub(super) async fn authorize_read(
    tx: &mut Tx<'_>, context: &Context, binding: &Binding, call: &EffectCall, result: &Value,
) -> Result<(), InferenceError> {
    let (_, permit) = admit(tx, context, binding, call).await?;
    if result == INVALID_TOOL_ARGUMENTS {
        return Ok(());
    }
    let denied = InferenceError::Forbidden;
    let args = &call.arguments;
    match permit {
        Permit::Topic(op) => crate::app::topic::tools::authorize_observation(
            tx, binding.agent, op, args, result,
        ).await,
        Permit::ChatDirectory => crate::app::messenger::native_room::directory::authorize_observation(
            tx, binding.agent, binding.service.ok_or(denied)?, result,
        ).await,
        Permit::Inspect(op, grant) => grant.authorize_observation(
            tx, op, console::work::inspection_input(context, call), result,
        ).await,
        Permit::DocumentRead(permit) => permit.authorize_observation(tx, args, result).await,
        Permit::Analysis(permit) => permit.authorize_observation(tx, args, result).await,
        Permit::AgentReference(_) if result == "Agent unavailable in the delegated management scope." => Ok(()),
        Permit::AgentReference(permit) => permit.authorize_observation(tx, args, result).await.map_err(Into::into),
        Permit::AgentGet => {
            let id = args.get("agent_id").and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok()).ok_or(denied)?;
            if result == &Value::String(format!("Aucun agent avec l’identifiant {id}."))
                || result == &Value::String(format!("No agent found with ID {id}."))
            {
                return Ok(());
            }
            crate::app::agent::directory::profile::authorize_observation(tx, binding.agent, &[id], false).await.map_err(Into::into)
        }
        Permit::AdminRead(permit) => permit.authorize_observation(tx, &Value::Object(args.clone())).await,
        Permit::Detail(_) if result == "Service not found." => Ok(()),
        Permit::Detail(permit) => permit.authorize_observation(tx, args).await,
        Permit::Connections(_) if result == "Agent or service not found in the management scope." => Ok(()),
        Permit::Connections(permit) => permit.authorize_observation(tx, args, result).await,
        Permit::Package(_) if result == "Skill unavailable." => Ok(()),
        Permit::Package(permit) => permit.authorize_observation(tx, Value::Object(args.clone()), result).await,
        // The admission above already checked the exact assignment and
        // revision of the generated skill or grant for the catalogue.
        Permit::Skill(_) | Permit::Inventory | Permit::Services(_) => Ok(()),
        Permit::Source(read, _) => read.authorize_packaged(tx, binding.agent, binding.requester, args, result).await,
        _ => Err(denied),
    }
}

/// Only called for successful observations in the sealed journal. Rebind
/// both principals and the disclosed resources without repeating the read.
pub(super) async fn verify_files(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    result: &Value,
) -> Result<bool, InferenceError> {
    let Some(uri) = call.arguments.get("uri").and_then(Value::as_str) else { return Ok(false) };
    let Some(text) = result.as_str().filter(|v| v.starts_with('{')) else { return Ok(false) };
    let memory = uri.starts_with("memory://");
    let document = uri.starts_with("document://") || uri.starts_with("data://");
    let directory = super::super::file_directory::handles(uri)
        || (binding.name == "file_search" && uri == "galaris://");
    let managed = cfg!(target_os = "linux") && uri.starts_with("file://")
        && (uri != "file://" || matches!(binding.name.as_str(), "file_search" | "file_list"));
    if !(document || memory || managed || directory) || !matches!(binding.name.as_str(),
        "file_read" | "file_info" | "file_list" | "file_search" | "dataset_query")
    {
        return Ok(false);
    }
    let denied = InferenceError::Forbidden;
    let page: Value = serde_json::from_str(text).map_err(|_| denied)?;
    match admit(tx, context, binding, call).await?.1 {
        Permit::DocumentRead(permit) if binding.name == "dataset_query" => {
            permit.authorize_query_observation(tx, uri, &page).await?;
        }
        Permit::DocumentRead(permit) if binding.name == "file_search" => {
            permit.authorize_search_observation(tx, uri, &call.arguments, &page).await?;
        }
        Permit::Source(_, _) if directory => {
            Box::pin(crate::app::file_share::directory_receipts::authorize(
                tx, binding.agent, &binding.name, uri, &page,
            )).await?;
        }
        Permit::Source(_, _) => {
            let requester = binding.requester.ok_or(denied)?;
            if memory {
                crate::app::memory::authorize_files(
                    tx, binding.agent, requester, context.memory_origin(), uri, &page,
                ).await?;
            } else if document {
                let work = context.work().ok().map(|(claim, _)| claim.work_id);
                crate::app::document::work_files::authorize_observation(
                    tx, requester, binding.agent, work, uri, &binding.name, &page,
                ).await?;
            } else if uri == "file://" {
                #[cfg(target_os = "linux")]
                Box::pin(crate::app::file_share::managed::authorize_listing(
                    tx, binding.agent, requester, &binding.name, &call.arguments, &page,
                )).await?;
            } else {
                #[cfg(target_os = "linux")]
                crate::app::file_share::managed::authorize_observation(
                    tx, binding.agent, requester, uri, &page,
                ).await?;
            }
        }
        _ => return Err(denied),
    }
    Ok(true)
}
