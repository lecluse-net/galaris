//! Native HTTP transport and the public liveness and readiness API.

mod application_route;
mod avatar_stream;
mod authorize_administration_read;
mod authorize_assignment_default;
mod authorize_assignment_reads;
mod authorize_assignment_write;
mod authorize_role_write;
mod authorize_privilege_write;
mod browser_policy;
mod host_policy;
mod authorize_switch_role;
mod browser_login;
mod browser_sessions;
mod invitation;
mod protected_routes;
mod readiness;
mod registration;
mod signup;
mod standalone;
mod user_avatar;
mod user_admin_account;
mod user_admin_creation;
mod user_account_removal;
mod user_directory;
mod user_help;
mod user_mfa;
mod user_profile;
mod user_profile_write;
mod user_tokens;

pub use readiness::{Check, Readiness, router};
pub use invitation::router as invitation_router;
pub use signup::{RegistrationObserver, router as signup_router};
pub use application_route::{ApplicationReads, AuthorizedRead, ReadFuture, query_fields, reject_method, secure_routes};
pub use protected_routes::deployment_encryption;
pub use authorize_assignment_write::router as assignment_write_router;
pub use authorize_role_write::{RoleAccessObserver, router as role_write_router};
pub use user_profile_write::router as user_profile_write_router;
pub use user_admin_account::router as user_admin_account_router;
pub use user_admin_creation::router as user_admin_creation_router;
pub use galaris_socket::{ChatCallEvents, ChatCallNotice, ChatCallStatus, ChatEventProjections, DocumentEventProjection, GoalEventProjection, TaskEventProjections};
pub use standalone::{
    ApplicationRoutes, ApplicationWorker, healthcheck, serve_standalone, serve_standalone_with, serve_standalone_with_pools,
    serve_standalone_with_worker,
};
