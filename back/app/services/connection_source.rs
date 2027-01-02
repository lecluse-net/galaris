//! Adapt service-owned reads to the projections needed by Connection.
use crate::app::services::providers::calendar::connection as calendar;
use super::{management_read as read, native_capabilities, inventory_router};
use crate::{
    app::connection::catalogue::Catalogue,
    core::http::ApiError,
};

pub(crate) const SOURCE: Catalogue = Catalogue {
    read_privileges: read::READ_PRIVILEGES,
    options: |pool, globals| Box::pin(read::connection_options(pool, globals)),
    lock_by_code: |db, code| Box::pin(read::lock_by_code(db, code)),
    lock_mutability: |db, id| Box::pin(read::lock_mutability(db, id)),
    configuration: |db, id| Box::pin(read::connection_configuration(db, id)),
    lock_configuration: |db, id| Box::pin(read::lock_connection_configuration(db, id)),
    policy: |db, id| Box::pin(read::policy_service(db, id)),
    editable: read::can_edit_service,
    sealed: read::is_sealed_connection_value,
    schema: read::effective_parameter_schema,
    from_row: read::configuration_from_row,
    mail: read::mail_configuration_from_row,
    password_fields: |db, ids| Box::pin(read::connection_password_fields(db, ids)),
    messenger: |db, ids| Box::pin(read::messenger_configurations(db, ids)),
    calendar: |db, id, agent, user, key| Box::pin(calendar::calendar_settings(db, id, agent, user, key)),
    inventory: |db, key, service, saved, params, source| {
        Box::pin(super::external_mcp::inventory_from_source(db, key, service, saved, params, source))
    },
    internal: |code| inventory_router::definitions().iter().any(|d| d.service == code),
    directory_read: |name| super::team_directory::DirectoryRead::from_name(name).is_some(),
    human_only: super::service_detail::HUMAN_ONLY,
    tool: |code, calendar, name| native_capabilities::for_service(code, calendar)
        .find(|tool| tool.name == name),
    details: |tx, agent, code, id| Box::pin(super::agent_connections::details_by_id(tx, agent, code, id)),
    initialize: |db, ids| Box::pin(async move {
        super::initialize_agent_connections_many(db, ids).await.map_err(|_| ApiError::internal())
    }),
    search: |state, agent, driver| Box::pin(inventory_router::search::catalogue(state, agent, driver)),
};
