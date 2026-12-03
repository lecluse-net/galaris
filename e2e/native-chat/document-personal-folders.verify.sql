DO $$
DECLARE
    human integer := (SELECT id FROM users WHERE email='native-chat-browser@example.com');
    parent uuid := 'd99d5a77-1d3b-4ada-8c8a-6b9c0500a001';
    child uuid := 'd99d5a77-1d3b-4ada-8c8a-6b9c0500a002';
    doc uuid := 'd99d5a77-1d3b-4ada-8c8a-6b9c0500a003';
BEGIN
    IF (SELECT count(*) FROM document_tags t JOIN share_configs p ON p.id=t.share_id
        WHERE t.user_id=human AND t.deleted_at IS NULL AND p.global_access=0 AND p.group_access=0
           AND ((t.id=parent AND t.parent_id IS NULL) OR (t.id=child AND t.parent_id=parent))) <> 2 THEN
        RAISE EXCEPTION 'The personal folder hierarchy or private policy changed';
    END IF;
    IF EXISTS (SELECT FROM document_tag_assignments WHERE document_id=doc)
        OR EXISTS (SELECT FROM document_nesting WHERE document_id=doc)
        OR (SELECT count(*) FROM document_list_positions WHERE document_id=doc AND user_id=human AND at_root) <> 1 THEN
        RAISE EXCEPTION 'The browser did not durably move the Document from its folder to the personal root';
    END IF;
    IF NOT EXISTS (SELECT FROM documents d JOIN share_configs p ON p.id=d.share_id
        WHERE d.id=doc AND d.revision=1 AND d.content='<p>La note synthétique du cap reste privée.</p>'
          AND p.global_access=0 AND p.group_access=0
          AND NOT EXISTS (SELECT FROM share_grants g WHERE g.share_id=p.id)) THEN
        RAISE EXCEPTION 'The move changed the Document content, revision or privacy';
    END IF;
END $$;

SELECT 'Personal parent and child folders unchanged. Document moved only to owner root, with original content and private policy.';
