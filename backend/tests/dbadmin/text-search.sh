# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE ROLE text_search_owner NOLOGIN;
CREATE SCHEMA "Lexicon fixture" AUTHORIZATION text_search_owner;
CREATE SCHEMA protocol_search AUTHORIZATION text_search_owner;
CREATE SCHEMA protocol_dict_component;
CREATE EXTENSION dict_int SCHEMA protocol_dict_component;
CREATE TEXT SEARCH PARSER "Lexicon fixture".tokens (
    START = pg_catalog.prsd_start, GETTOKEN = pg_catalog.prsd_nexttoken,
    END = pg_catalog.prsd_end, LEXTYPES = pg_catalog.prsd_lextype, HEADLINE = pg_catalog.prsd_headline
);
CREATE TEXT SEARCH TEMPLATE "Lexicon fixture".gate_template (
    INIT = pg_catalog.dsimple_init, LEXIZE = pg_catalog.dsimple_lexize
);
CREATE TEXT SEARCH DICTIONARY "Lexicon fixture".stop_gate (
    TEMPLATE = "Lexicon fixture".gate_template, STOPWORDS = english, ACCEPT = false
);
CREATE TEXT SEARCH DICTIONARY "Lexicon fixture".numbers (
    TEMPLATE = protocol_dict_component.intdict_template, MAXLEN = 4, REJECTLONG = true, ABSVAL = false
);
CREATE TEXT SEARCH CONFIGURATION protocol_search.lexicon (PARSER = "Lexicon fixture".tokens);
ALTER TEXT SEARCH CONFIGURATION protocol_search.lexicon ADD MAPPING FOR asciiword
    WITH "Lexicon fixture".stop_gate, pg_catalog.english_stem;
ALTER TEXT SEARCH CONFIGURATION protocol_search.lexicon ADD MAPPING FOR email WITH pg_catalog.simple;
ALTER TEXT SEARCH DICTIONARY "Lexicon fixture".stop_gate OWNER TO text_search_owner;
ALTER TEXT SEARCH CONFIGURATION protocol_search.lexicon OWNER TO text_search_owner;
COMMENT ON TEXT SEARCH PARSER "Lexicon fixture".tokens IS 'Synthetic parser';
COMMENT ON TEXT SEARCH TEMPLATE "Lexicon fixture".gate_template IS 'Synthetic template';
COMMENT ON TEXT SEARCH DICTIONARY "Lexicon fixture".stop_gate IS 'Synthetic dictionary';
COMMENT ON TEXT SEARCH CONFIGURATION protocol_search.lexicon IS 'Synthetic configuration';
CREATE TABLE protocol_search.documents (
    id integer PRIMARY KEY,
    body text NOT NULL,
    terms tsvector GENERATED ALWAYS AS (to_tsvector('protocol_search.lexicon'::regconfig, body)) STORED
);
CREATE INDEX search_terms ON protocol_search.documents USING GIN (terms);
INSERT INTO protocol_search.documents VALUES (1,'the Running Cats');
SQL
search_baseline=$(dbadmin ddl export 'Lexicon fixture' protocol_search protocol_dict_component)
[[ "$search_baseline" == *'"kind": "text-search-parser"'* && "$search_baseline" == *'"kind": "text-search-template"'* &&
   "$search_baseline" == *'"kind": "text-search-dictionary"'* && "$search_baseline" == *'"kind": "text-search-configuration"'* ]]
[[ "$search_baseline" != *'"name": "intdict"'* && "$search_baseline" != *'"name": "intdict_template"'* ]]
[[ "$(dbadmin ddl apply - <<<"$search_baseline")" == *'"steps": []'* ]]
test "$(database -c "SELECT to_tsvector('protocol_search.lexicon','the Running Cats')")" = "'cat':3 'run':2"
search_exact=$(dbadmin ddl export 'Lexicon fixture' protocol_search --filters - <<<'{"explicit":true,"text-search-configuration":"lexicon"}')
[[ "$search_exact" == *'"kind": "text-search-configuration"'* && "$search_exact" != *'"kind": "text-search-dictionary"'* ]]

database <<'SQL' >/dev/null
ALTER TEXT SEARCH DICTIONARY "Lexicon fixture".stop_gate (stopwords, accept = true);
ALTER TEXT SEARCH DICTIONARY "Lexicon fixture".numbers (maxlen = 8, rejectlong = false, absval);
ALTER TEXT SEARCH CONFIGURATION protocol_search.lexicon ALTER MAPPING FOR asciiword
    WITH "Lexicon fixture".stop_gate, pg_catalog.simple;
ALTER TEXT SEARCH CONFIGURATION protocol_search.lexicon DROP MAPPING FOR email;
ALTER TEXT SEARCH CONFIGURATION protocol_search.lexicon ADD MAPPING FOR uint WITH "Lexicon fixture".numbers;
SQL
search_target=$(dbadmin ddl export 'Lexicon fixture' protocol_search protocol_dict_component)
dbadmin ddl apply - <<<"$search_baseline" >/dev/null
test "$(dbadmin ddl export 'Lexicon fixture' protocol_search protocol_dict_component)" = "$search_baseline"
search_oid=$(database -c 'SELECT oid FROM pg_ts_config WHERE cfgname = $q$lexicon$q$')
bad_search_target="${search_target/\"uint\"/\"no_such_token\"}"
[[ "$bad_search_target" != "$search_target" ]]
if search_error=$(dbadmin ddl apply - <<<"$bad_search_target" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a search mapping with an unknown token.' >&2
    exit 1
fi
[[ "$search_error" == *'SQLSTATE 22023'* ]]
test "$(dbadmin ddl export 'Lexicon fixture' protocol_search protocol_dict_component)" = "$search_baseline"
dbadmin ddl apply - <<<"$search_target" >/dev/null
[[ "$(dbadmin ddl apply - <<<"$search_target")" == *'"steps": []'* ]]
test "$(database -c 'SELECT oid FROM pg_ts_config WHERE cfgname = $q$lexicon$q$')" = "$search_oid"
test "$(database -c "SELECT to_tsvector('protocol_search.lexicon','the Running Cats 12345678')")" = \
    "'12345678':4 'cats':3 'running':2 'the':1"
database -c 'UPDATE protocol_search.documents SET body=body' >/dev/null

search_drop='{"schemas":{"protocol_search":{"tables":{},"objects":{}}},"filters":{"explicit":true,"text-search-configuration":"lexicon"}}'
if search_error=$(dbadmin ddl apply - --prune <<<"$search_drop" 2>&1); then
    echo 'DbAdmin unexpectedly dropped a search configuration used by a generated column.' >&2
    exit 1
fi
[[ "$search_error" == *'SQLSTATE 2BP01'* ]]
search_archive=$(dbadmin backup save 'Lexicon fixture' protocol_search protocol_dict_component)
database -c 'DROP SCHEMA protocol_search, "Lexicon fixture", protocol_dict_component CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$search_archive" >/dev/null
test "$(dbadmin ddl export 'Lexicon fixture' protocol_search protocol_dict_component)" = "$search_target"
test "$(database -c 'SELECT terms FROM protocol_search.documents')" = "'cats':3 'running':2 'the':1"
test "$(database -c 'SELECT indisvalid FROM pg_index WHERE indexrelid = $q$protocol_search.search_terms$q$::regclass')" = t

database -c 'ALTER TEXT SEARCH CONFIGURATION protocol_search.lexicon RENAME TO lexicon_next' >/dev/null
search_renamed=$(dbadmin ddl export 'Lexicon fixture' protocol_search protocol_dict_component)
database -c 'ALTER TEXT SEARCH CONFIGURATION protocol_search.lexicon_next RENAME TO lexicon' >/dev/null
search_rename="${search_renamed%\}}, \"renames\": [
    {\"kind\": \"object\", \"schema\": \"protocol_search\", \"object_kind\": \"text-search-configuration\",
     \"from\": \"lexicon\", \"to\": \"lexicon_next\"}
]}"
dbadmin ddl apply - <<<"$search_rename" >/dev/null
test "$(dbadmin ddl export 'Lexicon fixture' protocol_search protocol_dict_component)" = "$search_renamed"
[[ "$(dbadmin ddl apply - <<<"$search_rename")" == *'"steps": []'* ]]
echo 'PostgreSQL full-text search catalogue, options, engine behavior, dependencies, filtered scope, rollback and backup passed.'
