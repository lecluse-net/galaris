//! Revalidate the sources for a legacy File Share analysis, without replaying it.

use super::media_console::console_media_binding_sql;
use crate::app::{document, messenger};

/// Evaluate the page candidate `p` under the selected Agent ($1). Its legacy
/// dependency map must be nonempty and every source must be readable and
/// current. Only Console dependencies can trigger I/O here. On the final pass
/// ($6 set), use the observed checksums ($8) only under the same live binding.
pub(crate) fn media_analysis_admission_sql() -> String {
    include_str!("media_admission.sql")
        .replace("/* Console account binding */", console_media_binding_sql())
        .replace("/* Document source decision */", document::agent_media_source_sql())
        .replace("/* Chat attachment decision */", messenger::agent_chat_attachment_sql())
}
