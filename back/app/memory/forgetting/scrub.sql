WITH manifests AS (DELETE FROM public.memory_embedding_manifests WHERE item_id=ANY($1)),
     chunks AS (DELETE FROM public.memory_embedding_chunks WHERE item_id=ANY($1)),
     revisions AS (DELETE FROM public.memory_revisions WHERE item_id=ANY($1)),
     sources AS (DELETE FROM public.memory_sources WHERE item_id=ANY($1)),
     usages AS (DELETE FROM public.memory_usages WHERE item_id=ANY($1)),
     urls AS (DELETE FROM public.memory_urls WHERE memory_node_id=ANY($1)),
     links AS (DELETE FROM public.memory_links WHERE source_item_id=ANY($1) OR target_item_id=ANY($1)),
     associations AS (DELETE FROM public.memory_associations WHERE item_a_id=ANY($1) OR item_b_id=ANY($1)),
     context AS (DELETE FROM public.memory_context_edges WHERE item_id=ANY($1)),
     positions AS (DELETE FROM public.memory_graph_positions WHERE node_key=ANY($1))
DELETE FROM public.memory_automation_jobs WHERE kind='semantic_index' AND payload->>'item_id'=ANY($2)
