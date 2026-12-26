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
        match self.content.as_str()? {
            Self::SEPARATE_TURN => Some("invalid_batch"),
            INVALID_TOOL_ARGUMENTS => Some("invalid_arguments"),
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
            team_directory::TEAM_NOT_FOUND_MESSAGE | READ_UNAVAILABLE => Some("not_found"),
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
        // A refused lookup contains no resource data. Recheck the live
        // account and scope, without requiring the target to stay absent.
        if self.rejected && !self.binding.ask && self.approval.is_none()
            && self.attachment.is_none() && self.memory_query.is_none() && self.catalogue_change.is_none()
            && self.content == READ_UNAVAILABLE
            && matches!(context, Context::Work { claim, .. } if claim.driver == WorkDriver::ClaudeEmbedded)
        {
            if self.call.policy != EffectPolicy::Read {
                let (claim, _) = context.work()?;
                crate::app::work::inference::tool_effects::verify(
                    tx, claim, &self.call, &self.binding, &self.content,
                ).await?;
            }
            return match admit(tx, context, &self.binding, &self.call).await?.1 {
                Permit::Inspect(..) | Permit::Process(..) | Permit::DocumentRead(_) | Permit::Analysis(_) => Ok(()),
                _ => Err(InferenceError::Forbidden),
            };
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
            return (plan.signature() == stamp).then_some(()).ok_or(InferenceError::Forbidden);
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
        if !self.rejected && !self.binding.ask && self.approval.is_none()
            && self.call.policy == EffectPolicy::Read
            && self.binding.name == caps::LabRead::DatasetList.tool().name
            && matches!(context, Context::Work { claim, .. } if claim.driver == WorkDriver::ClaudeEmbedded)
            && let Some(pagination) = self.call.arguments.get("pagination")
        {
            let current = Box::pin(dispatch(tx, context, &self.binding, &self.call, Some(key), false)).await?;
            return match current {
                Outcome::Completed(page) if page == self.content
                    || crate::app::lab::mcp::dataset_page_extended(&self.content, &page, pagination) => Ok(()),
                _ => Err(InferenceError::Forbidden),
            };
        }
        if !self.rejected && !self.binding.ask && self.approval.is_none()
            && self.call.policy == EffectPolicy::Read
            && self.binding.name == "contact_list"
            && !self.call.arguments.contains_key("service_code")
            && !self.call.arguments.contains_key("address_book_connection_id")
            && matches!(context, Context::Work { claim, .. } if claim.driver == WorkDriver::ClaudeEmbedded)
        {
            let current = Box::pin(dispatch(tx, context, &self.binding, &self.call, Some(key), false)).await?;
            return match current {
                Outcome::Completed(page) if page == self.content
                    || contact_page_grew(&self.content, &page) => Ok(()),
                _ => Err(InferenceError::Forbidden),
            };
        }
        if !self.rejected && !self.binding.ask && self.approval.is_none()
            && self.call.policy == EffectPolicy::Read
            && self.binding.name == caps::FILE_LIST.name
            && self.call.arguments.get("uri").and_then(Value::as_str) == Some("galaris://work/")
            && matches!(context, Context::Work { claim, .. } if claim.driver == WorkDriver::ClaudeEmbedded)
        {
            let current = Box::pin(dispatch(tx, context, &self.binding, &self.call, Some(key), false)).await?;
            return match current {
                Outcome::Completed(page) if page == self.content
                    || crate::app::file_share::resource_directory::same_work_page(&self.content, &page) => Ok(()),
                _ => Err(InferenceError::Forbidden),
            };
        }
        if !self.rejected && !self.binding.ask && self.approval.is_none()
            && self.binding.name == caps::Inspection::Calls.tool().name
            && matches!(context, Context::Work { claim, .. } if claim.driver == WorkDriver::ClaudeEmbedded)
        {
            let (_, Permit::Inspect(caps::Inspection::Calls, grant)) =
                admit(tx, context, &self.binding, &self.call).await?
            else { return Err(InferenceError::Forbidden) };
            if self.call.policy != EffectPolicy::Read {
                let (claim, _) = context.work()?;
                crate::app::work::inference::tool_effects::verify(
                    tx, claim, &self.call, &self.binding, &self.content,
                ).await?;
            }
            return grant.verify_calls(tx, console::work::inspection_input(context, &self.call), &self.content).await;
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

// Searching before creation is required. The new contact may now match the
// search. Reuse only a sealed local page after a fresh authorized query,
// keeping every observed card in order, including its owner and identities.
fn contact_page_grew(previous: &Value, current: &Value) -> bool {
    let (Some(old), Some(new), Some(total), Some(now)) = (
        previous["items"].as_array(), current["items"].as_array(),
        previous["total"].as_u64(), current["total"].as_u64(),
    ) else { return false };
    if now <= total || previous["limit"] != current["limit"]
        || previous["offset"] != current["offset"] || new.len() < old.len()
    {
        return false;
    }
    let mut visible = new.iter();
    old.iter().all(|card| visible.any(|item| item == card))
}

#[test]
fn contact_search_accepts_additions_but_fences_changed_or_hidden_cards() {
    use serde_json::json;
    let card = json!({"owner_agent_id":1,"memory_item_id":"first","display_name":"Example"});
    let added = json!({"owner_agent_id":1,"memory_item_id":"second","display_name":"Another"});
    let page = |items: Value, total: usize| json!({"items":items,"total":total,"offset":0,"limit":10,"has_more":false});
    let before = page(json!([card]), 1);
    let mut after = page(json!([added,card]), 2);
    assert!(contact_page_grew(&page(json!([]), 0), &before));
    assert!(contact_page_grew(&before, &after));
    assert!(!contact_page_grew(&before, &page(json!([added]), 2)));
    after["items"][1]["owner_agent_id"] = json!(2);
    assert!(!contact_page_grew(&before, &after));
    after["items"][1] = card;
    after["items"][1]["display_name"] = json!("Edited");
    assert!(!contact_page_grew(&before, &after));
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
    let managed = cfg!(target_os = "linux") && uri.starts_with("file://")
        && (uri != "file://" || matches!(binding.name.as_str(), "file_search" | "file_list"));
    if !(document || memory || managed) || !matches!(binding.name.as_str(),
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
