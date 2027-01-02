/// Serialize fixtures that redirect the shared database to a local provider.
pub(crate) static EXTERNAL_SETTINGS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
