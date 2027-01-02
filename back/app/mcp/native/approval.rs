//! Work approvals bind a single tool call to its original account.
//! Pending and resumed calls still belong to Work's active, leased attempt.
use super::*;
use crate::app::{connection::capabilities::State, services::native_capabilities::search};
use crate::{
    app::services::team_directory::{
        PolicyScope,
        approval::{
            self, ApprovalContext, ApprovalOutcome, ApprovalStatus, DirectoryApprovalInput,
            DirectoryApprovalProposal,
        },
    },
    core::crypto::Encryption,
};

const DIRECTORY_REFUSED: &str =
    "Directory access declined or approval expired. Do not retry this request.";
const FILE_REFUSED: &str =
    "File operation declined or approval expired. Do not retry this request.";
pub(super) const TARGET_REFUSED: &str = "Request rejected before execution. Check the required fields and use only a current reference from an authorized listing. Do not repeat this request or try to bypass access restrictions.";

pub(super) fn invalid_message(binding: &Binding) -> &'static str {
    if console::command(&binding.name) {
        console::INVALID
    } else if binding.name == search::SEARCH_WEB.name {
        "Provide a nonempty search query."
    } else if binding.name == "service_create" {
        "Supply definition with a custom code, label, description and icon, or a valid candidate_reference."
    } else if binding.name.starts_with("browser_") {
        "Invalid browser arguments."
    } else if binding.name == caps::FILE_CREATE.name && binding.context_hash.is_some() {
        "Supply a complete UTF-8 SKILL.md with valid YAML frontmatter for the requested Service."
    } else if binding.name == caps::FILE_CREATE.name {
        "Invalid document. For text, set path to exactly document:// and supply a complete UTF-8 HTML fragment. For data, use data:// with complete JSON. Supply the title in name, never in the collection URI."
    } else {
        "Invalid directory arguments."
    }
}

/// Previously sealed approval refusals used a Data-only correction, even for text.
pub(super) fn is_invalid_message(binding: &Binding, text: &str) -> bool {
    text == invalid_message(binding)
        || (binding.name == "service_create" && text == "Invalid directory arguments.")
        || (binding.ask
            && binding.name == caps::FILE_CREATE.name
            && binding.context_hash.is_none()
            && text == "Invalid Data document. Supply complete UTF-8 JSON with a valid name and collection URI.")
}

fn refused(binding: &Binding) -> &'static str {
    if console::command(&binding.name) {
        "Console action declined or approval expired. Do not retry this request."
    } else if binding.name == search::SEARCH_WEB.name {
        "Web search declined or approval expired. Do not retry this request."
    } else if binding.name.starts_with("browser_") {
        "Browser action declined or approval expired. Do not retry this request."
    } else if binding.mail.is_some() {
        "Mail processing declined or approval expired. Do not retry this request."
    } else if binding.name == caps::FILE_CREATE.name {
        "File creation declined or approval expired. Do not retry this request."
    } else if DirectoryRead::from_name(&binding.name).is_some() {
        DIRECTORY_REFUSED
    } else if matches!(
        approval::Action::from_name(&binding.name),
        Some(approval::Action::Service(caps::ServiceChange::File(_)))
    ) {
        FILE_REFUSED
    } else {
        conversation_approval::REFUSED
    }
}

// Older sealed receipts used the directory message for every fallback.
// Only those tools may replay that message. Specialized refusals stay exact.
pub(super) fn is_refused(binding: &Binding, text: &str) -> bool {
    let expected = refused(binding);
    text == expected
        || (text == TARGET_REFUSED && binding.ask && (is_service_change(&binding.name)
            || matches!(approval::Action::from_name(&binding.name), Some(approval::Action::Change(op)) if op.account())))
        || (text == DIRECTORY_REFUSED
            && matches!(expected, FILE_REFUSED | conversation_approval::REFUSED))
}

#[cfg(test)]
include!("../tests/native/approval/cases.rs");

#[cfg(test)]
pub(crate) async fn catalogue_with_approval(
    tx: &mut Tx<'_>,
    context: &Context,
) -> Result<Vec<Definition>, InferenceError> {
    catalogue_with_key(tx, context, None).await
}

pub(crate) async fn catalogue_with_key(
    tx: &mut Tx<'_>,
    context: &Context,
    key: Option<&Encryption>,
) -> Result<Vec<Definition>, InferenceError> {
    list_catalogue(tx, context, true, key, None).await
}

pub(super) async fn list_catalogue(
    tx: &mut Tx<'_>,
    context: &Context,
    approvals: bool,
    key: Option<&Encryption>,
    tools: Option<Tools<'_>>,
) -> Result<Vec<Definition>, InferenceError> {
    let access = context.lock(tx).await?;
    let mut catalogue = caps::Catalogue::new(tx, access.identity.0);
    if let Some(service) = tools {
        catalogue = catalogue.prepare(tx, service).await?;
    }
    catalogue.scope(async {
        let mut list = locked_catalogue(tx, context, &access, tools).await?;
        if approvals && matches!(context, Context::Work { .. })
            && !access.activity && !access.review && access.leaf().is_none()
        {
            add_approvals(tx, context, &access, key, &mut list).await?;
        }
        if approvals && let Context::Deep { requester, key: Some(_), .. } = context {
            add_account_tools(tx, context, &access, key, &mut list).await?;
            if let Some(key) = key {
                add_connected(tx, key, access.identity, connected::Operation::ALL, &mut list).await?;
            }
            add_directory(tx,access.identity.0,access.identity.1,&mut list).await?;
            add_file_creation(tx,access.identity.0,access.identity.1,&mut list).await?;
            add_services(tx, access.identity.0, access.identity.1, Some(*requester), key, &mut list, true).await?;
        }
        caps::Catalogue::finish(tx).await?;
        access.check_lease(tx).await?;
        Ok(list)
    }).await
}

async fn add_connected(
    tx: &mut Tx<'_>,
    key: &Encryption,
    (agent, run): (i32, Uuid),
    operations: impl IntoIterator<Item = connected::Operation>,
    list: &mut Vec<Definition>,
) -> Result<(), InferenceError> {
    let catalogue = match Box::pin(connected::Catalogue::load(tx, key, agent)).await {
        Ok(value) => value,
        Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => return Ok(()),
        Err(error) => return Err(error),
    };
    for op in operations {
        let targets = catalogue.targets(op);
        if targets.is_empty() { continue; }
        let encoded = serde_json::to_vec(targets).map_err(|_| InferenceError::Storage)?;
        let mut codes: Vec<_> = targets.iter().map(|t| t.code.as_str()).collect();
        codes.dedup();
        list.push(Definition {
            name: op.name().into(),
            description: format!("{} Available service codes include {}.", op.description(), codes.join(", ")),
            schema: op.schema(codes),
            policy: if op == connected::Operation::List { EffectPolicy::Read } else { EffectPolicy::NonIdempotent },
            binding: Binding {
                agent, run, name: op.name().into(), service: None, connection: None,
                context_hash: Some(key.authenticate(b"galaris-deep-connections/v1", &encoded)),
                ask: op != connected::Operation::List,
                mail: None, requester: None, skill: None, contacts: None, management: None, documentation: None,
            },
        });
    }
    Ok(())
}

async fn add_file_creation(
    tx: &mut Tx<'_>,
    agent: i32,
    run: Uuid,
    list: &mut Vec<Definition>,
) -> Result<(), InferenceError> {
    if !list.iter().any(|d| d.name == caps::FILE_CREATE.name) {
        match file_proposal(tx, agent, run).await {
            Ok(item) => list.push(item),
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => (),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

async fn add_directory(
    tx: &mut Tx<'_>,
    agent: i32,
    run: Uuid,
    list: &mut Vec<Definition>,
) -> Result<(), InferenceError> {
    for read in DirectoryRead::WORK_APPROVAL_TOOLS {
        if list.iter().any(|d| d.name == read.name()) {
            continue;
        }
        let scope = match team_directory::lock_work_proposal_scope(tx, agent, read).await {
            Ok(scope) => scope,
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => continue,
            Err(error) => return Err(error),
        };
        list.push(Definition {
            name: read.name().into(),
            description: read.description().into(),
            schema: read.schema(),
            policy: EffectPolicy::Read,
            binding: Binding {
                mail: None,
                requester: None,
                skill: None,
                context_hash: None,
                agent,
                run,
                service: Some(scope.service_id),
                connection: Some(scope.connection_id),
                name: read.name().into(),
                contacts: None,
                management: None,
                documentation: None,
                ask: true,
            },
        });
    }
    Ok(())
}

async fn add_services(
    tx: &mut Tx<'_>,
    agent: i32,
    run: Uuid,
    requester: Option<i32>,
    key: Option<&Encryption>,
    list: &mut Vec<Definition>,
    deep: bool,
) -> Result<(), InferenceError> {
    for op in super::work_changes() {
        if deep && op == caps::ServiceChange::AudioMessage {
            continue;
        }
        if list.iter().any(|d| d.name == op.tool().name) {
            continue;
        }
        let grant = match crate::app::services::service_change::grant(tx, agent, op).await {
            Ok(held) if requester == Some(held.manager) => held,
            Ok(_) | Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => continue,
            Err(e) => return Err(e),
        };
        if op == caps::ServiceChange::GenerateImage {
            let Some(key) = key else { continue };
            match approval::dispatch::check_available(tx, key, agent).await {
                Ok(_) => (),
                Err(InferenceError::Storage) => return Err(InferenceError::Storage),
                Err(_) => continue,
            }
        }
        let tool = op.tool();
        list.push(Definition {
            name: tool.name.into(),
            description: tool.description.into(),
            schema: crate::app::services::service_change::schema(op),
            policy: if op == caps::ServiceChange::AnalysisCancel {
                EffectPolicy::Idempotent
            } else {
                EffectPolicy::NonIdempotent
            },
            binding: Binding {
                mail: None,
                requester: None,
                skill: None,
                context_hash: Some(grant.hash),
                agent,
                run,
                service: Some(grant.scope.service_id),
                connection: Some(grant.scope.connection_id),
                name: tool.name.into(),
                contacts: None,
                management: None,
                documentation: None,
                ask: true,
            },
        });
    }
    Ok(())
}

async fn add_account_tools(
    tx: &mut Tx<'_>,
    context: &Context,
    access: &Access,
    key: Option<&Encryption>,
    list: &mut Vec<Definition>,
) -> Result<(), InferenceError> {
    let (agent, run) = access.identity;
    if key.is_some() && !list.iter().any(|d| d.name == search::SEARCH_WEB.name) {
        let account = async {
            let pair = search::account(tx, agent, State::Ask).await?;
            access.execution_owner(context)?;
            Ok(pair)
        }.await;
        match account {
            Ok((service, connection)) => list.push(Definition {
                name: search::SEARCH_WEB.name.into(),
                description: search::SEARCH_WEB.description.into(),
                schema: search::schema(),
                policy: EffectPolicy::Read,
                binding: Binding {
                    agent, run, service: Some(service), connection: Some(connection),
                    name: search::SEARCH_WEB.name.into(), ask: true,
                    mail: None, requester: None, skill: None, context_hash: None,
                    contacts: None, management: None, documentation: None,
                },
            }),
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => (),
            Err(error) => return Err(error),
        }
    }
    if let Some(key) = key && access.service_skill.is_none() {
        match Box::pin(console::definitions(tx, access, context, key)).await {
            Ok(commands) => list.extend(commands),
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => (),
            Err(error) => return Err(error),
        }
    }
    for tool in std::iter::once(Tool::Detail).chain(caps::ServiceRead::ALL.map(Tool::AdminRead)) {
        if !access.allows(tool) {
            continue;
        }
        match tool.bind(tx, access, context, false).await {
            Ok((definition, _)) => list.push(definition),
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => (),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

async fn add_approvals(
    tx: &mut Tx<'_>,
    context: &Context,
    access: &Access,
    key: Option<&Encryption>,
    list: &mut Vec<Definition>,
) -> Result<(), InferenceError> {
    let (agent, run) = access.identity;
    add_account_tools(tx, context, access, key, list).await?;
    let requester = access.work_requester()?;

    if let Some(target) = &access.service_skill {
        if !list.iter().any(|d| d.name == caps::FILE_CREATE.name) {
            let definition = async {
                let file = file_proposal(tx, agent, run).await?;
                service_skill::bind(tx, target, file).await
            }.await;
            match definition {
                Ok((item, _)) => list.push(item),
                Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => (),
                Err(error) => return Err(error),
            }
        }
        return Ok(());
    }
    if let Some(key) = key && access.work_owner().is_ok() {
        add_connected(tx, key, access.identity, connected::Operation::MCP, list).await?;
    }
    if key.is_some() {
        for tool in caps::browser::approvals() {
            if list.iter().any(|d| d.name == tool.name) || !access.allows(Tool::Browser(tool)) {
                continue;
            }
            let account = async {
                access.work_owner()?;
                caps::browser::ask(tx, agent, tool).await
            }.await;
            match account {
                Ok((service, connection)) => list.push(Definition {
                    name: tool.name.into(),
                    description: tool.description.into(),
                    schema: caps::browser::schema(tool.name),
                    policy: EffectPolicy::NonIdempotent,
                    binding: Binding {
                        agent, run, service: Some(service), connection: Some(connection),
                        name: tool.name.into(), ask: true,
                        mail: None, requester: None, skill: None, context_hash: None,
                        contacts: None, management: None, documentation: None,
                    },
                }),
                Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => (),
                Err(error) => return Err(error),
            }
        }
    }
    add_services(tx, agent, run, requester, key, list, false).await?;
    for op in caps::Inspection::ALL {
        let grant = match approval::inspection::grant(tx, agent, op).await {
            Ok(held) if requester == Some(held.manager) => held,
            Ok(_) | Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => continue,
            Err(error) => return Err(error),
        };
        let tool = op.tool();
        list.push(Definition {
            name: tool.name.into(),
            description: tool.description.into(),
            schema: op.schema(),
            policy: Tool::Inspect(op).policy(),
            binding: Binding {
                mail:None,
                requester: None,
                skill: None,
                context_hash: Some(grant.scope_hash()?),
                agent,
                run,
                service: Some(grant.scope.service_id),
                connection: Some(grant.scope.connection_id),
                name: tool.name.into(),
                contacts: None,
                management: None,
                documentation: None,
                ask: true,
            },
        });
    }
    add_directory(tx, agent, run, list).await?;
    add_file_creation(tx,agent,run,list).await?;
    for query in [
        caps::AgentReference::SetHarness,
        caps::AgentReference::ResetHarness,
    ]
    .into_iter()
    .chain(
        caps::Reference::ALL
            .into_iter()
            .map(caps::AgentReference::Change),
    ) {
        if matches!(
            query,
            caps::AgentReference::Change(caps::Reference::AvatarGenerate)
        ) {
            let Some(key) = key else { continue };
            match approval::dispatch::check_available(tx, key, agent).await {
                Ok(_) => (),
                Err(InferenceError::Forbidden) => continue,
                Err(err) => return Err(err),
            }
        }
        let tool = query.tool();
        if list.iter().any(|d| d.name == tool.name) {
            continue;
        }
        let (service, connection, permit) =
            match agent_management::Permit::authorize_with_mode(tx, agent, query, true).await.map_err(InferenceError::from) {
                Ok(grant) => grant,
                Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => continue,
                Err(error) => return Err(error),
            };
        list.push(Definition {
            name: tool.name.into(),
            description: tool.description.into(),
            schema: permit.schema(),
            policy: Tool::AgentReference(query).policy(),
            binding: Binding {
                mail:None,
                requester: None,
                skill: None,
                context_hash: Some(permit.scope_hash()?),
                agent,
                run,
                service: Some(service),
                connection: Some(connection),
                name: tool.name.into(),
                contacts: None,
                management: None,
                documentation: None,
                ask: true,
            },
        });
    }
    Ok(())
}

async fn file_proposal(tx: &mut Tx<'_>, agent: i32, run: Uuid) -> Result<Definition, InferenceError> {
    let (service, connection) = caps::file_proposal(tx, agent).await?;
    Ok(Definition {
        name: caps::FILE_CREATE.name.into(),
        description: caps::FILE_CREATE.description.into(),
        schema: file_creation_schema(),
        policy: Tool::CreateFile.policy(),
        binding: Binding {
            mail: None,
            requester: None,
            skill: None,
            context_hash: None,
            agent,
            run,
            service: Some(service),
            connection: Some(connection),
            name: caps::FILE_CREATE.name.into(),
            contacts: None,
            management: None,
            documentation: None,
            ask: true,
        },
    })
}

pub(crate) fn work_proposal(
    claim: &WorkClaim,
    requester: i32,
    binding: &Binding,
    call: &EffectCall,
) -> Result<DirectoryApprovalProposal, InferenceError> {
    let read = approval::Action::from_name(&binding.name).ok_or(InferenceError::Forbidden)?;
    let skill_path = call.arguments.get("path").and_then(Value::as_str)
        .filter(|path| read == approval::Action::CreateFile && path.starts_with("galaris://skill/"));
    if !binding.ask
        || binding.skill.is_some()
        || binding.requester.is_some()
        || binding.context_hash.is_some()
            != (browser::needs_observation(binding) || skill_path.is_some() || read.administration().is_some()
                || matches!(
                    read,
                    approval::Action::Connected(connected::Operation::Call) | approval::Action::Console(_) | approval::Action::Inspect(_) | approval::Action::Service(_) | approval::Action::MailProcess | approval::Action::MailChange(_)
                ))
        || binding.contacts.is_some()
        || binding.management.is_some()
        || binding.documentation.is_some()
        || binding.name != call.tool_name
        || call.policy
            != read
                .administration()
                .map(|q| Tool::AgentReference(q).policy())
                .unwrap_or(if let approval::Action::Console(op) = read {
                    op.effect()
                } else if read == approval::Action::Service(caps::ServiceChange::AnalysisCancel) || read==approval::Action::MailProcess {
                    EffectPolicy::Idempotent
                } else if matches!(read, approval::Action::Connected(connected::Operation::Call) | approval::Action::Browser(_) | approval::Action::Service(_) | approval::Action::MailChange(_)) {
                    EffectPolicy::NonIdempotent
                } else if let approval::Action::Inspect(op) = read {
                    Tool::Inspect(op).policy()
                } else if read == approval::Action::CreateFile {
                    Tool::CreateFile.policy()
                } else {
                    EffectPolicy::Read
                })
        || call.tool_call_id.trim().is_empty()
        || binding.agent != claim.agent_id
        || binding.run != claim.run_id
    {
        return Err(InferenceError::Forbidden);
    }
    let input = Value::Object(call.arguments.clone());
    let arguments = if let approval::Action::Connected(op) = read {
        if op != connected::Operation::Call { return Err(InferenceError::Forbidden); }
        DirectoryApprovalInput::Connected(op, input, binding.context_hash.ok_or(InferenceError::Forbidden)?)
    } else if matches!(read,approval::Action::MailProcess|approval::Action::MailChange(_)){
        let mail=binding.mail.as_deref().ok_or(InferenceError::Forbidden)?;
        if binding.connection!=Some(mail.account) || binding.service!=Some(mail.service) ||
            !mail.matches(&input)||mail.operation().tool().name!=binding.name{return Err(InferenceError::Forbidden)}
        DirectoryApprovalInput::Mail(mail.clone().into())
    }else if let approval::Action::Service(op) = read {
        if op == caps::ServiceChange::Add && !input["definition"]["code"].is_string()
            && !input["candidate_reference"].is_string()
        {
            return Err(InferenceError::InvalidRequest("Missing service definition or candidate."));
        }
        if matches!(op, caps::ServiceChange::Generation(_)) {
            return Err(InferenceError::Forbidden);
        }
        DirectoryApprovalInput::Service(crate::app::services::service_change::Request::new(
            op,
            input,
            binding.context_hash.ok_or(InferenceError::Forbidden)?,
            call.operation_id,
        )?.for_work(claim.work_id))
    } else if let approval::Action::Inspect(op) = read {
        DirectoryApprovalInput::Inspect(op, input)
    } else if let approval::Action::Console(op) = read {
        if binding.mail.is_some() { return Err(InferenceError::Forbidden); }
        crate::app::console::CommandRequest::parse(op, &input).map_err(caps::console::command_error)?;
        DirectoryApprovalInput::Console(op, input, binding.context_hash.ok_or(InferenceError::Forbidden)?)
    } else if let approval::Action::Browser(tool) = read {
        if binding.mail.is_some() {
            return Err(InferenceError::Forbidden);
        }
        DirectoryApprovalInput::Browser(tool, input, binding.context_hash)
    } else if read == approval::Action::SearchWeb {
        if binding.mail.is_some() {
            return Err(InferenceError::Forbidden);
        }
        DirectoryApprovalInput::SearchWeb(input)
    } else if read == approval::Action::CreateFile {
        DirectoryApprovalInput::CreateFile(input)
    } else if let Some(hash) = binding.context_hash {
        DirectoryApprovalInput::AgentAdmin(
            crate::app::services::agent_admin_request::AgentAdminRequest::new(read, input, hash)?,
        )
    } else {
        read.directory()?.input(input)?
    };
    Ok(DirectoryApprovalProposal {
        agent_id: claim.agent_id,
        operation_id: call.operation_id,
        context: ApprovalContext::Work {
            work_id: claim.work_id,
            run_id: claim.run_id,
            turn_id: call.turn_id,
            call_hash: Sha256::digest(
                serde_json::to_vec(call).map_err(|_| InferenceError::Storage)?,
            )
            .into(),
            requester_user_id: requester,
        },
        scope: PolicyScope {
            service_id: binding.service.ok_or(InferenceError::Forbidden)?,
            connection_id: binding.connection.ok_or(InferenceError::Forbidden)?,
        },
        arguments,
    })
}

pub(super) async fn proposal(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
) -> Result<DirectoryApprovalProposal, InferenceError> {
    let (claim, _) = context.work()?;
    let access = context.lock(tx).await?;
    let active = access.work()?;
    if active.leaf.is_some() {
        return Err(InferenceError::Forbidden);
    }
    if crate::app::mcp::execution_port::work::inference::process_operation::scoped(claim) {
        crate::app::mcp::execution_port::work::inference::process_operation::check_call(tx, claim, call).await?;
    }
    if access.service_skill.is_some()
        && binding.name != search::SEARCH_WEB.name
        && binding.name != caps::FILE_CREATE.name
    {
        return Err(InferenceError::Forbidden);
    }
    let proposal = work_proposal(
        claim,
        active.requester_user_id.ok_or(InferenceError::Forbidden)?,
        binding,
        call,
    )?;
    if let DirectoryApprovalInput::Connected(..) = &proposal.arguments {
        access.general()?;
        active.owner()?;
    } else if let DirectoryApprovalInput::Mail(mail)=&proposal.arguments{
        active.owner()?;
        let permit=mail.operation().admit(tx,claim.agent_id).await?;
        if binding.context_hash!=Some(permit.binding(tx).await?.2) || permit.select(&mail.selector())?.id!=mail.account(){
            return Err(InferenceError::Forbidden)
        }
    }else if let approval::Action::Service(op) = proposal.read() {
        let grant = crate::app::services::service_change::grant(tx, claim.agent_id, op).await?;
        if active.requester_user_id != Some(grant.manager)
            || grant.scope != proposal.scope
            || binding.context_hash != Some(grant.hash)
        {
            return Err(InferenceError::Forbidden);
        }
    } else if let DirectoryApprovalInput::Inspect(op, _) = &proposal.arguments {
        let grant = approval::inspection::for_receipt(tx, claim.agent_id, *op).await?;
        if active.requester_user_id != Some(grant.manager)
            || grant.scope != proposal.scope
            || binding.context_hash != Some(grant.scope_hash()?)
        {
            return Err(InferenceError::Forbidden);
        }
    } else if matches!(proposal.arguments, DirectoryApprovalInput::Console(..)) {
        Box::pin(console::check(tx, context, binding, call)).await?;
    } else if let DirectoryApprovalInput::Browser(tool, _, _) = &proposal.arguments {
        active.owner()?;
        if team_directory::work_action_policy(tx, claim.agent_id, approval::Action::Browser(tool))
            .await?
            .0
            != proposal.scope
        {
            return Err(InferenceError::Forbidden);
        }
    } else if let DirectoryApprovalInput::SearchWeb(input) = &proposal.arguments {
        active.owner()?;
        if team_directory::work_action_policy(tx, claim.agent_id, proposal.read())
            .await?
            .0
            != proposal.scope
        {
            return Err(InferenceError::Forbidden);
        }
        search::Plan::prepare(tx, claim.work_id, input).await?;
    } else if let DirectoryApprovalInput::CreateFile(input) = &proposal.arguments {
        if team_directory::work_action_policy(tx, claim.agent_id, proposal.read())
            .await?
            .0
            != proposal.scope
        {
            return Err(InferenceError::Forbidden);
        }
        if let Some(target) = &access.service_skill {
            let connection = crate::app::mcp::execution_port::work::inference::tool_effects::service_skill::validate(
                tx, claim.agent_id, claim.work_id, input,
            ).await?;
            if binding.context_hash != Some(service_skill::signature(target, connection)) {
                return Err(InferenceError::Forbidden);
            }
        } else if !crate::app::file_share::tools::connected_creation(input) {
            crate::app::file_share::creation::validate(tx, claim.agent_id, active.requester_user_id, input).await?;
        }
    } else if let Some(query) = proposal.read().administration() {
        let (service, connection, permit) =
            agent_management::Permit::authorize_with_mode(tx, claim.agent_id, query, true).await?;
        if (service, connection) != (proposal.scope.service_id, proposal.scope.connection_id)
            || binding.context_hash != Some(permit.scope_hash()?)
        {
            return Err(InferenceError::Forbidden);
        }
    } else {
        // The exact parked request can now carry a local allow or deny rule.
        // reserve/inspect checks that rule against the sealed decision.
        let read = proposal.read().directory()?;
        if team_directory::work_directory_policy(tx, claim.agent_id, read).await?.0 != proposal.scope {
            return Err(InferenceError::Forbidden);
        }
    }
    Ok(proposal)
}

pub(crate) async fn invoke_with_approval(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    encryption: &Encryption,
) -> Result<Outcome, InferenceError> {
    invoke_observed(tx, context, binding, call, encryption, None).await
}

pub(crate) async fn invoke_observed(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    encryption: &Encryption,
    copy: Option<Value>,
) -> Result<Outcome, InferenceError> {
    if !binding.ask {
        return invoke_with_key(tx, context, binding, call, Some(encryption)).await;
    }
    let mut proposal = match proposal(tx, context, binding, call).await {
        Ok(proposal) => proposal,
        Err(InferenceError::InvalidRequest(_)) => {
            return Ok(Outcome::Rejected(Value::String(
                invalid_message(binding).into(),
            )));
        }
        Err(error) => return Err(error),
    };
    if let Some(observation) = copy {
        proposal.bind_copy(observation)?;
    }
    let request = if matches!(context, Context::Work { claim, .. } if claim.driver == WorkDriver::ClaudeEmbedded)
        && (matches!(proposal.arguments, DirectoryApprovalInput::Service(_))
            || matches!(proposal.read(), approval::Action::Change(op) if op.account()))
    {
        let Some(request) = Box::pin(approval::reserve_work_service(tx, encryption, &proposal)).await? else {
            return Ok(Outcome::Rejected(Value::String(TARGET_REFUSED.into())));
        };
        request
    } else {
        approval::reserve(tx, encryption, &proposal).await?
    };
    if console::command(&binding.name) {
        console::check(tx, context, binding, call).await?;
    } else {
        context.lock(tx).await?;
    }
    match request.status {
        ApprovalStatus::Pending | ApprovalStatus::Approved => {
            Ok(Outcome::ApprovalRequired(request.id))
        }
        ApprovalStatus::Closed => Ok(Outcome::Rejected(Value::String(refused(binding).into()))),
        _ => Err(InferenceError::Forbidden),
    }
}

pub(crate) async fn pending(tx: &mut Tx<'_>, request_id: Uuid) -> Result<bool, InferenceError> {
    Ok(pending_action(tx, request_id).await?.is_some())
}

pub(super) async fn pending_action(
    tx: &mut Tx<'_>,
    request_id: Uuid,
) -> Result<Option<approval::PendingWorkAction>, InferenceError> {
    let Some(action) = approval::pending_work_action(tx, request_id).await? else {
        return Ok(None);
    };
    Ok(still_requires_approval(tx, &action).await?.then_some(action))
}

async fn still_requires_approval(
    tx: &mut Tx<'_>,
    action: &approval::PendingWorkAction,
) -> Result<bool, InferenceError> {
    let (agent, service, connection) = (action.agent_id, action.service_id, action.connection_id);
    let name = action.capability_name.as_str();
    if name == connected::Operation::Call.name() {
        // The local tool name is sealed with the arguments. Dispatch rechecks
        // its exact policy and account after the decision.
        return Ok(true);
    }
    if let Some(op)=mail_tools::Read::ALL.into_iter().find(|op|name==op.tool().name){
        let current=caps::policy(tx,service,connection,op.tool().capability()).await;
        return match current{
            Ok(rule)=>Ok(rule.effective_state==crate::app::connection::capabilities::State::Ask),
            Err(InferenceError::Forbidden)=>Ok(false),
            Err(e)=>Err(e)
        }
    }
    if let Some(approval::Action::Service(op)) = approval::Action::from_name(name) {
        if matches!(op, caps::ServiceChange::Generation(_)) { return Ok(false); }
        return match crate::app::services::service_change::grant(tx, agent, op).await {
            Ok(grant) => {
                Ok(grant.requires_approval
                    && grant.scope.service_id == service && grant.scope.connection_id == connection)
            }
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => Ok(false),
            Err(error) => Err(error),
        };
    }
    if let Some(approval::Action::Console(op)) = approval::Action::from_name(name) {
        return match caps::console::binding(tx, agent).await {
            Ok((s, c, _)) if (s, c) == (service, connection) => {
                Ok(caps::policy(tx, s, c, op.tool().capability()).await?.effective_state == State::Ask)
            }
            Ok(_) | Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => Ok(false),
            Err(error) => Err(error),
        };
    }
    if let Some(approval::Action::Browser(tool)) = approval::Action::from_name(name) {
        return match caps::browser::ask(tx, agent, tool).await {
            Ok(pair) => Ok(pair == (service, connection)),
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => Ok(false),
            Err(error) => Err(error),
        };
    }
    if let Some(approval::Action::Inspect(op)) = approval::Action::from_name(name) {
        return match approval::inspection::grant(tx, agent, op).await {
            Ok(grant) => {
                Ok(grant.scope.service_id == service && grant.scope.connection_id == connection)
            }
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => Ok(false),
            Err(error) => Err(error),
        };
    }
    if name == search::SEARCH_WEB.name {
        return match search::account(tx, agent, State::Ask).await {
            Ok(pair) => Ok(pair == (service, connection)),
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => Ok(false),
            Err(error) => Err(error),
        };
    }
    if name == caps::FILE_CREATE.name {
        return match caps::file_proposal(tx, agent).await {
            Ok(pair) => Ok(pair == (service, connection)),
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => Ok(false),
            Err(error) => Err(error),
        };
    }
    if let Some(query) =
        approval::Action::from_name(name).and_then(approval::Action::administration)
    {
        return match agent_management::Permit::authorize_with_mode(tx, agent, query, true).await.map_err(InferenceError::from) {
            Ok((s, c, _)) if (s, c) == (service, connection) => {
                Ok(caps::policy(tx, s, c, query.tool().capability())
                    .await?
                    .effective_state
                    == State::Ask)
            }
            Ok(_) => Ok(false),
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => Ok(false),
            Err(error) => Err(error),
        };
    }
    let Some(read) = DirectoryRead::from_name(name) else {
        return Ok(false);
    };
    match team_directory::lock_work_proposal_scope(tx, agent, read).await {
        Ok(scope) => Ok(scope.service_id == service && scope.connection_id == connection),
        Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Ordinary receipts still require live authority. A permanent denial can
/// itself remove that authority. Recheck the lease and the original signed
/// refusal without admitting any operation or returning any tool data.
async fn resumed_proposal(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    id: Uuid,
    key: &Encryption,
) -> Result<Option<DirectoryApprovalProposal>, InferenceError> {
    match proposal(tx, context, binding, call).await {
        Ok(proposal) => Ok(Some(proposal)),
        Err(InferenceError::Forbidden) => {
            let (claim, lease) = context.work()?;
            let active = authorize_work(tx, claim).await?;
            if active.lease_token != *lease || active.leaf.is_some() {
                return Err(InferenceError::Forbidden);
            }
            let proposal = work_proposal(
                claim,
                active.requester_user_id.ok_or(InferenceError::Forbidden)?,
                binding,
                call,
            )?;
            if approval::remembered_work_choice(tx, key, &proposal, id).await? != Some(false) {
                return Err(InferenceError::Forbidden);
            }
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

pub(crate) async fn resume(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    request_id: Uuid,
    encryption: &Encryption,
) -> Result<Outcome, InferenceError> {
    let Some(proposal) =
        resumed_proposal(tx, context, binding, call, request_id, encryption).await?
    else {
        return Ok(Outcome::Rejected(Value::String(refused(binding).into())));
    };
    if call.policy != EffectPolicy::Read || proposal.read() == approval::Action::SearchWeb {
        use crate::app::mcp::execution_port::work::inference::tool_effects;
        let (claim, lease) = context.work()?;
        let mut effect = tx.begin().await.map_err(|_| InferenceError::Storage)?;
        let status = approval::inspect(&mut effect, encryption, &proposal, request_id)
            .await?
            .status;
        match status {
            ApprovalStatus::Pending => return Ok(Outcome::ApprovalRequired(request_id)),
            ApprovalStatus::Closed => {
                return Ok(Outcome::Rejected(Value::String(refused(binding).into())));
            }
            ApprovalStatus::Approved => {
                tool_effects::reserve(&mut effect, claim, *lease, call, binding).await?
            }
            ApprovalStatus::Completed => (),
        }
        let result = approval::complete(&mut effect, encryption, &proposal, request_id).await?;
        let ApprovalOutcome::Completed(content) = result else {
            return Err(InferenceError::Forbidden);
        };
        let result = Value::String(content);
        if status == ApprovalStatus::Approved {
            tool_effects::finish(&mut effect, claim, call, binding, &result).await?;
        } else {
            tool_effects::verify(&mut effect, claim, call, binding, &result).await?;
        }
        if console::command(&binding.name) {
            console::check(&mut effect, context, binding, call).await?;
        } else {
            context.lock(&mut effect).await?;
        }
        effect.commit().await.map_err(|_| InferenceError::Storage)?;
        if matches!(proposal.read(), approval::Action::Browser(_))
            && let Some(value) = result.as_str().and_then(|s| serde_json::from_str::<Value>(s).ok())
            && crate::app::browser::session::Plan::refused(&value)
        {
            return Ok(Outcome::Rejected(result));
        }
        return Ok(Outcome::Completed(result));
    }
    let result = approval::complete(tx, encryption, &proposal, request_id).await?;
    context.lock(tx).await?;
    Ok(match result {
        ApprovalOutcome::Completed(content) => Outcome::Completed(Value::String(content)),
        ApprovalOutcome::CompletedMissing => {
            Outcome::Rejected(Value::String(team_directory::TEAM_NOT_FOUND_MESSAGE.into()))
        }
        ApprovalOutcome::Closed => Outcome::Rejected(Value::String(refused(binding).into())),
        ApprovalOutcome::Pending => Outcome::ApprovalRequired(request_id),
    })
}

pub(crate) async fn verify_approved_receipt(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    request_id: Uuid,
    encryption: &Encryption,
    result: &Value,
) -> Result<(), InferenceError> {
    let Some(proposal) =
        resumed_proposal(tx, context, binding, call, request_id, encryption).await?
    else {
        return (result.as_str() == Some(refused(binding)))
            .then_some(())
            .ok_or(InferenceError::Forbidden);
    };
    if result.as_str().is_some_and(|text| is_refused(binding, text))
        && approval::inspect(tx, encryption, &proposal, request_id).await?.status == ApprovalStatus::Closed
    {
        return Ok(());
    }
    if call.policy != EffectPolicy::Read || proposal.read() == approval::Action::SearchWeb {
        let (claim, _) = context.work()?;
        crate::app::mcp::execution_port::work::inference::tool_effects::verify(tx, claim, call, binding, result).await?;
    }
    approval::verify_completed(tx, encryption, &proposal, request_id, result).await
}

/// Only unconsumed authority is withdrawn. Dispatched calls and the audit
/// trail of decisions made on other Work items are left untouched.
pub(crate) async fn invalidate_work(tx: &mut Tx<'_>, work_id: Uuid) -> Result<(), InferenceError> {
    let Some(agent) =
        crate::app::mcp::execution_port::work::inference::tool_effects::lock_work_agent(tx, work_id).await?
    else {
        return Ok(());
    };
    crate::app::services::revoke_contexts_in(tx, agent, &[format!("work:{work_id}")])
        .await
        .map_err(|_| InferenceError::Storage)?;
    Ok(())
}

/// Only the supervisor can commit a provider permit across a human wait.
/// All other tools are consumed inside the normal resume transaction.
pub(crate) async fn prepare_dispatch(
    tx: &mut Tx<'_>,
    context: &Context,
    binding: &Binding,
    call: &EffectCall,
    id: Uuid,
    key: &Encryption,
) -> Result<Option<approval::dispatch::Job>, InferenceError> {
    let Some(proposal) = resumed_proposal(tx, context, binding, call, id, key).await? else {
        return Ok(None);
    };
    if !proposal.dispatch() {
        return Ok(None);
    }
    if approval::inspect(tx, key, &proposal, id).await?.status != ApprovalStatus::Approved {
        return Ok(None);
    }
    let (claim, lease) = context.work()?;
    let held = crate::app::mcp::execution_port::work::execution::waiting_tool(tx, key, claim.work_id, id, true)
        .await?
        .ok_or(InferenceError::Forbidden)?;
    if held.lease_token != *lease
        || held.claim.attempt_id != claim.attempt_id
        || held.call != *call
        || held.binding != *binding
    {
        return Err(InferenceError::Forbidden);
    }
    crate::app::mcp::execution_port::work::inference::tool_effects::reserve(tx, claim, *lease, call, binding).await?;
    approval::dispatch::start(tx, key, proposal, id)
        .await
        .map(Some)
}

/// Resolve a Service operation for a direct, owner-authorized Claude turn.
/// Never accept an account, Work identity or policy override from the SDK.
pub(crate) fn deep_service_proposal(
    claim: &DeepClaim,
    requester: i32,
    room: Uuid,
    binding: &Binding,
    call: &EffectCall,
) -> Result<DirectoryApprovalProposal, InferenceError> {
    let denied = InferenceError::Forbidden;
    if !binding.matches_deep(claim, call) || !binding.ask
    {
        return Err(denied);
    }
    let arguments = if let Some(op) = connected::Operation::from_name(&binding.name) {
        DirectoryApprovalInput::Connected(op, Value::Object(call.arguments.clone()), binding.context_hash.ok_or(denied)?)
    } else if binding.name == search::SEARCH_WEB.name {
        DirectoryApprovalInput::SearchWeb(Value::Object(call.arguments.clone()))
    } else if let Some(op) = caps::console::Operation::from_name(&binding.name) {
        let input = Value::Object(call.arguments.clone());
        crate::app::console::CommandRequest::parse(op, &input).map_err(caps::console::command_error)?;
        DirectoryApprovalInput::Console(op, input, binding.context_hash.ok_or(denied)?)
    } else if binding.name == caps::FILE_CREATE.name {
        DirectoryApprovalInput::CreateFile(Value::Object(call.arguments.clone()))
    } else if let Some(read) = DirectoryRead::from_name(&binding.name) {
        read.input(Value::Object(call.arguments.clone()))?
    } else {
        let op = super::work_changes()
            .find(|op| op.tool().name == binding.name)
            .ok_or(denied)?;
        let change = crate::app::services::service_change::Request::new(
            op,
            Value::Object(call.arguments.clone()),
            binding.context_hash.ok_or(denied)?,
            call.operation_id,
        )?;
        DirectoryApprovalInput::Service(change)
    };
    Ok(DirectoryApprovalProposal {
        agent_id: claim.agent_id,
        operation_id: call.operation_id,
        context: approval::DeepContext {
            session_id: claim.session_id,
            submission_id: claim.submission_id,
            room_id: room,
            requester_user_id: requester,
        }
        .into(),
        scope: PolicyScope {
            service_id: binding.service.ok_or(denied)?,
            connection_id: binding.connection.ok_or(denied)?,
        },
        arguments,
    })
}
