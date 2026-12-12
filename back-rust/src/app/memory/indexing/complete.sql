SELECT FROM public.memory_embedding_manifests manifest
WHERE manifest.item_id=n.item_id AND manifest.source_fingerprint=n.semantic_fingerprint
  AND manifest.index_version=$2 AND manifest.model_key=$3
  AND manifest.chunk_count=(
      SELECT count(*) FROM public.memory_embedding_chunks chunk
      WHERE chunk.item_id=manifest.item_id AND chunk.model_key=manifest.model_key
        AND chunk.source_fingerprint=manifest.source_fingerprint
        AND chunk.chunk_index BETWEEN 0 AND manifest.chunk_count-1
        AND chunk.dimensions=manifest.dimensions
        AND public.vector_dims(chunk.embedding)=manifest.dimensions
        AND chunk.embedding OPERATOR(public.<#>) chunk.embedding < 0
  )
