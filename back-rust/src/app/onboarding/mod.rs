use crate::modules::Module;

mod overview;
mod router;

pub(crate) const MODULE: Module = Module::new("app.onboarding");

pub(crate) fn routes() -> axum::Router<crate::core::http::AppState> {
    router::routes()
}
