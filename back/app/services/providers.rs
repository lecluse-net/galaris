//! Operations used by service administration, tool discovery and approval.
//! The server binds each contract to the domain that owns the operation.
pub(crate) mod calendar {
    #[cfg(test)]
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {
            #[cfg(test)]
            fn routes() -> axum::Router<crate::core::http::AppState>;
        }
        async {
            async fn serve_dispatch(
                pool: sqlx::PgPool,
                key: std::sync::Arc<crate::core::crypto::Encryption>,
                shutdown: tokio_util::sync::CancellationToken,
            ) -> ();
        }
    }

    pub(crate) mod connection {
        crate::execution_ports::execution_port! {
            types {
                #[cfg(test)]
                type CalendarConnection;
                #[cfg(test)]
                type CalendarConnectionError;
                #[cfg(test)]
                type CalendarConnectionOption;
                #[cfg(test)]
                type ManagementScope;
            }
            constants {}
            sync {}
            async {
                #[cfg(test)]
                async fn resolve(
                    db: &mut sqlx::PgConnection,
                    agent_id: i32,
                    requested: Option<i32>,
                    service_code: Option<&str>,
                    native_only: bool,
                ) -> Result<CalendarConnection, CalendarConnectionError>;
                #[cfg(test)]
                async fn options(
                    db: &mut sqlx::PgConnection,
                    managed_agents: Option<&[i32]>,
                ) -> Result<Vec<CalendarConnectionOption>, sqlx::Error>;
                async fn calendar_settings(
                    db: &mut sqlx::PgConnection,
                    id: i32,
                    agent: Option<i32>,
                    user: Option<i32>,
                    key: &crate::core::crypto::Encryption,
                ) -> Option<crate::app::connection::catalogue::CalendarSettings>;
            }
        }
    }

    pub(crate) mod mcp {
        pub(crate) mod change {
            crate::execution_ports::execution_port! {
                types {}
                constants {}
                sync {
                    fn schema(
                        change: crate::app::services::providers::calendar::tools::Change,
                    ) -> serde_json::Value;
                    fn receipt_scope(
                        snapshot: &mut serde_json::Value,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                }
                async {
                    async fn snapshot(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        connection: i32,
                        op: crate::app::services::providers::calendar::tools::Change,
                        args: &serde_json::Value,
                        operation: uuid::Uuid,
                    ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                    async fn apply(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        key: &crate::core::crypto::Encryption,
                        connection: i32,
                        op: crate::app::services::providers::calendar::tools::Change,
                        args: serde_json::Value,
                        operation: uuid::Uuid,
                    ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                }
            }
        }
    }

    pub(crate) mod tools {
        crate::execution_ports::execution_port! {
            types {
                type Change;
                type Operation;
            }
            constants {
                const CALENDAR: &'static [crate::app::tools::Tool];
            }
            sync {}
            async {}
        }
    }
}

#[cfg(test)]
pub(crate) mod conversation {
    pub(crate) mod approval_wait {
        crate::execution_ports::execution_port! {
            types {
                type TeamListCall;
                type ResumeEvidence;
            }
            constants {}
            sync {}
            async {
                async fn reserve_and_park(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    encryption: &crate::core::crypto::Encryption,
                    claim: &crate::app::services::providers::conversation::inference::DeepClaim,
                    call: TeamListCall,
                ) -> Result<uuid::Uuid, crate::app::inference::contracts::InferenceError>;
                async fn reserve_scoped_and_park_with_tape(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    encryption: &crate::core::crypto::Encryption,
                    claim: &crate::app::services::providers::conversation::inference::DeepClaim,
                    scope: crate::app::services::team_directory::PolicyScope,
                    call: TeamListCall,
                    tape: crate::app::services::execution_port::claude::PendingToolSession,
                ) -> Result<uuid::Uuid, crate::app::inference::contracts::InferenceError>;
                async fn prepare_resume(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    encryption: &crate::core::crypto::Encryption,
                    room_id: uuid::Uuid,
                    submission_id: uuid::Uuid,
                    request_id: uuid::Uuid,
                ) -> Result<Option<ResumeEvidence>, crate::app::inference::contracts::InferenceError>;
            }
        }
    }

    pub(crate) mod inference {
        crate::execution_ports::execution_port! {
            types {
                type DeepClaim;
                type DeepDriver;
            }
            constants {}
            sync {}
            async {}
        }
    }
}

pub(crate) mod document {
    pub(crate) mod file_change {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {
                fn schema(
                    op: crate::app::services::providers::file_share::tools::FileChange,
                ) -> serde_json::Value;
                fn receipt_scope(
                    snapshot: &mut serde_json::Value,
                    op: crate::app::services::providers::file_share::tools::FileChange,
                    args: &serde_json::Value,
                    content: &str,
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            }
            async {
                async fn snapshot(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    user: i32,
                    work: Option<uuid::Uuid>,
                    op: crate::app::services::providers::file_share::tools::FileChange,
                    args: &serde_json::Value,
                    operation: uuid::Uuid,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                async fn apply(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    user: i32,
                    work: Option<uuid::Uuid>,
                    op: crate::app::services::providers::file_share::tools::FileChange,
                    args: &serde_json::Value,
                    operation: uuid::Uuid,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                async fn artifact(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    work: uuid::Uuid,
                    uri: &str,
                ) -> Result<Option<(String, i32)>, crate::app::inference::contracts::InferenceError>;
            }
        }
    }

    pub(crate) mod mcp_share {
        crate::execution_ports::execution_port! {
            types {
                type Change;
            }
            constants {}
            sync {
                fn schema() -> serde_json::Value;
            }
            async {}
        }
    }

    pub(crate) mod tools {
        crate::execution_ports::execution_port! {
            types {
                type DocumentRead;
            }
            constants {
                const ANALYSIS_GET: crate::app::tools::Tool;
                const DOCUMENT_SHOW: crate::app::tools::Tool;
            }
            sync {}
            async {}
        }
    }
}

pub(crate) mod file_share {
    crate::execution_ports::execution_port! {
        types {
            type ManagedDownload;
        }
        constants {}
        sync {
            fn bridge_protocols() -> Vec<(&'static str, &'static str)>;
            fn personal_uri(code: &str, id: i32, path: &str, folder: bool) -> String;
        }
        async {
            async fn open_export(
                db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                agent: i32,
                requester: i32,
                uri: &str,
            ) -> Result<ManagedDownload, crate::app::inference::contracts::InferenceError>;
        }
    }

    pub(crate) mod creation {
        crate::execution_ports::execution_port! {
            types {
                type Origin;
            }
            constants {}
            sync {}
            async {
                async fn validate(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    requester: Option<i32>,
                    args: &serde_json::Value,
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                async fn verify(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    requester: Option<i32>,
                    origin: Origin,
                    operation: uuid::Uuid,
                    args: &serde_json::Value,
                    uri: &str,
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            }
        }
    }

    pub(crate) mod tools {
        crate::execution_ports::execution_port! {
            types {
                type Change;
                type FileChange;
            }
            constants {
                const FILE_CREATE: crate::app::tools::Tool;
                const FILE_INFO: crate::app::tools::Tool;
                const FILE_LIST: crate::app::tools::Tool;
                const FILE_READ: crate::app::tools::Tool;
            }
            sync {
                fn connected_change(args: &serde_json::Value) -> bool;
                fn connected_creation(args: &serde_json::Value) -> bool;
                fn change_schema(
                    op: crate::app::services::providers::file_share::tools::FileChange,
                ) -> serde_json::Value;
            }
            async {}
        }
    }
}

pub(crate) mod goal {
    pub(crate) mod access {
        crate::execution_ports::execution_port! {
            types {}
            constants {
                const ASK_REFERRER: crate::app::tools::Tool;
            }
            sync {}
            async {}
        }
    }

    pub(crate) mod mcp {
        crate::execution_ports::execution_port! {
            types {
                type GoalChange;
            }
            constants {}
            sync {
                fn schema(change: GoalChange) -> serde_json::Value;
                fn preview(change: GoalChange, args: &serde_json::Value) -> String;
            }
            async {
                async fn snapshot(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    caller: i32,
                    user: i32,
                    scope: &str,
                    change: GoalChange,
                    args: &serde_json::Value,
                    operation: uuid::Uuid,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                async fn receipt_scope(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    state: &mut serde_json::Value,
                ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                async fn apply(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    change: GoalChange,
                    args: &serde_json::Value,
                    state: &serde_json::Value,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
            }
        }

        pub(crate) mod review {
            crate::execution_ports::execution_port! {
                types {
                    type ReviewOperation;
                }
                constants {}
                sync {}
                async {}
            }
        }
    }
}

pub(crate) mod image {
    pub(crate) mod generation {
        crate::execution_ports::execution_port! {
            types {
                type Dispatch;
                type Prepared;
                type Error;
                type WorkSource;
            }
            constants {}
            sync {}
            async {
                async fn delegated_binding(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    key: &crate::core::crypto::Encryption,
                    agent: i32,
                ) -> Result<serde_json::Value, Error>;
                async fn prepare_delegated_in(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    key: &crate::core::crypto::Encryption,
                    agent: i32,
                    prompt: String,
                    work: Option<crate::app::services::providers::image::generation::WorkSource>,
                ) -> Result<crate::app::services::providers::image::generation::Prepared, Error>;
            }
        }

        pub(crate) mod delegated {
            crate::execution_ports::execution_port! {
                types {}
                constants {}
                sync {}
                async {
                    async fn snapshot(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        key: &crate::core::crypto::Encryption,
                        args: &serde_json::Value,
                    ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                    async fn prepare(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        key: &crate::core::crypto::Encryption,
                        agent: i32,
                        args: &serde_json::Value,
                        work: Option<crate::app::services::providers::image::generation::WorkSource>,
                    ) -> Result<crate::app::services::providers::image::generation::Prepared, crate::app::inference::contracts::InferenceError>;
                    async fn publish(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        approval: uuid::Uuid,
                        work: Option<uuid::Uuid>,
                        image: crate::app::services::providers::image::native::Source,
                    ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                    async fn after(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        approval: uuid::Uuid,
                        current: serde_json::Value,
                    ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                }
            }
        }
    }

    pub(crate) mod native {
        crate::execution_ports::execution_port! {
            types {
                type Driver;
                type Source;
            }
            constants {}
            sync {}
            async {}
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) mod pdf {
        crate::execution_ports::execution_port! {
            types {
                type Context<'a>;
                type Request<'a>;
                type Error;
                type Receipt;
            }
            constants {}
            sync {}
            async {
                async fn convert_owned_pdf(
                    pool: &sqlx::PgPool,
                    root: &std::path::Path,
                    auth: &crate::app::services::team_directory::approval::dispatch::pdf::Approved<'_>,
                    context: Context<'_>,
                    request: Request<'_>,
                    cancel: &tokio_util::sync::CancellationToken,
                ) -> Result<Receipt, Error>;
            }
        }

        pub(crate) mod approval {
            crate::execution_ports::execution_port! {
                types {}
                constants {}
                sync {
                    fn request(
                        args: &serde_json::Value,
                    ) -> Result<crate::app::services::providers::image::pdf::Request<'_>, crate::app::inference::contracts::InferenceError>;
                }
                async {
                    async fn snapshot(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        args: &serde_json::Value,
                    ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                    async fn verify(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        work_id: Option<uuid::Uuid>,
                        args: &serde_json::Value,
                        content: &str,
                    ) -> Result<(), crate::app::inference::contracts::InferenceError>;
                }
            }
        }
    }

    pub(crate) mod tools {
        crate::execution_ports::execution_port! {
            types {}
            constants {
                const IMAGE_FROM_PDF: &'static str;
                const IMAGE_FROM_PDF_DESCRIPTION: &'static str;
                const IMAGE_GENERATE: &'static str;
                const IMAGE_GENERATE_DESCRIPTION: &'static str;
                const IMAGE_READ: &'static str;
                const IMAGE_READ_DESCRIPTION: &'static str;
            }
            sync {
                fn generate_schema() -> serde_json::Value;
                fn generate_preview(fields: &serde_json::Value) -> String;
                fn from_pdf_schema() -> serde_json::Value;
                fn from_pdf_preview(fields: &serde_json::Value) -> String;
            }
            async {}
        }
    }
}

pub(crate) mod lab {
    pub(crate) mod mcp {
        pub(crate) mod change {
            crate::execution_ports::execution_port! {
                types {}
                constants {}
                sync {
                    fn schema(op: crate::app::services::providers::lab::tools::LabChange) -> serde_json::Value;
                    fn edit_privileges() -> &'static [&'static str];
                }
                async {
                    async fn snapshot(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        user: i32,
                        op: crate::app::services::providers::lab::tools::LabChange,
                        args: &serde_json::Value,
                    ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                    async fn apply(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        work: Option<uuid::Uuid>,
                        op: crate::app::services::providers::lab::tools::LabChange,
                        args: &serde_json::Value,
                        before: &serde_json::Value,
                        encryption: &crate::core::crypto::Encryption,
                    ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                }
            }

            pub(crate) mod generation {
                crate::execution_ports::execution_port! {
                    types {
                        type Job;
                    }
                    constants {}
                    sync {}
                    async {
                        async fn reserve(
                            tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                            agent: i32,
                            user: i32,
                            work: Option<uuid::Uuid>,
                            args: &serde_json::Value,
                            approval: uuid::Uuid,
                        ) -> Result<Job, crate::app::inference::contracts::InferenceError>;
                        async fn publish(
                            tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                            agent: i32,
                            work: Option<uuid::Uuid>,
                            args: &serde_json::Value,
                            approval: uuid::Uuid,
                            cases: serde_json::Value,
                        ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                    }
                }
            }
        }
    }

    pub(crate) mod tools {
        crate::execution_ports::execution_port! {
            types {
                type LabRead;
                type LabChange;
            }
            constants {}
            sync {}
            async {}
        }
    }
}

pub(crate) mod mcp {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {
            #[cfg(test)]
            fn routes(
                app_host: &str,
                documentation: crate::app::documentation::Snapshots,
            ) -> axum::Router<crate::core::http::AppState>;
        }
        async {
            async fn lock_visible_token(
                db: &mut sqlx::PgConnection,
                agent: i32,
                token: i32,
            ) -> Result<Option<String>, sqlx::Error>;
            #[cfg(test)]
            async fn test_response(
                request: reqwest::RequestBuilder,
                status: reqwest::StatusCode,
            ) -> serde_json::Value;
        }
    }

    pub(crate) mod arguments {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {
                fn normalize(
                    schema: &serde_json::Value,
                    arguments: &mut serde_json::Map<String, serde_json::Value>,
                );
            }
            async {}
        }
    }

    pub(crate) mod native {
        crate::execution_ports::execution_port! {
            types {
                type Binding;
                type Context;
            }
            constants {}
            sync {
                fn work_proposal(
                    claim: &crate::app::inference::work_calls::WorkClaim,
                    requester: i32,
                    binding: &Binding,
                    call: &crate::app::services::execution_port::checkpoint::effects::EffectCall,
                ) -> Result<crate::app::services::team_directory::approval::DirectoryApprovalProposal, crate::app::inference::contracts::InferenceError>;
            }
            async {
                async fn create_file(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    requester: Option<i32>,
                    origin: crate::app::services::providers::file_share::creation::Origin,
                    operation: uuid::Uuid,
                    args: serde_json::Value,
                ) -> Result<String, crate::app::inference::contracts::InferenceError>;
            }
        }

        #[cfg(target_os = "linux")]
        pub(crate) mod audio_message {
            crate::execution_ports::execution_port! {
                types {
                    type Grant;
                }
                constants {}
                sync {
                    fn schema() -> serde_json::Value;
                }
                async {
                    async fn scope(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        agent: i32,
                        requester: i32,
                    ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                    async fn approved(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        ctx: &crate::app::services::providers::mcp::native::Context,
                        call: &crate::app::services::execution_port::checkpoint::effects::EffectCall,
                    ) -> Result<Grant, crate::app::inference::contracts::InferenceError>;
                }
            }
        }
    }

    pub(crate) mod system {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn runtime_principal(
                    db: &mut sqlx::PgConnection,
                    headers: &axum::http::HeaderMap,
                ) -> Result<Option<(i32, i32)>, sqlx::Error>;
            }
        }
    }
}

pub(crate) mod messenger {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {
            fn bridge_definition(service: &str) -> Option<serde_json::Value>;
            fn bridge_protocols() -> impl Iterator<Item = (&'static str, &'static str)>;
        }
        async {}
    }

    pub(crate) mod choices {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn sync_authorizations(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    request: Option<uuid::Uuid>,
                ) -> Result<(), sqlx::Error>;
            }
        }
    }

    pub(crate) mod mail {
        pub(crate) mod approval {
            crate::execution_ports::execution_port! {
                types {
                    type Edit;
                    type Proposal;
                }
                constants {}
                sync {}
                async {}
            }
        }
    }

    pub(crate) mod mail_tools {
        crate::execution_ports::execution_port! {
            types {
                type Change;
                type Read;
            }
            constants {}
            sync {}
            async {}
        }
    }

    pub(crate) mod native_input {
        crate::execution_ports::execution_port! {
            types {
                #[cfg(test)]
                type Target;
            }
            constants {}
            sync {}
            async {
                #[cfg(test)]
                async fn lock_post_target(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    room: uuid::Uuid,
                    user: i32,
                ) -> Result<Option<Target>, crate::app::inference::contracts::InferenceError>;
                async fn channel_enabled(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                ) -> Result<bool, sqlx::Error>;
                async fn connection_channel_enabled(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    service_id: i32,
                    connection_id: i32,
                ) -> Result<bool, sqlx::Error>;
                async fn enabled_connections(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    accounts: &[(i32, i32)],
                ) -> Result<Vec<(i32, i32)>, sqlx::Error>;
            }
        }
    }

    pub(crate) mod questions {
        crate::execution_ports::execution_port! {
            types {
                type Prompt<'a>;
                type ApprovalNotice;
            }
            constants {}
            sync {}
            async {
                async fn publish(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    prompt: Prompt<'_>,
                ) -> Result<uuid::Uuid, crate::app::inference::contracts::InferenceError>;
            }
        }
    }

    pub(crate) mod service_deleted {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn withdraw(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    request: uuid::Uuid,
                ) -> Result<(), sqlx::Error>;
            }
        }
    }
}

pub(crate) mod multimedia {
    crate::execution_ports::execution_port! {
        types {
            type ResultView;
            type RunError;
        }
        constants {}
        sync {
            fn principal_configuration(can_disable: bool) -> serde_json::Value;
        }
        async {
            async fn inspect_generation(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                agent: i32,
                id: uuid::Uuid,
            ) -> Result<String, crate::app::inference::contracts::InferenceError>;
            async fn authorize_generation(
                db: &mut sqlx::PgConnection,
                agent: i32,
                id: uuid::Uuid,
            ) -> Result<(), crate::app::inference::contracts::InferenceError>;
            async fn managed_model_in(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                encryption: &crate::core::crypto::Encryption,
                agent: i32,
                manager: i32,
                operation: crate::app::services::providers::multimedia::contracts::Operation,
            ) -> Result<serde_json::Value, RunError>;
            async fn admit_managed_in(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                encryption: &crate::core::crypto::Encryption,
                agent: i32,
                token: i32,
                permit: uuid::Uuid,
                request: crate::app::services::providers::multimedia::contracts::Request,
                invocation_key: Option<String>,
            ) -> Result<ResultView, RunError>;
            async fn replay_managed_in(
                tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                encryption: &crate::core::crypto::Encryption,
                agent: i32,
                token: i32,
                permit: uuid::Uuid,
            ) -> Result<ResultView, RunError>;
        }
    }

    pub(crate) mod contracts {
        crate::execution_ports::execution_port! {
            types {
                type Request;
                type Operation;
            }
            constants {}
            sync {}
            async {}
        }
    }

    pub(crate) mod provider {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {
                fn supported_model(operation: &str, provider: &str, model: &str) -> bool;
            }
            async {}
        }
    }

    pub(crate) mod tools {
        crate::execution_ports::execution_port! {
            types {}
            constants {
                const AUDIO_LISTEN: &'static str;
                const AUDIO_LISTEN_DESCRIPTION: &'static str;
                const AUDIO_TRANSCRIBE: &'static str;
                const AUDIO_TRANSCRIBE_DESCRIPTION: &'static str;
                const MULTIMEDIA_GET_RUN: &'static str;
                const MULTIMEDIA_GET_RUN_DESCRIPTION: &'static str;
                const MUSIC_GENERATE: &'static str;
                const MUSIC_GENERATE_DESCRIPTION: &'static str;
                const SOUND_GENERATE: &'static str;
                const SOUND_GENERATE_DESCRIPTION: &'static str;
                const VIDEO_READ: &'static str;
                const VIDEO_READ_DESCRIPTION: &'static str;
            }
            sync {
                fn schema(
                    operation: crate::app::services::providers::multimedia::contracts::Operation,
                ) -> serde_json::Value;
                fn decode(
                    operation: crate::app::services::providers::multimedia::contracts::Operation,
                    args: &serde_json::Value,
                ) -> Option<(crate::app::services::providers::multimedia::contracts::Request, Option<String>)>;
                fn preview(name: &str, args: &serde_json::Value) -> String;
                fn multimedia_get_run_schema() -> serde_json::Value;
            }
            async {}
        }
    }
}

pub(crate) mod topic {
    pub(crate) mod change {
        crate::execution_ports::execution_port! {
            types {
                type TopicChange;
            }
            constants {}
            sync {
                fn schema(op: crate::app::services::providers::topic::change::TopicChange) -> serde_json::Value;
            }
            async {
                async fn snapshot(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    user: i32,
                    op: crate::app::services::providers::topic::change::TopicChange,
                    args: &serde_json::Value,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                async fn apply(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    agent: i32,
                    user: i32,
                    op: crate::app::services::providers::topic::change::TopicChange,
                    args: &serde_json::Value,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
            }
        }
    }
}

pub(crate) mod skill {
    pub(crate) mod tools {
        crate::execution_ports::execution_port! {
            types {}
            constants {
                const SKILLS_LIST: crate::app::tools::Tool;
                const SKILL_READ: crate::app::tools::Tool;
            }
            sync {}
            async {}
        }
    }

    pub(crate) mod change {
        crate::execution_ports::execution_port! {
            types { type SkillChange; }
            constants {}
            sync {
                fn schema(op: SkillChange) -> serde_json::Value;
                fn preview(op: SkillChange, args: &serde_json::Value) -> String;
            }
            async {
                async fn snapshot(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    caller: i32,
                    manager: i32,
                    level: &str,
                    op: SkillChange,
                    args: &serde_json::Value,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
                async fn apply(
                    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    op: SkillChange,
                    args: &serde_json::Value,
                    state: &serde_json::Value,
                ) -> Result<serde_json::Value, crate::app::inference::contracts::InferenceError>;
            }
        }

        pub(crate) mod files {
            crate::execution_ports::execution_port! {
                types { type Pending; }
                constants {}
                sync {}
                async {
                    async fn stage(
                        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                        caller: i32,
                        op: crate::app::services::providers::skill::change::SkillChange,
                        args: &serde_json::Value,
                        state: &serde_json::Value,
                    ) -> Result<(serde_json::Value, Pending), crate::app::inference::contracts::InferenceError>;
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod code {
    pub(crate) mod checkout {
        crate::execution_ports::execution_port! {
            types {
                type CheckoutScope;
                type CheckoutFence;
                type CheckoutError;
            }
            constants {}
            sync {}
            async {
                async fn admit(
                    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
                    scope: CheckoutScope,
                    encryption: &crate::core::crypto::Encryption,
                ) -> Result<CheckoutFence, CheckoutError>;
            }
        }
    }
}
