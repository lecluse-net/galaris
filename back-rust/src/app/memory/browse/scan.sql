/* browse selection */
SELECT f.id, f.anchor, f.requires_source_check
FROM potential f
/* owner order join */
WHERE $3::bigint >= 0 AND $4::bigint > 0
ORDER BY /* page order */
