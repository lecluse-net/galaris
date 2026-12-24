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

    /// Only for a sealed journal whose remaining receipts are also verified.
    /// An approved write attests the exact predecessor and successor revisions.
    /// Keep the original result intact for the SDK and recheck both principals.
    pub(crate) async fn verify_before(
        &self,
        tx: &mut Tx<'_>,
        context: &Context,
        key: &Encryption,
        later: &[Self],
    ) -> Result<(), InferenceError> {
        if self.call.policy == EffectPolicy::Read && !self.rejected && !self.binding.ask
            && self.approval.is_none() && self.memory_query.is_none() && self.attachment.is_none()
            && matches!(self.binding.name.as_str(), "file_read" | "file_info" | "file_search" | "file_list")
            && let Some(base) = self.call.arguments.get("uri").and_then(Value::as_str)
            && (base.starts_with("document://") || base.starts_with("data://"))
            && (matches!(context, Context::Deep { key: Some(_), .. })
                || matches!(context, Context::Work { claim, .. } if claim.driver == WorkDriver::ClaudeEmbedded))
            && later.iter().any(|r| r.approved_file_change().is_some())
        {
            let old: Value = serde_json::from_str(self.content.as_str().ok_or(InferenceError::Forbidden)?)
                .map_err(|_| InferenceError::Forbidden)?;
            if matches!(self.binding.name.as_str(), "file_read" | "file_info") && old["uri"] == base
                && let Some(next) = revised(&old, later)
            {
                let (_, Permit::Source(_, _)) = admit(tx, context, &self.binding, &self.call).await?
                    else { return Err(InferenceError::Forbidden) };
                let work = context.work().ok().map(|(claim, _)| claim.work_id);
                let live = crate::app::document::work_files::read(tx,
                    self.binding.requester.ok_or(InferenceError::Forbidden)?, self.binding.agent, work,
                    "file_info", serde_json::json!({"uri":base}), false).await?;
                return (live["revision"] == next).then_some(()).ok_or(InferenceError::Forbidden);
            }
            if matches!(self.binding.name.as_str(), "file_search" | "file_list") {
                let Outcome::Completed(value) = Box::pin(dispatch(tx, context, &self.binding,
                    &self.call, Some(key), false)).await? else { return Err(InferenceError::Forbidden) };
                if value == self.content { return Ok(()); }
                let current: Value = serde_json::from_str(value.as_str().ok_or(InferenceError::Forbidden)?)
                    .map_err(|_| InferenceError::Forbidden)?;
                let field = if self.binding.name == "file_list" { "entries" } else { "hits" };
                let observed = old[field].as_array().ok_or(InferenceError::Forbidden)?;
                let live = current[field].as_array().ok_or(InferenceError::Forbidden)?;
                if old["uri"] != current["uri"] || old["ancestors"] != current["ancestors"] {
                    return Err(InferenceError::Forbidden);
                }
                let mut changed = false;
                for item in observed {
                    if live.contains(item) { continue; }
                    changed = true;
                    let resource = item.get("resource").unwrap_or(item);
                    let Some(next) = revised(resource, later) else { return Err(InferenceError::Forbidden) };
                    let uri = resource["uri"].as_str().ok_or(InferenceError::Forbidden)?;
                    let work = context.work().ok().map(|(claim, _)| claim.work_id);
                    let user = match context {
                        Context::Deep { requester, .. } => *requester,
                        Context::Work { .. } => context.lock(tx).await?.work_requester()?.ok_or(InferenceError::Forbidden)?,
                        _ => return Err(InferenceError::Forbidden),
                    };
                    let info = crate::app::document::work_files::read(tx, user, self.binding.agent,
                        work, "file_info", serde_json::json!({"uri":uri}), false).await?;
                    if info["revision"] != next { return Err(InferenceError::Forbidden); }
                }
                return changed.then_some(()).ok_or(InferenceError::Forbidden);
            }
        }
        Box::pin(self.verify(tx, context, key)).await
    }

    fn approved_file_change(&self) -> Option<Value> {
        if self.rejected || self.approval.is_none() || !self.binding.ask
            || !matches!(self.call.tool_name.as_str(), "file_write" | "file_edit" | "file_append")
        { return None; }
        let result: Value = serde_json::from_str(self.content.as_str()?).ok()?;
        (result["state"] == "written" && self.call.arguments.get("uri") == Some(&result["uri"]))
            .then_some(result)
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
            let current = Box::pin(evidence.read(tx, context, &self.binding, &self.call)).await?;
            return (current == self.content)
                .then_some(())
                .ok_or(InferenceError::Forbidden);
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
            native::verify_approved_receipt(
                tx,
                context,
                &self.binding,
                &self.call,
                request,
                key,
                &self.content,
            )
            .await
        } else {
            native::verify_receipt_with_key(
                tx,
                context,
                &self.binding,
                &self.call,
                &self.content,
                Some(key),
            )
            .await
        }
    }
}

fn revised(resource: &Value, later: &[ToolReceipt]) -> Option<u64> {
    let revision = resource["revision"].as_u64()?;
    let uri = resource["uri"].as_str()?;
    later.iter().find_map(|receipt| {
        let written = receipt.approved_file_change()?;
        let expected = receipt.call.arguments.get("expected_revision")?.as_u64()?;
        let next = written["revision"].as_u64()?;
        (written["uri"] == uri && expected == revision && next == revision.checked_add(1)?).then_some(next)
    })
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
