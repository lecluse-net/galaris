WITH empty_items AS (
    SELECT concat(m.id, ':', m.revision) AS subject,
           lower(m.file_media_type) AS media, lower(m.title) AS title
    FROM public.memory_items m
    WHERE m.node_kind='attachment' AND m.size_bytes=0 AND m.deleted_at IS NULL
      AND EXISTS (
          SELECT FROM public.document_attachments a
          JOIN public.documents d ON d.id=a.document_id AND d.deleted_at IS NULL
          WHERE a.memory_item_id=m.id AND a.active
      )
), classified AS (
    SELECT *, media LIKE 'text/%' OR media IN (
        'application/json', 'application/xml', 'application/xhtml+xml',
        'application/yaml', 'application/x-yaml', 'application/csv'
    ) AS plain
    FROM empty_items
)
SELECT count(*) FILTER (WHERE kind=1), count(*) FILTER (WHERE kind=2),
       count(*) FILTER (WHERE kind=3), count(*) FILTER (WHERE kind=4)
FROM classified
CROSS JOIN LATERAL (VALUES
    (1, plain OR media='application/pdf' OR title LIKE ANY (
        ARRAY['%.docx','%.xlsx','%.pptx','%.odt','%.ods','%.odp','%.pdf']
    )),
    (2, NOT (plain OR media LIKE 'image/%' OR media LIKE 'audio/%' OR media LIKE 'video/%')),
    (3, media LIKE 'image/%'),
    (4, media LIKE 'video/%')
) AS kinds(kind, eligible)
WHERE eligible AND ($2::boolean[])[kind]
  AND NOT EXISTS (
      SELECT FROM public.dream_receipts r
      WHERE r.mechanism_key=($1::text[])[kind] AND r.subject_kind='attachment'
        AND r.subject_id=classified.subject
  )
