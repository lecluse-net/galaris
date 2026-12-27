//! Optional fields of the common document PATCH. The format-specific writer
//! owns the single version bump, revision and notification in this transaction.

use super::*;

// These fields convey storage identities, permissions, provenance or workflow
// state. Only the corresponding server operation can change them.
const MANAGED: &[&str] = &[
    "creation_command",
    "process_code",
    "topic_assignment",
    "goal_id",
    "goal_document_kind",
    "document_attachments",
    "retained_document_attachments",
    "content_images",
    "dataset_attachments",
    "resource_attachments",
    "process_attachments",
    "document_path",
    "memory_role",
    "source_evidence",
    "evidence_validator",
    "document_source_revision",
    "document_summary_hash",
    "conversation_room_id",
    "catalogue_ref",
    "catalogue_editable",
    "catalogue_manual_content",
    "catalogue_manual_title",
];

impl Edit {
    pub(super) async fn write_properties(
        &mut self,
        tx: &mut Transaction<'_, Postgres>,
        editor: &Editor,
        id: Uuid,
    ) -> Result<bool, ApiError> {
        if self.filename.is_none()
            && self.metadata.is_none()
            && self.valid_from.is_none()
            && self.valid_until.is_none()
            && self.temporal.is_none()
            && self.visibility.is_none()
            && self.read_only.is_none()
        {
            return Ok(false);
        }
        crate::app::document::managed_write::lock_head(tx, id)
            .await?
            .ok_or_else(unavailable)?;
        let (can_write, owns, shared, visibility, metadata): (bool, bool, bool, String, Value) =
            sqlx::query_as(concat!(
                include_str!("../../access.sql"),
                "SELECT a.can_write, coalesce(
                       CASE WHEN $3::integer IS NULL THEN a.owner_user_id=$2 ELSE a.owner_agent_id=$3 END, false),
                       a.global_access>0 OR a.group_access>0 OR EXISTS
                            (SELECT FROM public.share_grants g WHERE g.share_id=a.share_id),
                       d.visibility,d.metadata
                 FROM access a JOIN public.documents d ON d.id=a.id"
            )).bind(id).bind(editor.user).bind(editor.selected).bind(false).bind(editor.global)
              .bind(false).fetch_one(&mut **tx).await?;
        if !can_write {
            return Err(forbidden("Document write access denied."));
        }
        if self.read_only == Some(true) {
            return Err(conflict("A working document must remain editable."));
        }
        if let Some(requested) = &self.visibility {
            if requested != &visibility && !owns {
                return Err(forbidden("Only the document owner can manage sharing."));
            }
            if !matches!(requested.as_str(), "private" | "shared")
                || requested == "private" && shared && requested != &visibility
            {
                return Err(conflict("Manage document grants through the sharing form."));
            }
        }
        if let Some(Some(name)) = &self.filename
            && (name.chars().count() > 500 || name.contains('\0') || !safe_text(name))
        {
            return Err(invalid("Invalid document filename."));
        }
        if self
            .temporal
            .as_ref()
            .and_then(Option::as_ref)
            .is_some_and(|time| !time.valid())
        {
            return Err(invalid("Invalid document date or time."));
        }
        if let Some(fields) = &self.metadata {
            for &key in MANAGED {
                if fields
                    .get(key)
                    .is_some_and(|value| Some(value) != metadata.get(key))
                {
                    return Err(forbidden(
                        "Document workflow and attachment metadata are server-owned.",
                    ));
                }
            }
        }
        let fields = self.metadata.take().map(Value::Object);
        let temporal = self.temporal.take().map(|time| time.map(|v| json!(v)));
        let written = sqlx::query(
            "UPDATE public.documents SET
               filename=CASE WHEN $2 THEN $3 ELSE filename END,
               metadata=coalesce(metadata || $4::jsonb,metadata),
               valid_from=CASE WHEN $5 THEN $6 ELSE valid_from END,
               valid_until=CASE WHEN $7 THEN $8 ELSE valid_until END,
               temporal=CASE WHEN $9 THEN $10 ELSE temporal END,
               visibility=coalesce($11,visibility)
             WHERE id=$1 AND (
                 ($2 AND filename IS DISTINCT FROM $3)
                 OR ($4::jsonb IS NOT NULL AND metadata IS DISTINCT FROM (metadata || $4))
                 OR ($5 AND valid_from IS DISTINCT FROM $6)
                 OR ($7 AND valid_until IS DISTINCT FROM $8)
                 OR ($9 AND temporal IS DISTINCT FROM $10)
                 OR ($11::text IS NOT NULL AND visibility IS DISTINCT FROM $11)
             )",
        )
        .bind(id)
        .bind(self.filename.is_some())
        .bind(self.filename.take().flatten())
        .bind(fields)
        .bind(self.valid_from.is_some())
        .bind(self.valid_from.flatten())
        .bind(self.valid_until.is_some())
        .bind(self.valid_until.flatten())
        .bind(temporal.is_some())
        .bind(temporal.flatten())
        .bind(&self.visibility)
        .execute(&mut **tx)
        .await?;
        // A PATCH carries only the keys it changes. Check the version only
        // for an actual write, before the enclosing transaction can publish it.
        let changed = written.rows_affected() != 0;
        if changed && self.expected_lock_version.is_none() {
            return Err(conflict(
                "Reload the document and supply expected_lock_version to change its metadata.",
            ));
        }
        Ok(changed)
    }
}
