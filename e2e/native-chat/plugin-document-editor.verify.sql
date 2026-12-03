DO $verify$
DECLARE
    expected_title text := 'Synthetic editable signed note';
BEGIN
    IF (SELECT count(*) FROM documents
        WHERE title = expected_title AND document_format = 'fixture.editable-document') <> 1
    THEN RAISE EXCEPTION 'No unique document was saved by the signed browser editor';
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM documents d
        JOIN users u ON u.id = d.owner_user_id
        JOIN files current_file ON current_file.id = d.file_id
        JOIN document_revisions current_revision ON current_revision.document_id = d.id AND current_revision.revision = d.revision
        JOIN file_aliases current_alias ON current_alias.file_id = current_file.id
        JOIN document_revisions retained ON retained.document_id = d.id AND retained.revision = 1
        JOIN files retained_file ON retained_file.id = retained.file_id
        WHERE d.title = expected_title AND d.document_format = 'fixture.editable-document'
          AND u.email = 'native-chat-browser@example.com'
          AND d.visibility = 'private' AND d.storage_kind = 'file' AND d.revision = 2
          AND current_revision.file_id = current_file.id AND current_revision.content_hash = current_file.sha256
          AND current_alias.uri = 'document://' || d.id::text || '/content-revisions/2'
          AND retained.storage_kind = 'file' AND retained_file.id <> current_file.id
          AND current_file.sha256 = encode(sha256(convert_to('Updated qualification source after browser edit', 'UTF8')), 'hex')
          AND retained_file.sha256 = encode(sha256(convert_to('Original qualification content', 'UTF8')), 'hex')
    ) THEN RAISE EXCEPTION 'Missing private current or retained canonical file receipt';
    END IF;
END
$verify$;
