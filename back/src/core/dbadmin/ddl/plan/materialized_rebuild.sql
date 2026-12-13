DECLARE
    old_oid oid := pg_catalog.to_regclass({relation_literal});
    new_oid oid;
    old_owner text;
    view_comment text;
    column_comments jsonb;
    index_comments jsonb;
    item record;
BEGIN
    IF EXISTS (
        SELECT FROM pg_catalog.pg_index i JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid
        WHERE i.indrelid = old_oid AND NOT (c.relname::text = ANY({indexes}))
    ) THEN
        RAISE EXCEPTION 'Materialized view has indexes outside the DDL scope' USING ERRCODE = '2BP01';
    END IF;
    ALTER MATERIALIZED VIEW {relation} RENAME TO {staged_ident};
    IF pg_catalog.to_regclass({staged_literal}) IS DISTINCT FROM old_oid THEN
        RAISE EXCEPTION 'Materialized view changed while acquiring the DDL lock';
    END IF;
    IF EXISTS (
        SELECT FROM pg_catalog.pg_index i JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid
        WHERE i.indrelid = old_oid AND NOT (c.relname::text = ANY({indexes}))
    ) THEN
        RAISE EXCEPTION 'Materialized view has indexes outside the DDL scope' USING ERRCODE = '2BP01';
    END IF;
    IF EXISTS (SELECT FROM pg_catalog.pg_statistic_ext WHERE stxrelid = old_oid)
       OR EXISTS (
           SELECT FROM pg_catalog.pg_index WHERE indrelid = old_oid AND indisclustered
       )
       OR EXISTS (
           SELECT FROM pg_catalog.pg_seclabel WHERE classoid = 'pg_catalog.pg_class'::regclass
             AND objoid IN (SELECT indexrelid FROM pg_catalog.pg_index WHERE indrelid = old_oid
                             UNION ALL SELECT old_oid)
       ) THEN
        RAISE EXCEPTION 'Materialized view has metadata that requires an explicit migration';
    END IF;
    SELECT pg_catalog.pg_get_userbyid(relowner), pg_catalog.obj_description(oid, 'pg_class')
    INTO STRICT old_owner, view_comment FROM pg_catalog.pg_class WHERE oid = old_oid;
    IF {expected_owner} IS NOT NULL AND old_owner IS DISTINCT FROM {expected_owner} THEN
        RAISE EXCEPTION 'Materialized view owner changed since inspection';
    END IF;
    SELECT jsonb_object_agg(attname, pg_catalog.col_description(old_oid, attnum))
    INTO column_comments FROM pg_catalog.pg_attribute
    WHERE attrelid = old_oid AND attnum > 0 AND NOT attisdropped
      AND pg_catalog.col_description(old_oid, attnum) IS NOT NULL;
    SELECT jsonb_object_agg(c.relname, pg_catalog.obj_description(c.oid, 'pg_class'))
    INTO index_comments FROM pg_catalog.pg_index i JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid
    WHERE i.indrelid = old_oid AND pg_catalog.obj_description(c.oid, 'pg_class') IS NOT NULL;

    DROP MATERIALIZED VIEW {staged_relation} RESTRICT;
    {create_view}
    EXECUTE pg_catalog.format('ALTER MATERIALIZED VIEW %s OWNER TO %I',
        {relation_literal}, COALESCE({requested_owner}, old_owner));
    {refresh}
    {create_indexes}

    new_oid := pg_catalog.to_regclass({relation_literal});
    IF view_comment IS NOT NULL THEN
        EXECUTE pg_catalog.format('COMMENT ON MATERIALIZED VIEW %s IS %L', {relation_literal}, view_comment);
    END IF;
    FOR item IN SELECT doc.key, doc.value FROM pg_catalog.jsonb_each_text(column_comments) doc
      JOIN pg_catalog.pg_attribute a ON a.attrelid = new_oid AND a.attname = doc.key AND NOT a.attisdropped
    LOOP
        EXECUTE pg_catalog.format('COMMENT ON COLUMN %s.%I IS %L', {relation_literal}, item.key, item.value);
    END LOOP;
    FOR item IN SELECT n.nspname, c.relname, doc.value FROM pg_catalog.jsonb_each_text(index_comments) doc
      JOIN pg_catalog.pg_class c ON c.relname = doc.key
      JOIN pg_catalog.pg_index i ON i.indexrelid = c.oid AND i.indrelid = new_oid
      JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    LOOP
        EXECUTE pg_catalog.format('COMMENT ON INDEX %I.%I IS %L', item.nspname, item.relname, item.value);
    END LOOP;
END
