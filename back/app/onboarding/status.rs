use serde::Serialize;
#[derive(Serialize)]
pub struct Status {
    pub show: bool,
    pub has_privilege: bool,
    pub has_data: bool,
}

impl Status {
    pub fn new(has_privilege: bool, has_data: bool) -> Self {
        Self {
            show: has_privilege && !has_data,
            has_privilege,
            has_data,
        }
    }
}

#[derive(Serialize)]
pub struct Overview {
    pub language_configured: bool,
    pub llm_provider: Status,
    pub tools: Status,
    pub connections: Status,
    pub agents: Status,
    pub skills: Status,
    pub processes: Status,
    // Existing clients still consume these aliases.
    pub skills_access: bool,
    pub processes_access: bool,
}
