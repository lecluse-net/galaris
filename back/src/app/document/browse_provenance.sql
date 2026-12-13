CASE WHEN
    candidate.evidence_marked
    OR EXISTS (SELECT FROM public.memory_items m
        WHERE m.id = candidate.id AND m.node_kind = 'document'
          AND m.metadata ?| ARRAY['evidence_validator', 'source_evidence'])
    OR EXISTS (SELECT FROM public.document_sources source
        WHERE source.document_id = candidate.id
          AND source.metadata ?| ARRAY['evidence_validator', 'source_evidence'])
THEN (
    SELECT coalesce(min(nullif(proof.decision, 0)), 0)
    FROM public.document_sources source
    CROSS JOIN LATERAL (/* source admission */) proof
    WHERE source.document_id = candidate.id
) ELSE 1 END
