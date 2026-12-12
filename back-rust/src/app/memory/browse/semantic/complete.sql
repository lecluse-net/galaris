      -- The unique projection key makes this count a proof of coverage
      -- of the whole [0, chunk_count) interval, including the final chunk.
      AND manifest.chunk_count = (
          SELECT count(*) FROM public.memory_embedding_chunks c
          WHERE c.item_id = manifest.item_id AND c.model_key = manifest.model_key
            AND c.source_fingerprint = manifest.source_fingerprint
            AND c.chunk_index BETWEEN 0 AND manifest.chunk_count - 1
            AND c.dimensions = manifest.dimensions AND public.vector_dims(c.embedding) = manifest.dimensions
            AND c.embedding OPERATOR(public.<#>) c.embedding < 0
      )
