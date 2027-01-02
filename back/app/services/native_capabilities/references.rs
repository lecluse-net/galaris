//! Shared Agent reference changes use one admission path for Work and MCP.
use super::{State, Tool};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Reference {
    GroupCreate,
    GroupDelete,
    GroupUpdate,
    TitleCreate,
    TitleDelete,
    TitleUpdate,
    TeamSet,
    AvatarDelete,
    ProfileUpdate,
    Archive,
    AgentCreate,
    AccountCreate,
    AccountDelete,
    AccountFunction,
    AccountRemoveParam,
    AccountParams,
    AccountUpdate,
    AvatarSet,
    AvatarGenerate,
}
impl Reference {
    pub(crate) const ALL: [Self; 19] = [
        Self::GroupCreate,
        Self::GroupDelete,
        Self::GroupUpdate,
        Self::TitleCreate,
        Self::TitleDelete,
        Self::TitleUpdate,
        Self::TeamSet,
        Self::AvatarDelete,
        Self::ProfileUpdate,
        Self::Archive,
        Self::AgentCreate,
        Self::AccountCreate,
        Self::AccountDelete,
        Self::AccountFunction,
        Self::AccountRemoveParam,
        Self::AccountParams,
        Self::AccountUpdate,
        Self::AvatarSet,
        Self::AvatarGenerate,
    ];
    pub(crate) const fn tool(self) -> &'static Tool {
        match self {
            Self::GroupCreate => &TOOLS[0],
            Self::GroupDelete => &TOOLS[1],
            Self::GroupUpdate => &TOOLS[2],
            Self::TitleCreate => &TOOLS[3],
            Self::TitleDelete => &TOOLS[4],
            Self::TitleUpdate => &TOOLS[5],
            Self::TeamSet => &TOOLS[6],
            Self::AvatarDelete => &TOOLS[7],
            Self::ProfileUpdate => &TOOLS[8],
            Self::Archive => &TOOLS[9],
            Self::AgentCreate => &TOOLS[10],
            Self::AccountCreate => &TOOLS[11],
            Self::AccountDelete => &TOOLS[12],
            Self::AccountFunction => &TOOLS[13],
            Self::AccountRemoveParam => &TOOLS[14],
            Self::AccountParams => &TOOLS[15],
            Self::AccountUpdate => &TOOLS[16],
            Self::AvatarSet => &TOOLS[17],
            Self::AvatarGenerate => &TOOLS[18],
        }
    }
    pub(crate) const fn connection_change(self) -> Option<crate::app::connection::agent_change::Change> {
        use crate::app::connection::agent_change::Change;
        Some(match self {
            Self::AccountCreate => Change::Create,
            Self::AccountDelete => Change::Delete,
            Self::AccountFunction => Change::Function,
            Self::AccountRemoveParam => Change::RemoveParam,
            Self::AccountParams => Change::Params,
            Self::AccountUpdate => Change::Update,
            _ => return None,
        })
    }
    pub(crate) const fn account(self) -> bool {
        self.connection_change().is_some()
    }
    pub(crate) const fn group(self) -> bool {
        matches!(
            self,
            Self::GroupCreate | Self::GroupDelete | Self::GroupUpdate
        )
    }
    pub(crate) const fn creation(self) -> bool {
        matches!(
            self,
            Self::GroupCreate | Self::TitleCreate | Self::AgentCreate | Self::AccountCreate
        )
    }
    pub(crate) const fn deletion(self) -> bool {
        matches!(
            self,
            Self::GroupDelete | Self::TitleDelete | Self::Archive | Self::AccountDelete
        )
    }
    pub(crate) const fn key(self) -> &'static str {
        if matches!(
            self,
            Self::TeamSet
                | Self::AvatarGenerate
                | Self::AvatarSet
                | Self::AvatarDelete
                | Self::ProfileUpdate
                | Self::Archive
        ) {
            "agent_id"
        } else if self.group() {
            "group_id"
        } else {
            "title_id"
        }
    }
    pub(crate) const fn proof(self) -> &'static [u8] {
        match self {
            Self::AccountCreate => b"galaris-agent-connection-create-proof/v1:",
            Self::AccountDelete => b"galaris-agent-connection-delete-proof/v1:",
            Self::AccountFunction => b"galaris-agent-connection-function-set-proof/v1:",
            Self::AccountRemoveParam => b"galaris-agent-connection-param-delete-proof/v1:",
            Self::AccountParams => b"galaris-agent-connection-params-set-proof/v1:",
            Self::AccountUpdate => b"galaris-agent-connection-update-proof/v1:",
            Self::GroupCreate => b"galaris-agent-group-create-proof/v1:",
            Self::GroupDelete => b"galaris-agent-group-delete-proof/v1:",
            Self::GroupUpdate => b"galaris-agent-group-update-proof/v1:",
            Self::TitleCreate => b"galaris-agent-title-create-proof/v1:",
            Self::TitleDelete => b"galaris-agent-title-delete-proof/v1:",
            Self::AgentCreate => b"galaris-agent-create-proof/v1:",
            Self::Archive => b"galaris-agent-delete-proof/v1:",
            Self::ProfileUpdate => b"galaris-agent-update-proof/v1:",
            Self::AvatarGenerate => b"galaris-agent-avatar-generate-proof/v1:",
            Self::AvatarSet => b"galaris-agent-avatar-set-proof/v1:",
            Self::AvatarDelete => b"galaris-agent-avatar-delete-proof/v1:",
            Self::TeamSet => b"galaris-agent-team-set-proof/v1:",
            Self::TitleUpdate => b"galaris-agent-title-update-proof/v1:",
        }
    }
}

pub(super) const TOOLS: &[Tool] = &[
    Tool {
        name: "agent_group_create",
        description: "Create a shared group/team; requires global management and team edit rights.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_group_delete",
        description: "Soft-delete a shared team, detach legacy group references and revoke its memberships.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_group_update",
        description: "Rename or reorder a shared group/team.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_title_create",
        description: "Create a shared title with its existing M/F gender contract; requires global management.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_title_delete",
        description: "Delete an unused shared title; referenced titles cannot be removed.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_title_update",
        description: "Update a shared title; requires global management.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_team_set",
        description: "Idempotently add or remove a target's shared team membership.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_avatar_delete",
        description: "Remove an agent avatar.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_update",
        description: "Update explicitly supplied agent fields; null clears nullable fields. Code and Harness are immutable here.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_delete",
        description: "Soft-delete an agent in the delegated management scope.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_create",
        description: "Create an agent with an embedded Harness (Rig Core by default), a human manager and HTML personality/job description.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_connection_create",
        description: "Create one optional Service connection for a managed agent. Administrative delegation requires a human.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_connection_delete",
        description: "Delete an optional connection and its parameters and local function permissions.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_connection_function_set",
        description: "Set default/enabled/disabled locally. System functions and administrative delegation are protected.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_connection_param_delete",
        description: "Remove a local parameter override and restore inheritance.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_connection_params_set",
        description: "Validate local parameters, encrypt secrets and return masked values.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_connection_update",
        description: "Activate/deactivate a connection without changing its target or Service.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_avatar_set",
        description: "Replace an agent avatar from an authorized canonical resource URI; validates image bytes and dimensions.",
        default: State::Ask,
        conversation: false,
    },
    Tool {
        name: "agent_avatar_generate",
        description: "Generate and replace another agent's avatar using your image model and the target's saved profile. Pass appearance and style instructions. Returns registered=true after the JPEG is saved.",
        default: State::Ask,
        conversation: false,
    },
];
