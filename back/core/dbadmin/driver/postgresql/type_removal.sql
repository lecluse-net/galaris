WITH RECURSIVE target AS (
    SELECT t.oid, t.typarray, t.typtype, t.typinput, t.typoutput, t.typreceive, t.typsend,
           r.rngcanonical, multirange.oid AS multirange, multirange.typarray AS multirange_array
    FROM pg_catalog.pg_type t
    LEFT JOIN pg_catalog.pg_range r ON r.rngtypid = t.oid
    LEFT JOIN pg_catalog.pg_type multirange ON multirange.oid = r.rngmultitypid
    WHERE t.oid = pg_catalog.to_regtype({name}) AND t.typtype = {type_kind} AND t.typisdefined
), linked(classid, objid, objsubid) AS (
    SELECT 'pg_catalog.pg_type'::regclass::oid, t.oid, 0 FROM target t
    UNION
    SELECT d.classid, d.objid, d.objsubid FROM pg_catalog.pg_depend d JOIN linked l
      ON d.refclassid = l.classid AND d.refobjid = l.objid
     AND (l.objsubid = 0 OR d.refobjsubid = l.objsubid)
), allowed(classid, objid, objsubid) AS (
    SELECT 'pg_catalog.pg_type'::regclass::oid, g.oid, 0
    FROM target t CROSS JOIN LATERAL
        unnest(ARRAY[t.oid, t.typarray, t.multirange, t.multirange_array]) g(oid)
    UNION ALL
    SELECT 'pg_catalog.pg_proc'::regclass::oid, g.oid, 0
    FROM target t CROSS JOIN LATERAL
        unnest(ARRAY[t.typinput::oid, t.typoutput::oid, t.typreceive::oid, t.typsend::oid, t.rngcanonical::oid]) g(oid)
    WHERE g.oid IN ({callback_oids})
    UNION ALL
    -- PostgreSQL creates the range and multirange constructors and a cast
    -- between the pair. Prove internal ownership of each object live.
    SELECT d.classid, d.objid, d.objsubid
    FROM target t JOIN pg_catalog.pg_depend d ON d.refobjid IN (t.oid, t.multirange)
    WHERE t.typtype = 'r' AND d.refclassid = 'pg_catalog.pg_type'::regclass
      AND d.deptype = 'i' AND d.objsubid = 0
      AND (d.classid = 'pg_catalog.pg_proc'::regclass OR
           (d.classid = 'pg_catalog.pg_cast'::regclass AND EXISTS (
               SELECT FROM pg_catalog.pg_cast c
               WHERE c.oid = d.objid AND c.castsource = t.oid AND c.casttarget = t.multirange
           )))
)
SELECT 1 WHERE NOT EXISTS (SELECT FROM target)
UNION ALL
SELECT 1 FROM target t
WHERE t.typtype = 'r' AND NOT coalesce(t.rngcanonical::oid IN ({callback_oids}), false)
UNION ALL
SELECT 1 FROM linked l WHERE NOT EXISTS (
    SELECT FROM allowed a
    WHERE (a.classid, a.objid, a.objsubid) = (l.classid, l.objid, l.objsubid)
)
UNION ALL
-- Deleting an internal or extension member can redirect CASCADE to its
-- owner. Every owner reached that way must already be in the checked set.
SELECT 1 FROM linked l
JOIN pg_catalog.pg_depend d ON d.classid = l.classid AND d.objid = l.objid
  AND (l.objsubid = 0 OR d.objsubid = l.objsubid)
WHERE d.deptype IN ('i', 'e') AND NOT EXISTS (
    SELECT FROM linked owner
    WHERE owner.classid = d.refclassid AND owner.objid = d.refobjid
      AND (owner.objsubid = 0 OR owner.objsubid = d.refobjsubid)
)
