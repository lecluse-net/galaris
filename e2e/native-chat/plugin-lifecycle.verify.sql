SELECT count(*) FILTER (WHERE installed AND active AND version = '1.0.0'),
       count(*) FILTER (WHERE installed AND NOT active AND version IN ('2.0.0', '3.0.0')),
       count(*) FILTER (WHERE forced_host IS NOT NULL)
FROM plugin_releases WHERE code = 'fixture.revision-editor';

SELECT r.version, string_agg(e.operation, ',' ORDER BY e.id)
FROM plugin_releases r
JOIN plugin_events e ON e.release_id = r.id
JOIN users u ON u.id = e.user_id
WHERE r.code = 'fixture.revision-editor'
  AND u.email = 'native-chat-browser@example.com' AND NOT e.forced
GROUP BY r.version ORDER BY r.version;
