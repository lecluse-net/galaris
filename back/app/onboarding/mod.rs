use crate::modules::Module;

#[cfg(not(any(test, galaris_coverage)))]
use galaris_app_onboarding::{Queries, router};
#[cfg(any(test, galaris_coverage))]
use galaris_app_onboarding::status;
#[cfg(any(test, galaris_coverage))]
mod overview;
#[cfg(any(test, galaris_coverage))]
use overview::Queries;
#[cfg(any(test, galaris_coverage))]
mod router;

pub(crate) const MODULE: Module = Module::new("app.onboarding");

pub(crate) fn routes() -> axum::Router<crate::core::http::AppState> {
    use crate::app::{llm, messenger};
    router::routes(Queries {
        chat: |db| Box::pin(llm::setup_status::has_configured_chat_model(db)),
        messaging: |db, owner| Box::pin(messenger::setup_status::has_configured_messaging(db, owner)),
    })
}
