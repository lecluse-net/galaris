//! File Share delegates each resource lookup and authorization to its owner.

pub(crate) mod calendar {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {}
        async {
            async fn browse_files(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                scope: Option<&[i32]>,
                id: Option<&str>,
                query: &str,
                offset: usize,
                limit: usize,
            ) -> Result<Vec<serde_json::Value>, sqlx::Error>;
        }
    }

    pub(crate) mod resources {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn fetch(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    id: i32,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                async fn matching(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    query: &str,
                    offset: i64,
                    limit: i64,
                ) -> Result<Vec<serde_json::Value>, crate::app::inference::contracts::InferenceError>;
                async fn authorize_observation(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    ids: &[i32],
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            }
        }
    }
}

pub(crate) mod code {
    pub(crate) mod resources {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn directory(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    id: Option<uuid::Uuid>,
                    query: &str,
                    offset: i64,
                    limit: i64,
                ) -> Result<Vec<serde_json::Value>, sqlx::Error>;
                async fn fetch(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    id: uuid::Uuid,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                async fn matching(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    query: &str,
                    offset: i64,
                    limit: i64,
                ) -> Result<Vec<serde_json::Value>, crate::app::inference::contracts::InferenceError>;
                async fn authorize_observation(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    ids: &[uuid::Uuid],
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            }
        }
    }
}

pub(crate) mod contact {
    pub(crate) mod directory_resources {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn fetch(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    id: uuid::Uuid,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                async fn matching(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    query: &str,
                    offset: i64,
                    limit: i64,
                ) -> Result<Vec<serde_json::Value>, crate::app::inference::contracts::InferenceError>;
                async fn authorize_observation(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    ids: &[uuid::Uuid],
                    listing: bool,
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            }
        }
    }

    pub(crate) mod resources {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn read(
                    db: &mut sqlx::PgConnection,
                    actor_agent_id: i32,
                    contact: uuid::Uuid,
                ) -> Result<Option<serde_json::Value>, crate::core::http::ApiError>;
                async fn list(
                    db: &mut sqlx::PgConnection,
                    actor_agent_id: i32,
                    query: &str,
                    limit: i64,
                    offset: i64,
                ) -> Result<Vec<serde_json::Value>, crate::core::http::ApiError>;
            }
        }
    }
}

pub(crate) mod document {
    crate::execution_ports::execution_port! {
        types {
            type AttachmentEntry;
        }
        constants {}
        sync {
            fn agent_graph_references_sql() -> String;
            fn agent_media_source_sql() -> &'static str;
            fn markdown_for_print(text: &str) -> String;
        }
        async {
            async fn detach_for_agent(
                state: &crate::core::http::AppState,
                actor: &crate::core::user::Actor,
                tx: sqlx::Transaction<'_, sqlx::Postgres>,
                agent: i32,
                document: uuid::Uuid,
                attachment: uuid::Uuid,
            ) -> Result<axum::http::StatusCode, crate::core::http::ApiError>;
            async fn lock_owned_attachments(
                db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                files: &[(uuid::Uuid, uuid::Uuid)],
                agent: i32,
                requester: i32,
                role: Option<i32>,
            ) -> Result<Vec<Option<AttachmentEntry>>, sqlx::Error>;
            async fn lock_owned_image(
                db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                document: uuid::Uuid,
                attachment: uuid::Uuid,
                agent: i32,
                requester: i32,
                role: Option<i32>,
            ) -> Result<Option<AttachmentEntry>, sqlx::Error>;
            async fn lock_owned_image_with_digest(
                db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                document: uuid::Uuid,
                attachment: uuid::Uuid,
                agent: i32,
                requester: i32,
                role: Option<i32>,
            ) -> Result<Option<(AttachmentEntry, String)>, sqlx::Error>;
            async fn readable_attachment(
                db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                document: uuid::Uuid,
                attachment: uuid::Uuid,
                agent: i32,
                requester: i32,
            ) -> Result<(AttachmentEntry, String), crate::app::inference::contracts::InferenceError>;
        }
    }

    pub(crate) mod data_lifecycle {
        crate::execution_ports::execution_port! {
            types {}
            constants {
                const EDIT: &'static [&'static str];
                const READ: &'static [&'static str];
            }
            sync {}
            async {}
        }
    }

    pub(crate) mod file_browser {
        crate::execution_ports::execution_port! {
            types {
                type Attachment;
                type Doc;
                type Viewer;
                type Page<'a>;
            }
            constants {}
            sync {}
            async {
                async fn lock_file(
                    db: &mut sqlx::PgConnection,
                    document: uuid::Uuid,
                    file: uuid::Uuid,
                    attachment: bool,
                ) -> Result<Option<(i64, String)>, sqlx::Error>;
            }
        }
    }

    pub(crate) mod file_change {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {
                fn schema(op: crate::app::file_share::tools::FileChange) -> serde_json::Value;
                fn edit(
                    source: &str,
                    args: &serde_json::Value,
                    text: &str,
                ) -> Result<String, crate::app::inference::contracts::InferenceError>;
            }
            async {}
        }
    }

    pub(crate) mod mcp_reads {
        crate::execution_ports::execution_port! {
            types {
                type Permit;
            }
            constants {}
            sync {}
            async {}
        }
    }

    pub(crate) mod work_files {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn read(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    requester: i32,
                    agent: i32,
                    work: Option<uuid::Uuid>,
                    name: &str,
                    args: serde_json::Value,
                    record_access: bool,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
            }
        }

        pub(crate) mod data {
            crate::execution_ports::execution_port! {
                types {}
                constants {}
                sync {}
                async {
                    async fn validate_creation(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        args: serde_json::Value,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                    async fn create(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        work: uuid::Uuid,
                        operation: uuid::Uuid,
                        args: serde_json::Value,
                    ) -> Result<(serde_json::Value, String), crate::app::inference::contracts::InferenceError>;
                    async fn create_deep(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        submission: uuid::Uuid,
                        operation: uuid::Uuid,
                        args: serde_json::Value,
                    ) -> Result<(serde_json::Value, String), crate::app::inference::contracts::InferenceError>;
                    async fn verify(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        work: uuid::Uuid,
                        operation: uuid::Uuid,
                        uri: &str,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                    async fn verify_deep(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        submission: uuid::Uuid,
                        operation: uuid::Uuid,
                        uri: &str,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                }
            }
        }
    }
}

pub(crate) mod goal {
    pub(crate) mod resources {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn browse(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    scope: Option<&[i32]>,
                    cycle: bool,
                    id: Option<&str>,
                    query: &str,
                    offset: usize,
                    limit: usize,
                ) -> std::result::Result<Vec<serde_json::Value>, sqlx::Error>;
                async fn recent_cycles(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    goal: uuid::Uuid,
                    offset: i64,
                    limit: i64,
                ) -> Result<Vec<serde_json::Value>, crate::app::inference::contracts::InferenceError>;
                async fn matching(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    cycles: bool,
                    goal: Option<uuid::Uuid>,
                    query: &str,
                    offset: i64,
                    limit: i64,
                ) -> Result<Vec<serde_json::Value>, crate::app::inference::contracts::InferenceError>;
                async fn authorize_parent(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    id: uuid::Uuid,
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                async fn fetch(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    kind: &str,
                    id: uuid::Uuid,
                    turn: Option<uuid::Uuid>,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                async fn list(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    goal: Option<uuid::Uuid>,
                    offset: i64,
                    limit: i64,
                ) -> Result<Vec<serde_json::Value>, crate::app::inference::contracts::InferenceError>;
                async fn authorize_observation(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    goals: &[uuid::Uuid],
                    cycles: &[uuid::Uuid],
                    directory: bool,
                    parent: Option<uuid::Uuid>,
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            }
        }
    }
}

pub(crate) mod mail {
    pub(crate) mod browser {
        crate::execution_ports::execution_port! {
            types {
                type Account;
                type Folder;
            }
            constants {}
            sync {
                fn label(name: &str) -> String;
            }
            async {}
        }
    }

    pub(crate) mod indexed {
        crate::execution_ports::execution_port! {
            types {
                type Probe;
            }
            constants {}
            sync {}
            async {
                async fn prepare_many(
                    db: &mut sqlx::PgConnection,
                    agent: i32,
                    entries: &[(i32, &str)],
                    key: &crate::core::crypto::Encryption,
                ) -> Result<std::collections::BTreeMap<(i32, String), Probe>, sqlx::Error>;
                async fn prepare_with_content(
                    db: &mut sqlx::PgConnection,
                    agent: i32,
                    connection: i32,
                    uri: &str,
                    key: &crate::core::crypto::Encryption,
                    lock: bool,
                ) -> Result<Option<(Probe, serde_json::Value)>, sqlx::Error>;
            }
        }
    }
}

pub(crate) mod memory {
    crate::execution_ports::execution_port! {
        types {
            type ContactForgetError;
        }
        constants {}
        sync {}
        async {
            async fn browse_files(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                agent: i32,
                id: Option<&str>,
                query: &str,
                offset: usize,
                limit: usize,
            ) -> Result<Vec<serde_json::Value>, sqlx::Error>;
            async fn console_file_bytes(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                agent: i32,
                id: uuid::Uuid,
                hash: &str,
            ) -> Result<Vec<u8>, crate::core::http::ApiError>;
            async fn retire_managed_file(
                db: &mut sqlx::PgConnection,
                file: uuid::Uuid,
                user: i32,
            ) -> Result<(), ContactForgetError>;
        }
    }

    pub(crate) mod catalogue_projection {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn describe(
                    db: &mut sqlx::PgConnection,
                    entry_id: uuid::Uuid,
                    item: uuid::Uuid,
                    agent: i32,
                    revision: i32,
                    shared_hash: Option<&str>,
                    text: &str,
                ) -> Result<bool, sqlx::Error>;
                async fn link_paths(
                    db: &mut sqlx::PgConnection,
                    connection: i32,
                    stamp: &str,
                    runtime: &str,
                    parent_keys: &[String],
                    child_keys: &[String],
                ) -> Result<(), sqlx::Error>;
                async fn detach(db: &mut sqlx::PgConnection, id: uuid::Uuid) -> Result<(), sqlx::Error>;
                async fn project(
                    db: &mut sqlx::PgConnection,
                    entry: uuid::Uuid,
                    title: &str,
                ) -> Result<(), sqlx::Error>;
                async fn move_entry(
                    db: &mut sqlx::PgConnection,
                    id: uuid::Uuid,
                    uri: &str,
                ) -> Result<(), sqlx::Error>;
            }
        }
    }

    pub(crate) mod media_analysis {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn read(
                    db: &mut sqlx::PgConnection,
                    agent: i32,
                    key: &str,
                    operation: &str,
                    sources: &serde_json::Value,
                ) -> Result<Option<String>, sqlx::Error>;
                async fn publish(
                    db: &mut sqlx::PgConnection,
                    agent: i32,
                    key: &str,
                    title: &str,
                    text: &str,
                    metadata: serde_json::Value,
                ) -> Result<(), crate::app::file_share::providers::memory::topic_projection::ProjectionError>;
            }
        }
    }

    pub(crate) mod topic_projection {
        crate::execution_ports::execution_port! {
            types {
                type ProjectionError;
            }
            constants {}
            sync {}
            async {}
        }
    }
}

pub(crate) mod messenger {
    crate::execution_ports::execution_port! {
        types {
            type VerifiedArchive;
            type ArchivedAttachment;
        }
        constants {}
        sync {
            fn agent_chat_account_sql() -> &'static str;
            fn agent_chat_attachment_sql() -> &'static str;
            fn catalogue_attachment_sql() -> String;
            fn with_archive_accounts(statement: &str, parameter: &str) -> String;
        }
        async {
            async fn archived_accounts(
                db: &mut sqlx::PgConnection,
                agent: i32,
                encryption: Option<&crate::core::crypto::Encryption>,
                verified: &[VerifiedArchive],
            ) -> Result<Vec<i32>, sqlx::Error>;
            async fn check_archive(
                db: &mut sqlx::PgConnection,
                agent: i32,
                connection: i32,
                uri: &str,
                key: Option<&crate::core::crypto::Encryption>,
                verified: &[VerifiedArchive],
            ) -> Result<bool, sqlx::Error>;
            async fn download_archive(
                state: &crate::core::http::AppState,
                agent: i32,
                connection: i32,
                uri: &str,
                max_bytes: u64,
            ) -> Result<Option<tokio::fs::File>, sqlx::Error>;
            async fn verify_archive(
                state: &crate::core::http::AppState,
                agent_id: i32,
                connection_id: i32,
                service_id: i32,
                protocol: &str,
            ) -> Option<VerifiedArchive>;
            async fn resolve_archive(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                agent: i32,
                connection: Option<i32>,
                uri: &str,
            ) -> Result<Option<ArchivedAttachment>, sqlx::Error>;
        }
    }

    pub(crate) mod file_browser {
        crate::execution_ports::execution_port! {
            types {
                type Room;
                type Attachment;
            }
            constants {}
            sync {}
            async {
                async fn attachment(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    room: &Room,
                    uri: &str,
                ) -> Result<Option<Attachment>, sqlx::Error>;
                async fn metadata(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    connection: i32,
                    uri: &str,
                ) -> Result<Option<Attachment>, sqlx::Error>;
                async fn recent(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    room: &Room,
                    offset: usize,
                    limit: Option<usize>,
                ) -> Result<Vec<Attachment>, sqlx::Error>;
                async fn room(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    locator: &str,
                ) -> Result<Option<Room>, sqlx::Error>;
            }
        }
    }

    pub(crate) mod native_input {
        crate::execution_ports::execution_port! {
            types {
                type Target;
            }
            constants {}
            sync {}
            async {}
        }
    }

    pub(crate) mod native_resources {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn lock_chat_target(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    room_id: uuid::Uuid,
                    agent_id: i32,
                    requester: i32,
                    selected_role: i32,
                ) -> Result<Option<crate::app::file_share::providers::messenger::native_input::Target>, crate::app::inference::contracts::InferenceError>;
                async fn published_attachment(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    requester: i32,
                    uri: &str,
                ) -> Result<Option<(uuid::Uuid, String, String)>, crate::app::inference::contracts::InferenceError>;
                async fn resolve_chat_files(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    room_id: uuid::Uuid,
                    agent_id: i32,
                    requester: i32,
                    selected_role: i32,
                    uris: &[String],
                ) -> Result<Vec<Option<(uuid::Uuid, bool)>>, crate::app::inference::contracts::InferenceError>;
                async fn resolve_chat_image(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    room_id: uuid::Uuid,
                    agent_id: i32,
                    requester: i32,
                    selected_role: i32,
                    uri: &str,
                ) -> Result<Option<uuid::Uuid>, crate::app::inference::contracts::InferenceError>;
            }
        }
    }
}

pub(crate) mod project {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {}
        async {
            async fn browse_tasks(
                db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                actor: &crate::core::user::Actor,
                id: Option<i32>,
                query: &str,
                offset: usize,
                limit: usize,
            ) -> Result<Vec<serde_json::Value>, crate::core::http::ApiError>;
        }
    }

    pub(crate) mod resources {
        crate::execution_ports::execution_port! {
            types {
                type Observation;
            }
            constants {}
            sync {
                fn task_label(row: &serde_json::Value) -> String;
            }
            async {
                async fn agent_projects(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    id: Option<i32>,
                    query: &str,
                    offset: i64,
                    limit: i64,
                ) -> Result<Vec<serde_json::Value>, crate::app::inference::contracts::InferenceError>;
                async fn fetch(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    id: i32,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                async fn matching(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    query: &str,
                    offset: i64,
                    limit: i64,
                ) -> Result<Vec<serde_json::Value>, crate::app::inference::contracts::InferenceError>;
                async fn browse_projects(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    actor: &crate::core::user::Actor,
                    id: Option<i32>,
                    query: &str,
                    offset: usize,
                    limit: usize,
                ) -> Result<Vec<serde_json::Value>, crate::core::http::ApiError>;
            }
        }
    }
}

pub(crate) mod services {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {
            fn file_indexing_modes(
                code: &str,
                file_config: &serde_json::Value,
                has_mail: bool,
            ) -> Result<Vec<&'static str>, &'static str>;
            fn process_administration_sql() -> &'static str;
        }
        async {}
    }

    pub(crate) mod native_capabilities {
        crate::execution_ports::execution_port! {
            types {
                type DocumentationAccounts;
                type DocumentationFileNavigation;
                type DocumentRead;
                #[cfg(test)] type ServiceChange;
            }
            constants {}
            sync {}
            async {
                async fn file_delivery_access(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                ) -> Result<(i32, i32), crate::app::inference::contracts::InferenceError>;
                async fn documentation_accounts(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    name: &str,
                ) -> Result<DocumentationAccounts, crate::app::inference::contracts::InferenceError>;
                async fn documentation_file_read_access(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent_id: i32,
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                async fn documentation_file_navigation_access(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent_id: i32,
                    tool: DocumentationFileNavigation,
                ) -> Result<bool, crate::app::inference::contracts::InferenceError>;
                async fn has_management_scope(
                    db: &mut sqlx::PgConnection,
                    agent: i32,
                    service: &str,
                ) -> Result<bool, sqlx::Error>;
                async fn lock_local_scope(
                    db: &mut sqlx::PgConnection,
                    agent: i32,
                    service: &str,
                ) -> Result<Option<String>, sqlx::Error>;
                async fn require_enabled(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    service: i32,
                    connection: i32,
                    tool: &crate::app::tools::Tool,
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                async fn resource_owners(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    service: &str,
                ) -> Result<Option<Vec<i32>>, crate::app::inference::contracts::InferenceError>;
                async fn skill_access(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent_id: i32,
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                async fn tool_policies(
                    db: &mut sqlx::PgConnection,
                    service: i32,
                    connection: Option<i32>,
                    tools: &[&crate::app::tools::Tool],
                ) -> Result<Vec<crate::app::tools::Resolution<'static>>, crate::app::inference::contracts::InferenceError>;
            }
        }
    }

    #[cfg(test)]
    pub(crate) mod service_change {
        crate::execution_ports::execution_port! {
            types {
                type Request;
                type Grant;
            }
            constants {}
            sync {}
            async {
                async fn grant(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    caller: i32,
                    op: crate::app::file_share::providers::services::native_capabilities::ServiceChange,
                ) -> Result<Grant, crate::app::inference::contracts::InferenceError>;
            }
        }
    }

    #[cfg(test)]
    pub(crate) mod team_directory {
        pub(crate) mod approval {
            crate::execution_ports::execution_port! {
                types {
                    type DeepContext;
                    type ApprovalStatus;
                    type DirectoryApprovalInput;
                    type DirectoryApprovalProposal;
                    type ApprovalRequest;
                }
                constants {}
                sync {}
                async {
                    async fn reserve(
                        db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        encryption: &crate::core::crypto::Encryption,
                        proposal: &DirectoryApprovalProposal,
                    ) -> Result<ApprovalRequest, crate::app::inference::contracts::InferenceError>;
                }
            }

            pub(crate) mod dispatch {
                crate::execution_ports::execution_port! {
                    types {
                        type Job;
                    }
                    constants {}
                    sync {}
                    async {
                        async fn start(
                            db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                            key: &crate::core::crypto::Encryption,
                            proposal: crate::app::file_share::providers::services::team_directory::approval::DirectoryApprovalProposal,
                            id: uuid::Uuid,
                        ) -> Result<Job, crate::app::inference::contracts::InferenceError>;
                    }
                }
            }
        }
    }
}

pub(crate) mod skill {
    pub(crate) mod files {
        crate::execution_ports::execution_port! {
            types {
                type Catalogue;
                type Package;
            }
            constants {}
            sync {
                fn valid_code(code: &str) -> bool;
            }
            async {
                async fn catalogue(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    direct_owner: Option<i32>,
                    package: Option<&str>,
                ) -> Result<Catalogue, crate::core::http::ApiError>;
            }
        }
    }
}

pub(crate) mod topic {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {}
        async {
            async fn browse_files(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                agent: i32,
                id: Option<&str>,
                query: &str,
                offset: usize,
                limit: usize,
            ) -> Result<Vec<serde_json::Value>, sqlx::Error>;
        }
    }

    pub(crate) mod resources {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn fetch(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    id: uuid::Uuid,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                async fn matching(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    query: &str,
                    offset: i64,
                    limit: i64,
                ) -> Result<Vec<serde_json::Value>, crate::app::inference::contracts::InferenceError>;
                async fn authorize_observation(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    ids: &[uuid::Uuid],
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            }
        }
    }
}

pub(crate) mod voice {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {}
        async {
            async fn inspect_turn(
                db: &mut sqlx::PgConnection,
                owner: Option<i32>,
                members: Option<&[i32]>,
                id: uuid::Uuid,
            ) -> Result<String, crate::app::inference::contracts::InferenceError>;
        }
    }
}

pub(crate) mod work {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {}
        async {
            async fn browse_files(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                agent: i32,
                id: Option<&str>,
                query: &str,
                offset: usize,
                limit: usize,
            ) -> Result<Vec<serde_json::Value>, sqlx::Error>;
        }
    }
}

#[cfg(test)]
pub(crate) mod fixture {
    pub(crate) struct Library;

    pub(crate) trait SkillFixture {
        async fn with_fixture<F: Future>(root: std::path::PathBuf, future: F) -> F::Output;
    }
}
