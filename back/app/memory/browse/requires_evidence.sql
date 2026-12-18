m.metadata ?| ARRAY['evidence_validator', 'source_evidence']
OR EXISTS (
    SELECT FROM public.memory_sources marked
    WHERE marked.item_id = m.id
      AND marked.metadata ?| ARRAY['evidence_validator', 'source_evidence']
)
