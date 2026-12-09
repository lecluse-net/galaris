(
    candidate.evidence_validator IS NOT NULL
    OR EXISTS (SELECT FROM public.memory_items m
        WHERE m.id = candidate.id AND m.node_kind = 'document'
          AND m.metadata->>'evidence_validator' IS NOT NULL)
    OR EXISTS (SELECT FROM public.document_sources source
        WHERE source.document_id = candidate.id AND source.metadata->>'evidence_validator' IS NOT NULL)
) AND NOT EXISTS (SELECT FROM public.document_sources source
    WHERE source.document_id = candidate.id AND jsonb_typeof(source.metadata) = 'object'
      AND source.metadata->>'evidence_validator' IS NULL)
