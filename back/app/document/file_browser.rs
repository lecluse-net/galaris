//! Reuse live Document authorization for the two File Share projections.
//! Folder navigation selects a single actor. Data management combines the
//! human and their managed agents, unlike the agent-only Text detail view.
use super::live_acl;

pub(crate) fn navigation() -> String {
    let scope = include_str!("folder_collections.sql")
        .split_once("), branch AS (")
        .expect("folder visibility")
        .0;
    format!("{scope}{}", include_str!("file_browser/navigation.sql"))
        .replace("/* catalogue rights */", &live_acl::catalogue_rights())
        .replace("/* browser rights */", ", NOT candidate.read_only AND acl.can_write AS can_write")
        .replace("/* include unfiled */", "true OR")
        .replace(
            "/* attachment actor */",
            &live_acl::agent_graph_references_sql().replace("$1", "$10"),
        )
}

pub(crate) fn resources() -> String {
    include_str!("file_browser/resources.sql")
        .replace("/* live access */", &live_acl::candidate_rights_subquery())
}
