/* browse selection */
SELECT p.id, p.anchor
FROM (
    SELECT s.id, s.anchor, s.calendar_candidate, s.score, s.created_at, /* sort key */ AS sort_key
    FROM eligible s
    /* owner order join */
) p
WHERE $3::bigint >= 0 AND $4::bigint > 0
ORDER BY /* page order */
