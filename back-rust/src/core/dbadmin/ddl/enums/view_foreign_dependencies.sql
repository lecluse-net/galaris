WITH RECURSIVE sources(relation) AS (
    SELECT {relation}::oid
    UNION
    SELECT links.dependency FROM sources s
    JOIN LATERAL (
        SELECT d.refobjid AS dependency FROM pg_rewrite r JOIN pg_depend d
            ON d.classid = 'pg_rewrite'::regclass AND d.objid = r.oid AND d.refclassid = 'pg_class'::regclass
        WHERE r.ev_class = s.relation
        UNION
        SELECT i.inhrelid FROM pg_inherits i WHERE i.inhparent = s.relation
    ) links ON true
)
SELECT EXISTS (SELECT FROM sources s JOIN pg_class c ON c.oid = s.relation WHERE c.relkind = 'f')
