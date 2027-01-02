//! Revalidate the sources for a legacy File Share analysis, without replaying it.

use super::media_console::console_media_binding_sql;
use crate::app::{agent, file_share::providers::document, file_share::providers::messenger};

/// Evaluate the page candidate `p` under the selected Agent ($1). Its legacy
/// dependency map must be nonempty and every source must be readable and
/// current. Console and WebDAV (4), Documentation (5) and Contacts (6) require additional
/// checks on the page. On the final pass
/// ($6 set), use the observed checksums ($8) only under the same live binding.
pub(crate) fn media_analysis_admission_sql(memory_source: &str, dependencies: &str) -> String {
    include_str!("media_admission.sql")
        .replace("/* Memory media dependencies */",dependencies)
        .replace("/* Agent avatar source */", agent::avatar::media_source_sql())
        .replace("/* Memory source decision */", memory_source)
        .replace("/* catalogue dependency */", &super::catalogue_binding::catalogue_dependency_sql())
        .replace("/* Process attachment */", &super::process_directory::agent_attachment_sql())
        .replace("/* Console account binding */", console_media_binding_sql())
        .replace("/* Mail account binding */",include_str!("mail_binding.sql"))
        .replace("/* connected account binding */",include_str!(concat!(env!("OUT_DIR"), "/connected_binding.sql")))
        .replace("/* Document source decision */", document::agent_media_source_sql())
        .replace("/* Chat attachment decision */", messenger::agent_chat_attachment_sql())
}

/// Verify every Documentation dependency against the same immutable corpus.
/// Collections never carry a readable page checksum.
pub(crate) fn documentation_sources_match(
    corpus: &crate::app::documentation::Corpus,
    sources: &serde_json::Value,
) -> bool {
    let Some(sources) = sources.as_object() else {
        return false;
    };
    let mut found = false;
    for (uri, digest) in sources {
        if !uri.starts_with(super::documentation_uri::DOCUMENTATION_ROOT) {
            continue;
        }
        found = true;
        let Ok(Some(location)) = super::documentation_uri::parse(uri) else {
            return false;
        };
        if location.collection || !crate::app::documentation::page_info(corpus, &location.path)
            .is_ok_and(|page| page.capabilities.contains(&"read") && digest == page.checksum)
        {
            return false;
        }
    }
    found
}
