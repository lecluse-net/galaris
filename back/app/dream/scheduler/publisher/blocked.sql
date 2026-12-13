-- An archived refusal still follows both lineage edges. UNION terminates cycles.
blocked(id) AS (
    SELECT id FROM public.work WHERE (data->>'memory_capture')::boolean IS FALSE
    UNION
    SELECT w.id FROM public.work w JOIN blocked b ON w.parent_id=b.id OR w.source_work_id=b.id
)
