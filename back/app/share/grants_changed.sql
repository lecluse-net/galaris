() RETURNS trigger LANGUAGE plpgsql SET search_path = pg_catalog, public AS $$
DECLARE
    keys uuid[];
BEGIN
    IF TG_OP='UPDATE' THEN
        keys := ARRAY(SELECT share_id FROM previous_grants UNION SELECT share_id FROM current_grants);
    ELSIF TG_OP='INSERT' THEN
        keys := ARRAY(SELECT DISTINCT share_id FROM current_grants);
    ELSE
        keys := ARRAY(SELECT DISTINCT share_id FROM previous_grants);
    END IF;
    -- MERGE fires statement triggers even for actions that matched no rows.
    IF cardinality(keys)>0 THEN
        PERFORM pg_advisory_xact_lock_shared(1195656264,0);
        PERFORM refresh_share_access(keys);
    END IF;
    RETURN NULL;
END $$
