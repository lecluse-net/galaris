DECLARE
    requested jsonb := {payload}::jsonb;
    captured jsonb;
    cloned record;
BEGIN
    LOCK TABLE {root_relation} IN SHARE ROW EXCLUSIVE MODE;
    WITH RECURSIVE tree AS (
        SELECT t.*, true AS attached FROM pg_catalog.pg_trigger t
        JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
        WHERE c.oid = {root_literal}::regclass AND c.relkind = 'p'
          AND t.tgname = {root_name} AND t.tgparentid = 0 AND NOT t.tgisinternal
          AND (t.tgtype & 1) <> 0
        UNION ALL
        SELECT t.*, p.attached AND NOT i.inhdetachpending
        FROM pg_catalog.pg_trigger t JOIN tree p ON p.oid = t.tgparentid
        JOIN pg_catalog.pg_inherits i ON i.inhrelid = t.tgrelid AND i.inhparent = p.tgrelid
        WHERE NOT t.tgisinternal AND (t.tgtype & 1) <> 0
    )
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'oid', t.oid::bigint, 'relation', t.tgrelid::bigint, 'parent', t.tgparentid::bigint,
        'schema', n.nspname, 'table_name', c.relname, 'trigger_name', t.tgname,
        'old_mode', t.tgenabled::text, 'old_comment', obj_description(t.oid, 'pg_trigger'),
        'target_mode', e.value->>'mode', 'target_comment', e.value->>'comment'
    ) ORDER BY n.nspname, c.relname, t.tgname), '[]'::jsonb) INTO captured
    FROM tree t JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    JOIN jsonb_array_elements(requested) e(value) ON
        e.value->'trigger'->>'schema' = n.nspname::text
        AND e.value->'trigger'->>'table' = c.relname::text
        AND e.value->'trigger'->>'name' = t.tgname::text
    WHERE t.tgparentid <> 0 AND c.relispartition AND t.attached;
    IF jsonb_array_length(captured) <> jsonb_array_length(requested) THEN
        RAISE EXCEPTION USING MESSAGE = {scope_error};
    END IF;

    FOR cloned IN SELECT * FROM jsonb_to_recordset(captured) AS snapshot(
        oid bigint, relation bigint, parent bigint, schema text, table_name text, trigger_name text,
        old_mode text, old_comment text, target_mode text, target_comment text
    )
    LOOP
        IF cloned.old_mode <> cloned.target_mode THEN
            EXECUTE format('ALTER TABLE ONLY %I.%I %s TRIGGER %I',
                cloned.schema, cloned.table_name,
                CASE cloned.target_mode WHEN 'O' THEN 'ENABLE' WHEN 'D' THEN 'DISABLE'
                    WHEN 'A' THEN 'ENABLE ALWAYS' WHEN 'R' THEN 'ENABLE REPLICA' END,
                cloned.trigger_name);
        END IF;
        IF cloned.old_comment IS DISTINCT FROM cloned.target_comment THEN
            EXECUTE format('COMMENT ON TRIGGER %I ON %I.%I IS %L',
                cloned.trigger_name, cloned.schema, cloned.table_name, cloned.target_comment);
        END IF;
        IF NOT EXISTS (SELECT FROM pg_catalog.pg_trigger t
            WHERE t.oid::bigint = cloned.oid AND t.tgrelid::bigint = cloned.relation
              AND t.tgparentid::bigint = cloned.parent AND t.tgname = cloned.trigger_name
              AND t.tgenabled::text = cloned.target_mode
              AND obj_description(t.oid, 'pg_trigger') IS NOT DISTINCT FROM cloned.target_comment
        ) THEN
            RAISE EXCEPTION USING MESSAGE = {scope_error};
        END IF;
    END LOOP;
END
