//! Current persisted File Share bindings used to select catalogue candidates.

fn bindings(requested_nodes: &str) -> String {
    concat!(
        include_str!("live_bindings.sql"),
        include_str!("catalogue_binding.sql")
    )
    .replace(
        "/* connected account binding */",
        &include_str!("connected_binding.sql").replace("/* metadata only */", ",'affine'"),
    )
    .replace(
        "/* Mail account binding */",
        include_str!("mail_binding.sql"),
    )
    .replace("/* requested nodes */", requested_nodes)
    .replace(
        "/* journal descriptor */",
        &crate::app::messenger::catalogue_attachment_sql(),
    )
}

/// Return an embeddable relation of entries currently bound to one Agent.
///
/// The caller binds the Agent as `$1` and the authenticated human's current
/// Mail read permission as `$5`. When `$6` supplies the page's node IDs,
/// local Messenger descriptors are checked against the live journal.
/// Columns are `id`, `node_id`,
/// `connection_id`, `binding_stamp`, `uri`, `runtime`, `generation`,
/// `service_code`, `indexing_mode` and flags `journal` and `connected`. Other providers still need I/O.
pub(crate) fn catalogue_entries_sql() -> &'static str {
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| bindings("$6"));
    SQL.as_str()
}

/// Recheck the journal for a media dependency m, independently of page IDs.
/// Non-journal bindings still require a provider probe.
pub(super) fn catalogue_dependency_sql() -> String {
    bindings("ARRAY[m.id]")
}

/// Semantic results must prove attachment access before they participate in
/// distance ordering, including when there was no lexical match to probe.
pub(crate) fn journal_entries_sql() -> &'static str {
    static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        catalogue_entries_sql().replace("/* journal only */ false", "true")
    });
    SQL.as_str()
}
