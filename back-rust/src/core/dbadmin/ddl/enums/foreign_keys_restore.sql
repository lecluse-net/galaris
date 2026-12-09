DECLARE
    rebuilt record;
    statements text[] := ARRAY[]::text[];
    statement text;
BEGIN
    IF ({shape_sql}) IS DISTINCT FROM {expected} THEN
        RAISE EXCEPTION USING MESSAGE = {error};
    END IF;
    -- Names assigned by PostgreSQL can occupy other members' archived
    -- names. Free them all before assigning the archived names.
    FOR rebuilt IN
        {members_sql}
        SELECT saved.relation, saved.name, saved.temporary, saved.comment,
               c.conname AS current_name
        FROM member c
        JOIN (VALUES {archive}) saved(relation, referenced, name, temporary, comment)
          ON c.conrelid = saved.relation::regclass AND c.confrelid = saved.referenced::regclass
        ORDER BY c.oid
    LOOP
        IF rebuilt.current_name <> rebuilt.name THEN
            EXECUTE format('ALTER TABLE %s RENAME CONSTRAINT %I TO %I',
                           rebuilt.relation, rebuilt.current_name, rebuilt.temporary);
            statements := array_append(statements, format('ALTER TABLE %s RENAME CONSTRAINT %I TO %I',
                                       rebuilt.relation, rebuilt.temporary, rebuilt.name));
        END IF;
        IF rebuilt.comment IS NOT NULL THEN
            statements := array_append(statements, format('COMMENT ON CONSTRAINT %I ON %s IS %L',
                                       rebuilt.name, rebuilt.relation, rebuilt.comment));
        END IF;
    END LOOP;
    FOREACH statement IN ARRAY statements LOOP
        EXECUTE statement;
    END LOOP;
END
