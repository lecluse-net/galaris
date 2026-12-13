-- Restrict dates before the passage window. An unlabelled date is evidence
-- only as a leading ISO date. Use a single unambiguous year for coverage.
, patterns AS (
    SELECT '(?<![a-z0-9/_-])((?:18|19|20|21)[0-9]{2})(?![a-z0-9/_-])' AS year_token,
        '(?<![a-z0-9_])(?:redigee?|publiee?|datee?|ecrite?|written|published|date du document)(?:\s+(?:le|on))?\s*:?\s+' AS label,
        '((?:18|19|20|21)[0-9]{2})-([0-9]{2})-([0-9]{2})' AS iso,
        ARRAY['janvier','january','fevrier','february','mars','march','avril','april','mai','may','juin','june',
            'juillet','july','aout','august','septembre','september','octobre','october','novembre','november','decembre','december'] AS months
), names AS (
    SELECT s.id,translate(lower(normalize(s.title,NFKC)),'àâäçéèêëîïôöùûü','aaaceeeeiioouuu') AS name,
        CASE WHEN e.descriptor->>'media_type'='text/vnd.galaris.mail'
          AND s.uri ~ '://(?:mail/)?account/[0-9]+/indexed/[^/]+/[0-9]+/body\.txt$'
          AND pg_input_is_valid(e.descriptor->>'modified_at','timestamp with time zone')
          THEN timezone(o.zone,(e.descriptor->>'modified_at')::timestamptz)::date END AS mail_date
    FROM eligible s CROSS JOIN options o
    LEFT JOIN public.file_catalog_entries e ON s.source_kind='file' AND e.id=s.source_key
    WHERE o.dated AND s.source_kind<>'work'
), parts AS MATERIALIZED (
    SELECT n.*,m.months,m.year_token,
        CASE WHEN regexp_count(n.name,r.pattern)=1 THEN regexp_match(n.name,r.pattern) END AS part,
        CASE WHEN n.name ~ '^\s*(?:bilan|budget|rapport annuel|annual report|annual review|comptes annuels|synthese annuelle)(?=\s|$)'
             THEN regexp_replace(n.name,'(?:\s+[—–|-]\s+|'||m.label||').*$','') END AS period_title
    FROM names n CROSS JOIN patterns m CROSS JOIN LATERAL (
        SELECT '(?:^\s*'||m.iso||'|'||m.label||'(?:'||m.iso||'|([0-9]{1,2})\s+('||array_to_string(m.months,'|')||
            ')\s+((?:18|19|20|21)[0-9]{2})|([0-9]{1,2})/([0-9]{1,2})/((?:18|19|20|21)[0-9]{2})))(?![a-z0-9/]|-[0-9])' AS pattern
    ) r
), parsed AS MATERIALIZED (
    SELECT id,coalesce(mail_date,CASE WHEN pg_input_is_valid(dateline,'date') THEN dateline::date END) AS written,
        CASE WHEN regexp_count(period_title,year_token)=1 THEN (substring(period_title,year_token)||'-01-01')::date END AS covered,
        CASE WHEN regexp_count(name,year_token)=1 THEN (substring(name,year_token)||'-01-01')::date END AS mentioned
    FROM parts CROSS JOIN LATERAL (
        SELECT coalesce(part[1],part[4],part[9],part[12])||'-'||
            lpad(coalesce(part[2],part[5],part[11],((array_position(months,part[8])+1)/2)::text),2,'0')||'-'||
            lpad(coalesce(part[3],part[6],part[7],part[10]),2,'0') AS dateline
    ) d
), dates AS (
    SELECT id,max(d) AS matched_on FROM parsed CROSS JOIN options o
    CROSS JOIN LATERAL unnest(CASE WHEN o.dimension='covered' THEN ARRAY[covered]
        WHEN o.dimension='historical' THEN ARRAY[written,covered,CASE WHEN written IS NULL AND covered IS NULL THEN mentioned END]
        ELSE ARRAY[written] END) AS t(d)
    WHERE d<o.until_date AND (o.from_date IS NULL OR d>=o.from_date) GROUP BY id
)
