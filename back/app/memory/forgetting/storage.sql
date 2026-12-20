SELECT
    NOT EXISTS (
        SELECT FROM public.memory_items m
        WHERE (m.id=$1 OR m.id=ANY($2)) AND NOT (
            m.provider_code='native' AND CASE
                WHEN $4 THEN m.node_kind<>'document'
                ELSE m.file_sha256 IS NULL AND m.file_media_type IS NULL AND m.file_size_bytes IS NULL AND
                  ((NOT $3 AND m.id<>$1) OR (m.node_kind='memory' AND (
                      ($3 AND NOT m.source_managed AND NOT m.deletion_protected)
                      OR (NOT $3 AND m.read_only AND coalesce(btrim(m.managed_source_ref),'')<>'')
                  )))
            END
        )
    )
    AND NOT EXISTS (
        SELECT FROM public.memory_revisions r
        WHERE (r.item_id=$1 OR r.item_id=ANY($2)) AND NOT (
            r.provider_code='native'
        )
    )
