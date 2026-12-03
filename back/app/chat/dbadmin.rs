//! Native Chat schema migrations.

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};

const PARAMETER: &str = "MESSENGER_ENABLED_CHANNELS";
const INTERNAL_CHAT: &str = "internal";

struct EnableNativeChannel;

impl NativeAction for EnableNativeChannel {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.chat.enable_native_channel_by_default",
            phase: "after_dataset",
            checksum: "enable-internal-when-native-chat-is-introduced",
            required: true,
            compatible_checksums: &[],
            requires_schema: &["params.name", "params.value"],
            when_any: &[Trigger::TableAdded("chat_emoji_usages")],
        }
    }

    async fn satisfied(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        database: &Settings,
    ) -> Result<bool, String> {
        Ok(read_channels(tx, database)
            .await?
            .is_some_and(|channels| channels.iter().any(|channel| channel == INTERNAL_CHAT)))
    }

    async fn apply(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        database: &Settings,
        _previously_completed: bool,
    ) -> Result<(), String> {
        let mut channels = read_channels(tx, database)
            .await?
            .ok_or_else(|| format!("DbAdmin could not resolve {PARAMETER}"))?;
        if !channels.iter().any(|channel| channel == INTERNAL_CHAT) {
            channels.insert(0, INTERNAL_CHAT.to_owned());
            let value = serde_json::to_string(&channels)
                .map_err(|_| format!("could not encode {PARAMETER}"))?;
            query("UPDATE public.params SET value = $2 WHERE name = $1")
                .bind(PARAMETER)
                .bind(value)
                .execute(&mut **tx)
                .await
                .map_err(|error| sql_diagnostic(database, "enable native Chat channel", &error))?;
        }
        Ok(())
    }
}

async fn read_channels(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
) -> Result<Option<Vec<String>>, String> {
    // Keep administrator writes from racing the initial check and the update.
    let value: Option<Option<String>> =
        query_scalar("SELECT value FROM public.params WHERE name = $1 FOR UPDATE")
            .bind(PARAMETER)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|error| sql_diagnostic(database, "read Chat channel setting", &error))?;
    let Some(value) = value else {
        return Ok(None);
    };
    let value = value.ok_or_else(|| format!("{PARAMETER} has no value"))?;
    let decoded = serde_json::from_str::<serde_json::Value>(&value)
        .map_err(|_| format!("{PARAMETER} is not valid JSON"))?;
    serde_json::from_value(decoded)
        .map(Some)
        .map_err(|_| format!("{PARAMETER} must be a JSON string array"))
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.chat", EnableNativeChannel)?;
    catalogue.register("app.chat", crate::legacy_grants::MigrateLegacyGrants)?;
    catalogue.register("app.chat", crate::unread_baseline::BaselineUnread)
}
