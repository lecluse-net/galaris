//! Current persisted File Share bindings used to select catalogue candidates.

/// Return an embeddable relation of entries currently bound to one Agent.
///
/// The caller binds the Agent as `$1` and the authenticated human's current
/// Mail read permission as `$5`. Columns are `id`, `node_id`,
/// `connection_id`, `binding_stamp`, `uri`, `runtime`, `generation`,
/// `service_code` and `indexing_mode`. This is SQL admission only. A matching entry does not
/// establish that the provider still exposes the resource.
pub(crate) fn catalogue_entries_sql() -> &'static str {
    include_str!("catalogue_binding.sql")
}
