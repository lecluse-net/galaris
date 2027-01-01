use crate::app::tools::{State, Tool};

pub(crate) const SKILLS_LIST: Tool = Tool {
    name: "skills_list",
    description: "List the generic and personal skill packages available to you, with stable IDs and canonical URIs. Administrative views require an explicit request and a live delegation.",
    default: State::Enabled,
    conversation: true,
};
pub(crate) const SKILL_READ: Tool = Tool {
    name: "skill_read",
    description: "Read SKILL.md for an assigned package by skill_id or skill_code. Include owner_agent_id for a personal code. An administrative read requires a live team or global delegation.",
    default: State::Enabled,
    conversation: true,
};
