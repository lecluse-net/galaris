DO $$
DECLARE
    receipt_count integer;
BEGIN
    SELECT count(*) INTO receipt_count
    FROM documents doc JOIN document_revisions r ON r.document_id=doc.id
    JOIN agents a ON a.id=doc.owner_agent_id
    JOIN share_configs share ON share.id=doc.share_id
    WHERE doc.title='Synthetic pending document' AND a.code='synthetic-document-navigation-editor'
      AND doc.provider_code='native' AND doc.document_format='text' AND doc.revision=1
      AND doc.deleted_at IS NULL AND share.global_access=0 AND share.group_access=0
      AND r.revision=1 AND r.author_agent_id=a.id AND r.content_hash=doc.content_hash
      AND NOT EXISTS (SELECT FROM document_revisions later WHERE later.document_id=doc.id AND later.revision<>1)
      AND NOT EXISTS (SELECT FROM share_grants grant_row WHERE grant_row.share_id=doc.share_id);
    IF receipt_count<>1 THEN
        RAISE EXCEPTION 'Document creation or abandonment did not preserve the sole private revision';
    END IF;
END $$;

SELECT 'One private Text Document, one original revision, no grants or writes from the abandoned view.';
