DO $$
DECLARE
    saved documents%ROWTYPE;
    editor integer := (SELECT id FROM users WHERE email = 'native-chat-browser@example.com');
BEGIN
    SELECT doc.* INTO STRICT saved
    FROM documents doc JOIN agents a ON a.id=doc.owner_agent_id
    WHERE a.code='synthetic-document-navigation-editor' AND doc.deleted_at IS NULL;
    IF saved.provider_code <> 'native' OR saved.document_format <> 'text'
        OR saved.revision <> 2 OR saved.lock_version <> 2 OR saved.updated_by IS DISTINCT FROM editor
        OR saved.title <> 'Carnet synthétique — version révisée'
        OR saved.keywords <> '["équipe de revue","contrôle local"]'::jsonb
        OR saved.content IS DISTINCT FROM '<p>Carnet synthétique — vérification locale &amp; témoin.</p>'
        OR saved.content_hash IS DISTINCT FROM encode(sha256(convert_to(saved.content,'UTF8')),'hex') THEN
        RAISE EXCEPTION 'The canonical Document does not contain one combined publication';
    END IF;
    IF NOT EXISTS (SELECT FROM share_configs WHERE id=saved.share_id AND global_access=0 AND group_access=0)
        OR EXISTS (SELECT FROM share_grants WHERE share_id=saved.share_id) THEN
        RAISE EXCEPTION 'Autosaving changed the private sharing policy';
    END IF;
    IF (SELECT count(*) FROM document_automation_jobs WHERE kind='document_revision'
          AND idempotency_key='document_revision:'||saved.id::text AND status='pending'
          AND payload @> jsonb_build_object('document_id',saved.id::text,'revision',2,'author_user_id',editor)) <> 1 THEN
        RAISE EXCEPTION 'The combined save did not preserve the delayed historical receipt';
    END IF;
END $$;

SELECT 'One private Text Document at revision 2 and lock 2; title, keywords, canonical text and one delayed history receipt persisted.';
