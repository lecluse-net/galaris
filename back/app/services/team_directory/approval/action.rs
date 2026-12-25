//! Scope of a decision. A Work-only command cannot become a Claude directory read.
use super::{DirectoryRead, InferenceError};
use crate::app::services::native_capabilities::{
    AgentReference, Inspection, Reference, ServiceChange,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Connected(crate::app::services::external_mcp::deep::Operation),
    Console(crate::app::services::native_capabilities::console::Operation),
    Browser(&'static crate::app::services::native_capabilities::Tool),
    SearchWeb,
    MailProcess,
    MailChange(crate::app::services::native_capabilities::mail::Change),
    List,
    Members,
    Agents,
    SetHarness,
    ResetHarness,
    CreateFile,
    Change(Reference),
    Service(ServiceChange),
    Inspect(Inspection),
}

impl From<DirectoryRead> for Action {
    fn from(read: DirectoryRead) -> Self {
        match read {
            DirectoryRead::List => Self::List,
            DirectoryRead::Members => Self::Members,
            DirectoryRead::Agents => Self::Agents,
        }
    }
}

impl Action {
    pub(crate) const ALL: [Self; 23] = [
        Self::Connected(crate::app::services::external_mcp::deep::Operation::Rest),
        Self::Connected(crate::app::services::external_mcp::deep::Operation::Call),
        Self::SearchWeb,
        Self::MailProcess,
        Self::MailChange(crate::app::services::native_capabilities::mail::Change::Send),
        Self::MailChange(crate::app::services::native_capabilities::mail::Change::Reply),
        Self::MailChange(crate::app::services::native_capabilities::mail::Change::Forward),
        Self::MailChange(crate::app::services::native_capabilities::mail::Change::Flags),
        Self::MailChange(crate::app::services::native_capabilities::mail::Change::Move),
        Self::MailChange(crate::app::services::native_capabilities::mail::Change::Trash),
        Self::Inspect(Inspection::Media),
        Self::Inspect(Inspection::Round),
        Self::Inspect(Inspection::Voice),
        Self::Inspect(Inspection::Incident),
        Self::Inspect(Inspection::Incidents),
        Self::Inspect(Inspection::Call),
        Self::Inspect(Inspection::Calls),
        Self::List,
        Self::Members,
        Self::Agents,
        Self::SetHarness,
        Self::ResetHarness,
        Self::CreateFile,
    ];
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .chain(crate::app::services::native_capabilities::browser::approvals().map(Self::Browser))
            .chain(crate::app::services::native_capabilities::console::Operation::ALL.map(Self::Console))
            .chain(Reference::ALL.map(Self::Change))
            .chain(ServiceChange::ALL.map(Self::Service))
            .find(|action| action.name() == name)
    }
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Console(op) => op.tool().name,
            Self::Connected(op) => op.name(),
            Self::Browser(tool) => tool.name,
            Self::SearchWeb => crate::app::services::native_capabilities::search::SEARCH_WEB.name,
            Self::MailProcess => "mail_process",
            Self::MailChange(op) => op.tool().name,
            Self::Inspect(item) => item.tool().name,
            Self::Service(item) => item.tool().name,
            Self::Change(item) => item.tool().name,
            Self::CreateFile => "file_create",
            Self::SetHarness => AgentReference::SetHarness.tool().name,
            Self::ResetHarness => AgentReference::ResetHarness.tool().name,
            Self::List => DirectoryRead::List.name(),
            Self::Members => DirectoryRead::Members.name(),
            Self::Agents => DirectoryRead::Agents.name(),
        }
    }
    pub(crate) fn directory(self) -> Result<DirectoryRead, InferenceError> {
        DirectoryRead::from_name(self.name()).ok_or(InferenceError::Forbidden)
    }
    pub(crate) fn dispatch(self) -> bool {
        matches!(
            self,
            Self::Service(
                ServiceChange::TestAccount
                    | ServiceChange::TestService
                    | ServiceChange::RefreshCatalogue
                    | ServiceChange::AudioMessage
                    | ServiceChange::Lab(crate::app::services::native_capabilities::LabChange::GenerateDataset)
                    | ServiceChange::PdfPage
                    | ServiceChange::GenerateImage
                    | ServiceChange::Process(
                        crate::app::services::native_capabilities::ProcessChange::Sync
                    )
            )
        ) || matches!(self, Self::SearchWeb | Self::Browser(_) | Self::Console(_) | Self::Connected(_))
            || matches!(self, Self::Service(ServiceChange::Skill(change)) if change.files())
            || matches!(self, Self::MailChange(_))
            || self == super::dispatch::ACTION
    }
    pub(crate) fn mutation(self) -> bool {
        matches!(
            self,
            Self::Console(_) | Self::Connected(_) | Self::Browser(_) | Self::Service(_) | Self::MailProcess | Self::MailChange(_)
        ) || self == Self::CreateFile
            || self.administration().is_some()
    }
    pub(crate) fn administration(self) -> Option<AgentReference> {
        match self {
            Self::Change(item) => Some(AgentReference::Change(item)),
            Self::SetHarness => Some(AgentReference::SetHarness),
            Self::ResetHarness => Some(AgentReference::ResetHarness),
            _ => None,
        }
    }
}
