DO $$
BEGIN
    IF (SELECT count(*) FROM documents d JOIN agents a ON a.id=d.owner_agent_id
            WHERE a.code='synthetic-document-navigation-editor' AND d.deleted_at IS NULL) <> 2
        OR (SELECT count(*) FROM documents d JOIN agents a ON a.id=d.owner_agent_id
            JOIN share_configs p ON p.id=d.share_id
            WHERE a.code='synthetic-document-navigation-editor' AND d.deleted_at IS NULL
              AND p.global_access=0 AND p.group_access=0
              AND NOT EXISTS (SELECT FROM share_grants g WHERE g.share_id=p.id)
              AND ((d.title='Rapport boréal — inventaire Saphir' AND d.revision=2 AND d.lock_version=2
                    AND d.content='<p>Témoin confidentiel au césium noir.</p>')
                OR (d.title='Carnet littoral — relevé Quartz' AND d.revision=1 AND d.lock_version=1))) <> 2 THEN
        RAISE EXCEPTION 'The two known private Documents were not preserved by library reads';
    END IF;
END $$;

SELECT 'Two unchanged private Documents, one fixture content update, no sharing grants.';
