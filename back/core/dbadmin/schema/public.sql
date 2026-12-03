-- Canonical application schema for DbAdmin. Keep new definitions in this SQL source.
-- Names are relative to the isolated Atlas comparison schema; extensions live in public.
CREATE TYPE taskstatus AS ENUM ('CREATE', 'PAUSE', 'DISPATCH', 'EXEC', 'PLAN', 'SUCCESS', 'ERROR');
CREATE TYPE goalreferrertype AS ENUM ('AGENT', 'MESSENGER');
CREATE TYPE goalstatus AS ENUM ('ACTIVE', 'PAUSED', 'COMPLETED', 'ERROR');
CREATE TYPE goalcycletriggerkind AS ENUM ('TEMPORAL', 'RELATIONAL', 'MANUAL');
CREATE TYPE goalcyclestatus AS ENUM ('RUNNING', 'JUDGING', 'DECIDED', 'ERROR');
CREATE TYPE goalverdict AS ENUM ('CONTINUE', 'STOP');



CREATE TABLE users (
	id SERIAL NOT NULL,
	email VARCHAR NOT NULL,
	display_name VARCHAR(100),
	hashed_password VARCHAR NOT NULL,
	auth_version INTEGER DEFAULT '0' NOT NULL,
	is_active BOOLEAN NOT NULL,
	invitation_pending BOOLEAN DEFAULT 'false' NOT NULL,
	invitation_digest VARCHAR(64),
	invitation_expires_at TIMESTAMP WITH TIME ZONE,
	language VARCHAR(5),
	document_open_mode VARCHAR(16) DEFAULT 'split' NOT NULL,
	document_library_mode VARCHAR(16) DEFAULT 'folders' NOT NULL,
	avatar BYTEA,
	avatar_mime_type VARCHAR(32),
	avatar_key UUID,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	failed_login_attempts INTEGER DEFAULT '0' NOT NULL,
	locked_until TIMESTAMP WITH TIME ZONE,
	totp_secret_encrypted VARCHAR,
	totp_enabled BOOLEAN DEFAULT 'false' NOT NULL,
	totp_last_counter INTEGER,
	recovery_code_hashes JSON DEFAULT '[]'::json NOT NULL,
	PRIMARY KEY (id)
);
CREATE INDEX ix_users_display_name ON users (display_name);
CREATE INDEX ix_users_locked_until ON users (locked_until);
CREATE INDEX ix_users_id ON users (id);
CREATE UNIQUE INDEX ix_users_invitation_digest ON users (invitation_digest);
CREATE UNIQUE INDEX ix_users_email ON users (email);
CREATE UNIQUE INDEX ix_users_avatar_key ON users (avatar_key);

CREATE TABLE params (
	name VARCHAR(100) NOT NULL,
	value TEXT,
	default_digest VARCHAR(64),
	PRIMARY KEY (name)
);

CREATE TABLE privilege_lists (
	id SERIAL NOT NULL,
	display_name VARCHAR(255) NOT NULL,
	translation_key VARCHAR(255),
	PRIMARY KEY (id),
	UNIQUE (display_name)
);
CREATE INDEX ix_privilege_lists_id ON privilege_lists (id);

CREATE TABLE privilege_list_defaults (
	id SERIAL NOT NULL,
	code VARCHAR(100) NOT NULL,
	initialized_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	UNIQUE (code)
);

CREATE TABLE roles (
	id SERIAL NOT NULL,
	code VARCHAR(100) NOT NULL,
	display_name VARCHAR(150),
	domain_privileges_initialized_at TIMESTAMP WITH TIME ZONE,
	functional_isolation_initialized_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id)
);
CREATE INDEX ix_roles_id ON roles (id);
CREATE UNIQUE INDEX ix_roles_code ON roles (code);

CREATE TABLE file_stores (
	id UUID NOT NULL,
	code VARCHAR(80) NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (code)
);

CREATE TABLE failure_patterns (
	id UUID NOT NULL,
	fingerprint VARCHAR(64) NOT NULL,
	fingerprint_version INTEGER DEFAULT '1' NOT NULL,
	kind VARCHAR(20) NOT NULL,
	category VARCHAR(60) NOT NULL,
	title VARCHAR(500) NOT NULL,
	status VARCHAR(30) DEFAULT 'new' NOT NULL,
	occurrence_count INTEGER DEFAULT '1' NOT NULL,
	first_seen_at TIMESTAMP WITH TIME ZONE NOT NULL,
	last_seen_at TIMESTAMP WITH TIME ZONE NOT NULL,
	diagnosis TEXT DEFAULT '' NOT NULL,
	root_cause TEXT DEFAULT '' NOT NULL,
	remediation TEXT DEFAULT '' NOT NULL,
	fixed_by_commit VARCHAR(200) DEFAULT '' NOT NULL,
	regression_test VARCHAR(500) DEFAULT '' NOT NULL,
	resolved_at TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (fingerprint)
);
CREATE INDEX ix_failure_patterns_review_queue ON failure_patterns (status, last_seen_at);
CREATE INDEX ix_failure_patterns_category ON failure_patterns (category);
CREATE INDEX ix_failure_patterns_last_seen_at ON failure_patterns (last_seen_at);
CREATE INDEX ix_failure_patterns_status ON failure_patterns (status);
CREATE INDEX ix_failure_patterns_kind ON failure_patterns (kind);
CREATE INDEX ix_failure_patterns_first_seen_at ON failure_patterns (first_seen_at);

CREATE TABLE services (
	id SERIAL NOT NULL,
	code VARCHAR(100) NOT NULL,
	label VARCHAR(255) NOT NULL,
	description TEXT NOT NULL,
	icon JSONB,
	catalog JSONB,
	capabilities JSONB DEFAULT '[]'::jsonb NOT NULL,
	can_disable BOOLEAN DEFAULT 'true' NOT NULL,
	mcp_config JSONB,
	rest_config JSONB,
	file_share_config JSONB,
	file_indexing_mode VARCHAR(20) DEFAULT 'excluded' NOT NULL,
	messenger_config JSONB,
	mail_config JSONB,
	calendar_config JSONB,
	listener_config JSONB,
	connection_schema JSONB NOT NULL,
	global_params JSONB,
	task_config JSONB,
	conversation_tools JSONB DEFAULT '{}'::jsonb NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	CONSTRAINT ck_services_file_indexing_mode CHECK (file_indexing_mode IN ('excluded', 'known_uris', 'recursive'))
);
CREATE UNIQUE INDEX ix_services_code ON services (code);
CREATE INDEX ix_services_id ON services (id);

CREATE TABLE tool_search_documents (
	id BIGSERIAL NOT NULL,
	definition_fingerprint VARCHAR(64) NOT NULL,
	runtime VARCHAR(32) NOT NULL,
	name VARCHAR(255) NOT NULL,
	description TEXT DEFAULT '' NOT NULL,
	parameters_json_schema JSONB DEFAULT '{}'::jsonb NOT NULL,
	search_text TEXT DEFAULT '' NOT NULL,
	search_vector TSVECTOR GENERATED ALWAYS AS (setweight(to_tsvector('simple'::regconfig, coalesce(name, '')), 'A') || setweight(to_tsvector('simple'::regconfig, coalesce(description, '')), 'B') || setweight(to_tsvector('simple'::regconfig, coalesce(search_text, '')), 'C')) STORED NOT NULL,
	model_key VARCHAR(64),
	model_code VARCHAR(100),
	dimensions INTEGER,
	embedding public.vector,
	first_seen_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	last_seen_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (definition_fingerprint)
);
CREATE INDEX ix_tool_search_documents_semantic ON tool_search_documents (model_key, dimensions, definition_fingerprint);
CREATE INDEX ix_tool_search_documents_last_seen ON tool_search_documents (last_seen_at);
CREATE INDEX ix_tool_search_documents_search_vector ON tool_search_documents USING gin (search_vector);

CREATE TABLE titles (
	id SERIAL NOT NULL,
	label VARCHAR NOT NULL,
	gender CHAR(1) NOT NULL,
	PRIMARY KEY (id)
);
CREATE INDEX ix_titles_id ON titles (id);

CREATE TABLE plugin_releases (
	id SERIAL NOT NULL,
	code VARCHAR(100) NOT NULL,
	version VARCHAR(32) NOT NULL,
	signer VARCHAR(64) NOT NULL,
	digest VARCHAR(64) NOT NULL,
	manifest TEXT NOT NULL,
	presets TEXT NOT NULL,
	archive BYTEA,
	installed BOOLEAN NOT NULL,
	revoked BOOLEAN DEFAULT false NOT NULL,
	active BOOLEAN NOT NULL,
	forced_host VARCHAR(64),
	PRIMARY KEY (id),
	CONSTRAINT uq_plugin_release_code_version UNIQUE (code, version)
);
CREATE UNIQUE INDEX ix_plugin_release_active ON plugin_releases (code) WHERE active;

CREATE TABLE plugin_development_samples (
	id SERIAL NOT NULL,
	code VARCHAR(100) NOT NULL,
	active BOOLEAN NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (code)
);

CREATE TABLE documentation_passages (
	id BIGSERIAL NOT NULL,
	fingerprint VARCHAR(64) NOT NULL,
	title TEXT NOT NULL,
	content TEXT NOT NULL,
	search_vector TSVECTOR GENERATED ALWAYS AS (setweight(to_tsvector('simple'::regconfig, title), 'A') || setweight(to_tsvector('simple'::regconfig, content), 'B') || to_tsvector('french'::regconfig, title || ' ' || content) || to_tsvector('english'::regconfig, title || ' ' || content)) STORED NOT NULL,
	model_key VARCHAR(64),
	dimensions INTEGER,
	embedding public.vector,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (fingerprint)
);
CREATE INDEX ix_documentation_passages_model ON documentation_passages (model_key, dimensions);
CREATE INDEX ix_documentation_passages_search ON documentation_passages USING gin (search_vector);

CREATE TABLE process_runs (
	id UUID NOT NULL,
	process_id INTEGER NOT NULL,
	data JSONB DEFAULT '{}'::jsonb NOT NULL,
	data_revision INTEGER DEFAULT '1' NOT NULL,
	input_provenance JSONB DEFAULT '{}'::jsonb NOT NULL,
	parent_run_id UUID,
	root_run_id UUID,
	caller_node_attempt_id UUID,
	launcher_agent_id INTEGER NOT NULL,
	requester_user_id INTEGER,
	task_id UUID,
	await_task_id UUID,
	launch_snapshot JSONB DEFAULT '{}'::jsonb NOT NULL,
	engine_code VARCHAR(50) NOT NULL,
	engine_run_id VARCHAR(255),
	correlation_id VARCHAR(255) NOT NULL,
	idempotency_key VARCHAR(255),
	content_fingerprint VARCHAR(64),
	callback_token VARCHAR(64) NOT NULL,
	status VARCHAR(30) DEFAULT 'queued' NOT NULL,
	input JSONB DEFAULT '{}'::jsonb NOT NULL,
	output JSONB,
	engine_metadata JSONB DEFAULT '{}'::jsonb NOT NULL,
	execution_state JSONB DEFAULT '{}'::jsonb NOT NULL,
	raw_snapshot JSONB,
	analysis JSONB,
	error_code VARCHAR(100),
	error_message TEXT,
	started_at TIMESTAMP WITH TIME ZONE,
	finished_at TIMESTAMP WITH TIME ZONE,
	await_resolved_at TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	CONSTRAINT ck_process_run_data CHECK (jsonb_typeof(data) = 'object' AND data_revision > 0)
);
CREATE INDEX ix_process_runs_parent_run_id ON process_runs (parent_run_id);
CREATE INDEX ix_process_runs_root_run_id ON process_runs (root_run_id);
CREATE INDEX ix_process_runs_task_id ON process_runs (task_id);
CREATE INDEX ix_process_runs_engine_run_id ON process_runs (engine_run_id);
CREATE INDEX ix_process_runs_callback_token ON process_runs (callback_token);
CREATE UNIQUE INDEX uq_process_runs_explicit_idempotency ON process_runs (launcher_agent_id, process_id, idempotency_key) WHERE idempotency_key IS NOT NULL;
CREATE INDEX ix_process_runs_process_id ON process_runs (process_id);
CREATE INDEX ix_process_runs_caller_node_attempt_id ON process_runs (caller_node_attempt_id);
CREATE INDEX ix_process_runs_await_task_id ON process_runs (await_task_id);
CREATE UNIQUE INDEX ix_process_runs_correlation_id ON process_runs (correlation_id);
CREATE INDEX ix_process_runs_status ON process_runs (status);
CREATE INDEX ix_process_runs_launcher_agent_id ON process_runs (launcher_agent_id);
CREATE INDEX ix_process_runs_requester_user_id ON process_runs (requester_user_id);
CREATE INDEX ix_process_runs_engine_code ON process_runs (engine_code);
CREATE INDEX ix_process_runs_content_fingerprint ON process_runs (content_fingerprint);
CREATE UNIQUE INDEX uq_process_runs_engine_execution ON process_runs (engine_code, engine_run_id) WHERE engine_run_id IS NOT NULL;

CREATE TABLE process_node_runs (
	id UUID NOT NULL,
	run_id UUID NOT NULL,
	node_key VARCHAR(255) NOT NULL,
	occurrence TEXT NOT NULL,
	admission_order BIGINT DEFAULT '0' NOT NULL,
	status VARCHAR(30) DEFAULT 'ready' NOT NULL,
	context JSONB DEFAULT '{}'::jsonb NOT NULL,
	output JSONB,
	started_at TIMESTAMP WITH TIME ZONE,
	finished_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id)
);
CREATE UNIQUE INDEX uq_process_node_occurrence ON process_node_runs (run_id, occurrence);
CREATE INDEX ix_process_node_runs_run_id ON process_node_runs (run_id);
CREATE INDEX ix_process_node_runs_status ON process_node_runs (status);

CREATE TABLE process_node_attempts (
	id UUID NOT NULL,
	node_run_id UUID NOT NULL,
	number INTEGER NOT NULL,
	status VARCHAR(30) DEFAULT 'intent' NOT NULL,
	task_id UUID,
	child_run_id UUID,
	prompt TEXT,
	input JSONB DEFAULT '{}'::jsonb NOT NULL,
	receipt JSONB,
	error TEXT,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	finished_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id)
);
CREATE UNIQUE INDEX uq_process_node_attempt_number ON process_node_attempts (node_run_id, number);
CREATE INDEX ix_process_node_attempts_node_run_id ON process_node_attempts (node_run_id);

CREATE TABLE document_automation_jobs (
	id UUID NOT NULL,
	kind VARCHAR(50) NOT NULL,
	idempotency_key VARCHAR(160) NOT NULL,
	payload JSONB DEFAULT '{}'::jsonb NOT NULL,
	status VARCHAR(20) DEFAULT 'pending' NOT NULL,
	attempts INTEGER DEFAULT '0' NOT NULL,
	available_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	locked_at TIMESTAMP WITH TIME ZONE,
	last_error TEXT,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (idempotency_key),
	CONSTRAINT ck_document_automation_jobs_status CHECK (status IN ('pending', 'running', 'success', 'error'))
);
CREATE INDEX ix_document_automation_jobs_available_at ON document_automation_jobs (available_at);
CREATE INDEX ix_document_automation_jobs_status ON document_automation_jobs (status);
CREATE INDEX ix_document_automation_jobs_kind ON document_automation_jobs (kind);

CREATE TABLE memory_items (
	id UUID NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE,
	revision INTEGER DEFAULT '1' NOT NULL,
	lock_version INTEGER DEFAULT '1' NOT NULL,
	owner_agent_id INTEGER,
	owner_user_id INTEGER,
	topic_id UUID,
	provider_code VARCHAR(80) DEFAULT 'native' NOT NULL,
	resource_id VARCHAR(1024) NOT NULL,
	content TEXT,
	title VARCHAR(500) DEFAULT '' NOT NULL,
	node_kind VARCHAR(30) DEFAULT 'memory' NOT NULL,
	title_is_projection BOOLEAN DEFAULT 'false' NOT NULL,
	summary_document_revision INTEGER,
	content_type VARCHAR(50) DEFAULT 'text' NOT NULL,
	media_type VARCHAR(255) DEFAULT 'text/markdown' NOT NULL,
	content_profile_version INTEGER,
	keywords JSONB DEFAULT '[]'::jsonb NOT NULL,
	metadata JSONB DEFAULT '{}'::jsonb NOT NULL,
	read_only BOOLEAN DEFAULT 'false' NOT NULL,
	deletion_protected BOOLEAN DEFAULT 'false' NOT NULL,
	source_managed BOOLEAN DEFAULT 'false' NOT NULL,
	managed_source_kind VARCHAR(80),
	managed_source_ref VARCHAR(1024),
	content_hash VARCHAR(64) NOT NULL,
	file_sha256 VARCHAR(64),
	file_media_type VARCHAR(255),
	file_size_bytes BIGINT,
	primary_url TEXT,
	semantic_fingerprint VARCHAR(64) DEFAULT '' NOT NULL,
	size_bytes BIGINT DEFAULT '0' NOT NULL,
	search_text TEXT DEFAULT '' NOT NULL,
	search_vector TSVECTOR GENERATED ALWAYS AS (setweight(to_tsvector('simple'::regconfig, coalesce(title, '')), 'A') || setweight(to_tsvector('simple'::regconfig, coalesce(keywords::text, '')), 'B') || setweight(to_tsvector('simple'::regconfig, coalesce(search_text, '')), 'C')) STORED NOT NULL,
	last_accessed_at TIMESTAMP WITH TIME ZONE,
	search_vector_folded TSVECTOR GENERATED ALWAYS AS (setweight(to_tsvector('simple'::regconfig, replace(replace(regexp_replace(normalize(lower(coalesce(title, '')), NFKD) COLLATE "C", '[̀-͎͐-ͯ҃-֑҇-ֽֿׁ-ׂׄ-ׇׅؐ-ًؚ-ٰٟۖ-ۜ۟-ۤۧ-۪ۨ-ܑۭܰ-݊߫-߽߳ࠖ-࠙ࠛ-ࠣࠥ-ࠧࠩ-࡙࠭-࡛ࢗ-࢟࣊-ࣣ࣡-़्ࣿ॑-়਼઼଼఼্੍્୍்్ౕ॔৾-಼್഻ౖ-഼്්ุ-ฺ่-๋ຸ-຺່-໋༘-ཱ༹༙༵༷-ིེུ-ཽྀྂ-྄྆-့္࿆྇-်ႍ፝-᜔፟-᜕᜴្᤹ᢩ៝-᤻ᨗ-᩠ᨘ᩵-᩿᩼᪰-᪽ᪿ-᬴᭄ᫎ᭫-᮪᭳-᯦᮫᯲-᰷᯳᳐-᳔᳒-᳢᳠-᳨᳭᳴᳸-᳹᷀-᷿⃐-⃥⃜⃡-⃰⳯-⵿⳱ⷠ-〪ⷿ-゙〯-゚꙯ꙴ-꙽ꚞ-ꚟ꛰-꠆꠬꣄꛱꣠-꤫꣱-꦳꥓꧀꤭ꪰꪲ-ꪴꪷ-ꪸꪾ-꫶꯭ﬞ꪿꫁︠-𐇽𐋠︯𐍶-𐨍𐍺𐨏𐨸-𐨿𐨺𐫥-𐫦𐴤-𐴧𐵩-𐵭𐺫-𐻽𐺬-𐻿𐽆-𐽐𐾂-𑁆𑁰𑁿𑂹𐾅-𑂺𑄀-𑄳𑄂-𑅳𑇊𑄴𑇀𑈵-𑈶𑋩-𑌻𑋪-𑌼𑍍𑍦-𑍬𑍰-𑏎𑍴-𑑆𑏐𑑂𑓂𑑞-𑓃𑖿-𑗀𑘿𑚶-𑚷𑜫𑠹-𑠺𑤽-𑥃𑵂𑤾𑧠𑨴𑩇𑪙𑰿𑵄-𑵅𑶗𑽁-𖫰𑽂𖄯-𖫴𖬰-𖿰𖬶-𛲞𖿱𝅥-𝅩𝅭-𝅲𝅻-𝆂𝆅-𝆋𝆪-𝆭𝉂-𝉄𞀀-𞀆𞀈-𞀘𞀛-𞀡𞀣-𞀤𞀦-𞀪𞂏𞄰-𞄶𞊮𞋬-𞋯𞓬-𞓯𞗮-𞗯𞣐-𞣖𞥄-𞥊]', '', 'g'), 'ß', 'ss'), 'ς', 'σ')), 'A') || setweight(to_tsvector('simple'::regconfig, replace(replace(regexp_replace(normalize(lower(coalesce(keywords::text, '')), NFKD) COLLATE "C", '[̀-͎͐-ͯ҃-֑҇-ֽֿׁ-ׂׄ-ׇׅؐ-ًؚ-ٰٟۖ-ۜ۟-ۤۧ-۪ۨ-ܑۭܰ-݊߫-߽߳ࠖ-࠙ࠛ-ࠣࠥ-ࠧࠩ-࡙࠭-࡛ࢗ-࢟࣊-ࣣ࣡-़्ࣿ॑-়਼઼଼఼্੍્୍்్ౕ॔৾-಼್഻ౖ-഼്්ุ-ฺ่-๋ຸ-຺່-໋༘-ཱ༹༙༵༷-ིེུ-ཽྀྂ-྄྆-့္࿆྇-်ႍ፝-᜔፟-᜕᜴្᤹ᢩ៝-᤻ᨗ-᩠ᨘ᩵-᩿᩼᪰-᪽ᪿ-᬴᭄ᫎ᭫-᮪᭳-᯦᮫᯲-᰷᯳᳐-᳔᳒-᳢᳠-᳨᳭᳴᳸-᳹᷀-᷿⃐-⃥⃜⃡-⃰⳯-⵿⳱ⷠ-〪ⷿ-゙〯-゚꙯ꙴ-꙽ꚞ-ꚟ꛰-꠆꠬꣄꛱꣠-꤫꣱-꦳꥓꧀꤭ꪰꪲ-ꪴꪷ-ꪸꪾ-꫶꯭ﬞ꪿꫁︠-𐇽𐋠︯𐍶-𐨍𐍺𐨏𐨸-𐨿𐨺𐫥-𐫦𐴤-𐴧𐵩-𐵭𐺫-𐻽𐺬-𐻿𐽆-𐽐𐾂-𑁆𑁰𑁿𑂹𐾅-𑂺𑄀-𑄳𑄂-𑅳𑇊𑄴𑇀𑈵-𑈶𑋩-𑌻𑋪-𑌼𑍍𑍦-𑍬𑍰-𑏎𑍴-𑑆𑏐𑑂𑓂𑑞-𑓃𑖿-𑗀𑘿𑚶-𑚷𑜫𑠹-𑠺𑤽-𑥃𑵂𑤾𑧠𑨴𑩇𑪙𑰿𑵄-𑵅𑶗𑽁-𖫰𑽂𖄯-𖫴𖬰-𖿰𖬶-𛲞𖿱𝅥-𝅩𝅭-𝅲𝅻-𝆂𝆅-𝆋𝆪-𝆭𝉂-𝉄𞀀-𞀆𞀈-𞀘𞀛-𞀡𞀣-𞀤𞀦-𞀪𞂏𞄰-𞄶𞊮𞋬-𞋯𞓬-𞓯𞗮-𞗯𞣐-𞣖𞥄-𞥊]', '', 'g'), 'ß', 'ss'), 'ς', 'σ')), 'B') || setweight(to_tsvector('simple'::regconfig, replace(replace(regexp_replace(normalize(lower(coalesce(search_text, '')), NFKD) COLLATE "C", '[̀-͎͐-ͯ҃-֑҇-ֽֿׁ-ׂׄ-ׇׅؐ-ًؚ-ٰٟۖ-ۜ۟-ۤۧ-۪ۨ-ܑۭܰ-݊߫-߽߳ࠖ-࠙ࠛ-ࠣࠥ-ࠧࠩ-࡙࠭-࡛ࢗ-࢟࣊-ࣣ࣡-़्ࣿ॑-়਼઼଼఼্੍્୍்్ౕ॔৾-಼್഻ౖ-഼്්ุ-ฺ่-๋ຸ-຺່-໋༘-ཱ༹༙༵༷-ིེུ-ཽྀྂ-྄྆-့္࿆྇-်ႍ፝-᜔፟-᜕᜴្᤹ᢩ៝-᤻ᨗ-᩠ᨘ᩵-᩿᩼᪰-᪽ᪿ-᬴᭄ᫎ᭫-᮪᭳-᯦᮫᯲-᰷᯳᳐-᳔᳒-᳢᳠-᳨᳭᳴᳸-᳹᷀-᷿⃐-⃥⃜⃡-⃰⳯-⵿⳱ⷠ-〪ⷿ-゙〯-゚꙯ꙴ-꙽ꚞ-ꚟ꛰-꠆꠬꣄꛱꣠-꤫꣱-꦳꥓꧀꤭ꪰꪲ-ꪴꪷ-ꪸꪾ-꫶꯭ﬞ꪿꫁︠-𐇽𐋠︯𐍶-𐨍𐍺𐨏𐨸-𐨿𐨺𐫥-𐫦𐴤-𐴧𐵩-𐵭𐺫-𐻽𐺬-𐻿𐽆-𐽐𐾂-𑁆𑁰𑁿𑂹𐾅-𑂺𑄀-𑄳𑄂-𑅳𑇊𑄴𑇀𑈵-𑈶𑋩-𑌻𑋪-𑌼𑍍𑍦-𑍬𑍰-𑏎𑍴-𑑆𑏐𑑂𑓂𑑞-𑓃𑖿-𑗀𑘿𑚶-𑚷𑜫𑠹-𑠺𑤽-𑥃𑵂𑤾𑧠𑨴𑩇𑪙𑰿𑵄-𑵅𑶗𑽁-𖫰𑽂𖄯-𖫴𖬰-𖿰𖬶-𛲞𖿱𝅥-𝅩𝅭-𝅲𝅻-𝆂𝆅-𝆋𝆪-𝆭𝉂-𝉄𞀀-𞀆𞀈-𞀘𞀛-𞀡𞀣-𞀤𞀦-𞀪𞂏𞄰-𞄶𞊮𞋬-𞋯𞓬-𞓯𞗮-𞗯𞣐-𞣖𞥄-𞥊]', '', 'g'), 'ß', 'ss'), 'ς', 'σ')), 'C')) STORED NOT NULL,
	access_count INTEGER DEFAULT '0' NOT NULL,
	activity_at TIMESTAMP WITH TIME ZONE GENERATED ALWAYS AS (GREATEST(COALESCE(last_accessed_at, created_at), COALESCE(updated_at, created_at))) STORED NOT NULL,
	valid_from TIMESTAMP WITH TIME ZONE,
	temporal JSONB,
	valid_until TIMESTAMP WITH TIME ZONE,
	old_at TIMESTAMP WITH TIME ZONE,
	old_reason VARCHAR(80),
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	UNIQUE (topic_id),
	CONSTRAINT ck_memory_items_topic_projection CHECK (topic_id IS NULL OR (source_managed = true AND managed_source_kind = 'topic' AND managed_source_ref = 'topic:' || topic_id::text AND owner_agent_id IS NULL AND owner_user_id IS NULL)),
	CONSTRAINT ck_memory_items_node_kind CHECK (node_kind IN ('memory', 'document', 'attachment', 'folder', 'file', 'directory')),
	CONSTRAINT ck_memory_items_document CHECK (node_kind != 'document' OR (content_type = 'text' AND source_managed = false)),
	CONSTRAINT ck_memory_items_exclusive_owner CHECK (owner_agent_id IS NULL OR owner_user_id IS NULL),
	CONSTRAINT uq_memory_items_managed_source UNIQUE (managed_source_kind, managed_source_ref),
	CONSTRAINT ck_memory_items_user_owner CHECK (owner_user_id IS NULL OR (node_kind = 'document' AND source_managed = false) OR (node_kind IN ('attachment', 'folder') AND source_managed = true)),
	CONSTRAINT ck_memory_items_managed_source CHECK ((node_kind IN ('attachment', 'folder') AND source_managed = true AND managed_source_kind = node_kind AND managed_source_ref IS NOT NULL AND read_only = true AND (owner_agent_id IS NOT NULL OR owner_user_id IS NOT NULL)) OR (source_managed = false AND node_kind IN ('memory', 'document') AND managed_source_kind IS NULL AND managed_source_ref IS NULL AND ((node_kind = 'document' AND (owner_agent_id IS NOT NULL OR owner_user_id IS NOT NULL)) OR (node_kind != 'document' AND owner_agent_id IS NOT NULL))) OR (source_managed = true AND managed_source_kind IS NOT NULL AND managed_source_ref IS NOT NULL AND (read_only = true OR (managed_source_kind = 'file_catalogue' AND node_kind IN ('file', 'directory'))) AND owner_user_id IS NULL)),
	CONSTRAINT ck_memory_items_file_size CHECK (file_size_bytes IS NULL OR file_size_bytes >= 0),
	CONSTRAINT ck_memory_items_file_sha256 CHECK (file_sha256 IS NULL OR file_sha256 ~ '^[0-9a-f]{64}$'),
	CONSTRAINT ck_memory_items_file_catalogue CHECK (node_kind NOT IN ('file', 'directory') OR (source_managed = true AND managed_source_kind = 'file_catalogue' AND owner_agent_id IS NOT NULL AND owner_user_id IS NULL AND deletion_protected = true))
);
CREATE INDEX ix_memory_items_search_text_trgm ON memory_items USING gin (search_text gin_trgm_ops);
CREATE INDEX ix_memory_items_owner_user_id ON memory_items (owner_user_id);
CREATE INDEX ix_memory_items_native_content ON memory_items (resource_id) WHERE provider_code = 'native' AND content IS NOT NULL;
CREATE INDEX ix_memory_items_provider_code ON memory_items (provider_code);
CREATE INDEX ix_memory_items_user_owner_hash ON memory_items (owner_user_id, content_hash);
CREATE INDEX ix_memory_items_content_type ON memory_items (content_type);
CREATE INDEX ix_memory_items_agent_file_sha256 ON memory_items (owner_agent_id, file_sha256) WHERE file_sha256 IS NOT NULL;
CREATE INDEX ix_memory_items_deletion_protected ON memory_items (deletion_protected);
CREATE INDEX ix_memory_items_activity ON memory_items (activity_at);
CREATE INDEX ix_memory_items_source_managed ON memory_items (source_managed);
CREATE INDEX ix_memory_items_owner_hash ON memory_items (owner_agent_id, content_hash);
CREATE INDEX ix_memory_items_content_hash ON memory_items (content_hash);
CREATE INDEX ix_memory_items_temporal ON memory_items (id) WHERE temporal IS NOT NULL;
CREATE INDEX ix_memory_items_semantic_fingerprint ON memory_items (semantic_fingerprint);
CREATE INDEX ix_memory_items_last_accessed_at ON memory_items (last_accessed_at);
CREATE INDEX ix_memory_items_search_vector_gin ON memory_items USING gin (search_vector);
CREATE INDEX ix_memory_items_valid_until ON memory_items (valid_until);
CREATE INDEX ix_memory_items_old_at ON memory_items (old_at);
CREATE INDEX ix_memory_items_title_trgm ON memory_items USING gin (title gin_trgm_ops);
CREATE INDEX ix_memory_items_node_kind ON memory_items (node_kind);
CREATE INDEX ix_memory_items_search_vector_folded_gin ON memory_items USING gin (search_vector_folded);
CREATE INDEX ix_memory_items_owner_agent_id ON memory_items (owner_agent_id);

CREATE TABLE memory_automation_jobs (
	id UUID NOT NULL,
	kind VARCHAR(50) NOT NULL,
	idempotency_key VARCHAR(160) NOT NULL,
	payload JSONB DEFAULT '{}'::jsonb NOT NULL,
	status VARCHAR(20) DEFAULT 'pending' NOT NULL,
	attempts INTEGER DEFAULT '0' NOT NULL,
	available_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	locked_at TIMESTAMP WITH TIME ZONE,
	last_error TEXT,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (idempotency_key),
	CONSTRAINT ck_memory_automation_jobs_status CHECK (status IN ('pending', 'running', 'success', 'error'))
);
CREATE INDEX ix_memory_automation_jobs_kind ON memory_automation_jobs (kind);
CREATE INDEX ix_memory_automation_jobs_available_at ON memory_automation_jobs (available_at);
CREATE INDEX ix_memory_automation_jobs_status ON memory_automation_jobs (status);

CREATE TABLE topics (
	id UUID NOT NULL,
	revision INTEGER DEFAULT '1' NOT NULL,
	title VARCHAR(500) NOT NULL,
	description TEXT DEFAULT '' NOT NULL,
	keywords JSONB DEFAULT '[]'::jsonb NOT NULL,
	metadata JSONB DEFAULT '{}'::jsonb NOT NULL,
	memory_item_id UUID,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	UNIQUE (memory_item_id)
);
CREATE INDEX ix_topics_title ON topics (title);

CREATE TABLE dream_receipts (
	id UUID NOT NULL,
	mechanism_key VARCHAR(100) NOT NULL,
	subject_kind VARCHAR(80) NOT NULL,
	subject_id VARCHAR(200) NOT NULL,
	status VARCHAR(20) DEFAULT 'running' NOT NULL,
	attempts INTEGER DEFAULT '0' NOT NULL,
	available_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	lease_token UUID,
	lease_owner VARCHAR(200),
	lease_expires_at TIMESTAMP WITH TIME ZONE,
	prepared_payload JSONB,
	result_count INTEGER DEFAULT '0' NOT NULL,
	cost FLOAT DEFAULT '0' NOT NULL,
	last_error TEXT,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (lease_token),
	CONSTRAINT ck_dream_receipt_counts CHECK (attempts >= 0 AND result_count >= 0),
	CONSTRAINT uq_dream_receipt_subject UNIQUE (mechanism_key, subject_kind, subject_id),
	CONSTRAINT ck_dream_receipt_status CHECK (status IN ('running', 'retry', 'success', 'error'))
);
CREATE INDEX ix_dream_receipt_claim ON dream_receipts (mechanism_key, status, available_at);



CREATE TABLE user_help_dismissals (
	id SERIAL NOT NULL,
	user_id INTEGER NOT NULL,
	help_key VARCHAR(100) NOT NULL,
	seen_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	UNIQUE (user_id, help_key)
);

CREATE TABLE user_tokens (
	id SERIAL NOT NULL,
	user_id INTEGER NOT NULL,
	label VARCHAR(100),
	token_encrypted VARCHAR NOT NULL,
	token_hash VARCHAR(64) NOT NULL,
	enabled BOOLEAN NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(user_id) REFERENCES users (id)
);
CREATE INDEX ix_user_tokens_id ON user_tokens (id);
CREATE INDEX ix_user_tokens_user_id ON user_tokens (user_id);
CREATE UNIQUE INDEX ix_user_tokens_token_hash ON user_tokens (token_hash);

CREATE TABLE user_refresh_sessions (
	id SERIAL NOT NULL,
	user_id INTEGER NOT NULL,
	family_id VARCHAR(36) NOT NULL,
	token_hash VARCHAR(64) NOT NULL,
	expires_at TIMESTAMP WITH TIME ZONE NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	last_used_at TIMESTAMP WITH TIME ZONE,
	revoked_at TIMESTAMP WITH TIME ZONE,
	user_agent VARCHAR(512),
	PRIMARY KEY (id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE
);
CREATE INDEX ix_user_refresh_sessions_user_id ON user_refresh_sessions (user_id);
CREATE UNIQUE INDEX ix_user_refresh_sessions_token_hash ON user_refresh_sessions (token_hash);
CREATE INDEX ix_user_refresh_sessions_expires_at ON user_refresh_sessions (expires_at);
CREATE INDEX ix_user_refresh_sessions_family_id ON user_refresh_sessions (family_id);
CREATE INDEX ix_user_refresh_sessions_id ON user_refresh_sessions (id);
CREATE INDEX ix_user_refresh_sessions_revoked_at ON user_refresh_sessions (revoked_at);

CREATE TABLE privileges (
	id SERIAL NOT NULL,
	code VARCHAR(100) NOT NULL,
	display_name VARCHAR(255),
	privilege_list_id INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(privilege_list_id) REFERENCES privilege_lists (id) ON DELETE SET NULL
);
CREATE UNIQUE INDEX ix_privileges_code ON privileges (code);
CREATE INDEX ix_privileges_id ON privileges (id);

CREATE TABLE assignments (
	id SERIAL NOT NULL,
	user_id INTEGER NOT NULL,
	role_id INTEGER NOT NULL,
	is_default BOOLEAN NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(role_id) REFERENCES roles (id) ON DELETE CASCADE,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT uq_user_role UNIQUE (user_id, role_id)
);
CREATE INDEX ix_assignments_id ON assignments (id);
CREATE INDEX ix_assignments_user_id ON assignments (user_id);
CREATE INDEX ix_assignments_role_id ON assignments (role_id);

CREATE TABLE agent_groups (
	id SERIAL NOT NULL,
	name VARCHAR NOT NULL,
	"order" INTEGER DEFAULT '0' NOT NULL,
	description TEXT DEFAULT '' NOT NULL,
	manager_user_id INTEGER,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(manager_user_id) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL
);
CREATE INDEX ix_agent_groups_manager_user_id ON agent_groups (manager_user_id);
CREATE INDEX ix_agent_groups_id ON agent_groups (id);

CREATE TABLE team_audit (
	id SERIAL NOT NULL,
	action VARCHAR(80) NOT NULL,
	details JSONB NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL
);

CREATE TABLE files (
	id UUID NOT NULL,
	name VARCHAR(512) NOT NULL,
	original_name VARCHAR(512),
	media_type VARCHAR(255) NOT NULL,
	size_bytes BIGINT NOT NULL,
	sha256 VARCHAR(64) NOT NULL,
	backend VARCHAR(80) NOT NULL,
	storage_key VARCHAR(1024) NOT NULL,
	purged_at TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	UNIQUE (backend, storage_key),
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT ck_files_size CHECK (size_bytes >= 0),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT ck_files_purged CHECK (purged_at IS NULL OR deleted_at IS NOT NULL),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL
);
CREATE INDEX ix_files_pending_purge ON files (id) WHERE deleted_at IS NOT NULL AND purged_at IS NULL;

CREATE TABLE desktop_mcp_relays (
	id UUID NOT NULL,
	service_id INTEGER NOT NULL,
	desktop_digest VARCHAR(64) NOT NULL,
	service_digest VARCHAR(64) NOT NULL,
	last_seen_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	UNIQUE (service_id),
	FOREIGN KEY(service_id) REFERENCES services (id) ON DELETE CASCADE
);

CREATE TABLE llm_inferences (
	id UUID NOT NULL,
	replay_of_id UUID,
	request JSONB NOT NULL,
	requester_user_id INTEGER,
	authority JSONB DEFAULT '{}'::jsonb NOT NULL,
	status VARCHAR(20) NOT NULL,
	generation INTEGER NOT NULL,
	revision INTEGER DEFAULT 1 NOT NULL,
	deadline_at TIMESTAMP WITH TIME ZONE,
	event_sequence INTEGER NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(replay_of_id) REFERENCES llm_inferences (id),
	FOREIGN KEY(requester_user_id) REFERENCES users (id)
);
CREATE INDEX ix_llm_inferences_replay_of_id ON llm_inferences (replay_of_id);
CREATE INDEX ix_llm_inferences_status ON llm_inferences (status);
CREATE INDEX ix_llm_inferences_requester_user_id ON llm_inferences (requester_user_id);

CREATE TABLE llm_user_budgets (
	user_id INTEGER NOT NULL,
	referrer_user_id INTEGER,
	session_limit NUMERIC(18, 6),
	weekly_limit NUMERIC(18, 6),
	monthly_limit NUMERIC(18, 6),
	weekly_reset_hour INTEGER DEFAULT '0' NOT NULL,
	session_started_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (user_id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	CONSTRAINT ck_llm_budget_reset_hour CHECK (weekly_reset_hour BETWEEN 0 AND 167),
	CONSTRAINT ck_llm_budget_other_referrer CHECK (referrer_user_id <> user_id),
	CONSTRAINT ck_llm_budget_nonnegative CHECK (session_limit >= 0 AND weekly_limit >= 0 AND monthly_limit >= 0),
	FOREIGN KEY(referrer_user_id) REFERENCES users (id) ON DELETE SET NULL
);
CREATE INDEX ix_llm_user_budgets_referrer_user_id ON llm_user_budgets (referrer_user_id);

CREATE TABLE llm_credit_requests (
	id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	reviewer_user_id INTEGER,
	period VARCHAR(12) NOT NULL,
	amount NUMERIC(18, 6) NOT NULL,
	status VARCHAR(12) DEFAULT 'pending' NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	reviewed_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	FOREIGN KEY(reviewer_user_id) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT ck_llm_credit_request_period CHECK (period IN ('session', 'weekly', 'monthly')),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	CONSTRAINT ck_llm_credit_request_amount CHECK (amount > 0),
	CONSTRAINT ck_llm_credit_request_status CHECK (status IN ('pending', 'approved', 'rejected'))
);
CREATE UNIQUE INDEX uq_llm_credit_pending ON llm_credit_requests (user_id, period) WHERE status = 'pending';
CREATE INDEX ix_llm_credit_requests_user_id ON llm_credit_requests (user_id);

CREATE TABLE llm_providers (
	id SERIAL NOT NULL,
	name VARCHAR(100) NOT NULL,
	catalog_code VARCHAR(100),
	provider_type VARCHAR(50) DEFAULT 'openai_compatible' NOT NULL,
	base_url VARCHAR(500) NOT NULL,
	api_key VARCHAR(500),
	management_api_key TEXT,
	user_id INTEGER,
	subscription_acknowledged BOOLEAN DEFAULT false NOT NULL,
	oauth_credentials TEXT,
	configuration JSONB DEFAULT '{}'::jsonb NOT NULL,
	transcription_base_url VARCHAR(500),
	max_concurrent_calls INTEGER,
	is_active BOOLEAN DEFAULT true NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT ck_llm_provider_concurrency_nonnegative CHECK (max_concurrent_calls >= 0),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE SET NULL
);
CREATE UNIQUE INDEX uq_llm_provider_catalog_code ON llm_providers (catalog_code) WHERE deleted_at IS NULL;
CREATE INDEX ix_llm_providers_user_id ON llm_providers (user_id);
CREATE UNIQUE INDEX uq_llm_provider_name ON llm_providers (name) WHERE deleted_at IS NULL;
CREATE INDEX ix_llm_providers_id ON llm_providers (id);

CREATE TABLE share_configs (
	id UUID NOT NULL,
	resource_kind VARCHAR(30) NOT NULL,
	global_access INTEGER DEFAULT '0' NOT NULL,
	group_access INTEGER DEFAULT '0' NOT NULL,
	revision INTEGER DEFAULT '1' NOT NULL,
	legacy_acl_hash VARCHAR(64),
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	CONSTRAINT ck_share_configs_access CHECK (global_access IN (0,1,2) AND group_access IN (0,1,2)),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT ck_share_configs_revision CHECK (revision > 0),
	UNIQUE (id, resource_kind),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT ck_share_configs_kind CHECK (resource_kind IN ('document','dataset','process')),
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL
);

CREATE TABLE service_function_state (
	id SERIAL NOT NULL,
	service_id INTEGER NOT NULL,
	function_name VARCHAR(2000) NOT NULL,
	enabled BOOLEAN NOT NULL,
	state VARCHAR(8),
	capability_kind VARCHAR(8) DEFAULT 'tool' NOT NULL,
	PRIMARY KEY (id),
	CONSTRAINT ck_service_capability_kind CHECK (capability_kind IN ('tool', 'resource', 'prompt')),
	FOREIGN KEY(service_id) REFERENCES services (id) ON DELETE CASCADE,
	CONSTRAINT uq_service_function UNIQUE (service_id, capability_kind, function_name),
	CONSTRAINT ck_service_function_state CHECK (state IS NULL OR state IN ('enabled', 'disabled', 'ask'))
);
CREATE INDEX ix_service_function_state_service_id ON service_function_state (service_id);
CREATE INDEX ix_service_function_state_id ON service_function_state (id);

CREATE TABLE plugin_events (
	id SERIAL NOT NULL,
	release_id INTEGER NOT NULL,
	user_id INTEGER,
	operation VARCHAR(16) NOT NULL,
	occurred_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	forced BOOLEAN NOT NULL,
	host_version TEXT,
	host_revision VARCHAR(64),
	host_identity VARCHAR(64),
	PRIMARY KEY (id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(release_id) REFERENCES plugin_releases (id)
);
CREATE INDEX ix_plugin_events_release_id ON plugin_events (release_id);

CREATE TABLE skill_categories (
	id SERIAL NOT NULL,
	label VARCHAR(255) NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL
);
CREATE UNIQUE INDEX ix_skill_categories_label ON skill_categories (label);
CREATE INDEX ix_skill_categories_id ON skill_categories (id);

CREATE TABLE harness_execution_configurations (
	id UUID NOT NULL,
	provider_code VARCHAR(100) NOT NULL,
	revision INTEGER NOT NULL,
	policy JSONB NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	UNIQUE (provider_code),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT ck_harness_execution_configuration_revision CHECK (revision >= 1),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL
);

CREATE TABLE harnesses (
	id UUID NOT NULL,
	name VARCHAR(200) NOT NULL,
	provider_code VARCHAR(100) NOT NULL,
	driver_code VARCHAR(100) NOT NULL,
	enabled BOOLEAN DEFAULT 'false' NOT NULL,
	base_url VARCHAR(2000),
	model VARCHAR(500),
	api_token_encrypted TEXT,
	revision INTEGER DEFAULT '1' NOT NULL,
	settings JSONB DEFAULT '{}'::jsonb NOT NULL,
	capabilities JSONB DEFAULT '[]'::jsonb NOT NULL,
	last_error TEXT,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	CONSTRAINT ck_harnesses_openai_messages_only CHECK (provider_code = 'openai_messages'),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT ck_harnesses_revision_positive CHECK (revision >= 1),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL
);
CREATE INDEX ix_harnesses_provider_code ON harnesses (provider_code);

CREATE TABLE process_run_events (
	id SERIAL NOT NULL,
	run_id UUID NOT NULL,
	event_id VARCHAR(255),
	source VARCHAR(50) NOT NULL,
	event_type VARCHAR(100) NOT NULL,
	payload JSONB DEFAULT '{}'::jsonb NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(run_id) REFERENCES process_runs (id) ON DELETE CASCADE
);
CREATE INDEX ix_process_run_events_run_id ON process_run_events (run_id);
CREATE UNIQUE INDEX uq_process_run_events_event ON process_run_events (run_id, event_id);
CREATE INDEX ix_process_run_events_event_type ON process_run_events (event_type);

CREATE TABLE process_start_jobs (
	id SERIAL NOT NULL,
	run_id UUID NOT NULL,
	status VARCHAR(20) DEFAULT 'pending' NOT NULL,
	attempts INTEGER DEFAULT '0' NOT NULL,
	available_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	locked_at TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(run_id) REFERENCES process_runs (id) ON DELETE CASCADE
);
CREATE INDEX ix_process_start_jobs_available_at ON process_start_jobs (available_at);
CREATE UNIQUE INDEX ix_process_start_jobs_run_id ON process_start_jobs (run_id);
CREATE INDEX ix_process_start_jobs_status ON process_start_jobs (status);

CREATE TABLE process_variable_changes (
	id BIGSERIAL NOT NULL,
	run_id UUID NOT NULL,
	occurrence_id UUID,
	name TEXT NOT NULL,
	origin VARCHAR(16) NOT NULL,
	previous JSONB,
	value JSONB,
	at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(occurrence_id) REFERENCES process_node_runs (id) ON DELETE CASCADE,
	FOREIGN KEY(run_id) REFERENCES process_runs (id) ON DELETE CASCADE
);
CREATE INDEX ix_process_variable_changes_occurrence_id ON process_variable_changes (occurrence_id);
CREATE INDEX ix_process_variable_changes_history ON process_variable_changes (run_id, name, id);

CREATE TABLE process_message_dispatches (
	id UUID NOT NULL,
	source_occurrence_id UUID NOT NULL,
	flow_key TEXT NOT NULL,
	route JSONB NOT NULL,
	payload JSONB,
	correlation VARCHAR(500),
	attempts INTEGER DEFAULT '0' NOT NULL,
	available_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	delivered_at TIMESTAMP WITH TIME ZONE,
	target_occurrence_id UUID,
	target_run_id UUID,
	PRIMARY KEY (id),
	FOREIGN KEY(source_occurrence_id) REFERENCES process_node_runs (id) ON DELETE CASCADE,
	FOREIGN KEY(target_occurrence_id) REFERENCES process_node_runs (id) ON DELETE SET NULL,
	UNIQUE (source_occurrence_id, flow_key),
	FOREIGN KEY(target_run_id) REFERENCES process_runs (id) ON DELETE SET NULL
);
CREATE INDEX ix_process_message_dispatches_target_occurrence_id ON process_message_dispatches (target_occurrence_id);
CREATE INDEX ix_process_message_dispatches_target_run_id ON process_message_dispatches (target_run_id);
CREATE INDEX ix_process_message_dispatches_pending ON process_message_dispatches (available_at, id) WHERE delivered_at IS NULL;
CREATE INDEX ix_process_message_dispatches_source_occurrence_id ON process_message_dispatches (source_occurrence_id);

CREATE TABLE process_signal_deliveries (
	id UUID NOT NULL,
	source_occurrence_id UUID NOT NULL,
	emission_index INTEGER DEFAULT 0 NOT NULL,
	target_occurrence_id UUID NOT NULL,
	target_node_key VARCHAR(255) NOT NULL,
	target_scope_key TEXT,
	reference JSONB NOT NULL,
	payload JSONB,
	emitted_at TIMESTAMP WITH TIME ZONE NOT NULL,
	settled_at TIMESTAMP WITH TIME ZONE,
	accepted BOOLEAN,
	PRIMARY KEY (id),
	FOREIGN KEY(target_occurrence_id) REFERENCES process_node_runs (id) ON DELETE CASCADE,
	FOREIGN KEY(source_occurrence_id) REFERENCES process_node_runs (id) ON DELETE CASCADE,
	UNIQUE (source_occurrence_id, emission_index, target_occurrence_id, target_node_key)
);
CREATE INDEX ix_process_signal_deliveries_target_occurrence_id ON process_signal_deliveries (target_occurrence_id);
CREATE INDEX ix_process_signal_deliveries_source_occurrence_id ON process_signal_deliveries (source_occurrence_id);
CREATE INDEX ix_process_signal_deliveries_pending ON process_signal_deliveries (emitted_at, id) WHERE settled_at IS NULL;

CREATE TABLE document_tag_icons (
	id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	name VARCHAR(100) NOT NULL,
	data TEXT NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(user_id) REFERENCES users (id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL
);
CREATE INDEX ix_document_tag_icons_user_id ON document_tag_icons (user_id);

CREATE TABLE memory_urls (
	id UUID NOT NULL,
	memory_node_id UUID NOT NULL,
	url TEXT NOT NULL,
	PRIMARY KEY (id),
	CONSTRAINT ck_memory_urls_nonempty CHECK (length(btrim(url)) > 0),
	FOREIGN KEY(memory_node_id) REFERENCES memory_items (id) ON DELETE CASCADE
);
CREATE INDEX ix_memory_urls_memory_node_id ON memory_urls (memory_node_id);
CREATE UNIQUE INDEX uq_memory_urls_node_url ON memory_urls (memory_node_id, url);

CREATE TABLE memory_associations (
	id UUID NOT NULL,
	item_a_id UUID NOT NULL,
	item_b_id UUID NOT NULL,
	score FLOAT DEFAULT '0' NOT NULL,
	observations INTEGER DEFAULT '0' NOT NULL,
	last_observed_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(item_b_id) REFERENCES memory_items (id) ON DELETE CASCADE,
	CONSTRAINT uq_memory_association_pair UNIQUE (item_a_id, item_b_id),
	FOREIGN KEY(item_a_id) REFERENCES memory_items (id) ON DELETE CASCADE,
	CONSTRAINT ck_memory_associations_not_self CHECK (item_a_id <> item_b_id)
);
CREATE INDEX ix_memory_associations_item_a_id ON memory_associations (item_a_id);
CREATE INDEX ix_memory_associations_item_b_id ON memory_associations (item_b_id);

CREATE TABLE memory_embedding_manifests (
	item_id UUID NOT NULL,
	source_fingerprint VARCHAR(64) NOT NULL,
	model_key VARCHAR(64) NOT NULL,
	index_version INTEGER NOT NULL,
	dimensions INTEGER NOT NULL,
	chunk_count INTEGER NOT NULL,
	source_word_count INTEGER NOT NULL,
	indexed_word_count INTEGER NOT NULL,
	indexed_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (item_id),
	FOREIGN KEY(item_id) REFERENCES memory_items (id) ON DELETE CASCADE,
	CONSTRAINT ck_memory_embedding_manifest_coverage CHECK (indexed_word_count >= 0 AND source_word_count >= indexed_word_count),
	CONSTRAINT ck_memory_embedding_manifest_shape CHECK (chunk_count > 0 AND dimensions > 0)
);

CREATE TABLE memory_embedding_chunks (
	id BIGSERIAL NOT NULL,
	item_id UUID NOT NULL,
	source_fingerprint VARCHAR(64) NOT NULL,
	model_key VARCHAR(64) NOT NULL,
	model_code VARCHAR(100) NOT NULL,
	dimensions INTEGER NOT NULL,
	chunk_index INTEGER NOT NULL,
	locator JSONB DEFAULT '{}'::jsonb NOT NULL,
	text TEXT NOT NULL,
	embedding public.vector NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	CONSTRAINT ck_memory_embedding_chunks_dimensions CHECK (dimensions > 0),
	FOREIGN KEY(item_id) REFERENCES memory_items (id) ON DELETE CASCADE,
	CONSTRAINT ck_memory_embedding_chunks_index CHECK (chunk_index >= 0),
	CONSTRAINT uq_memory_embedding_chunk_projection UNIQUE (item_id, source_fingerprint, model_key, chunk_index)
);
CREATE INDEX ix_memory_embedding_chunks_item_id ON memory_embedding_chunks (item_id);
CREATE INDEX ix_memory_embedding_chunks_current ON memory_embedding_chunks (model_key, dimensions, source_fingerprint, item_id);

CREATE TABLE memory_findings (
	id UUID NOT NULL,
	kind VARCHAR(30) NOT NULL,
	primary_item_id UUID NOT NULL,
	related_item_id UUID,
	primary_revision INTEGER NOT NULL,
	related_revision INTEGER,
	score FLOAT,
	threshold FLOAT NOT NULL,
	proposed_action VARCHAR(80) NOT NULL,
	status VARCHAR(20) DEFAULT 'pending' NOT NULL,
	fingerprint VARCHAR(64) NOT NULL,
	details JSONB DEFAULT '{}'::jsonb NOT NULL,
	detected_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	resolved_at TIMESTAMP WITH TIME ZONE,
	resolved_by INTEGER,
	PRIMARY KEY (id),
	UNIQUE (fingerprint),
	CONSTRAINT ck_memory_findings_status CHECK (status IN ('pending', 'applied', 'dismissed', 'obsolete', 'error')),
	CONSTRAINT ck_memory_findings_score CHECK (score IS NULL OR (score >= 0 AND score <= 1)),
	FOREIGN KEY(related_item_id) REFERENCES memory_items (id) ON DELETE CASCADE,
	CONSTRAINT ck_memory_findings_kind CHECK (kind IN ('duplicate', 'contradiction', 'aging')),
	CONSTRAINT ck_memory_findings_threshold CHECK (threshold >= 0 AND threshold <= 36500),
	FOREIGN KEY(resolved_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT ck_memory_findings_pair CHECK ((kind = 'aging' AND related_item_id IS NULL AND related_revision IS NULL) OR (kind IN ('duplicate', 'contradiction') AND related_item_id IS NOT NULL AND related_revision IS NOT NULL)),
	FOREIGN KEY(primary_item_id) REFERENCES memory_items (id) ON DELETE CASCADE
);
CREATE INDEX ix_memory_findings_primary_item_id ON memory_findings (primary_item_id);
CREATE INDEX ix_memory_findings_status ON memory_findings (status);
CREATE INDEX ix_memory_findings_related_status ON memory_findings (related_item_id, status);
CREATE INDEX ix_memory_findings_kind ON memory_findings (kind);
CREATE INDEX ix_memory_findings_item_status ON memory_findings (primary_item_id, status);
CREATE INDEX ix_memory_findings_related_item_id ON memory_findings (related_item_id);
CREATE INDEX ix_memory_findings_detected_at ON memory_findings (detected_at);

CREATE TABLE resource_index_contents (
	id UUID NOT NULL,
	analysis_key VARCHAR(64) NOT NULL,
	content_hash VARCHAR(64) NOT NULL,
	analysis_version INTEGER DEFAULT '1' NOT NULL,
	generated_summary TEXT NOT NULL,
	generated_keywords JSONB NOT NULL,
	embedding_model_key VARCHAR(64),
	suggested_topic_id UUID,
	document_kind VARCHAR(16),
	contact_evidence JSONB DEFAULT '[]' NOT NULL,
	order_key VARCHAR(64),
	order_role VARCHAR(16),
	order_evidence JSONB,
	PRIMARY KEY (id),
	UNIQUE (analysis_key),
	FOREIGN KEY(suggested_topic_id) REFERENCES topics (id) ON DELETE SET NULL
);
CREATE INDEX ix_resource_index_contents_order_key ON resource_index_contents (order_key);

CREATE TABLE dataset_tags (
	id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	parent_id UUID,
	name VARCHAR(100) NOT NULL,
	icon TEXT,
	position INTEGER NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(parent_id) REFERENCES dataset_tags (id) ON DELETE RESTRICT,
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL
);
CREATE INDEX ix_dataset_tags_parent_id ON dataset_tags (parent_id);
CREATE INDEX ix_dataset_tags_user_id ON dataset_tags (user_id);

CREATE TABLE goal_categories (
	id SERIAL NOT NULL,
	label VARCHAR(200) NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL
);
CREATE INDEX ix_goal_categories_created_by ON goal_categories (created_by);

CREATE TABLE lab_evaluation_datasets (
	purpose VARCHAR(20) DEFAULT 'work' NOT NULL,
	parameters JSONB DEFAULT '{}'::jsonb NOT NULL,
	id UUID NOT NULL,
	revision INTEGER DEFAULT '1' NOT NULL,
	mechanism VARCHAR(100) DEFAULT 'dispatcher' NOT NULL,
	name VARCHAR(300) NOT NULL,
	description TEXT DEFAULT '' NOT NULL,
	prompt_suffix TEXT,
	configuration JSONB DEFAULT '{}'::jsonb NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL
);
CREATE UNIQUE INDEX uq_lab_evaluation_datasets_active_name ON lab_evaluation_datasets (mechanism, name) WHERE deleted_at IS NULL;
CREATE INDEX ix_lab_evaluation_datasets_mechanism ON lab_evaluation_datasets (mechanism);

CREATE TABLE chat_desktop_screen_sessions (
	id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	web_family VARCHAR(36) NOT NULL,
	expires_at TIMESTAMP WITH TIME ZONE NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE
);
CREATE INDEX ix_chat_desktop_screen_sessions_expires_at ON chat_desktop_screen_sessions (expires_at);
CREATE INDEX ix_chat_desktop_screen_sessions_user_id ON chat_desktop_screen_sessions (user_id);

CREATE TABLE chat_emoji_usages (
	id SERIAL NOT NULL,
	user_id INTEGER NOT NULL,
	emoji VARCHAR(64) NOT NULL,
	usage_count INTEGER DEFAULT '1' NOT NULL,
	last_used_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	CONSTRAINT uq_chat_emoji_usage_user_emoji UNIQUE (user_id, emoji),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	CONSTRAINT ck_chat_emoji_usage_positive_count CHECK (usage_count > 0)
);
CREATE INDEX ix_chat_emoji_usages_user_id ON chat_emoji_usages (user_id);

CREATE TABLE chat_push_subscriptions (
	id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	endpoint_hash VARCHAR(64) NOT NULL,
	endpoint_encrypted TEXT NOT NULL,
	p256dh_encrypted TEXT NOT NULL,
	auth_encrypted TEXT NOT NULL,
	expiration_time TIMESTAMP WITH TIME ZONE,
	enabled BOOLEAN DEFAULT 'true' NOT NULL,
	failure_count INTEGER DEFAULT '0' NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	last_success_at TIMESTAMP WITH TIME ZONE,
	last_failure_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE
);
CREATE INDEX ix_chat_push_subscriptions_user_id ON chat_push_subscriptions (user_id);
CREATE INDEX ix_chat_push_subscriptions_enabled ON chat_push_subscriptions (enabled);
CREATE UNIQUE INDEX ix_chat_push_subscriptions_endpoint_hash ON chat_push_subscriptions (endpoint_hash);

CREATE TABLE role_privileges (
	role_id INTEGER NOT NULL,
	privilege_id INTEGER NOT NULL,
	PRIMARY KEY (role_id, privilege_id),
	FOREIGN KEY(role_id) REFERENCES roles (id) ON DELETE CASCADE,
	FOREIGN KEY(privilege_id) REFERENCES privileges (id) ON DELETE CASCADE
);

CREATE TABLE team_users (
	id SERIAL NOT NULL,
	team_id INTEGER NOT NULL,
	user_id INTEGER NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (team_id, user_id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	FOREIGN KEY(team_id) REFERENCES agent_groups (id) ON DELETE CASCADE
);
CREATE INDEX ix_team_users_team_id ON team_users (team_id);
CREATE INDEX ix_team_users_user_id ON team_users (user_id);

CREATE TABLE file_aliases (
	id UUID NOT NULL,
	uri TEXT NOT NULL,
	file_id UUID NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (uri),
	FOREIGN KEY(file_id) REFERENCES files (id)
);
CREATE INDEX ix_file_aliases_file_id ON file_aliases (file_id);

CREATE TABLE file_derivatives (
	id UUID NOT NULL,
	file_id UUID NOT NULL,
	namespace VARCHAR(80) NOT NULL,
	fingerprint VARCHAR(64) NOT NULL,
	payload JSONB NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(file_id) REFERENCES files (id) ON DELETE CASCADE,
	UNIQUE (file_id, namespace)
);
CREATE INDEX ix_file_derivatives_file_id ON file_derivatives (file_id);

CREATE TABLE desktop_mcp_requests (
	id UUID NOT NULL,
	relay_id UUID NOT NULL,
	session_key UUID NOT NULL,
	expires_at TIMESTAMP WITH TIME ZONE NOT NULL,
	message_ciphertext TEXT,
	claimed BOOLEAN NOT NULL,
	response_ciphertext TEXT,
	PRIMARY KEY (id),
	FOREIGN KEY(relay_id) REFERENCES desktop_mcp_relays (id) ON DELETE CASCADE
);
CREATE INDEX ix_desktop_mcp_requests_relay_id ON desktop_mcp_requests (relay_id);
CREATE INDEX ix_desktop_mcp_requests_expires_at ON desktop_mcp_requests (expires_at);

CREATE TABLE llm_inference_attempts (
	id UUID NOT NULL,
	inference_id UUID NOT NULL,
	number INTEGER NOT NULL,
	status VARCHAR(20) NOT NULL,
	lease_token UUID,
	lease_expires_at TIMESTAMP WITH TIME ZONE,
	started_at TIMESTAMP WITH TIME ZONE,
	completed_at TIMESTAMP WITH TIME ZONE,
	result JSONB,
	final_sequence INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(inference_id) REFERENCES llm_inferences (id),
	UNIQUE (inference_id, number)
);
CREATE INDEX ix_llm_inference_attempts_inference_id ON llm_inference_attempts (inference_id);
CREATE INDEX ix_llm_inference_attempts_lease_expires_at ON llm_inference_attempts (lease_expires_at);

CREATE TABLE llm_credit_grants (
	id UUID NOT NULL,
	request_id UUID,
	user_id INTEGER NOT NULL,
	granted_by_user_id INTEGER,
	period VARCHAR(12) NOT NULL,
	amount NUMERIC(18, 6) NOT NULL,
	window_start TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (request_id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	CONSTRAINT ck_llm_credit_grant_amount CHECK (amount > 0),
	FOREIGN KEY(granted_by_user_id) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(request_id) REFERENCES llm_credit_requests (id) ON DELETE SET NULL,
	CONSTRAINT ck_llm_credit_grant_period CHECK (period IN ('session', 'weekly', 'monthly'))
);
CREATE INDEX ix_llm_credit_grant_window ON llm_credit_grants (user_id, period, window_start);

CREATE TABLE llms (
	id SERIAL NOT NULL,
	llm_provider_id INTEGER NOT NULL,
	code VARCHAR(100) NOT NULL,
	llm_name VARCHAR(200) NOT NULL,
	label VARCHAR(200) NOT NULL,
	resource_type VARCHAR(30) DEFAULT 'model' NOT NULL,
	primary_capability VARCHAR(50) DEFAULT 'chat' NOT NULL,
	service_capabilities JSONB DEFAULT '["chat"]'::jsonb NOT NULL,
	pricing JSONB DEFAULT '{}'::jsonb NOT NULL,
	context_length INTEGER,
	cost_per_input_token FLOAT,
	cost_per_cached_input_token FLOAT,
	cost_per_output_token FLOAT,
	pricing_auto_update BOOLEAN DEFAULT true NOT NULL,
	pricing_updated_at TIMESTAMP WITH TIME ZONE,
	pricing_last_attempt_at TIMESTAMP WITH TIME ZONE,
	pricing_refresh_error VARCHAR(30),
	pricing_provenance JSONB DEFAULT '{}'::jsonb NOT NULL,
	is_subscription BOOLEAN DEFAULT false NOT NULL,
	input_text BOOLEAN DEFAULT true NOT NULL,
	input_image BOOLEAN DEFAULT false NOT NULL,
	input_file BOOLEAN DEFAULT false NOT NULL,
	input_video BOOLEAN DEFAULT false NOT NULL,
	input_audio BOOLEAN DEFAULT false NOT NULL,
	output_text BOOLEAN DEFAULT true NOT NULL,
	output_image BOOLEAN DEFAULT false NOT NULL,
	output_file BOOLEAN DEFAULT false NOT NULL,
	output_video BOOLEAN DEFAULT false NOT NULL,
	output_audio BOOLEAN DEFAULT false NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(llm_provider_id) REFERENCES llm_providers (id) ON DELETE CASCADE,
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL
);
CREATE UNIQUE INDEX uq_llm_provider_model ON llms (llm_provider_id, llm_name) WHERE deleted_at IS NULL;
CREATE INDEX ix_llms_code ON llms (code);
CREATE INDEX ix_llms_id ON llms (id);
CREATE INDEX ix_llms_llm_provider_id ON llms (llm_provider_id);
CREATE INDEX ix_llms_primary_capability ON llms (primary_capability);
CREATE UNIQUE INDEX uq_llm_code ON llms (code) WHERE deleted_at IS NULL;

CREATE TABLE process_run_files (
	id UUID NOT NULL,
	run_id UUID NOT NULL,
	file_id UUID,
	uri TEXT NOT NULL,
	name VARCHAR(512),
	description TEXT,
	origin_uri TEXT,
	position INTEGER DEFAULT '0' NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(file_id) REFERENCES files (id) ON DELETE RESTRICT,
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(run_id) REFERENCES process_runs (id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX uq_process_run_files_uri ON process_run_files (run_id, uri) WHERE deleted_at IS NULL;
CREATE INDEX ix_process_run_files_run_id ON process_run_files (run_id);
CREATE INDEX ix_process_run_files_file_id ON process_run_files (file_id);

CREATE TABLE document_sharing_intents (
	share_id UUID NOT NULL,
	global_access INTEGER DEFAULT '0' NOT NULL,
	group_access INTEGER DEFAULT '0' NOT NULL,
	grants JSONB DEFAULT '[]' NOT NULL,
	PRIMARY KEY (share_id),
	FOREIGN KEY(share_id) REFERENCES share_configs (id) ON DELETE CASCADE,
	CONSTRAINT ck_document_sharing_intents_access CHECK (global_access IN (0,1,2) AND group_access IN (0,1,2))
);

CREATE TABLE document_tags (
	id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	parent_id UUID,
	name VARCHAR(100) NOT NULL,
	icon TEXT,
	position INTEGER DEFAULT '0' NOT NULL,
	lock_version INTEGER DEFAULT '1' NOT NULL,
	memory_item_id UUID,
	share_id UUID NOT NULL,
	share_kind VARCHAR(30) NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	UNIQUE (memory_item_id),
	UNIQUE (share_id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT fk_document_tags_share_kind FOREIGN KEY(share_id, share_kind) REFERENCES share_configs (id, resource_kind) DEFERRABLE INITIALLY DEFERRED,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(memory_item_id) REFERENCES memory_items (id) ON DELETE SET NULL,
	FOREIGN KEY(user_id) REFERENCES users (id),
	CONSTRAINT ck_document_tags_share_kind CHECK (share_kind = 'document'),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(share_id) REFERENCES share_configs (id) ON DELETE RESTRICT,
	FOREIGN KEY(parent_id) REFERENCES document_tags (id)
);
CREATE INDEX ix_document_tags_user_id ON document_tags (user_id);
CREATE INDEX ix_document_tags_parent_id ON document_tags (parent_id);

CREATE TABLE resource_index_sources (
	id UUID NOT NULL,
	source_kind VARCHAR(24) NOT NULL,
	source_key UUID NOT NULL,
	uri TEXT NOT NULL,
	fingerprint VARCHAR(64) NOT NULL,
	content_id UUID NOT NULL,
	topic_id UUID,
	PRIMARY KEY (id),
	UNIQUE (source_kind, source_key),
	FOREIGN KEY(topic_id) REFERENCES topics (id) ON DELETE SET NULL,
	FOREIGN KEY(content_id) REFERENCES resource_index_contents (id)
);
CREATE INDEX ix_resource_index_sources_topic_id ON resource_index_sources (topic_id);
CREATE INDEX ix_resource_index_sources_uri ON resource_index_sources (uri);
CREATE INDEX ix_resource_index_sources_content_id ON resource_index_sources (content_id);

CREATE TABLE resource_index_passages (
	id UUID NOT NULL,
	content_id UUID NOT NULL,
	position INTEGER NOT NULL,
	locator JSONB NOT NULL,
	text TEXT NOT NULL,
	search_vector TSVECTOR GENERATED ALWAYS AS (to_tsvector('simple'::regconfig, text)) STORED NOT NULL,
	search_vector_folded TSVECTOR GENERATED ALWAYS AS (to_tsvector('simple'::regconfig, replace(replace(regexp_replace(normalize(lower(text), NFKD) COLLATE "C", '[̀-͎͐-ͯ҃-֑҇-ֽֿׁ-ׂׄ-ׇׅؐ-ًؚ-ٰٟۖ-ۜ۟-ۤۧ-۪ۨ-ܑۭܰ-݊߫-߽߳ࠖ-࠙ࠛ-ࠣࠥ-ࠧࠩ-࡙࠭-࡛ࢗ-࢟࣊-ࣣ࣡-़्ࣿ॑-়਼઼଼఼্੍્୍்్ౕ॔৾-಼್഻ౖ-഼്්ุ-ฺ่-๋ຸ-຺່-໋༘-ཱ༹༙༵༷-ིེུ-ཽྀྂ-྄྆-့္࿆྇-်ႍ፝-᜔፟-᜕᜴្᤹ᢩ៝-᤻ᨗ-᩠ᨘ᩵-᩿᩼᪰-᪽ᪿ-᬴᭄ᫎ᭫-᮪᭳-᯦᮫᯲-᰷᯳᳐-᳔᳒-᳢᳠-᳨᳭᳴᳸-᳹᷀-᷿⃐-⃥⃜⃡-⃰⳯-⵿⳱ⷠ-〪ⷿ-゙〯-゚꙯ꙴ-꙽ꚞ-ꚟ꛰-꠆꠬꣄꛱꣠-꤫꣱-꦳꥓꧀꤭ꪰꪲ-ꪴꪷ-ꪸꪾ-꫶꯭ﬞ꪿꫁︠-𐇽𐋠︯𐍶-𐨍𐍺𐨏𐨸-𐨿𐨺𐫥-𐫦𐴤-𐴧𐵩-𐵭𐺫-𐻽𐺬-𐻿𐽆-𐽐𐾂-𑁆𑁰𑁿𑂹𐾅-𑂺𑄀-𑄳𑄂-𑅳𑇊𑄴𑇀𑈵-𑈶𑋩-𑌻𑋪-𑌼𑍍𑍦-𑍬𑍰-𑏎𑍴-𑑆𑏐𑑂𑓂𑑞-𑓃𑖿-𑗀𑘿𑚶-𑚷𑜫𑠹-𑠺𑤽-𑥃𑵂𑤾𑧠𑨴𑩇𑪙𑰿𑵄-𑵅𑶗𑽁-𖫰𑽂𖄯-𖫴𖬰-𖿰𖬶-𛲞𖿱𝅥-𝅩𝅭-𝅲𝅻-𝆂𝆅-𝆋𝆪-𝆭𝉂-𝉄𞀀-𞀆𞀈-𞀘𞀛-𞀡𞀣-𞀤𞀦-𞀪𞂏𞄰-𞄶𞊮𞋬-𞋯𞓬-𞓯𞗮-𞗯𞣐-𞣖𞥄-𞥊]', '', 'g'), 'ß', 'ss'), 'ς', 'σ'))) STORED NOT NULL,
	embedding public.vector,
	PRIMARY KEY (id),
	UNIQUE (content_id, position),
	FOREIGN KEY(content_id) REFERENCES resource_index_contents (id) ON DELETE CASCADE
);
CREATE INDEX ix_resource_index_passages_content_id ON resource_index_passages (content_id);
CREATE INDEX ix_resource_index_passages_search ON resource_index_passages USING gin (search_vector);
CREATE INDEX ix_resource_index_passages_search_folded ON resource_index_passages USING gin (search_vector_folded);

CREATE TABLE lab_evaluation_cases (
	categories JSONB DEFAULT '[]'::jsonb NOT NULL,
	id UUID NOT NULL,
	revision INTEGER DEFAULT '1' NOT NULL,
	dataset_id UUID NOT NULL,
	derived_from_case_id UUID,
	source_task_id UUID,
	source_task_revision INTEGER,
	name VARCHAR(400) NOT NULL,
	enabled BOOLEAN DEFAULT 'true' NOT NULL,
	readiness VARCHAR(20) DEFAULT 'ready' NOT NULL,
	input_data JSONB DEFAULT '{"variable_value": ""}'::jsonb NOT NULL,
	expected_output JSONB DEFAULT '{}'::jsonb NOT NULL,
	reference JSONB DEFAULT '{}'::jsonb NOT NULL,
	source_capture JSONB DEFAULT '{}'::jsonb NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(dataset_id) REFERENCES lab_evaluation_datasets (id) ON DELETE CASCADE,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(derived_from_case_id) REFERENCES lab_evaluation_cases (id) ON DELETE SET NULL,
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL
);
CREATE INDEX ix_lab_evaluation_cases_readiness ON lab_evaluation_cases (readiness);
CREATE INDEX ix_lab_evaluation_cases_source_task_id ON lab_evaluation_cases (source_task_id);
CREATE INDEX ix_lab_evaluation_cases_derived_from_case_id ON lab_evaluation_cases (derived_from_case_id);
CREATE INDEX ix_lab_evaluation_cases_dataset_id ON lab_evaluation_cases (dataset_id);
CREATE INDEX ix_lab_evaluation_cases_dataset_created ON lab_evaluation_cases (dataset_id, created_at);

CREATE TABLE llm_inference_commands (
	id UUID NOT NULL,
	inference_id UUID NOT NULL,
	attempt_id UUID NOT NULL,
	action VARCHAR(20) NOT NULL,
	expected_revision INTEGER,
	applied_at TIMESTAMP WITH TIME ZONE,
	replay_id UUID,
	created_at TIMESTAMP WITH TIME ZONE NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(attempt_id) REFERENCES llm_inference_attempts (id),
	FOREIGN KEY(inference_id) REFERENCES llm_inferences (id),
	FOREIGN KEY(replay_id) REFERENCES llm_inferences (id)
);
CREATE INDEX ix_llm_inference_commands_attempt_id ON llm_inference_commands (attempt_id);
CREATE INDEX ix_llm_inference_commands_inference_id ON llm_inference_commands (inference_id);

CREATE TABLE llm_profiles (
	decision_fallback_policy VARCHAR(24) DEFAULT 'text_on_failure' NOT NULL,
	id SERIAL NOT NULL,
	code VARCHAR(100) NOT NULL,
	label VARCHAR(100) NOT NULL,
	is_default_fallback BOOLEAN DEFAULT false NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE NOT NULL,
	text_ultra_low_llm_id INTEGER,
	text_low_llm_id INTEGER,
	text_standard_llm_id INTEGER,
	text_high_llm_id INTEGER,
	text_ultra_low_reasoning_effort VARCHAR(20),
	text_low_reasoning_effort VARCHAR(20),
	text_standard_reasoning_effort VARCHAR(20),
	text_high_reasoning_effort VARCHAR(20),
	vision_llm_id INTEGER,
	document_llm_id INTEGER,
	audio_llm_id INTEGER,
	video_llm_id INTEGER,
	image_llm_id INTEGER,
	sound_generation_llm_id INTEGER,
	music_generation_llm_id INTEGER,
	video_generation_llm_id INTEGER,
	transcription_llm_id INTEGER,
	vector_llm_id INTEGER,
	decision_llm_id INTEGER,
	PRIMARY KEY (id),
	UNIQUE (code),
	FOREIGN KEY(vector_llm_id) REFERENCES llms (id),
	FOREIGN KEY(video_generation_llm_id) REFERENCES llms (id),
	FOREIGN KEY(sound_generation_llm_id) REFERENCES llms (id),
	FOREIGN KEY(video_llm_id) REFERENCES llms (id),
	FOREIGN KEY(document_llm_id) REFERENCES llms (id),
	FOREIGN KEY(text_high_llm_id) REFERENCES llms (id),
	FOREIGN KEY(text_low_llm_id) REFERENCES llms (id),
	FOREIGN KEY(decision_llm_id) REFERENCES llms (id),
	FOREIGN KEY(transcription_llm_id) REFERENCES llms (id),
	FOREIGN KEY(music_generation_llm_id) REFERENCES llms (id),
	FOREIGN KEY(image_llm_id) REFERENCES llms (id),
	FOREIGN KEY(audio_llm_id) REFERENCES llms (id),
	FOREIGN KEY(vision_llm_id) REFERENCES llms (id),
	FOREIGN KEY(text_standard_llm_id) REFERENCES llms (id),
	FOREIGN KEY(text_ultra_low_llm_id) REFERENCES llms (id)
);
CREATE UNIQUE INDEX uq_llm_profiles_default_fallback ON llm_profiles (is_default_fallback) WHERE is_default_fallback;
CREATE INDEX ix_llm_profiles_id ON llm_profiles (id);

CREATE TABLE resource_index_links (
	id UUID NOT NULL,
	source_id UUID NOT NULL,
	target_id UUID NOT NULL,
	relation VARCHAR(40) NOT NULL,
	state VARCHAR(16) NOT NULL,
	evidence JSONB NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(target_id) REFERENCES resource_index_sources (id) ON DELETE CASCADE,
	UNIQUE (source_id, target_id, relation),
	FOREIGN KEY(source_id) REFERENCES resource_index_sources (id) ON DELETE CASCADE,
	CONSTRAINT ck_resource_index_link_distinct CHECK (source_id <> target_id),
	CONSTRAINT ck_resource_index_link_state CHECK (state IN ('proposed', 'confirmed'))
);
CREATE INDEX ix_resource_index_links_source_id ON resource_index_links (source_id);
CREATE INDEX ix_resource_index_links_target_id ON resource_index_links (target_id);

CREATE TABLE agents (
	id SERIAL NOT NULL,
	user_id INTEGER NOT NULL,
	authorization_version INTEGER DEFAULT '0' NOT NULL,
	memory_item_id UUID,
	title_id INTEGER NOT NULL,
	first_name VARCHAR NOT NULL,
	last_name VARCHAR NOT NULL,
	personality TEXT,
	job_description TEXT,
	job_title VARCHAR,
	agent_driver VARCHAR(50) DEFAULT 'internal' NOT NULL,
	task_harness_id UUID,
	avatar BYTEA,
	profile_id INTEGER,
	fallback_profile_id INTEGER,
	voice VARCHAR(512),
	code VARCHAR(50) NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT fk_agents_profile_id FOREIGN KEY(profile_id) REFERENCES llm_profiles (id) ON DELETE SET NULL,
	FOREIGN KEY(title_id) REFERENCES titles (id),
	CONSTRAINT fk_agents_user_id FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE RESTRICT,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT fk_agents_fallback_profile_id FOREIGN KEY(fallback_profile_id) REFERENCES llm_profiles (id) ON DELETE SET NULL
);
CREATE INDEX ix_agents_fallback_profile_id ON agents (fallback_profile_id);
CREATE UNIQUE INDEX ix_agents_code ON agents (code);
CREATE INDEX ix_agents_id ON agents (id);
CREATE INDEX ix_agents_task_harness_id ON agents (task_harness_id);
CREATE UNIQUE INDEX ix_agents_memory_item_id ON agents (memory_item_id);
CREATE INDEX ix_agents_user_id ON agents (user_id);
CREATE INDEX ix_agents_profile_id ON agents (profile_id);

CREATE TABLE user_llm_preferences (
	id SERIAL NOT NULL,
	user_id INTEGER NOT NULL,
	profile_id INTEGER,
	voice_llm_id INTEGER,
	voice_mode VARCHAR(20) DEFAULT 'tts' NOT NULL,
	voice_code VARCHAR(300),
	PRIMARY KEY (id),
	FOREIGN KEY(profile_id) REFERENCES llm_profiles (id) ON DELETE SET NULL,
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	FOREIGN KEY(voice_llm_id) REFERENCES llms (id) ON DELETE SET NULL
);
CREATE UNIQUE INDEX ix_user_llm_preferences_user_id ON user_llm_preferences (user_id);

CREATE TABLE runtime_action_permissions (
	id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	approver_user_id INTEGER NOT NULL,
	runtime VARCHAR(50) NOT NULL,
	capability_name VARCHAR(255) NOT NULL,
	allowed BOOLEAN DEFAULT 'true' NOT NULL,
	configuration_fingerprint VARCHAR(64) NOT NULL,
	policy_version INTEGER NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	revoked_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE RESTRICT,
	FOREIGN KEY(approver_user_id) REFERENCES users (id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX uq_runtime_action_permission_scope ON runtime_action_permissions (agent_id, runtime, capability_name) WHERE revoked_at IS NULL;
CREATE INDEX ix_runtime_action_permissions_agent_id ON runtime_action_permissions (agent_id);

CREATE TABLE agent_teams (
	id SERIAL NOT NULL,
	agent_id INTEGER NOT NULL,
	team_id INTEGER NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(team_id) REFERENCES agent_groups (id) ON DELETE CASCADE,
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE,
	UNIQUE (agent_id, team_id)
);
CREATE INDEX ix_agent_teams_agent_id ON agent_teams (agent_id);
CREATE INDEX ix_agent_teams_team_id ON agent_teams (team_id);

CREATE TABLE share_grants (
	id UUID NOT NULL,
	share_id UUID NOT NULL,
	agent_id INTEGER,
	user_id INTEGER,
	team_id INTEGER,
	can_write BOOLEAN DEFAULT 'false' NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	FOREIGN KEY(share_id) REFERENCES share_configs (id) ON DELETE CASCADE,
	UNIQUE (share_id, user_id),
	FOREIGN KEY(team_id) REFERENCES agent_groups (id) ON DELETE CASCADE,
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE,
	CONSTRAINT ck_share_grants_principal CHECK (num_nonnulls(agent_id,user_id,team_id) = 1),
	UNIQUE (share_id, team_id),
	UNIQUE (share_id, agent_id)
);
CREATE INDEX ix_share_grants_team_id ON share_grants (team_id);
CREATE INDEX ix_share_grants_user_id ON share_grants (user_id);
CREATE INDEX ix_share_grants_share_id ON share_grants (share_id);
CREATE INDEX ix_share_grants_agent_id ON share_grants (agent_id);

CREATE TABLE share_effective_access (
	id SERIAL NOT NULL,
	share_id UUID NOT NULL,
	agent_id INTEGER,
	user_id INTEGER,
	can_write BOOLEAN NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	CONSTRAINT ck_share_effective_beneficiary CHECK (num_nonnulls(agent_id,user_id) = 1),
	FOREIGN KEY(share_id) REFERENCES share_configs (id) ON DELETE CASCADE,
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE,
	UNIQUE (user_id, share_id),
	UNIQUE (agent_id, share_id)
);
CREATE INDEX ix_share_effective_access_share_id ON share_effective_access (share_id);

CREATE TABLE connections (
	id SERIAL NOT NULL,
	service_id INTEGER NOT NULL,
	agent_id INTEGER NOT NULL,
	active BOOLEAN NOT NULL,
	singleton_key INTEGER DEFAULT '0',
	PRIMARY KEY (id),
	FOREIGN KEY(service_id) REFERENCES services (id),
	CONSTRAINT ck_connection_singleton_key CHECK (singleton_key IS NULL OR singleton_key = 0),
	FOREIGN KEY(agent_id) REFERENCES agents (id),
	CONSTRAINT uq_connection_agent_service UNIQUE (service_id, agent_id, singleton_key)
);
CREATE INDEX ix_connections_service_id ON connections (service_id);
CREATE INDEX ix_connections_agent_id ON connections (agent_id);
CREATE INDEX ix_connections_id ON connections (id);

CREATE TABLE skills (
	id SERIAL NOT NULL,
	code VARCHAR(100) NOT NULL,
	label VARCHAR(255) NOT NULL,
	owner_agent_id INTEGER,
	creator_agent_id INTEGER,
	revision INTEGER DEFAULT '1' NOT NULL,
	system BOOLEAN DEFAULT 'false' NOT NULL,
	enabled BOOLEAN DEFAULT 'true' NOT NULL,
	global_enabled BOOLEAN DEFAULT 'false' NOT NULL,
	learning_key UUID,
	learning_origin_code VARCHAR(100),
	learning_positive_weight FLOAT DEFAULT '0' NOT NULL,
	learning_negative_weight FLOAT DEFAULT '0' NOT NULL,
	learning_evidence_count INTEGER DEFAULT '0' NOT NULL,
	learning_score FLOAT DEFAULT '0.5' NOT NULL,
	learning_last_evidence_at TIMESTAMP WITH TIME ZONE,
	category_id INTEGER,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	UNIQUE (learning_key),
	CONSTRAINT ck_skill_revision CHECK (revision >= 1),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(category_id) REFERENCES skill_categories (id) ON DELETE SET NULL,
	CONSTRAINT ck_skill_learning_counts CHECK (learning_positive_weight >= 0 AND learning_negative_weight >= 0 AND learning_evidence_count >= 0 AND learning_score BETWEEN 0 AND 1),
	FOREIGN KEY(owner_agent_id) REFERENCES agents (id),
	CONSTRAINT ck_skill_private_package CHECK (owner_agent_id IS NULL OR (NOT system AND NOT global_enabled AND category_id IS NULL)),
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(creator_agent_id) REFERENCES agents (id)
);
CREATE INDEX ix_skills_creator_agent_id ON skills (creator_agent_id);
CREATE UNIQUE INDEX uq_skill_personal_code ON skills (owner_agent_id, code) WHERE owner_agent_id IS NOT NULL;
CREATE INDEX ix_skills_id ON skills (id);
CREATE INDEX ix_skills_code ON skills (code);
CREATE INDEX ix_skills_category_id ON skills (category_id);
CREATE UNIQUE INDEX uq_skill_generic_code ON skills (code) WHERE owner_agent_id IS NULL;
CREATE INDEX ix_skills_owner_agent_id ON skills (owner_agent_id);

CREATE TABLE agent_skill_categories (
	id SERIAL NOT NULL,
	agent_id INTEGER NOT NULL,
	category_id INTEGER NOT NULL,
	active BOOLEAN,
	PRIMARY KEY (id),
	FOREIGN KEY(category_id) REFERENCES skill_categories (id) ON DELETE CASCADE,
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE,
	CONSTRAINT uq_agent_skill_category UNIQUE (agent_id, category_id)
);
CREATE INDEX ix_agent_skill_categories_agent_id ON agent_skill_categories (agent_id);
CREATE INDEX ix_agent_skill_categories_category_id ON agent_skill_categories (category_id);
CREATE INDEX ix_agent_skill_categories_id ON agent_skill_categories (id);

CREATE TABLE agent_harnesses (
	id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	harness_id UUID,
	provider_code VARCHAR(100) DEFAULT 'openai_messages' NOT NULL,
	lifecycle_status VARCHAR(30) DEFAULT 'absent' NOT NULL,
	revision INTEGER DEFAULT '1' NOT NULL,
	runtime_base_url VARCHAR(2000),
	runtime_model VARCHAR(500),
	runtime_token_encrypted TEXT,
	capabilities JSONB DEFAULT '[]'::jsonb NOT NULL,
	provider_metadata JSONB DEFAULT '{}'::jsonb NOT NULL,
	last_error TEXT,
	PRIMARY KEY (id),
	CONSTRAINT fk_agent_harnesses_harness_id FOREIGN KEY(harness_id) REFERENCES harnesses (id) ON DELETE RESTRICT,
	CONSTRAINT fk_agent_harnesses_agent_id FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE,
	CONSTRAINT ck_agent_harnesses_lifecycle_status CHECK (lifecycle_status IN ('absent', 'provisioning', 'ready', 'deprovisioning', 'error')),
	CONSTRAINT ck_agent_harnesses_revision_positive CHECK (revision >= 1),
	CONSTRAINT uq_agent_harnesses_agent_id UNIQUE (agent_id),
	CONSTRAINT ck_agent_harnesses_selection_kind CHECK ((provider_code = 'openai_messages' AND harness_id IS NOT NULL) OR (provider_code <> 'openai_messages' AND harness_id IS NULL))
);
CREATE INDEX ix_agent_harnesses_harness_id ON agent_harnesses (harness_id);
CREATE INDEX ix_agent_harnesses_agent_id ON agent_harnesses (agent_id);

CREATE TABLE documents (
	id UUID NOT NULL,
	topic_id UUID,
	title VARCHAR(500) NOT NULL,
	provider_code VARCHAR(80) NOT NULL,
	resource_id VARCHAR(1024) NOT NULL,
	content TEXT,
	file_id UUID,
	storage_kind VARCHAR(10) DEFAULT 'text' NOT NULL,
	creation_key VARCHAR(255),
	creation_fingerprint VARCHAR(64),
	revision INTEGER DEFAULT '1' NOT NULL,
	document_format VARCHAR(80) DEFAULT 'text' NOT NULL,
	content_type VARCHAR(50) DEFAULT 'text' NOT NULL,
	media_type VARCHAR(255) DEFAULT 'text/html' NOT NULL,
	content_profile_version INTEGER,
	format_version INTEGER DEFAULT '1' NOT NULL,
	filename VARCHAR(500),
	thumbnail_id UUID,
	content_hash VARCHAR(64) NOT NULL,
	size_bytes BIGINT DEFAULT '0' NOT NULL,
	visibility VARCHAR(20) DEFAULT 'private' NOT NULL,
	read_only BOOLEAN DEFAULT 'false' NOT NULL,
	owner_agent_id INTEGER,
	owner_user_id INTEGER,
	lock_version INTEGER DEFAULT '1' NOT NULL,
	keywords JSONB DEFAULT '[]' NOT NULL,
	metadata JSONB DEFAULT '{}' NOT NULL,
	deletion_protected BOOLEAN DEFAULT 'false' NOT NULL,
	valid_from TIMESTAMP WITH TIME ZONE,
	valid_until TIMESTAMP WITH TIME ZONE,
	temporal JSONB,
	last_accessed_at TIMESTAMP WITH TIME ZONE,
	access_count INTEGER DEFAULT '0' NOT NULL,
	search_text TEXT DEFAULT '' NOT NULL,
	search_vector TSVECTOR GENERATED ALWAYS AS (setweight(to_tsvector('simple'::regconfig, coalesce(title, '')), 'A') || setweight(to_tsvector('simple'::regconfig, coalesce(keywords::text, '')), 'B') || setweight(to_tsvector('simple'::regconfig, coalesce(search_text, '')), 'C')) STORED NOT NULL,
	summary_provider_code VARCHAR(80) DEFAULT 'native' NOT NULL,
	summary_resource_id VARCHAR(1024) DEFAULT '' NOT NULL,
	summary_content TEXT DEFAULT '',
	summary_media_type VARCHAR(50) DEFAULT 'text/html' NOT NULL,
	summary_content_hash VARCHAR(64) DEFAULT 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855' NOT NULL,
	summary_size_bytes BIGINT DEFAULT '0' NOT NULL,
	summary_generated BOOLEAN DEFAULT 'false' NOT NULL,
	summary_pending BOOLEAN DEFAULT 'false' NOT NULL,
	summary_source_text TEXT,
	share_id UUID NOT NULL,
	share_kind VARCHAR(30) NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	UNIQUE (creation_key),
	UNIQUE (share_id),
	FOREIGN KEY(owner_user_id) REFERENCES users (id) ON DELETE RESTRICT,
	CONSTRAINT ck_documents_content_type CHECK ((document_format IN ('data', 'dataset') AND content_type='text' AND media_type='application/json' AND content_profile_version IS NULL) OR (document_format='process' AND content_type='text' AND media_type='application/bpmn+xml' AND content_profile_version IS NULL) OR document_format NOT IN ('data','dataset','process')),
	FOREIGN KEY(file_id) REFERENCES files (id) ON DELETE RESTRICT,
	CONSTRAINT fk_documents_share_kind FOREIGN KEY(share_id, share_kind) REFERENCES share_configs (id, resource_kind) DEFERRABLE INITIALLY DEFERRED,
	CONSTRAINT ck_documents_format CHECK (length(document_format) BETWEEN 1 AND 80),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT ck_documents_storage CHECK (storage_kind IN ('text','file') AND ((storage_kind='text' AND file_id IS NULL) OR (storage_kind='file' AND file_id IS NOT NULL AND content IS NULL))),
	FOREIGN KEY(share_id) REFERENCES share_configs (id) ON DELETE RESTRICT,
	FOREIGN KEY(owner_agent_id) REFERENCES agents (id) ON DELETE RESTRICT,
	FOREIGN KEY(topic_id) REFERENCES topics (id) ON DELETE SET NULL,
	CONSTRAINT ck_documents_text CHECK (content_type IN ('text', 'binary')),
	CONSTRAINT ck_documents_visibility CHECK (visibility IN ('private', 'shared')),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT ck_documents_share_kind CHECK (share_kind = 'document'),
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL
);
CREATE INDEX ix_documents_owner_user_id ON documents (owner_user_id);
CREATE INDEX ix_documents_search_vector_gin ON documents USING gin (search_vector);
CREATE INDEX ix_documents_topic_id ON documents (topic_id);
CREATE INDEX ix_documents_owner_agent_id ON documents (owner_agent_id);
CREATE INDEX ix_documents_summary_pending ON documents (summary_pending);
CREATE INDEX ix_documents_native_content ON documents (resource_id) WHERE provider_code = 'native' AND content IS NOT NULL;
CREATE INDEX ix_documents_file_id ON documents (file_id);

CREATE TABLE memory_graph_views (
	id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	agent_id INTEGER NOT NULL,
	context_key VARCHAR(64) NOT NULL,
	revision INTEGER DEFAULT '0' NOT NULL,
	preferences JSONB DEFAULT '{}' NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (user_id, agent_id, context_key),
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE,
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE
);
CREATE INDEX ix_memory_graph_views_agent_id ON memory_graph_views (agent_id);
CREATE INDEX ix_memory_graph_views_user_id ON memory_graph_views (user_id);

CREATE TABLE memory_links (
	id UUID NOT NULL,
	source_item_id UUID NOT NULL,
	target_item_id UUID NOT NULL,
	relation_type VARCHAR(80) NOT NULL,
	confidence FLOAT DEFAULT '1' NOT NULL,
	suggested BOOLEAN DEFAULT 'false' NOT NULL,
	created_by_agent_id INTEGER,
	projection_key VARCHAR(100),
	projection_version INTEGER,
	metadata JSONB DEFAULT '{}'::jsonb NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by_agent_id) REFERENCES agents (id) ON DELETE SET NULL,
	FOREIGN KEY(source_item_id) REFERENCES memory_items (id) ON DELETE CASCADE,
	CONSTRAINT ck_memory_links_projection_identity CHECK ((projection_key IS NULL AND projection_version IS NULL) OR (projection_key IS NOT NULL AND projection_version > 0)),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT ck_memory_links_not_self CHECK (source_item_id <> target_item_id),
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT uq_memory_link_edge UNIQUE (source_item_id, target_item_id, relation_type),
	FOREIGN KEY(target_item_id) REFERENCES memory_items (id) ON DELETE CASCADE
);
CREATE INDEX ix_memory_links_target_item_id ON memory_links (target_item_id);
CREATE INDEX ix_memory_links_created_by_agent_id ON memory_links (created_by_agent_id);
CREATE INDEX ix_memory_links_relation_type ON memory_links (relation_type);
CREATE INDEX ix_memory_links_projection_key ON memory_links (projection_key);
CREATE INDEX ix_memory_links_source_item_id ON memory_links (source_item_id);
CREATE INDEX ix_memory_links_suggested ON memory_links (suggested);

CREATE TABLE memory_context_nodes (
	id UUID NOT NULL,
	owner_agent_id INTEGER NOT NULL,
	context_kind VARCHAR(50) NOT NULL,
	context_key VARCHAR(64) NOT NULL,
	title VARCHAR(500) NOT NULL,
	channel VARCHAR(100) DEFAULT '' NOT NULL,
	metadata JSONB DEFAULT '{}'::jsonb NOT NULL,
	activity_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	CONSTRAINT ck_memory_context_nodes_kind CHECK (context_kind IN ('conversation')),
	CONSTRAINT uq_memory_context_node_key UNIQUE (owner_agent_id, context_kind, context_key),
	FOREIGN KEY(owner_agent_id) REFERENCES agents (id) ON DELETE CASCADE
);
CREATE INDEX ix_memory_context_nodes_activity_at ON memory_context_nodes (activity_at);
CREATE INDEX ix_memory_context_nodes_owner_agent_id ON memory_context_nodes (owner_agent_id);
CREATE INDEX ix_memory_context_nodes_context_kind ON memory_context_nodes (context_kind);

CREATE TABLE memory_contact_items (
	id UUID NOT NULL,
	owner_agent_id INTEGER NOT NULL,
	contact_item_id UUID NOT NULL,
	item_id UUID NOT NULL,
	source_kind VARCHAR(80) NOT NULL,
	source_ref VARCHAR(1024) NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(contact_item_id) REFERENCES memory_items (id) ON DELETE CASCADE,
	CONSTRAINT uq_memory_contact_item_memory UNIQUE (item_id),
	FOREIGN KEY(item_id) REFERENCES memory_items (id) ON DELETE CASCADE,
	FOREIGN KEY(owner_agent_id) REFERENCES agents (id) ON DELETE CASCADE,
	CONSTRAINT ck_memory_contact_item_distinct CHECK (contact_item_id <> item_id)
);
CREATE INDEX ix_memory_contact_items_owner_agent_id ON memory_contact_items (owner_agent_id);
CREATE INDEX ix_memory_contact_items_item_id ON memory_contact_items (item_id);
CREATE INDEX ix_memory_contact_items_contact_item_id ON memory_contact_items (contact_item_id);

CREATE TABLE memory_contact_identities (
	id UUID NOT NULL,
	owner_agent_id INTEGER NOT NULL,
	contact_item_id UUID NOT NULL,
	identity_kind VARCHAR(30) NOT NULL,
	namespace VARCHAR(512) NOT NULL,
	external_id VARCHAR(512) NOT NULL,
	display_name VARCHAR(500) DEFAULT '' NOT NULL,
	galaris_user_id INTEGER,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(contact_item_id) REFERENCES memory_items (id) ON DELETE CASCADE,
	CONSTRAINT ck_memory_contact_identity_shape CHECK ((identity_kind = 'galaris_user' AND namespace = 'galaris' AND galaris_user_id IS NOT NULL) OR (identity_kind = 'messenger' AND galaris_user_id IS NULL)),
	FOREIGN KEY(galaris_user_id) REFERENCES users (id) ON DELETE CASCADE,
	FOREIGN KEY(owner_agent_id) REFERENCES agents (id) ON DELETE CASCADE,
	CONSTRAINT uq_memory_contact_identity_address UNIQUE (owner_agent_id, identity_kind, namespace, external_id),
	CONSTRAINT ck_memory_contact_identity_kind CHECK (identity_kind IN ('messenger', 'galaris_user'))
);
CREATE INDEX ix_memory_contact_identities_identity_kind ON memory_contact_identities (identity_kind);
CREATE INDEX ix_memory_contact_identities_contact_item_id ON memory_contact_identities (contact_item_id);
CREATE INDEX ix_memory_contact_identities_owner_agent_id ON memory_contact_identities (owner_agent_id);
CREATE INDEX ix_memory_contact_identities_galaris_user_id ON memory_contact_identities (galaris_user_id);
CREATE UNIQUE INDEX uq_memory_contact_identity_galaris_user ON memory_contact_identities (owner_agent_id, galaris_user_id) WHERE galaris_user_id IS NOT NULL;

CREATE TABLE memory_topic_contact_scopes (
	id UUID NOT NULL,
	owner_agent_id INTEGER NOT NULL,
	topic_item_id UUID NOT NULL,
	contact_item_id UUID NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(topic_item_id) REFERENCES memory_items (id) ON DELETE CASCADE,
	CONSTRAINT uq_memory_topic_contact_scope UNIQUE (owner_agent_id, topic_item_id, contact_item_id),
	CONSTRAINT ck_memory_topic_contact_scope_distinct CHECK (topic_item_id <> contact_item_id),
	FOREIGN KEY(contact_item_id) REFERENCES memory_items (id) ON DELETE CASCADE,
	FOREIGN KEY(owner_agent_id) REFERENCES agents (id) ON DELETE CASCADE
);
CREATE INDEX ix_memory_topic_contact_scopes_contact_item_id ON memory_topic_contact_scopes (contact_item_id);
CREATE INDEX ix_memory_topic_contact_scopes_topic_item_id ON memory_topic_contact_scopes (topic_item_id);
CREATE INDEX ix_memory_topic_contact_scopes_owner_agent_id ON memory_topic_contact_scopes (owner_agent_id);

CREATE TABLE memory_candidates (
	id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	action VARCHAR(20) DEFAULT 'create' NOT NULL,
	target_item_id UUID,
	title VARCHAR(500) NOT NULL,
	content TEXT NOT NULL,
	keywords JSONB DEFAULT '[]'::jsonb NOT NULL,
	source_kind VARCHAR(80) NOT NULL,
	source_ref VARCHAR(1024) NOT NULL,
	status VARCHAR(20) DEFAULT 'pending' NOT NULL,
	idempotency_key VARCHAR(128) NOT NULL,
	metadata JSONB DEFAULT '{}'::jsonb NOT NULL,
	reviewed_at TIMESTAMP WITH TIME ZONE,
	reviewed_by INTEGER,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	UNIQUE (idempotency_key),
	CONSTRAINT ck_memory_candidates_status CHECK (status IN ('pending', 'accepted', 'rejected', 'merged')),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(reviewed_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT ck_memory_candidates_action CHECK (action IN ('create', 'update', 'link', 'contradict', 'skip')),
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE,
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(target_item_id) REFERENCES memory_items (id) ON DELETE SET NULL
);
CREATE INDEX ix_memory_candidates_source_kind ON memory_candidates (source_kind);
CREATE INDEX ix_memory_candidates_action ON memory_candidates (action);
CREATE INDEX ix_memory_candidates_status ON memory_candidates (status);
CREATE INDEX ix_memory_candidates_target_item_id ON memory_candidates (target_item_id);
CREATE INDEX ix_memory_candidates_agent_id ON memory_candidates (agent_id);

CREATE TABLE contact_discovery_jobs (
	id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	source_kind VARCHAR(40) NOT NULL,
	source_ref VARCHAR(200) NOT NULL,
	observation_key VARCHAR(64) NOT NULL,
	coordinate JSONB NOT NULL,
	context JSONB NOT NULL,
	status VARCHAR(20) DEFAULT 'pending' NOT NULL,
	attempts INTEGER DEFAULT '0' NOT NULL,
	available_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	lease_token UUID,
	lease_expires_at TIMESTAMP WITH TIME ZONE,
	prepared JSONB,
	contact_item_id UUID,
	cost FLOAT DEFAULT '0' NOT NULL,
	last_error TEXT,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(contact_item_id) REFERENCES memory_items (id),
	CONSTRAINT ck_contact_discovery_status CHECK (status IN ('pending','running','retry','success','ignored','unresolved','error')),
	CONSTRAINT ck_contact_discovery_attempts CHECK (attempts >= 0),
	CONSTRAINT uq_contact_discovery_observation UNIQUE (agent_id, observation_key),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(agent_id) REFERENCES agents (id)
);
CREATE INDEX ix_contact_discovery_jobs_contact_item_id ON contact_discovery_jobs (contact_item_id);
CREATE INDEX ix_contact_discovery_queue ON contact_discovery_jobs (status, available_at);
CREATE INDEX ix_contact_discovery_jobs_agent_id ON contact_discovery_jobs (agent_id);

CREATE TABLE file_owners (
	id UUID NOT NULL,
	file_id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (file_id),
	FOREIGN KEY(file_id) REFERENCES files (id),
	FOREIGN KEY(agent_id) REFERENCES agents (id)
);
CREATE INDEX ix_file_owners_agent_id ON file_owners (agent_id);

CREATE TABLE file_operation_memos (
	id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	key VARCHAR(64) NOT NULL,
	expires_at TIMESTAMP WITH TIME ZONE NOT NULL,
	result JSONB NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE,
	CONSTRAINT uq_file_operation_memo UNIQUE (agent_id, key)
);
CREATE INDEX ix_file_operation_memos_expires_at ON file_operation_memos (expires_at);
CREATE INDEX ix_file_operation_memos_agent_id ON file_operation_memos (agent_id);

CREATE TABLE datasets (
	id UUID NOT NULL,
	topic_id UUID,
	owner_agent_id INTEGER,
	owner_user_id INTEGER,
	title VARCHAR(500) NOT NULL,
	content TEXT NOT NULL,
	summary_content TEXT,
	summary_generated BOOLEAN DEFAULT 'false' NOT NULL,
	summary_pending BOOLEAN DEFAULT 'false' NOT NULL,
	summary_source_text TEXT,
	revision INTEGER DEFAULT '1' NOT NULL,
	lock_version INTEGER DEFAULT '1' NOT NULL,
	global_access INTEGER DEFAULT '0' NOT NULL,
	group_access INTEGER DEFAULT '0' NOT NULL,
	read_only BOOLEAN DEFAULT 'false' NOT NULL,
	keywords JSONB DEFAULT '[]' NOT NULL,
	metadata JSONB DEFAULT '{}' NOT NULL,
	creation_key VARCHAR(255),
	creation_fingerprint VARCHAR(64),
	share_id UUID NOT NULL,
	share_kind VARCHAR(30) NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	UNIQUE (creation_key),
	UNIQUE (share_id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT fk_datasets_share_kind FOREIGN KEY(share_id, share_kind) REFERENCES share_configs (id, resource_kind) DEFERRABLE INITIALLY DEFERRED,
	FOREIGN KEY(owner_user_id) REFERENCES users (id) ON DELETE RESTRICT,
	FOREIGN KEY(topic_id) REFERENCES topics (id) ON DELETE SET NULL,
	CONSTRAINT ck_datasets_share_kind CHECK (share_kind = 'dataset'),
	CONSTRAINT ck_datasets_access_levels CHECK (global_access IN (0,1,2) AND group_access IN (0,1,2)),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT ck_datasets_revisions CHECK (revision > 0 AND lock_version > 0),
	FOREIGN KEY(share_id) REFERENCES share_configs (id) ON DELETE RESTRICT,
	FOREIGN KEY(owner_agent_id) REFERENCES agents (id) ON DELETE RESTRICT,
	CONSTRAINT ck_datasets_owner CHECK (owner_agent_id IS NULL OR owner_user_id IS NULL),
	CONSTRAINT ck_datasets_access_exclusive CHECK (global_access = 0 OR group_access = 0)
);
CREATE INDEX ix_datasets_owner_user_id ON datasets (owner_user_id);
CREATE INDEX ix_datasets_summary_pending ON datasets (summary_pending);
CREATE INDEX ix_datasets_owner_agent_id ON datasets (owner_agent_id);
CREATE INDEX ix_datasets_topic_id ON datasets (topic_id);

CREATE TABLE messenger_users (
	id UUID NOT NULL,
	service_id INTEGER NOT NULL,
	agent_id INTEGER,
	galaris_user_id INTEGER,
	external_id VARCHAR(512) NOT NULL,
	display_name VARCHAR(500) DEFAULT '' NOT NULL,
	is_ai BOOLEAN DEFAULT 'false' NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT uq_messenger_user_tool_external UNIQUE (service_id, external_id),
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE SET NULL,
	CONSTRAINT ck_messenger_user_agent_is_ai CHECK (agent_id IS NULL OR is_ai),
	CONSTRAINT uq_messenger_user_tool_galaris_user UNIQUE (service_id, galaris_user_id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(galaris_user_id) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(service_id) REFERENCES services (id) ON DELETE RESTRICT
);
CREATE INDEX ix_messenger_users_agent_id ON messenger_users (agent_id);
CREATE INDEX ix_messenger_users_is_ai ON messenger_users (is_ai);
CREATE INDEX ix_messenger_users_service_id ON messenger_users (service_id);
CREATE INDEX ix_messenger_users_galaris_user_id ON messenger_users (galaris_user_id);

CREATE TABLE agent_mcp_tokens (
	id SERIAL NOT NULL,
	agent_id INTEGER NOT NULL,
	label VARCHAR(100),
	token_encrypted VARCHAR NOT NULL,
	token_hash VARCHAR(64) NOT NULL,
	enabled BOOLEAN NOT NULL,
	hidden BOOLEAN DEFAULT 'false' NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX ix_agent_mcp_tokens_token_hash ON agent_mcp_tokens (token_hash);
CREATE INDEX ix_agent_mcp_tokens_id ON agent_mcp_tokens (id);
CREATE INDEX ix_agent_mcp_tokens_agent_id ON agent_mcp_tokens (agent_id);

CREATE TABLE hermes_agent_configs (
	agent_id INTEGER NOT NULL,
	url VARCHAR,
	api_key TEXT,
	model VARCHAR DEFAULT 'hermes-agent' NOT NULL,
	use_galaris_llm BOOLEAN DEFAULT 'true' NOT NULL,
	api_port INTEGER,
	dashboard_enabled BOOLEAN DEFAULT 'false' NOT NULL,
	dashboard_port INTEGER,
	dashboard_username VARCHAR,
	dashboard_password_hash TEXT,
	config TEXT,
	compose TEXT,
	mcp_token TEXT,
	data_env JSONB DEFAULT '{}'::jsonb NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (agent_id),
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE
);

CREATE TABLE hermes_session_bindings (
	id SERIAL NOT NULL,
	agent_id INTEGER NOT NULL,
	scope_hash VARCHAR(64) NOT NULL,
	message_platform VARCHAR(100) NOT NULL,
	conversation_key TEXT NOT NULL,
	session_id VARCHAR(256) NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	CONSTRAINT uq_hermes_session_binding_scope UNIQUE (agent_id, scope_hash),
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE
);
CREATE INDEX ix_hermes_session_bindings_agent_id ON hermes_session_bindings (agent_id);
CREATE INDEX ix_hermes_session_bindings_id ON hermes_session_bindings (id);

CREATE TABLE runtime_run_grants (
	id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	token_id INTEGER NOT NULL,
	credential_hash VARCHAR(64) NOT NULL,
	actor_key VARCHAR(64) DEFAULT '' NOT NULL,
	context_fingerprint VARCHAR(64) DEFAULT '' NOT NULL,
	runtime VARCHAR(50) NOT NULL,
	context_key VARCHAR(255) NOT NULL,
	run_key UUID NOT NULL,
	attempt_key UUID,
	target_ref VARCHAR(255) NOT NULL,
	target_revision VARCHAR(100) NOT NULL,
	active BOOLEAN DEFAULT 'true' NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	expires_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	UNIQUE (credential_hash),
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE,
	FOREIGN KEY(token_id) REFERENCES agent_mcp_tokens (id) ON DELETE CASCADE
);
CREATE INDEX ix_runtime_run_grants_context_key ON runtime_run_grants (context_key);
CREATE INDEX ix_runtime_run_grants_agent_id ON runtime_run_grants (agent_id);

CREATE TABLE connection_params (
	id SERIAL NOT NULL,
	connection_id INTEGER NOT NULL,
	param_name VARCHAR(100) NOT NULL,
	param_value TEXT,
	PRIMARY KEY (id),
	CONSTRAINT uq_connection_param UNIQUE (connection_id, param_name),
	FOREIGN KEY(connection_id) REFERENCES connections (id) ON DELETE CASCADE
);
CREATE INDEX ix_connection_params_connection_id ON connection_params (connection_id);
CREATE INDEX idx_conn_param_lookup ON connection_params (param_name, param_value);
CREATE INDEX ix_connection_params_param_name ON connection_params (param_name);
CREATE INDEX ix_connection_params_id ON connection_params (id);

CREATE TABLE connection_function_state (
	id SERIAL NOT NULL,
	connection_id INTEGER NOT NULL,
	function_name VARCHAR(2000) NOT NULL,
	enabled BOOLEAN NOT NULL,
	state VARCHAR(8),
	capability_kind VARCHAR(8) DEFAULT 'tool' NOT NULL,
	PRIMARY KEY (id),
	CONSTRAINT ck_connection_function_state CHECK (state IS NULL OR state IN ('enabled', 'disabled', 'ask')),
	CONSTRAINT uq_connection_function UNIQUE (connection_id, capability_kind, function_name),
	FOREIGN KEY(connection_id) REFERENCES connections (id) ON DELETE CASCADE,
	CONSTRAINT ck_connection_capability_kind CHECK (capability_kind IN ('tool', 'resource', 'prompt'))
);
CREATE INDEX ix_connection_function_state_id ON connection_function_state (id);
CREATE INDEX ix_connection_function_state_connection_id ON connection_function_state (connection_id);

CREATE TABLE connection_oauth (
	connection_id INTEGER NOT NULL,
	"grant" TEXT,
	calendar_grant TEXT,
	pending TEXT,
	state_hash VARCHAR(64),
	expires_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (connection_id),
	UNIQUE (state_hash),
	FOREIGN KEY(connection_id) REFERENCES connections (id) ON DELETE CASCADE
);

CREATE TABLE skill_ownership_releases (
	id UUID NOT NULL,
	skill_id INTEGER NOT NULL,
	actor_agent_id INTEGER,
	actor_user_id INTEGER,
	owner_agent_id INTEGER NOT NULL,
	direction VARCHAR(16) DEFAULT 'release' NOT NULL,
	source_code VARCHAR(100) NOT NULL,
	target_code VARCHAR(100) NOT NULL,
	requested_code VARCHAR(100),
	expected_revision INTEGER NOT NULL,
	result_revision INTEGER NOT NULL,
	PRIMARY KEY (id),
	CONSTRAINT ck_skill_ownership_direction CHECK (direction IN ('release', 'assign')),
	FOREIGN KEY(owner_agent_id) REFERENCES agents (id),
	FOREIGN KEY(actor_agent_id) REFERENCES agents (id),
	CONSTRAINT ck_skill_release_actor CHECK ((actor_agent_id IS NULL) <> (actor_user_id IS NULL)),
	FOREIGN KEY(actor_user_id) REFERENCES users (id),
	FOREIGN KEY(skill_id) REFERENCES skills (id)
);
CREATE INDEX ix_skill_ownership_releases_skill_id ON skill_ownership_releases (skill_id);

CREATE TABLE agent_skills (
	id SERIAL NOT NULL,
	agent_id INTEGER NOT NULL,
	skill_id INTEGER NOT NULL,
	active BOOLEAN,
	PRIMARY KEY (id),
	CONSTRAINT uq_agent_skill UNIQUE (agent_id, skill_id),
	FOREIGN KEY(skill_id) REFERENCES skills (id) ON DELETE CASCADE,
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE
);
CREATE INDEX ix_agent_skills_agent_id ON agent_skills (agent_id);
CREATE INDEX ix_agent_skills_id ON agent_skills (id);
CREATE INDEX ix_agent_skills_skill_id ON agent_skills (skill_id);

CREATE TABLE skill_learning_evidences (
	id UUID NOT NULL,
	skill_id INTEGER NOT NULL,
	source_ref VARCHAR(300) NOT NULL,
	source_fingerprint VARCHAR(64) NOT NULL,
	operation VARCHAR(20) NOT NULL,
	polarity VARCHAR(10) NOT NULL,
	weight FLOAT NOT NULL,
	confidence FLOAT NOT NULL,
	evidence_refs JSONB DEFAULT '[]' NOT NULL,
	rationale TEXT NOT NULL,
	instruction_digest VARCHAR(64) NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	CONSTRAINT ck_skill_learning_evidence_operation CHECK (operation IN ('CREATE', 'REINFORCE', 'REVISE', 'WEAKEN')),
	CONSTRAINT ck_skill_learning_evidence_weight CHECK (weight > 0 AND confidence >= 0 AND confidence <= 1),
	FOREIGN KEY(skill_id) REFERENCES skills (id) ON DELETE CASCADE,
	CONSTRAINT ck_skill_learning_evidence_polarity CHECK (polarity IN ('positive', 'negative')),
	CONSTRAINT uq_skill_learning_evidence_source UNIQUE (skill_id, source_fingerprint)
);
CREATE INDEX ix_skill_learning_source ON skill_learning_evidences (skill_id, source_ref);
CREATE INDEX ix_skill_learning_evidences_skill_id ON skill_learning_evidences (skill_id);

CREATE TABLE calendar_feeds (
	id SERIAL NOT NULL,
	connection_id INTEGER NOT NULL,
	label VARCHAR(200) NOT NULL,
	owner_label VARCHAR(200),
	source_kind VARCHAR(16) DEFAULT 'ical' NOT NULL,
	timezone VARCHAR(80) DEFAULT 'Europe/Paris' NOT NULL,
	is_default BOOLEAN DEFAULT 'false' NOT NULL,
	active BOOLEAN DEFAULT 'true' NOT NULL,
	writable BOOLEAN DEFAULT 'false' NOT NULL,
	actions_enabled BOOLEAN DEFAULT 'true' NOT NULL,
	url_encrypted TEXT,
	source_root_encrypted TEXT,
	username_encrypted TEXT,
	password_encrypted TEXT,
	sync_token_encrypted TEXT,
	remote_etag VARCHAR(500),
	source_revision INTEGER DEFAULT '1' NOT NULL,
	initialized BOOLEAN DEFAULT 'false' NOT NULL,
	sync_requested BOOLEAN DEFAULT 'true' NOT NULL,
	sync_interval_hours INTEGER DEFAULT '2' NOT NULL,
	next_sync_at TIMESTAMP WITH TIME ZONE,
	failure_count INTEGER DEFAULT '0' NOT NULL,
	lease_token UUID,
	lease_expires_at TIMESTAMP WITH TIME ZONE,
	last_synced_at TIMESTAMP WITH TIME ZONE,
	last_checked_at TIMESTAMP WITH TIME ZONE,
	last_error VARCHAR(500),
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(connection_id) REFERENCES connections (id),
	CONSTRAINT ck_calendar_feed_source_kind CHECK (source_kind IN ('internal', 'ical', 'caldav', 'google', 'microsoft', 'icloud')),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT ck_calendar_feed_sync_interval CHECK (sync_interval_hours BETWEEN 1 AND 8760)
);
CREATE INDEX ix_calendar_feeds_due ON calendar_feeds (active, sync_requested, last_synced_at);
CREATE UNIQUE INDEX uq_calendar_default_connection ON calendar_feeds (connection_id) WHERE is_default AND deleted_at IS NULL;
CREATE INDEX ix_calendar_feeds_connection_id ON calendar_feeds (connection_id);

CREATE TABLE process_definitions (
	id SERIAL NOT NULL,
	agent_id INTEGER,
	service_id INTEGER NOT NULL,
	engine_process_id VARCHAR(255) NOT NULL,
	label VARCHAR(255) NOT NULL,
	description TEXT,
	code VARCHAR(255),
	document_id UUID,
	bpmn_xml TEXT,
	revision INTEGER DEFAULT '1' NOT NULL,
	lock_version INTEGER DEFAULT '1' NOT NULL,
	owner_user_id INTEGER,
	global_access INTEGER DEFAULT '0' NOT NULL,
	group_access INTEGER DEFAULT '0' NOT NULL,
	archived BOOLEAN DEFAULT 'false' NOT NULL,
	share_id UUID NOT NULL,
	share_kind VARCHAR(30) NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	UNIQUE (code),
	UNIQUE (document_id),
	UNIQUE (share_id),
	CONSTRAINT ck_process_definition_exclusive_owner CHECK (agent_id IS NULL OR owner_user_id IS NULL),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(share_id) REFERENCES share_configs (id) ON DELETE RESTRICT,
	FOREIGN KEY(document_id) REFERENCES documents (id) ON DELETE RESTRICT,
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE SET NULL,
	CONSTRAINT ck_process_definition_versions CHECK (revision > 0 AND lock_version > 0),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT ck_process_definition_native_storage CHECK (bpmn_xml IS NULL OR (code IS NOT NULL AND document_id IS NULL)),
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT fk_process_definitions_share_kind FOREIGN KEY(share_id, share_kind) REFERENCES share_configs (id, resource_kind) DEFERRABLE INITIALLY DEFERRED,
	FOREIGN KEY(owner_user_id) REFERENCES users (id),
	CONSTRAINT ck_process_definition_access CHECK (global_access IN (0,1,2) AND group_access IN (0,1,2)),
	FOREIGN KEY(service_id) REFERENCES services (id) ON DELETE RESTRICT,
	CONSTRAINT ck_process_definitions_share_kind CHECK (share_kind = 'process')
);
CREATE INDEX ix_process_definitions_agent_id ON process_definitions (agent_id);
CREATE INDEX ix_process_definitions_owner_user_id ON process_definitions (owner_user_id);
CREATE UNIQUE INDEX uq_process_definitions_active_engine_process ON process_definitions (service_id, engine_process_id) WHERE deleted_at IS NULL;
CREATE INDEX ix_process_definitions_service_id ON process_definitions (service_id);
CREATE INDEX ix_process_definitions_engine_process_id ON process_definitions (engine_process_id);

CREATE TABLE document_tag_assignments (
	id UUID NOT NULL,
	tag_id UUID NOT NULL,
	document_id UUID NOT NULL,
	position INTEGER DEFAULT '0' NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(document_id) REFERENCES documents (id),
	FOREIGN KEY(tag_id) REFERENCES document_tags (id),
	UNIQUE (tag_id, document_id)
);
CREATE INDEX ix_document_tag_assignments_document_id ON document_tag_assignments (document_id);
CREATE INDEX ix_document_tag_assignments_tag_id ON document_tag_assignments (tag_id);

CREATE TABLE document_nesting (
	id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	document_id UUID NOT NULL,
	parent_document_id UUID NOT NULL,
	position INTEGER DEFAULT '0' NOT NULL,
	PRIMARY KEY (id),
	CONSTRAINT ck_document_nesting_not_self CHECK (document_id <> parent_document_id),
	FOREIGN KEY(parent_document_id) REFERENCES documents (id) ON DELETE CASCADE,
	FOREIGN KEY(user_id) REFERENCES users (id),
	FOREIGN KEY(document_id) REFERENCES documents (id) ON DELETE CASCADE,
	UNIQUE (user_id, document_id)
);
CREATE INDEX ix_document_nesting_document_id ON document_nesting (document_id);
CREATE INDEX ix_document_nesting_user_parent ON document_nesting (user_id, parent_document_id);
CREATE INDEX ix_document_nesting_parent_document_id ON document_nesting (parent_document_id);
CREATE INDEX ix_document_nesting_user_id ON document_nesting (user_id);

CREATE TABLE document_icons (
	id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	document_id UUID NOT NULL,
	icon TEXT,
	PRIMARY KEY (id),
	FOREIGN KEY(user_id) REFERENCES users (id),
	FOREIGN KEY(document_id) REFERENCES documents (id),
	UNIQUE (user_id, document_id)
);
CREATE INDEX ix_document_icons_user_id ON document_icons (user_id);
CREATE INDEX ix_document_icons_document_id ON document_icons (document_id);

CREATE TABLE document_app_grants (
	id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	document_id UUID NOT NULL,
	dataset_id UUID NOT NULL,
	app_key VARCHAR(40) NOT NULL,
	alias VARCHAR(40) NOT NULL,
	document_revision INTEGER NOT NULL,
	access VARCHAR(5),
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(dataset_id) REFERENCES documents (id),
	FOREIGN KEY(user_id) REFERENCES users (id),
	UNIQUE (user_id, document_id, app_key, alias),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(document_id) REFERENCES documents (id),
	CHECK (access IS NULL OR access IN ('read', 'write'))
);
CREATE INDEX ix_document_app_grants_document_id ON document_app_grants (document_id);
CREATE INDEX ix_document_app_grants_user_id ON document_app_grants (user_id);
CREATE INDEX ix_document_app_grants_dataset_id ON document_app_grants (dataset_id);

CREATE TABLE document_app_write_budgets (
	id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	dataset_id UUID NOT NULL,
	window_start TIMESTAMP WITH TIME ZONE NOT NULL,
	writes INTEGER NOT NULL,
	bytes_written INTEGER NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (user_id, dataset_id),
	FOREIGN KEY(dataset_id) REFERENCES documents (id),
	FOREIGN KEY(user_id) REFERENCES users (id)
);
CREATE INDEX ix_document_app_write_budgets_dataset_id ON document_app_write_budgets (dataset_id);
CREATE INDEX ix_document_app_write_budgets_user_id ON document_app_write_budgets (user_id);

CREATE TABLE document_list_positions (
	id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	document_id UUID NOT NULL,
	position INTEGER DEFAULT '0' NOT NULL,
	at_root BOOLEAN DEFAULT 'false' NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(document_id) REFERENCES documents (id),
	FOREIGN KEY(user_id) REFERENCES users (id),
	UNIQUE (user_id, document_id)
);
CREATE INDEX ix_document_list_positions_document_id ON document_list_positions (document_id);
CREATE INDEX ix_document_list_positions_user_id ON document_list_positions (user_id);

CREATE TABLE document_attachments (
	id UUID NOT NULL,
	document_id UUID NOT NULL,
	memory_item_id UUID,
	active BOOLEAN DEFAULT 'true' NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(memory_item_id) REFERENCES memory_items (id) ON DELETE SET NULL,
	FOREIGN KEY(document_id) REFERENCES documents (id)
);
CREATE INDEX ix_document_attachments_document_id ON document_attachments (document_id);
CREATE INDEX ix_document_attachments_memory_item_id ON document_attachments (memory_item_id);

CREATE TABLE document_urls (
	id UUID NOT NULL,
	document_id UUID NOT NULL,
	url TEXT NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (document_id, url),
	CONSTRAINT ck_document_urls_nonempty CHECK (length(btrim(url)) > 0),
	FOREIGN KEY(document_id) REFERENCES documents (id) ON DELETE CASCADE
);
CREATE INDEX ix_document_urls_document_id ON document_urls (document_id);

CREATE TABLE memory_graph_positions (
	id UUID NOT NULL,
	view_id UUID NOT NULL,
	node_key UUID NOT NULL,
	x FLOAT NOT NULL,
	y FLOAT NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (view_id, node_key),
	FOREIGN KEY(view_id) REFERENCES memory_graph_views (id) ON DELETE CASCADE
);
CREATE INDEX ix_memory_graph_positions_view_id ON memory_graph_positions (view_id);

CREATE TABLE memory_context_edges (
	id UUID NOT NULL,
	context_node_id UUID NOT NULL,
	item_id UUID NOT NULL,
	relation_type VARCHAR(80) DEFAULT 'contains' NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	CONSTRAINT uq_memory_context_edge UNIQUE (context_node_id, item_id, relation_type),
	FOREIGN KEY(item_id) REFERENCES memory_items (id) ON DELETE CASCADE,
	FOREIGN KEY(context_node_id) REFERENCES memory_context_nodes (id) ON DELETE CASCADE
);
CREATE INDEX ix_memory_context_edges_item_id ON memory_context_edges (item_id);
CREATE INDEX ix_memory_context_edges_context_node_id ON memory_context_edges (context_node_id);

CREATE TABLE memory_topic_contact_items (
	id UUID NOT NULL,
	scope_id UUID NOT NULL,
	item_id UUID NOT NULL,
	source_kind VARCHAR(80) NOT NULL,
	source_ref VARCHAR(1024) NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(scope_id) REFERENCES memory_topic_contact_scopes (id) ON DELETE CASCADE,
	CONSTRAINT uq_memory_topic_contact_item UNIQUE (scope_id, item_id),
	FOREIGN KEY(item_id) REFERENCES memory_items (id) ON DELETE CASCADE,
	CONSTRAINT uq_memory_topic_contact_source UNIQUE (item_id, source_kind, source_ref)
);
CREATE INDEX ix_memory_topic_contact_items_item_id ON memory_topic_contact_items (item_id);
CREATE INDEX ix_memory_topic_contact_items_scope_id ON memory_topic_contact_items (scope_id);

CREATE TABLE file_catalog_entries (
	id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	connection_id INTEGER,
	binding_stamp VARCHAR(64) NOT NULL,
	runtime VARCHAR(32) NOT NULL,
	uri TEXT NOT NULL,
	uri_key VARCHAR(64) NOT NULL,
	generation INTEGER NOT NULL,
	descriptor JSONB NOT NULL,
	notes TEXT NOT NULL,
	enrichment_version VARCHAR(64),
	source_version VARCHAR(64),
	enrichment_attempted_at TIMESTAMP WITH TIME ZONE,
	enrichment_text TEXT NOT NULL,
	present BOOLEAN NOT NULL,
	operation_started_at TIMESTAMP WITH TIME ZONE NOT NULL,
	last_seen_at TIMESTAMP WITH TIME ZONE NOT NULL,
	checked_at TIMESTAMP WITH TIME ZONE,
	memory_url_id UUID,
	file_sha256 VARCHAR(64),
	fingerprint_version VARCHAR(64),
	PRIMARY KEY (id),
	FOREIGN KEY(agent_id) REFERENCES agents (id),
	FOREIGN KEY(memory_url_id) REFERENCES memory_urls (id) ON DELETE SET NULL,
	FOREIGN KEY(connection_id) REFERENCES connections (id) ON DELETE SET NULL,
	CONSTRAINT uq_file_catalog_binding_uri UNIQUE (connection_id, binding_stamp, runtime, uri_key)
);
CREATE INDEX ix_file_catalog_entries_connection_id ON file_catalog_entries (connection_id);
CREATE INDEX ix_file_catalog_tombstone_binding ON file_catalog_entries (connection_id, binding_stamp, runtime, operation_started_at) WHERE present IS false;
CREATE INDEX ix_file_catalog_entries_agent_id ON file_catalog_entries (agent_id);
CREATE INDEX ix_file_catalog_entries_checked_at ON file_catalog_entries (checked_at);
CREATE INDEX ix_file_catalog_entries_memory_url_id ON file_catalog_entries (memory_url_id);

CREATE TABLE file_index_runs (
	id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	connection_id INTEGER,
	binding_stamp VARCHAR(64) NOT NULL,
	runtime VARCHAR(32) NOT NULL,
	root_uri TEXT NOT NULL,
	status VARCHAR(32) NOT NULL,
	frontier JSONB NOT NULL,
	started_at TIMESTAMP WITH TIME ZONE NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE NOT NULL,
	next_attempt_at TIMESTAMP WITH TIME ZONE NOT NULL,
	scanned INTEGER NOT NULL,
	directories INTEGER NOT NULL,
	attempts INTEGER NOT NULL,
	max_entries INTEGER NOT NULL,
	max_depth INTEGER NOT NULL,
	error_type VARCHAR(100),
	PRIMARY KEY (id),
	CONSTRAINT ck_file_index_run_status CHECK (status IN ('queued', 'running', 'retry', 'success', 'partial', 'error', 'excluded', 'cancelled')),
	FOREIGN KEY(connection_id) REFERENCES connections (id) ON DELETE SET NULL,
	CONSTRAINT ck_file_index_run_budget CHECK (max_entries BETWEEN 1 AND 1000000 AND max_depth BETWEEN 0 AND 64 AND scanned >= 0 AND attempts >= 0),
	FOREIGN KEY(agent_id) REFERENCES agents (id)
);
CREATE INDEX ix_file_index_runs_next_attempt_at ON file_index_runs (next_attempt_at);
CREATE INDEX ix_file_index_runs_agent_id ON file_index_runs (agent_id);
CREATE INDEX ix_file_index_runs_connection_id ON file_index_runs (connection_id);
CREATE INDEX ix_file_index_runs_updated_at ON file_index_runs (updated_at);
CREATE INDEX ix_file_index_runs_status ON file_index_runs (status);

CREATE TABLE file_observation_repairs (
	id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	connection_id INTEGER,
	binding_stamp VARCHAR(64) NOT NULL,
	runtime VARCHAR(32) NOT NULL,
	started_at TIMESTAMP WITH TIME ZONE NOT NULL,
	payload JSONB NOT NULL,
	status VARCHAR(32) NOT NULL,
	attempts INTEGER NOT NULL,
	next_attempt_at TIMESTAMP WITH TIME ZONE NOT NULL,
	error_type VARCHAR(100),
	PRIMARY KEY (id),
	FOREIGN KEY(agent_id) REFERENCES agents (id),
	FOREIGN KEY(connection_id) REFERENCES connections (id) ON DELETE SET NULL,
	CONSTRAINT ck_file_observation_repair_status CHECK (status IN ('pending', 'success', 'error', 'excluded'))
);
CREATE INDEX ix_file_observation_repairs_status ON file_observation_repairs (status);
CREATE INDEX ix_file_observation_repairs_connection_id ON file_observation_repairs (connection_id);
CREATE INDEX ix_file_observation_repairs_agent_id ON file_observation_repairs (agent_id);
CREATE INDEX ix_file_observation_repairs_next_attempt_at ON file_observation_repairs (next_attempt_at);

CREATE TABLE dataset_search_indexes (
	id UUID NOT NULL,
	dataset_id UUID NOT NULL,
	source_revision INTEGER NOT NULL,
	source_title TEXT NOT NULL,
	source_keywords JSONB NOT NULL,
	source_summary TEXT NOT NULL,
	model_key VARCHAR(64) NOT NULL,
	index_version INTEGER DEFAULT '1' NOT NULL,
	dimensions INTEGER NOT NULL,
	chunk_count INTEGER NOT NULL,
	indexed_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (dataset_id),
	CHECK (source_revision > 0 AND dimensions > 0 AND chunk_count > 0),
	FOREIGN KEY(dataset_id) REFERENCES documents (id) ON DELETE CASCADE
);

CREATE TABLE dataset_grants (
	id UUID NOT NULL,
	dataset_id UUID NOT NULL,
	agent_id INTEGER,
	user_id INTEGER,
	team_id INTEGER,
	can_write BOOLEAN DEFAULT 'false' NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(team_id) REFERENCES agent_groups (id) ON DELETE CASCADE,
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE,
	UNIQUE (dataset_id, agent_id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	UNIQUE (dataset_id, user_id),
	FOREIGN KEY(dataset_id) REFERENCES documents (id) ON DELETE RESTRICT,
	UNIQUE (dataset_id, team_id),
	CHECK (num_nonnulls(agent_id,user_id,team_id) = 1)
);
CREATE INDEX ix_dataset_grants_dataset_id ON dataset_grants (dataset_id);
CREATE INDEX ix_dataset_grants_team_id ON dataset_grants (team_id);
CREATE INDEX ix_dataset_grants_agent_id ON dataset_grants (agent_id);
CREATE INDEX ix_dataset_grants_user_id ON dataset_grants (user_id);

CREATE TABLE dataset_aliases (
	id UUID NOT NULL,
	legacy_document_id UUID NOT NULL,
	dataset_id UUID NOT NULL,
	source_revision INTEGER NOT NULL,
	source_hash VARCHAR(64) NOT NULL,
	manifest JSONB DEFAULT '{}' NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (legacy_document_id),
	UNIQUE (dataset_id),
	FOREIGN KEY(legacy_document_id) REFERENCES documents (id) ON DELETE RESTRICT,
	FOREIGN KEY(dataset_id) REFERENCES documents (id) ON DELETE RESTRICT
);

CREATE TABLE dataset_write_budgets (
	id UUID NOT NULL,
	dataset_id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	window_start TIMESTAMP WITH TIME ZONE NOT NULL,
	writes INTEGER NOT NULL,
	bytes_written INTEGER NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (user_id, dataset_id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	FOREIGN KEY(dataset_id) REFERENCES documents (id) ON DELETE RESTRICT
);
CREATE INDEX ix_dataset_write_budgets_dataset_id ON dataset_write_budgets (dataset_id);
CREATE INDEX ix_dataset_write_budgets_user_id ON dataset_write_budgets (user_id);

CREATE TABLE dataset_appearances (
	id UUID NOT NULL,
	dataset_id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	icon TEXT,
	position INTEGER NOT NULL,
	at_root BOOLEAN DEFAULT 'false' NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	UNIQUE (user_id, dataset_id),
	FOREIGN KEY(dataset_id) REFERENCES documents (id) ON DELETE RESTRICT
);
CREATE INDEX ix_dataset_appearances_dataset_id ON dataset_appearances (dataset_id);
CREATE INDEX ix_dataset_appearances_user_id ON dataset_appearances (user_id);

CREATE TABLE dataset_tag_assignments (
	id UUID NOT NULL,
	dataset_id UUID NOT NULL,
	tag_id UUID NOT NULL,
	position INTEGER NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(tag_id) REFERENCES dataset_tags (id) ON DELETE CASCADE,
	FOREIGN KEY(dataset_id) REFERENCES documents (id) ON DELETE RESTRICT,
	UNIQUE (dataset_id, tag_id)
);
CREATE INDEX ix_dataset_tag_assignments_dataset_id ON dataset_tag_assignments (dataset_id);
CREATE INDEX ix_dataset_tag_assignments_tag_id ON dataset_tag_assignments (tag_id);

CREATE TABLE dataset_app_consents (
	id UUID NOT NULL,
	dataset_id UUID NOT NULL,
	document_id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	app_key VARCHAR(40) NOT NULL,
	alias VARCHAR(40) NOT NULL,
	document_revision INTEGER NOT NULL,
	access VARCHAR(5),
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(document_id) REFERENCES documents (id) ON DELETE RESTRICT,
	CHECK (access IS NULL OR access IN ('read','write')),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	FOREIGN KEY(dataset_id) REFERENCES documents (id) ON DELETE RESTRICT,
	UNIQUE (user_id, document_id, app_key, alias),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL
);
CREATE INDEX ix_dataset_app_consents_user_id ON dataset_app_consents (user_id);
CREATE INDEX ix_dataset_app_consents_dataset_id ON dataset_app_consents (dataset_id);
CREATE INDEX ix_dataset_app_consents_document_id ON dataset_app_consents (document_id);

CREATE TABLE messenger_rooms (
	id UUID NOT NULL,
	connection_id INTEGER NOT NULL,
	external_id VARCHAR(512) NOT NULL,
	label VARCHAR(500) NOT NULL,
	kind VARCHAR(20) DEFAULT 'group' NOT NULL,
	conversation_type VARCHAR(20) NOT NULL,
	topic_id UUID,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(topic_id) REFERENCES topics (id) ON DELETE SET NULL,
	CONSTRAINT uq_messenger_room_connection_external UNIQUE (connection_id, external_id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(connection_id) REFERENCES connections (id) ON DELETE CASCADE
);
CREATE INDEX ix_messenger_rooms_topic_id ON messenger_rooms (topic_id);
CREATE INDEX ix_messenger_rooms_connection_id ON messenger_rooms (connection_id);

CREATE TABLE messenger_interactions (
	id UUID NOT NULL,
	reference VARCHAR(12) NOT NULL,
	kind VARCHAR(100) NOT NULL,
	status VARCHAR(20) DEFAULT 'PENDING' NOT NULL,
	agent_id INTEGER,
	connection_id INTEGER,
	service_id INTEGER,
	room_id VARCHAR(512),
	user_id VARCHAR(512),
	title VARCHAR(500) NOT NULL,
	body TEXT DEFAULT '' NOT NULL,
	options JSONB NOT NULL,
	free_text BOOLEAN DEFAULT 'false' NOT NULL,
	metadata JSONB NOT NULL,
	prompt_message_id VARCHAR(200),
	resolution JSONB,
	processing_token UUID,
	processing_expires_at TIMESTAMP WITH TIME ZONE,
	expires_at TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	resolved_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	FOREIGN KEY(connection_id) REFERENCES connections (id) ON DELETE SET NULL
);
CREATE UNIQUE INDEX ix_messenger_interactions_reference ON messenger_interactions (reference);
CREATE INDEX ix_messenger_interactions_service_id ON messenger_interactions (service_id);
CREATE INDEX ix_messenger_interactions_user_id ON messenger_interactions (user_id);
CREATE INDEX ix_messenger_interactions_status ON messenger_interactions (status);
CREATE INDEX ix_messenger_interactions_kind ON messenger_interactions (kind);
CREATE INDEX ix_messenger_interactions_connection_id ON messenger_interactions (connection_id);
CREATE INDEX ix_messenger_interactions_processing_expires_at ON messenger_interactions (processing_expires_at);
CREATE INDEX ix_messenger_interactions_agent_id ON messenger_interactions (agent_id);
CREATE INDEX ix_messenger_interactions_room_id ON messenger_interactions (room_id);
CREATE INDEX ix_messenger_interactions_expires_at ON messenger_interactions (expires_at);

CREATE TABLE messenger_files (
	id UUID NOT NULL,
	connection_id INTEGER NOT NULL,
	external_identifier VARCHAR(512),
	name VARCHAR(512) DEFAULT '' NOT NULL,
	mime_type VARCHAR(255) DEFAULT '' NOT NULL,
	size_bytes BIGINT,
	kind VARCHAR(20) DEFAULT 'other' NOT NULL,
	remote_url TEXT,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(connection_id) REFERENCES connections (id) ON DELETE CASCADE,
	CONSTRAINT uq_messenger_file_connection_external UNIQUE (connection_id, external_identifier),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL
);
CREATE INDEX ix_messenger_files_connection_id ON messenger_files (connection_id);

CREATE TABLE messenger_listener_state (
	connection_id INTEGER NOT NULL,
	platform VARCHAR(50) NOT NULL,
	cursor TEXT,
	protocol_cursors JSONB DEFAULT '{}'::jsonb NOT NULL,
	available BOOLEAN DEFAULT 'false' NOT NULL,
	reconnect_count INTEGER DEFAULT '0' NOT NULL,
	last_event_at TIMESTAMP WITH TIME ZONE,
	last_error TEXT,
	updated_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (connection_id),
	FOREIGN KEY(connection_id) REFERENCES connections (id) ON DELETE CASCADE
);
CREATE INDEX ix_messenger_listener_state_platform ON messenger_listener_state (platform);

CREATE TABLE code_workspaces (
	id UUID NOT NULL,
	connection_id INTEGER NOT NULL,
	agent_id INTEGER NOT NULL,
	owner_user_id INTEGER NOT NULL,
	label VARCHAR(200) NOT NULL,
	root TEXT NOT NULL,
	home TEXT NOT NULL,
	git_paths JSONB NOT NULL,
	generation VARCHAR(64) NOT NULL,
	connection_fingerprint VARCHAR(64) NOT NULL,
	branch VARCHAR(300),
	head VARCHAR(64),
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (connection_id, root, generation),
	FOREIGN KEY(owner_user_id) REFERENCES users (id) ON DELETE CASCADE,
	FOREIGN KEY(connection_id) REFERENCES connections (id) ON DELETE CASCADE,
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE
);
CREATE INDEX ix_code_workspaces_connection_id ON code_workspaces (connection_id);
CREATE INDEX ix_code_workspaces_agent_id ON code_workspaces (agent_id);
CREATE INDEX ix_code_workspaces_owner_user_id ON code_workspaces (owner_user_id);

CREATE TABLE lab_process_campaigns (
	id UUID NOT NULL,
	owner_agent_id INTEGER NOT NULL,
	owner_user_id INTEGER,
	dataset_id UUID,
	dataset_document_id UUID,
	process_code VARCHAR(255) NOT NULL,
	title VARCHAR(300) NOT NULL,
	invocation_key VARCHAR(200) NOT NULL,
	fingerprint VARCHAR(64) NOT NULL,
	execution_profile JSONB,
	status VARCHAR(20) DEFAULT 'running' NOT NULL,
	lease_token UUID,
	lease_until TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	UNIQUE (owner_agent_id, invocation_key),
	FOREIGN KEY(dataset_id) REFERENCES datasets (id) ON DELETE RESTRICT,
	CONSTRAINT ck_lab_process_campaign_dataset_source CHECK (num_nonnulls(dataset_id, dataset_document_id) = 1),
	FOREIGN KEY(owner_agent_id) REFERENCES agents (id) ON DELETE RESTRICT,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(dataset_document_id) REFERENCES documents (id) ON DELETE RESTRICT,
	FOREIGN KEY(owner_user_id) REFERENCES users (id) ON DELETE RESTRICT
);
CREATE INDEX ix_lab_process_campaigns_owner_agent_id ON lab_process_campaigns (owner_agent_id);

CREATE TABLE service_action_authorizations (
	id UUID NOT NULL,
	operation_key VARCHAR(64) NOT NULL,
	agent_id INTEGER NOT NULL,
	approver_user_id INTEGER NOT NULL,
	service_id INTEGER,
	connection_id INTEGER,
	runtime_grant_id UUID,
	runtime_grant_ref VARCHAR(36),
	runtime_permission_id UUID,
	source VARCHAR(8) NOT NULL,
	capability_kind VARCHAR(8) NOT NULL,
	capability_name VARCHAR(2000) NOT NULL,
	policy_name VARCHAR(2000),
	runtime VARCHAR(50) NOT NULL,
	context_key VARCHAR(255) NOT NULL,
	fingerprint VARCHAR(64) NOT NULL,
	configuration_fingerprint VARCHAR(64) NOT NULL,
	remember_configuration_fingerprint VARCHAR(64),
	deferred_payload_fingerprint VARCHAR(64),
	dispatch_expected BOOLEAN DEFAULT 'false' NOT NULL,
	dispatch_claimed_at TIMESTAMP WITH TIME ZONE,
	policy_source VARCHAR(16) NOT NULL,
	mode VARCHAR(8) NOT NULL,
	status VARCHAR(24) DEFAULT 'pending' NOT NULL,
	decision_source VARCHAR(16),
	policy_version INTEGER NOT NULL,
	encrypted_arguments TEXT,
	encrypted_receipt TEXT,
	preview TEXT NOT NULL,
	interaction_id UUID,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	expires_at TIMESTAMP WITH TIME ZONE,
	decided_at TIMESTAMP WITH TIME ZONE,
	cancelled_at TIMESTAMP WITH TIME ZONE,
	cancelled_by_user_id INTEGER,
	claimed_at TIMESTAMP WITH TIME ZONE,
	finished_at TIMESTAMP WITH TIME ZONE,
	notification_due_at TIMESTAMP WITH TIME ZONE,
	notification_failed_at TIMESTAMP WITH TIME ZONE,
	authority_checked_at TIMESTAMP WITH TIME ZONE,
	wake_due_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	UNIQUE (operation_key),
	CONSTRAINT ck_action_authorization_status CHECK (status IN ('pending','approved','denied','expired','invalidated','executing','completed','failed','outcome_unknown')),
	FOREIGN KEY(interaction_id) REFERENCES messenger_interactions (id) ON DELETE SET NULL,
	FOREIGN KEY(runtime_grant_id) REFERENCES runtime_run_grants (id) ON DELETE SET NULL,
	CONSTRAINT ck_action_authorization_source CHECK (source IN ('mcp','runtime','domain')),
	FOREIGN KEY(service_id) REFERENCES services (id) ON DELETE SET NULL,
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE RESTRICT,
	FOREIGN KEY(cancelled_by_user_id) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(runtime_permission_id) REFERENCES runtime_action_permissions (id) ON DELETE RESTRICT,
	FOREIGN KEY(connection_id) REFERENCES connections (id) ON DELETE SET NULL,
	FOREIGN KEY(approver_user_id) REFERENCES users (id) ON DELETE RESTRICT
);
CREATE INDEX ix_service_action_authorizations_approver_user_id ON service_action_authorizations (approver_user_id);
CREATE INDEX ix_action_authorization_agent_status ON service_action_authorizations (agent_id, status);
CREATE INDEX ix_service_action_authorizations_status ON service_action_authorizations (status);
CREATE INDEX ix_service_action_authorizations_notification_due_at ON service_action_authorizations (notification_due_at);
CREATE INDEX ix_action_authorization_pending_review ON service_action_authorizations (authority_checked_at, created_at, id) WHERE (status)::text = ANY ((ARRAY['pending'::character varying, 'approved'::character varying])::text[]);
CREATE INDEX ix_service_action_authorizations_agent_id ON service_action_authorizations (agent_id);
CREATE INDEX ix_service_action_authorizations_wake_due_at ON service_action_authorizations (wake_due_at);

CREATE TABLE calendar_events (
	id UUID NOT NULL,
	calendar_id INTEGER NOT NULL,
	uid VARCHAR(255) NOT NULL,
	contact_id UUID,
	process_definition_id INTEGER,
	process_scheduled_by_agent BOOLEAN DEFAULT 'false' NOT NULL,
	content_encrypted TEXT NOT NULL,
	content_hash VARCHAR(64) NOT NULL,
	start_at TIMESTAMP WITH TIME ZONE NOT NULL,
	end_at TIMESTAMP WITH TIME ZONE NOT NULL,
	recurring BOOLEAN DEFAULT 'false' NOT NULL,
	has_actions BOOLEAN DEFAULT 'false' NOT NULL,
	actions_planned_until TIMESTAMP WITH TIME ZONE,
	revision INTEGER DEFAULT '1' NOT NULL,
	remote_href_encrypted TEXT,
	remote_href_hash VARCHAR(64),
	remote_etag VARCHAR(500),
	synced_revision INTEGER DEFAULT '0' NOT NULL,
	remote_content_encrypted TEXT,
	conflict BOOLEAN DEFAULT 'false' NOT NULL,
	parent_event_id UUID,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(process_definition_id) REFERENCES process_definitions (id),
	FOREIGN KEY(calendar_id) REFERENCES calendar_feeds (id),
	CONSTRAINT uq_calendar_event_uid UNIQUE (calendar_id, uid),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(parent_event_id) REFERENCES calendar_events (id),
	FOREIGN KEY(contact_id) REFERENCES memory_items (id),
	CONSTRAINT ck_calendar_event_revision CHECK (revision > 0 AND synced_revision >= 0),
	CONSTRAINT uq_calendar_event_remote_href UNIQUE (calendar_id, remote_href_hash)
);
CREATE INDEX ix_calendar_events_recurring ON calendar_events (calendar_id) WHERE recurring AND deleted_at IS NULL;
CREATE INDEX ix_calendar_events_contact_id ON calendar_events (contact_id);
CREATE INDEX ix_calendar_events_calendar_id ON calendar_events (calendar_id);
CREATE INDEX ix_calendar_events_parent_event_id ON calendar_events (parent_event_id);
CREATE INDEX ix_calendar_events_process_definition_id ON calendar_events (process_definition_id);

CREATE TABLE process_definition_grants (
	id SERIAL NOT NULL,
	process_id INTEGER NOT NULL,
	agent_id INTEGER,
	user_id INTEGER,
	team_id INTEGER,
	can_write BOOLEAN DEFAULT 'false' NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	UNIQUE (process_id, agent_id),
	FOREIGN KEY(process_id) REFERENCES process_definitions (id) ON DELETE CASCADE,
	CONSTRAINT ck_process_definition_grant_principal CHECK (num_nonnulls(agent_id, user_id, team_id) = 1),
	UNIQUE (process_id, team_id),
	FOREIGN KEY(team_id) REFERENCES agent_groups (id) ON DELETE CASCADE,
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE,
	UNIQUE (process_id, user_id)
);
CREATE INDEX ix_process_definition_grants_process_id ON process_definition_grants (process_id);
CREATE INDEX ix_process_definition_grants_agent_id ON process_definition_grants (agent_id);
CREATE INDEX ix_process_definition_grants_team_id ON process_definition_grants (team_id);
CREATE INDEX ix_process_definition_grants_user_id ON process_definition_grants (user_id);

CREATE TABLE process_definition_revisions (
	id UUID NOT NULL,
	process_id INTEGER NOT NULL,
	revision INTEGER NOT NULL,
	bpmn_xml TEXT NOT NULL,
	bpmn_sources JSONB,
	author_agent_id INTEGER,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(process_id) REFERENCES process_definitions (id) ON DELETE CASCADE,
	UNIQUE (process_id, revision),
	FOREIGN KEY(author_agent_id) REFERENCES agents (id) ON DELETE SET NULL
);
CREATE INDEX ix_process_definition_revisions_process_id ON process_definition_revisions (process_id);

CREATE TABLE process_parallel_start_groups (
	id UUID NOT NULL,
	process_id INTEGER NOT NULL,
	revision INTEGER NOT NULL,
	node_key VARCHAR(255) NOT NULL,
	scope_key VARCHAR(64) NOT NULL,
	received_at TIMESTAMP WITH TIME ZONE DEFAULT clock_timestamp() NOT NULL,
	receipts JSONB NOT NULL,
	correlation JSONB NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(process_id) REFERENCES process_definitions (id) ON DELETE CASCADE
);
CREATE INDEX ix_process_parallel_start_groups_scope ON process_parallel_start_groups (process_id, revision, node_key, scope_key, received_at, id);

CREATE TABLE process_signal_start_deliveries (
	id UUID NOT NULL,
	source_occurrence_id UUID NOT NULL,
	emission_index INTEGER DEFAULT 0 NOT NULL,
	target_process_id INTEGER NOT NULL,
	target_node_key VARCHAR(255) NOT NULL,
	reference JSONB NOT NULL,
	payload JSONB,
	emitted_at TIMESTAMP WITH TIME ZONE NOT NULL,
	settled_at TIMESTAMP WITH TIME ZONE,
	target_run_id UUID,
	PRIMARY KEY (id),
	FOREIGN KEY(target_process_id) REFERENCES process_definitions (id) ON DELETE CASCADE,
	FOREIGN KEY(target_run_id) REFERENCES process_runs (id) ON DELETE SET NULL,
	FOREIGN KEY(source_occurrence_id) REFERENCES process_node_runs (id) ON DELETE CASCADE,
	UNIQUE (source_occurrence_id, emission_index, target_process_id, target_node_key)
);
CREATE INDEX ix_process_signal_start_deliveries_target_run_id ON process_signal_start_deliveries (target_run_id);
CREATE INDEX ix_process_signal_start_deliveries_source_occurrence_id ON process_signal_start_deliveries (source_occurrence_id);
CREATE INDEX ix_process_signal_start_deliveries_target_process_id ON process_signal_start_deliveries (target_process_id);
CREATE INDEX ix_process_signal_start_deliveries_pending ON process_signal_start_deliveries (emitted_at, id) WHERE settled_at IS NULL;

CREATE TABLE dataset_search_chunks (
	id UUID NOT NULL,
	index_id UUID NOT NULL,
	chunk_index INTEGER NOT NULL,
	json_pointer TEXT NOT NULL,
	text TEXT NOT NULL,
	embedding public.vector NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (index_id, chunk_index),
	FOREIGN KEY(index_id) REFERENCES dataset_search_indexes (id) ON DELETE CASCADE,
	CHECK (chunk_index >= 0)
);
CREATE INDEX ix_dataset_search_chunks_index_id ON dataset_search_chunks (index_id);

CREATE TABLE dataset_attachments (
	id UUID NOT NULL,
	dataset_id UUID NOT NULL,
	uri TEXT NOT NULL,
	name VARCHAR(512) NOT NULL,
	media_type VARCHAR(255) NOT NULL,
	size_bytes INTEGER,
	sha256 VARCHAR(64),
	file_id UUID,
	legacy_attachment_id UUID,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	UNIQUE (legacy_attachment_id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(file_id) REFERENCES files (id) ON DELETE RESTRICT,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(legacy_attachment_id) REFERENCES document_attachments (id) ON DELETE RESTRICT,
	FOREIGN KEY(dataset_id) REFERENCES documents (id) ON DELETE RESTRICT
);
CREATE INDEX ix_dataset_attachments_file_id ON dataset_attachments (file_id);
CREATE INDEX ix_dataset_attachments_dataset_id ON dataset_attachments (dataset_id);

CREATE TABLE voice_sessions (
	id UUID NOT NULL,
	revision INTEGER DEFAULT '1' NOT NULL,
	messenger_room_id UUID NOT NULL,
	requester_user_id INTEGER,
	status VARCHAR(20) DEFAULT 'ACTIVE' NOT NULL,
	teardown_error TEXT,
	next_sequence INTEGER DEFAULT '1' NOT NULL,
	error TEXT,
	started_at TIMESTAMP WITH TIME ZONE NOT NULL,
	finished_at TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(requester_user_id) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(messenger_room_id) REFERENCES messenger_rooms (id) ON DELETE RESTRICT
);
CREATE INDEX ix_voice_sessions_messenger_room_id ON voice_sessions (messenger_room_id);
CREATE INDEX ix_voice_sessions_status ON voice_sessions (status);
CREATE INDEX ix_voice_sessions_requester_user_id ON voice_sessions (requester_user_id);

CREATE TABLE deep_room_modes (
	room_id UUID NOT NULL,
	enabled BOOLEAN NOT NULL,
	PRIMARY KEY (room_id),
	FOREIGN KEY(room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE
);

CREATE TABLE deep_sessions (
	id UUID NOT NULL,
	room_id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	requester_user_id INTEGER NOT NULL,
	workspace_id UUID,
	workspace_bound BOOLEAN DEFAULT 'false' NOT NULL,
	driver_code VARCHAR(100) NOT NULL,
	target JSONB NOT NULL,
	native_session VARCHAR(512),
	native_history TEXT,
	inference_credential TEXT,
	control_credential TEXT,
	control_expires_at TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	closed_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	FOREIGN KEY(requester_user_id) REFERENCES users (id) ON DELETE CASCADE,
	FOREIGN KEY(room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE,
	FOREIGN KEY(workspace_id) REFERENCES code_workspaces (id) ON DELETE SET NULL,
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE
);
CREATE INDEX ix_deep_sessions_workspace_id ON deep_sessions (workspace_id);
CREATE INDEX ix_deep_sessions_room_id ON deep_sessions (room_id);
CREATE UNIQUE INDEX uq_deep_current_room_session ON deep_sessions (room_id) WHERE closed_at IS NULL;
CREATE INDEX ix_deep_sessions_agent_id ON deep_sessions (agent_id);

CREATE TABLE messenger_room_users (
	room_id UUID NOT NULL,
	user_id UUID NOT NULL,
	role VARCHAR(20) DEFAULT 'member' NOT NULL,
	joined_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	muted BOOLEAN DEFAULT 'false' NOT NULL,
	custom_label VARCHAR(500),
	show_last_message BOOLEAN DEFAULT 'true' NOT NULL,
	archived BOOLEAN DEFAULT 'false' NOT NULL,
	last_read_message_id UUID,
	read_through_position BIGINT,
	PRIMARY KEY (room_id, user_id),
	CONSTRAINT ck_messenger_room_user_role CHECK (role IN ('owner', 'manager', 'member')),
	FOREIGN KEY(user_id) REFERENCES messenger_users (id) ON DELETE CASCADE,
	FOREIGN KEY(room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE
);
CREATE INDEX ix_messenger_room_users_role ON messenger_room_users (role);
CREATE INDEX ix_messenger_room_users_read_through_position ON messenger_room_users (read_through_position);
CREATE INDEX ix_messenger_room_users_last_read_message_id ON messenger_room_users (last_read_message_id);

CREATE TABLE permission_decisions (
	id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	permission_key VARCHAR(512) NOT NULL,
	question TEXT NOT NULL,
	allowed BOOLEAN,
	approver_user_id INTEGER NOT NULL,
	answered_at TIMESTAMP WITH TIME ZONE,
	interaction_id UUID,
	notification_after TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(approver_user_id) REFERENCES users (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(interaction_id) REFERENCES messenger_interactions (id),
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX uq_permission_decision_active ON permission_decisions (agent_id, permission_key) WHERE deleted_at IS NULL;
CREATE INDEX ix_permission_decisions_approver_user_id ON permission_decisions (approver_user_id);
CREATE INDEX ix_permission_decisions_agent_id ON permission_decisions (agent_id);

CREATE TABLE messenger_messages (
	id UUID NOT NULL,
	journal_position BIGINT GENERATED BY DEFAULT AS IDENTITY,
	connection_id INTEGER NOT NULL,
	service_id INTEGER,
	platform VARCHAR(50) NOT NULL,
	remote_message_id VARCHAR(512) NOT NULL,
	direction VARCHAR(16) NOT NULL,
	messenger_room_id UUID,
	messenger_user_id UUID,
	sender_messenger_user_id UUID,
	counts_as_unread BOOLEAN DEFAULT 'true' NOT NULL,
	requester_user_id INTEGER,
	room_id VARCHAR(512),
	user_id VARCHAR(512),
	topic_id UUID,
	topic_overridden BOOLEAN DEFAULT 'false' NOT NULL,
	contact_memory_item_id UUID,
	text TEXT DEFAULT '' NOT NULL,
	attachments JSONB DEFAULT '[]' NOT NULL,
	reply_to VARCHAR(512),
	status VARCHAR(50) DEFAULT 'accepted' NOT NULL,
	last_error TEXT,
	metadata JSONB DEFAULT '{}' NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(contact_memory_item_id) REFERENCES memory_items (id) ON DELETE SET NULL,
	FOREIGN KEY(requester_user_id) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(messenger_user_id) REFERENCES messenger_users (id) ON DELETE RESTRICT,
	FOREIGN KEY(connection_id) REFERENCES connections (id) ON DELETE CASCADE,
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(topic_id) REFERENCES topics (id) ON DELETE SET NULL,
	FOREIGN KEY(sender_messenger_user_id) REFERENCES messenger_users (id) ON DELETE RESTRICT,
	FOREIGN KEY(messenger_room_id) REFERENCES messenger_rooms (id) ON DELETE RESTRICT,
	CONSTRAINT uq_messenger_message_remote_direction UNIQUE (connection_id, remote_message_id, direction),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL
);
CREATE INDEX ix_messenger_messages_connection_id ON messenger_messages (connection_id);
CREATE INDEX ix_messenger_messages_messenger_room_id ON messenger_messages (messenger_room_id);
CREATE INDEX ix_messenger_messages_counts_as_unread ON messenger_messages (counts_as_unread);
CREATE INDEX ix_messenger_messages_user_id ON messenger_messages (user_id);
CREATE INDEX ix_messenger_messages_contact_memory_item_id ON messenger_messages (contact_memory_item_id);
CREATE INDEX ix_messenger_messages_conversation_time ON messenger_messages (connection_id, room_id, created_at);
CREATE INDEX ix_messenger_messages_direction ON messenger_messages (direction);
CREATE INDEX ix_messenger_messages_messenger_user_id ON messenger_messages (messenger_user_id);
CREATE INDEX ix_messenger_messages_requester_user_id ON messenger_messages (requester_user_id);
CREATE INDEX ix_messenger_messages_topic_id ON messenger_messages (topic_id);
CREATE INDEX ix_messenger_messages_status ON messenger_messages (status);
CREATE UNIQUE INDEX ix_messenger_messages_journal_position ON messenger_messages (journal_position);
CREATE INDEX ix_messenger_messages_service_id ON messenger_messages (service_id);
CREATE INDEX ix_messenger_messages_platform ON messenger_messages (platform);
CREATE INDEX ix_messenger_messages_sender_messenger_user_id ON messenger_messages (sender_messenger_user_id);
CREATE INDEX ix_messenger_messages_room_id ON messenger_messages (room_id);
CREATE INDEX ix_messenger_messages_room_time ON messenger_messages (messenger_room_id, created_at, id);

CREATE TABLE code_grants (
	id UUID NOT NULL,
	workspace_id UUID NOT NULL,
	user_id INTEGER,
	agent_id INTEGER,
	mode VARCHAR(10) NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	CONSTRAINT ck_code_grant_subject CHECK ((user_id IS NULL) <> (agent_id IS NULL)),
	UNIQUE (workspace_id, agent_id),
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE,
	FOREIGN KEY(workspace_id) REFERENCES code_workspaces (id) ON DELETE CASCADE,
	UNIQUE (workspace_id, user_id),
	CONSTRAINT ck_code_grant_mode CHECK (mode IN ('read', 'edit'))
);
CREATE INDEX ix_code_grants_agent_id ON code_grants (agent_id);
CREATE INDEX ix_code_grants_user_id ON code_grants (user_id);
CREATE INDEX ix_code_grants_workspace_id ON code_grants (workspace_id);

CREATE TABLE code_sessions (
	id UUID NOT NULL,
	workspace_id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	role_id INTEGER,
	role_bound BOOLEAN NOT NULL,
	session_family VARCHAR(36) NOT NULL,
	auth_version INTEGER NOT NULL,
	mode VARCHAR(10) NOT NULL,
	state VARCHAR(10) NOT NULL,
	ticket_digest VARCHAR(64),
	ticket_expires_at TIMESTAMP WITH TIME ZONE,
	cookie_digest VARCHAR(64),
	expires_at TIMESTAMP WITH TIME ZONE NOT NULL,
	reconciled_at TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	CONSTRAINT ck_code_session_state CHECK (state IN ('opening', 'ready', 'closing', 'closed', 'failed')),
	FOREIGN KEY(role_id) REFERENCES roles (id) ON DELETE SET NULL,
	FOREIGN KEY(workspace_id) REFERENCES code_workspaces (id) ON DELETE CASCADE,
	CONSTRAINT ck_code_session_mode CHECK (mode IN ('read', 'edit')),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE
);
CREATE INDEX ix_code_sessions_reconciled_at ON code_sessions (reconciled_at);
CREATE INDEX ix_code_sessions_user_id ON code_sessions (user_id);
CREATE UNIQUE INDEX uq_code_active_session ON code_sessions (workspace_id, user_id, mode, session_family) WHERE (state)::text = ANY ((ARRAY['opening'::character varying, 'ready'::character varying])::text[]);
CREATE INDEX ix_code_sessions_expires_at ON code_sessions (expires_at);
CREATE INDEX ix_code_sessions_workspace_id ON code_sessions (workspace_id);

CREATE TABLE goals (
	id UUID NOT NULL,
	memory_item_id UUID,
	revision INTEGER DEFAULT '1' NOT NULL,
	category_id INTEGER,
	agent_id INTEGER NOT NULL,
	process_definition_id INTEGER,
	parent_goal_id UUID,
	requester_user_id INTEGER,
	referrer_type goalreferrertype,
	referrer_agent_id INTEGER,
	referrer_connection_id INTEGER,
	referrer_user_id VARCHAR(400),
	referrer_display_name VARCHAR(500),
	referrer_platform VARCHAR(100),
	title VARCHAR(400) NOT NULL,
	is_weekly_retrospective BOOLEAN DEFAULT false NOT NULL,
	description TEXT NOT NULL,
	tracking_document_id UUID NOT NULL,
	cycle_delay_seconds INTEGER DEFAULT '3600',
	schedule_enabled BOOLEAN DEFAULT false NOT NULL,
	schedule JSONB DEFAULT '[]'::jsonb NOT NULL,
	recurrence JSONB,
	referrer_max_reminders INTEGER DEFAULT '1' NOT NULL,
	status goalstatus DEFAULT 'ACTIVE' NOT NULL,
	next_cycle_at TIMESTAMP WITH TIME ZONE,
	manual_run_requested_at TIMESTAMP WITH TIME ZONE,
	completed_at TIMESTAMP WITH TIME ZONE,
	pause_reason VARCHAR(100),
	last_error TEXT,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(parent_goal_id) REFERENCES goals (id) ON DELETE RESTRICT,
	CONSTRAINT ck_goals_referrer_shape CHECK ((referrer_type IS NULL AND referrer_agent_id IS NULL AND referrer_connection_id IS NULL AND referrer_user_id IS NULL) OR (referrer_type = 'AGENT' AND referrer_agent_id IS NOT NULL AND referrer_connection_id IS NULL AND referrer_user_id IS NULL) OR (referrer_type = 'MESSENGER' AND referrer_agent_id IS NULL AND referrer_user_id IS NOT NULL)),
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE RESTRICT,
	CONSTRAINT ck_goals_referrer_max_reminders_non_negative CHECK (referrer_max_reminders >= 0),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(referrer_connection_id) REFERENCES connections (id) ON DELETE SET NULL,
	CONSTRAINT ck_goals_cycle_delay_non_negative CHECK (cycle_delay_seconds IS NULL OR cycle_delay_seconds >= 0),
	FOREIGN KEY(requester_user_id) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(process_definition_id) REFERENCES process_definitions (id) ON DELETE RESTRICT,
	FOREIGN KEY(category_id) REFERENCES goal_categories (id) ON DELETE SET NULL,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(referrer_agent_id) REFERENCES agents (id) ON DELETE SET NULL
);
CREATE INDEX ix_goals_referrer_agent_id ON goals (referrer_agent_id);
CREATE INDEX ix_goals_agent_id ON goals (agent_id);
CREATE INDEX ix_goals_category_id ON goals (category_id);
CREATE INDEX ix_goals_status ON goals (status);
CREATE UNIQUE INDEX ix_goals_tracking_document_id ON goals (tracking_document_id);
CREATE INDEX ix_goals_parent_goal_id ON goals (parent_goal_id);
CREATE INDEX ix_goals_process_definition_id ON goals (process_definition_id);
CREATE INDEX ix_goals_manual_run_requested_at ON goals (manual_run_requested_at);
CREATE INDEX ix_goals_next_cycle_at ON goals (next_cycle_at);
CREATE INDEX ix_goals_referrer_type ON goals (referrer_type);
CREATE INDEX ix_goals_requester_user_id ON goals (requester_user_id);
CREATE UNIQUE INDEX ix_goals_memory_item_id ON goals (memory_item_id);
CREATE INDEX ix_goals_id ON goals (id);
CREATE UNIQUE INDEX uq_goals_weekly_retrospective_agent ON goals (agent_id) WHERE is_weekly_retrospective AND deleted_at IS NULL;
CREATE INDEX ix_goals_referrer_connection_id ON goals (referrer_connection_id);

CREATE TABLE lab_process_tests (
	id SERIAL NOT NULL,
	process_id INTEGER NOT NULL,
	dataset_document_id UUID NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(dataset_document_id) REFERENCES documents (id) ON DELETE CASCADE,
	UNIQUE (process_id, dataset_document_id),
	FOREIGN KEY(process_id) REFERENCES process_definitions (id) ON DELETE CASCADE
);
CREATE INDEX ix_lab_process_tests_dataset_document_id ON lab_process_tests (dataset_document_id);
CREATE INDEX ix_lab_process_tests_process_id ON lab_process_tests (process_id);

CREATE TABLE lab_process_cases (
	id UUID NOT NULL,
	campaign_id UUID NOT NULL,
	position INTEGER NOT NULL,
	input JSONB NOT NULL,
	files JSONB DEFAULT '[]'::jsonb NOT NULL,
	expected JSONB,
	responses JSONB DEFAULT '{}'::jsonb NOT NULL,
	simulation_context JSONB,
	run_id UUID,
	status VARCHAR(20) DEFAULT 'queued' NOT NULL,
	evidence JSONB DEFAULT '{}'::jsonb NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(run_id) REFERENCES process_runs (id) ON DELETE RESTRICT,
	UNIQUE (campaign_id, position),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(campaign_id) REFERENCES lab_process_campaigns (id) ON DELETE CASCADE
);
CREATE INDEX ix_lab_process_cases_campaign_id ON lab_process_cases (campaign_id);
CREATE INDEX ix_lab_process_cases_run_id ON lab_process_cases (run_id);

CREATE TABLE chat_document_conversations (
	id SERIAL NOT NULL,
	document_id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	room_id UUID,
	PRIMARY KEY (id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	CONSTRAINT uq_chat_document_conversation_user UNIQUE (document_id, user_id),
	FOREIGN KEY(room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE,
	FOREIGN KEY(document_id) REFERENCES documents (id) ON DELETE CASCADE
);
CREATE INDEX ix_chat_document_conversations_document_id ON chat_document_conversations (document_id);
CREATE INDEX ix_chat_document_conversations_room_id ON chat_document_conversations (room_id);
CREATE INDEX ix_chat_document_conversations_user_id ON chat_document_conversations (user_id);

CREATE TABLE chat_drafts (
	id SERIAL NOT NULL,
	user_id INTEGER NOT NULL,
	room_id UUID NOT NULL,
	session_key VARCHAR(36) DEFAULT '' NOT NULL,
	revision INTEGER NOT NULL,
	mutation_key UUID,
	last_sent_key UUID,
	payload TEXT NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	CONSTRAINT uq_chat_draft_user_room_session UNIQUE (user_id, room_id, session_key),
	FOREIGN KEY(room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE
);
CREATE INDEX ix_chat_drafts_room_id ON chat_drafts (room_id);
CREATE INDEX ix_chat_drafts_user_id ON chat_drafts (user_id);

CREATE TABLE chat_draft_files (
	id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	room_id UUID NOT NULL,
	session_key VARCHAR(36) DEFAULT '' NOT NULL,
	file_id UUID NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(file_id) REFERENCES files (id),
	FOREIGN KEY(room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE,
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE
);
CREATE INDEX ix_chat_draft_files_user_id ON chat_draft_files (user_id);
CREATE INDEX ix_chat_draft_files_file_id ON chat_draft_files (file_id);
CREATE INDEX ix_chat_draft_files_room_id ON chat_draft_files (room_id);

CREATE TABLE calendar_event_exceptions (
	id UUID NOT NULL,
	event_id UUID NOT NULL,
	recurrence_key VARCHAR(100) NOT NULL,
	content_encrypted TEXT NOT NULL,
	PRIMARY KEY (id),
	CONSTRAINT uq_calendar_exception UNIQUE (event_id, recurrence_key),
	FOREIGN KEY(event_id) REFERENCES calendar_events (id)
);
CREATE INDEX ix_calendar_event_exceptions_event_id ON calendar_event_exceptions (event_id);

CREATE TABLE calendar_occurrences (
	id UUID NOT NULL,
	calendar_id INTEGER NOT NULL,
	event_id UUID NOT NULL,
	recurrence_key VARCHAR(100) NOT NULL,
	event_revision INTEGER NOT NULL,
	start_at TIMESTAMP WITH TIME ZONE NOT NULL,
	end_at TIMESTAMP WITH TIME ZONE NOT NULL,
	transparent BOOLEAN NOT NULL,
	cancelled BOOLEAN NOT NULL,
	payload_encrypted TEXT NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(calendar_id) REFERENCES calendar_feeds (id),
	CONSTRAINT uq_calendar_occurrence UNIQUE (event_id, recurrence_key),
	FOREIGN KEY(event_id) REFERENCES calendar_events (id)
);
CREATE INDEX ix_calendar_occurrences_calendar_id ON calendar_occurrences (calendar_id);
CREATE INDEX ix_calendar_occurrences_window ON calendar_occurrences (calendar_id, start_at, end_at);
CREATE INDEX ix_calendar_occurrences_event_id ON calendar_occurrences (event_id);

CREATE TABLE calendar_projection_windows (
	id UUID NOT NULL,
	event_id UUID NOT NULL,
	event_revision INTEGER NOT NULL,
	start_at TIMESTAMP WITH TIME ZONE NOT NULL,
	end_at TIMESTAMP WITH TIME ZONE NOT NULL,
	built_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(event_id) REFERENCES calendar_events (id),
	CONSTRAINT uq_calendar_projection_window UNIQUE (event_id, event_revision, start_at, end_at)
);
CREATE INDEX ix_calendar_projection_windows_event_id ON calendar_projection_windows (event_id);
CREATE INDEX ix_calendar_projection_expiry ON calendar_projection_windows (built_at, event_id);

CREATE TABLE calendar_actions (
	id UUID NOT NULL,
	event_id UUID NOT NULL,
	recurrence_key VARCHAR(100),
	anchor VARCHAR(8) DEFAULT 'start' NOT NULL,
	offset_minutes INTEGER DEFAULT '0' NOT NULL,
	instructions_encrypted TEXT NOT NULL,
	active BOOLEAN DEFAULT 'true' NOT NULL,
	revision INTEGER DEFAULT '1' NOT NULL,
	max_lateness_minutes INTEGER DEFAULT '60' NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	CONSTRAINT ck_calendar_action_lateness CHECK (max_lateness_minutes >= 0),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT ck_calendar_action_anchor CHECK (anchor IN ('start', 'end')),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(event_id) REFERENCES calendar_events (id)
);
CREATE INDEX ix_calendar_actions_event_id ON calendar_actions (event_id);

CREATE TABLE calendar_sync_operations (
	id UUID NOT NULL,
	calendar_id INTEGER NOT NULL,
	event_id UUID NOT NULL,
	revision INTEGER NOT NULL,
	deleting BOOLEAN NOT NULL,
	content_encrypted TEXT NOT NULL,
	content_hash VARCHAR(64) NOT NULL,
	state VARCHAR(16) DEFAULT 'pending' NOT NULL,
	attempts INTEGER DEFAULT '0' NOT NULL,
	error_message VARCHAR(500),
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	completed_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	FOREIGN KEY(event_id) REFERENCES calendar_events (id),
	CONSTRAINT ck_calendar_sync_state CHECK (state IN ('pending', 'success', 'conflict', 'error')),
	CONSTRAINT uq_calendar_sync_revision UNIQUE (event_id, revision),
	FOREIGN KEY(calendar_id) REFERENCES calendar_feeds (id)
);
CREATE INDEX ix_calendar_sync_pending ON calendar_sync_operations (calendar_id, created_at) WHERE (state)::text = ANY ((ARRAY['pending'::character varying, 'error'::character varying])::text[]);
CREATE INDEX ix_calendar_sync_operations_event_id ON calendar_sync_operations (event_id);
CREATE INDEX ix_calendar_sync_operations_calendar_id ON calendar_sync_operations (calendar_id);

CREATE TABLE calendar_event_revisions (
	id UUID NOT NULL,
	event_id UUID NOT NULL,
	contact_id UUID,
	process_definition_id INTEGER,
	revision INTEGER NOT NULL,
	content_encrypted TEXT NOT NULL,
	deleting BOOLEAN NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(contact_id) REFERENCES memory_items (id),
	FOREIGN KEY(process_definition_id) REFERENCES process_definitions (id),
	FOREIGN KEY(event_id) REFERENCES calendar_events (id),
	CONSTRAINT uq_calendar_event_revision UNIQUE (event_id, revision)
);
CREATE INDEX ix_calendar_event_revisions_process_definition_id ON calendar_event_revisions (process_definition_id);
CREATE INDEX ix_calendar_event_revisions_event_id ON calendar_event_revisions (event_id);
CREATE INDEX ix_calendar_event_revisions_contact_id ON calendar_event_revisions (contact_id);

CREATE TABLE tasks (
	id UUID NOT NULL,
	revision INTEGER DEFAULT '1' NOT NULL,
	label VARCHAR(400) NOT NULL,
	objective_media_type VARCHAR(40) DEFAULT 'text/markdown' NOT NULL,
	objective_legacy_source TEXT,
	objective TEXT,
	status taskstatus DEFAULT 'CREATE' NOT NULL,
	paused BOOLEAN DEFAULT 'false' NOT NULL,
	ai BOOLEAN NOT NULL,
	feedback TEXT,
	cost FLOAT NOT NULL,
	effort VARCHAR(20) DEFAULT 'standard' NOT NULL,
	forced_route VARCHAR(10),
	forced_effort VARCHAR(20),
	reasoning_effort_override VARCHAR(20),
	auto_approve BOOLEAN DEFAULT 'false' NOT NULL,
	agent_id INTEGER,
	goal_id UUID,
	topic_id UUID,
	contact_memory_item_id UUID,
	requester_agent_id INTEGER,
	requester_user_id INTEGER,
	messenger_connection_id INTEGER,
	messenger_message_id UUID,
	message_platform VARCHAR(100),
	message_group_id VARCHAR(512),
	dispatch_result JSONB,
	execution_result JSONB,
	data JSONB,
	lifecycle_timing JSONB,
	messages JSONB,
	parent_id UUID,
	source_task_id UUID,
	plan JSONB,
	lease_token UUID,
	lease_owner VARCHAR(200),
	lease_expires_at TIMESTAMP WITH TIME ZONE,
	next_attempt_at TIMESTAMP WITH TIME ZONE,
	attempt_count INTEGER DEFAULT '0' NOT NULL,
	consecutive_failures INTEGER DEFAULT '0' NOT NULL,
	last_error TEXT,
	cancel_requested BOOLEAN DEFAULT 'false' NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(source_task_id) REFERENCES tasks (id),
	FOREIGN KEY(messenger_message_id) REFERENCES messenger_messages (id) ON DELETE SET NULL,
	FOREIGN KEY(requester_user_id) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(contact_memory_item_id) REFERENCES memory_items (id) ON DELETE SET NULL,
	FOREIGN KEY(goal_id) REFERENCES goals (id) ON DELETE SET NULL,
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(parent_id) REFERENCES tasks (id),
	FOREIGN KEY(messenger_connection_id) REFERENCES connections (id) ON DELETE SET NULL,
	FOREIGN KEY(requester_agent_id) REFERENCES agents (id),
	FOREIGN KEY(topic_id) REFERENCES topics (id) ON DELETE SET NULL,
	FOREIGN KEY(agent_id) REFERENCES agents (id)
);
CREATE INDEX ix_tasks_parent_id ON tasks (parent_id);
CREATE INDEX ix_tasks_lease_expires_at ON tasks (lease_expires_at);
CREATE INDEX ix_tasks_recent ON tasks (created_at, id) WHERE deleted_at IS NULL;
CREATE INDEX ix_tasks_agent_id ON tasks (agent_id);
CREATE INDEX ix_tasks_contact_memory_item_id ON tasks (contact_memory_item_id);
CREATE INDEX ix_tasks_messenger_connection_id ON tasks (messenger_connection_id);
CREATE INDEX ix_tasks_source_task_id ON tasks (source_task_id);
CREATE INDEX ix_tasks_next_attempt_at ON tasks (next_attempt_at);
CREATE INDEX ix_tasks_id ON tasks (id);
CREATE INDEX ix_tasks_topic_id ON tasks (topic_id);
CREATE INDEX ix_tasks_requester_agent_id ON tasks (requester_agent_id);
CREATE UNIQUE INDEX ix_tasks_messenger_message_id ON tasks (messenger_message_id);
CREATE INDEX ix_tasks_lease_token ON tasks (lease_token);
CREATE INDEX ix_tasks_agent_recent ON tasks (agent_id, created_at, id) WHERE deleted_at IS NULL;
CREATE INDEX ix_tasks_goal_id ON tasks (goal_id);
CREATE INDEX ix_tasks_requester_user_id ON tasks (requester_user_id);

CREATE TABLE voice_turn_deletions (
	id UUID NOT NULL,
	session_id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	status VARCHAR(20) NOT NULL,
	requested_at TIMESTAMP WITH TIME ZONE NOT NULL,
	completed_at TIMESTAMP WITH TIME ZONE,
	last_error TEXT,
	PRIMARY KEY (id),
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE RESTRICT,
	FOREIGN KEY(session_id) REFERENCES voice_sessions (id) ON DELETE RESTRICT
);
CREATE INDEX ix_voice_turn_deletions_status ON voice_turn_deletions (status);
CREATE INDEX ix_voice_turn_deletions_session_id ON voice_turn_deletions (session_id);

CREATE TABLE deep_submissions (
	id UUID NOT NULL,
	session_id UUID,
	message_id UUID NOT NULL,
	response_message_id UUID,
	state VARCHAR(20) NOT NULL,
	last_sequence INTEGER NOT NULL,
	stop_requested BOOLEAN DEFAULT 'false' NOT NULL,
	lease_until TIMESTAMP WITH TIME ZONE,
	lease_token UUID,
	inference_admission JSONB,
	encrypted_checkpoint TEXT,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (message_id),
	FOREIGN KEY(response_message_id) REFERENCES messenger_messages (id) ON DELETE SET NULL,
	FOREIGN KEY(session_id) REFERENCES deep_sessions (id) ON DELETE CASCADE,
	FOREIGN KEY(message_id) REFERENCES messenger_messages (id) ON DELETE CASCADE
);
CREATE INDEX ix_deep_submissions_state ON deep_submissions (state);
CREATE UNIQUE INDEX uq_deep_active_submission ON deep_submissions (session_id) WHERE (state)::text = 'running'::text;
CREATE INDEX ix_deep_submissions_session_id ON deep_submissions (session_id);

CREATE TABLE conversation_rounds (
	id UUID NOT NULL,
	room_id UUID NOT NULL,
	voice_session_id UUID,
	topic_id UUID,
	contact_memory_item_id UUID,
	requester_user_id INTEGER,
	contact_permission_key VARCHAR(512),
	contact_authorization_pending BOOLEAN DEFAULT 'false' NOT NULL,
	language VARCHAR(10) DEFAULT 'fr' NOT NULL,
	driver_code VARCHAR(50) DEFAULT 'internal' NOT NULL,
	status VARCHAR(30) DEFAULT 'FROZEN' NOT NULL,
	execution_result JSONB,
	process_launch_admission JSONB,
	process_preparations JSONB,
	encrypted_checkpoint TEXT,
	control_action VARCHAR(20),
	response_only BOOLEAN DEFAULT 'false' NOT NULL,
	sequence INTEGER,
	source_round_id UUID,
	resolved_by_round_id UUID,
	effective_objective TEXT,
	delivery_state VARCHAR(30) DEFAULT 'PENDING' NOT NULL,
	effect_started BOOLEAN DEFAULT 'false' NOT NULL,
	effect_started_at TIMESTAMP WITH TIME ZONE,
	lease_token UUID,
	lease_owner VARCHAR(200),
	lease_expires_at TIMESTAMP WITH TIME ZONE,
	attempt_count INTEGER DEFAULT '0' NOT NULL,
	last_error TEXT,
	first_text_at TIMESTAMP WITH TIME ZONE,
	first_audio_at TIMESTAMP WITH TIME ZONE,
	interrupted_at TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	finished_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	FOREIGN KEY(source_round_id) REFERENCES conversation_rounds (id) ON DELETE SET NULL,
	FOREIGN KEY(contact_memory_item_id) REFERENCES memory_items (id) ON DELETE SET NULL,
	FOREIGN KEY(voice_session_id) REFERENCES voice_sessions (id) ON DELETE CASCADE,
	CONSTRAINT uq_conversation_round_voice_session_sequence UNIQUE (voice_session_id, sequence),
	FOREIGN KEY(resolved_by_round_id) REFERENCES conversation_rounds (id) ON DELETE SET NULL,
	FOREIGN KEY(requester_user_id) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(topic_id) REFERENCES topics (id) ON DELETE SET NULL,
	FOREIGN KEY(room_id) REFERENCES messenger_rooms (id) ON DELETE RESTRICT
);
CREATE INDEX ix_conversation_rounds_room_id ON conversation_rounds (room_id);
CREATE INDEX ix_conversation_rounds_status ON conversation_rounds (status);
CREATE INDEX ix_conversation_rounds_resolved_by_round_id ON conversation_rounds (resolved_by_round_id);
CREATE UNIQUE INDEX uq_conversation_round_processing_room ON conversation_rounds (room_id) WHERE (status)::text = ANY ((ARRAY['CLAIMED'::character varying, 'RUNNING'::character varying])::text[]);
CREATE UNIQUE INDEX uq_conversation_round_frozen_room ON conversation_rounds (room_id) WHERE status = 'FROZEN';
CREATE INDEX ix_conversation_rounds_voice_session_id ON conversation_rounds (voice_session_id);
CREATE INDEX ix_conversation_rounds_requester_user_id ON conversation_rounds (requester_user_id);
CREATE INDEX ix_conversation_rounds_lease_token ON conversation_rounds (lease_token);
CREATE INDEX ix_conversation_rounds_topic_id ON conversation_rounds (topic_id);
CREATE INDEX ix_conversation_rounds_contact_memory_item_id ON conversation_rounds (contact_memory_item_id);
CREATE INDEX ix_conversation_rounds_source_round_id ON conversation_rounds (source_round_id);
CREATE INDEX ix_conversation_rounds_lease_expires_at ON conversation_rounds (lease_expires_at);

CREATE TABLE messenger_message_files (
	message_id UUID NOT NULL,
	position INTEGER NOT NULL,
	file_id UUID NOT NULL,
	PRIMARY KEY (message_id, position),
	FOREIGN KEY(message_id) REFERENCES messenger_messages (id) ON DELETE CASCADE,
	FOREIGN KEY(file_id) REFERENCES messenger_files (id) ON DELETE CASCADE
);
CREATE INDEX ix_messenger_message_files_file_id ON messenger_message_files (file_id);

CREATE TABLE goal_calendar_plans (
	id UUID NOT NULL,
	goal_id UUID NOT NULL,
	title VARCHAR(400) NOT NULL,
	config JSONB NOT NULL,
	valid_from TIMESTAMP WITH TIME ZONE NOT NULL,
	valid_until TIMESTAMP WITH TIME ZONE,
	next_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	FOREIGN KEY(goal_id) REFERENCES goals (id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX uq_goal_calendar_plan_open ON goal_calendar_plans (goal_id) WHERE valid_until IS NULL;
CREATE INDEX ix_goal_calendar_plans_next_at ON goal_calendar_plans (next_at);
CREATE INDEX ix_goal_calendar_plans_goal_id ON goal_calendar_plans (goal_id);

CREATE TABLE chat_push_deliveries (
	id UUID NOT NULL,
	subscription_id UUID NOT NULL,
	user_id INTEGER NOT NULL,
	message_id UUID NOT NULL,
	room_id UUID NOT NULL,
	status VARCHAR(20) DEFAULT 'pending' NOT NULL,
	attempts INTEGER DEFAULT '0' NOT NULL,
	available_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	locked_at TIMESTAMP WITH TIME ZONE,
	delivered_at TIMESTAMP WITH TIME ZONE,
	last_error TEXT,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE,
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE CASCADE,
	CONSTRAINT ck_chat_push_delivery_status CHECK (status IN ('pending', 'sending', 'sent', 'cancelled', 'failed')),
	FOREIGN KEY(message_id) REFERENCES messenger_messages (id) ON DELETE CASCADE,
	FOREIGN KEY(subscription_id) REFERENCES chat_push_subscriptions (id) ON DELETE CASCADE,
	CONSTRAINT uq_chat_push_delivery_subscription_message UNIQUE (subscription_id, message_id)
);
CREATE INDEX ix_chat_push_deliveries_user_id ON chat_push_deliveries (user_id);
CREATE INDEX ix_chat_push_deliveries_room_id ON chat_push_deliveries (room_id);
CREATE INDEX ix_chat_push_deliveries_status ON chat_push_deliveries (status);
CREATE INDEX ix_chat_push_deliveries_message_id ON chat_push_deliveries (message_id);
CREATE INDEX ix_chat_push_deliveries_subscription_id ON chat_push_deliveries (subscription_id);
CREATE INDEX ix_chat_push_deliveries_available_at ON chat_push_deliveries (available_at);

CREATE TABLE mail_outbound_deliveries (
	id UUID NOT NULL,
	connection_id INTEGER,
	agent_id INTEGER,
	agent_label VARCHAR(255) DEFAULT '' NOT NULL,
	sender_address VARCHAR(320) DEFAULT '' NOT NULL,
	delivery_kind VARCHAR(16) DEFAULT 'send' NOT NULL,
	to_addresses JSONB DEFAULT '[]'::jsonb NOT NULL,
	cc_addresses JSONB DEFAULT '[]'::jsonb NOT NULL,
	bcc_addresses JSONB DEFAULT '[]'::jsonb NOT NULL,
	subject TEXT DEFAULT '' NOT NULL,
	body TEXT DEFAULT '' NOT NULL,
	html_body TEXT,
	attachment_metadata JSONB DEFAULT '[]'::jsonb NOT NULL,
	raw_message BYTEA,
	idempotency_key VARCHAR(128) NOT NULL,
	payload_fingerprint VARCHAR(64) NOT NULL,
	mcp_recovery_binding VARCHAR(64),
	rfc_message_id VARCHAR(255) NOT NULL,
	ai_disclosure_version VARCHAR(32) NOT NULL,
	status VARCHAR(32) NOT NULL,
	approval_required BOOLEAN DEFAULT 'false' NOT NULL,
	authorization_id UUID,
	approver_user_id INTEGER,
	reviewed_by_user_id INTEGER,
	reviewed_at TIMESTAMP WITH TIME ZONE,
	approval_notified_at TIMESTAMP WITH TIME ZONE,
	approval_notification_after TIMESTAMP WITH TIME ZONE,
	rejection_reason TEXT,
	smtp_response_code INTEGER,
	accepted_recipients INTEGER NOT NULL,
	rejected_recipients INTEGER NOT NULL,
	sent_at TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	CONSTRAINT ck_mail_delivery_kind CHECK (delivery_kind IN ('send', 'reply', 'forward')),
	FOREIGN KEY(approver_user_id) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE SET NULL,
	CONSTRAINT ck_mail_delivery_status CHECK (status IN ('pending_approval', 'claimed', 'submitting', 'sent', 'rejected', 'uncertain', 'error')),
	FOREIGN KEY(connection_id) REFERENCES connections (id) ON DELETE SET NULL,
	CONSTRAINT uq_mail_delivery_connection_idempotency UNIQUE (connection_id, idempotency_key),
	CONSTRAINT ck_mail_delivery_recipient_counts CHECK (accepted_recipients >= 0 AND rejected_recipients >= 0),
	FOREIGN KEY(reviewed_by_user_id) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(authorization_id) REFERENCES service_action_authorizations (id) ON DELETE RESTRICT
);
CREATE INDEX ix_mail_outbound_deliveries_authorization_id ON mail_outbound_deliveries (authorization_id);
CREATE INDEX ix_mail_delivery_status_updated ON mail_outbound_deliveries (status, updated_at);
CREATE INDEX ix_mail_delivery_agent_created ON mail_outbound_deliveries (agent_id, created_at);
CREATE INDEX ix_mail_outbound_deliveries_connection_id ON mail_outbound_deliveries (connection_id);
CREATE INDEX ix_mail_outbound_deliveries_agent_id ON mail_outbound_deliveries (agent_id);
CREATE INDEX ix_mail_outbound_deliveries_reviewed_by_user_id ON mail_outbound_deliveries (reviewed_by_user_id);
CREATE INDEX ix_mail_delivery_approver_pending ON mail_outbound_deliveries (approver_user_id, status, created_at);
CREATE INDEX ix_mail_outbound_deliveries_approver_user_id ON mail_outbound_deliveries (approver_user_id);

CREATE TABLE mail_inbound_receipts (
	id UUID NOT NULL,
	connection_id INTEGER,
	agent_id INTEGER,
	agent_label VARCHAR(255) NOT NULL,
	message_ref VARCHAR(2048) NOT NULL,
	sender_address VARCHAR(320) NOT NULL,
	subject TEXT NOT NULL,
	summary JSONB NOT NULL,
	content JSONB,
	known_contact BOOLEAN NOT NULL,
	dispatch_requested BOOLEAN NOT NULL,
	status VARCHAR(32) NOT NULL,
	authorization_id UUID,
	authorization_generation INTEGER DEFAULT 0 NOT NULL,
	configuration_fingerprint VARCHAR(64),
	waiting_contexts JSONB NOT NULL,
	authorized_at TIMESTAMP WITH TIME ZONE,
	admitted_at TIMESTAMP WITH TIME ZONE,
	read_at TIMESTAMP WITH TIME ZONE,
	error VARCHAR(255),
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(authorization_id) REFERENCES service_action_authorizations (id) ON DELETE RESTRICT,
	FOREIGN KEY(connection_id) REFERENCES connections (id) ON DELETE SET NULL,
	CONSTRAINT uq_mail_inbound_connection_ref UNIQUE (connection_id, message_ref),
	CONSTRAINT ck_mail_inbound_status CHECK (status IN ('received', 'pending_approval', 'authorized', 'admitted', 'rejected', 'blocked', 'error')),
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE SET NULL
);
CREATE INDEX ix_mail_inbound_receipts_authorization_id ON mail_inbound_receipts (authorization_id);
CREATE INDEX ix_mail_inbound_agent_created ON mail_inbound_receipts (agent_id, created_at);
CREATE INDEX ix_mail_inbound_receipts_agent_id ON mail_inbound_receipts (agent_id);
CREATE INDEX ix_mail_inbound_receipts_connection_id ON mail_inbound_receipts (connection_id);

CREATE TABLE service_task_mcp_receipts (
	id UUID NOT NULL,
	task_id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	operation_uuid UUID NOT NULL,
	tool_name TEXT NOT NULL,
	acknowledged BOOLEAN DEFAULT true NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE,
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE CASCADE,
	UNIQUE (task_id, operation_uuid)
);
CREATE INDEX ix_service_task_mcp_receipts_agent_id ON service_task_mcp_receipts (agent_id);

CREATE TABLE llm_document_analyses (
	id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	task_id UUID,
	idempotency_key VARCHAR(255),
	input JSONB NOT NULL,
	checkpoint JSONB DEFAULT '{}'::jsonb NOT NULL,
	authority JSONB DEFAULT '{}'::jsonb NOT NULL,
	dispatch JSONB DEFAULT '{}'::jsonb NOT NULL,
	authorization_settled BOOLEAN DEFAULT false NOT NULL,
	status VARCHAR(20) NOT NULL,
	output JSONB,
	error JSONB,
	lease_token UUID,
	lease_expires_at TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE SET NULL,
	FOREIGN KEY(agent_id) REFERENCES agents (id),
	UNIQUE (agent_id, idempotency_key)
);
CREATE INDEX ix_llm_document_analyses_agent_id ON llm_document_analyses (agent_id);
CREATE INDEX ix_llm_document_analyses_status ON llm_document_analyses (status);
CREATE INDEX ix_llm_document_analyses_task_id ON llm_document_analyses (task_id);
CREATE INDEX ix_llm_document_analyses_lease_expires_at ON llm_document_analyses (lease_expires_at);

CREATE TABLE calendar_sync_runs (
	id UUID NOT NULL,
	calendar_id INTEGER NOT NULL,
	source_revision INTEGER NOT NULL,
	stage VARCHAR(40) NOT NULL,
	state VARCHAR(16) NOT NULL,
	error_category VARCHAR(100),
	operation_id UUID,
	http_status INTEGER,
	error_location VARCHAR(300),
	progress JSONB DEFAULT '{}' NOT NULL,
	started_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	finished_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	FOREIGN KEY(operation_id) REFERENCES calendar_sync_operations (id),
	FOREIGN KEY(calendar_id) REFERENCES calendar_feeds (id)
);
CREATE INDEX ix_calendar_sync_runs_calendar_id ON calendar_sync_runs (calendar_id);
CREATE INDEX ix_calendar_sync_runs_recent ON calendar_sync_runs (calendar_id, started_at);

CREATE TABLE calendar_triggers (
	id UUID NOT NULL,
	calendar_id INTEGER NOT NULL,
	event_id UUID NOT NULL,
	recurrence_key VARCHAR(100) NOT NULL,
	action_key VARCHAR(100) NOT NULL,
	action_revision INTEGER,
	launch_number INTEGER DEFAULT '0' NOT NULL,
	event_revision INTEGER NOT NULL,
	fingerprint VARCHAR(64) NOT NULL,
	trigger_kind VARCHAR(16) DEFAULT 'alarm' NOT NULL,
	event_uid VARCHAR(255) NOT NULL,
	occurrence_at TIMESTAMP WITH TIME ZONE NOT NULL,
	max_lateness_minutes INTEGER DEFAULT '60' NOT NULL,
	task_id UUID,
	process_run_id UUID,
	status VARCHAR(16) DEFAULT 'scheduled' NOT NULL,
	error_message VARCHAR(500),
	dispatch_encrypted TEXT NOT NULL,
	lease_token UUID,
	lease_expires_at TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	completed_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE SET NULL,
	FOREIGN KEY(calendar_id) REFERENCES calendar_feeds (id),
	CONSTRAINT uq_calendar_action_launch UNIQUE (event_id, recurrence_key, action_key, launch_number),
	FOREIGN KEY(process_run_id) REFERENCES process_runs (id) ON DELETE SET NULL,
	FOREIGN KEY(event_id) REFERENCES calendar_events (id),
	CONSTRAINT ck_calendar_trigger_status CHECK (status IN ('scheduled', 'pending', 'submitted', 'error', 'cancelled', 'skipped')),
	CONSTRAINT uq_calendar_trigger_fingerprint UNIQUE (calendar_id, fingerprint)
);
CREATE INDEX ix_calendar_triggers_event_id ON calendar_triggers (event_id);
CREATE INDEX ix_calendar_triggers_due ON calendar_triggers (occurrence_at) WHERE (status)::text = ANY ((ARRAY['scheduled'::character varying, 'pending'::character varying, 'error'::character varying])::text[]);
CREATE INDEX ix_calendar_triggers_calendar_id ON calendar_triggers (calendar_id);
CREATE INDEX ix_calendar_triggers_calendar_created ON calendar_triggers (calendar_id, created_at);
CREATE INDEX ix_calendar_triggers_process_run_id ON calendar_triggers (process_run_id);

CREATE TABLE document_revisions (
	temporal JSONB,
	id UUID NOT NULL,
	document_id UUID NOT NULL,
	revision INTEGER NOT NULL,
	task_id UUID,
	provider_code VARCHAR(80) NOT NULL,
	resource_id VARCHAR(1024) NOT NULL,
	content TEXT,
	content_hash VARCHAR(64) NOT NULL,
	document_content_version BOOLEAN,
	document_append BOOLEAN DEFAULT 'false' NOT NULL,
	content_type VARCHAR(50) NOT NULL,
	media_type VARCHAR(255) NOT NULL,
	content_profile_version INTEGER,
	format_version INTEGER DEFAULT '1' NOT NULL,
	filename VARCHAR(500),
	title VARCHAR(500) NOT NULL,
	metadata JSONB DEFAULT '{}'::jsonb NOT NULL,
	author_agent_id INTEGER,
	author_user_id INTEGER,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	file_id UUID,
	storage_kind VARCHAR(10) DEFAULT 'text' NOT NULL,
	document_source_revision_id UUID,
	PRIMARY KEY (id),
	FOREIGN KEY(document_source_revision_id) REFERENCES document_revisions (id) ON DELETE RESTRICT,
	FOREIGN KEY(author_user_id) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE SET NULL,
	CONSTRAINT ck_document_revisions_storage CHECK (storage_kind IN ('text','file') AND ((storage_kind='text' AND file_id IS NULL) OR (storage_kind='file' AND file_id IS NOT NULL AND content IS NULL))),
	FOREIGN KEY(file_id) REFERENCES files (id) ON DELETE RESTRICT,
	FOREIGN KEY(author_agent_id) REFERENCES agents (id) ON DELETE SET NULL,
	CONSTRAINT uq_document_revision UNIQUE (document_id, revision),
	FOREIGN KEY(document_id) REFERENCES documents (id) ON DELETE CASCADE
);
CREATE INDEX ix_document_revisions_author_user_id ON document_revisions (author_user_id);
CREATE INDEX ix_document_revisions_native_content ON document_revisions (resource_id) WHERE provider_code = 'native' AND content IS NOT NULL;
CREATE INDEX ix_document_revisions_author_agent_id ON document_revisions (author_agent_id);
CREATE INDEX ix_document_revisions_file_id ON document_revisions (file_id);
CREATE INDEX ix_document_revisions_task_id ON document_revisions (task_id);
CREATE INDEX ix_document_revisions_document_id ON document_revisions (document_id);

CREATE TABLE document_sources (
	id UUID NOT NULL,
	document_id UUID NOT NULL,
	task_id UUID,
	conversation_round_id UUID,
	source_kind VARCHAR(80) NOT NULL,
	source_ref VARCHAR(1024) NOT NULL,
	excerpt TEXT DEFAULT '' NOT NULL,
	content_hash VARCHAR(64),
	metadata JSONB DEFAULT '{}'::jsonb NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(document_id) REFERENCES documents (id) ON DELETE CASCADE,
	CONSTRAINT uq_document_source UNIQUE (document_id, source_kind, source_ref),
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE CASCADE,
	FOREIGN KEY(conversation_round_id) REFERENCES conversation_rounds (id) ON DELETE CASCADE
);
CREATE INDEX ix_document_sources_document_id ON document_sources (document_id);
CREATE INDEX ix_document_sources_task_id ON document_sources (task_id);
CREATE INDEX ix_document_sources_content_hash ON document_sources (content_hash);
CREATE INDEX ix_document_sources_conversation_round_id ON document_sources (conversation_round_id);
CREATE INDEX ix_document_sources_source_kind ON document_sources (source_kind);

CREATE TABLE task_file_link_repairs (
	id UUID NOT NULL,
	task_id UUID NOT NULL,
	operation_uuid UUID NOT NULL,
	runtime VARCHAR(100) NOT NULL,
	available_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (task_id, operation_uuid),
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE CASCADE
);
CREATE INDEX ix_task_file_link_repairs_task_id ON task_file_link_repairs (task_id);
CREATE INDEX ix_task_file_link_repairs_available_at ON task_file_link_repairs (available_at);

CREATE TABLE task_amendments (
	id UUID NOT NULL,
	task_id UUID NOT NULL,
	source_kind VARCHAR(40) NOT NULL,
	source_id VARCHAR(200) NOT NULL,
	idempotency_key VARCHAR(64) NOT NULL,
	disposition VARCHAR(30) NOT NULL,
	instruction TEXT NOT NULL,
	reason TEXT,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	applied_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	CONSTRAINT uq_task_amendments_idempotency_key UNIQUE (idempotency_key),
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE CASCADE
);
CREATE INDEX ix_task_amendments_task_id ON task_amendments (task_id);

CREATE TABLE task_attempts (
	id UUID NOT NULL,
	task_id UUID NOT NULL,
	attempt_number INTEGER NOT NULL,
	phase VARCHAR(20) NOT NULL,
	status VARCHAR(20) NOT NULL,
	worker_id VARCHAR(200) NOT NULL,
	lease_token UUID NOT NULL,
	started_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	finished_at TIMESTAMP WITH TIME ZONE,
	retryable BOOLEAN DEFAULT 'false' NOT NULL,
	error TEXT,
	cost FLOAT DEFAULT '0' NOT NULL,
	data JSONB,
	PRIMARY KEY (id),
	CONSTRAINT uq_task_attempt_number UNIQUE (task_id, attempt_number),
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX ix_task_attempts_lease_token ON task_attempts (lease_token);
CREATE INDEX ix_task_attempts_task_id ON task_attempts (task_id);

CREATE TABLE memory_revisions (
	temporal JSONB,
	id UUID NOT NULL,
	item_id UUID NOT NULL,
	revision INTEGER NOT NULL,
	task_id UUID,
	provider_code VARCHAR(80) NOT NULL,
	resource_id VARCHAR(1024) NOT NULL,
	content TEXT,
	content_hash VARCHAR(64) NOT NULL,
	document_content_version BOOLEAN,
	document_append BOOLEAN DEFAULT 'false' NOT NULL,
	content_type VARCHAR(50) NOT NULL,
	media_type VARCHAR(255) NOT NULL,
	content_profile_version INTEGER,
	filename VARCHAR(500),
	title VARCHAR(500) NOT NULL,
	keywords JSONB DEFAULT '[]'::jsonb NOT NULL,
	metadata JSONB DEFAULT '{}'::jsonb NOT NULL,
	author_agent_id INTEGER,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(author_agent_id) REFERENCES agents (id) ON DELETE SET NULL,
	FOREIGN KEY(item_id) REFERENCES memory_items (id) ON DELETE CASCADE,
	CONSTRAINT uq_memory_item_revision UNIQUE (item_id, revision),
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE SET NULL
);
CREATE INDEX ix_memory_revisions_item_id ON memory_revisions (item_id);
CREATE INDEX ix_memory_revisions_native_content ON memory_revisions (resource_id) WHERE provider_code = 'native' AND content IS NOT NULL;
CREATE INDEX ix_memory_revisions_task_id ON memory_revisions (task_id);
CREATE INDEX ix_memory_revisions_author_agent_id ON memory_revisions (author_agent_id);

CREATE TABLE memory_sources (
	id UUID NOT NULL,
	item_id UUID NOT NULL,
	task_id UUID,
	conversation_round_id UUID,
	source_kind VARCHAR(80) NOT NULL,
	source_ref VARCHAR(1024) NOT NULL,
	excerpt TEXT DEFAULT '' NOT NULL,
	content_hash VARCHAR(64),
	metadata JSONB DEFAULT '{}'::jsonb NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE CASCADE,
	CONSTRAINT uq_memory_item_source UNIQUE (item_id, source_kind, source_ref),
	FOREIGN KEY(conversation_round_id) REFERENCES conversation_rounds (id) ON DELETE CASCADE,
	FOREIGN KEY(item_id) REFERENCES memory_items (id) ON DELETE CASCADE
);
CREATE INDEX ix_memory_sources_item_id ON memory_sources (item_id);
CREATE INDEX ix_memory_sources_content_hash ON memory_sources (content_hash);
CREATE INDEX ix_memory_sources_task_id ON memory_sources (task_id);
CREATE INDEX ix_memory_sources_conversation_round_id ON memory_sources (conversation_round_id);
CREATE INDEX ix_memory_sources_source_kind ON memory_sources (source_kind);

CREATE TABLE memory_usages (
	id UUID NOT NULL,
	item_id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	task_id UUID,
	access_kind VARCHAR(40) NOT NULL,
	query TEXT DEFAULT '' NOT NULL,
	rank INTEGER,
	score FLOAT,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(item_id) REFERENCES memory_items (id) ON DELETE CASCADE,
	CONSTRAINT uq_memory_usage_task_item UNIQUE (item_id, agent_id, task_id, access_kind),
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE SET NULL,
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE CASCADE
);
CREATE INDEX ix_memory_usages_item_id ON memory_usages (item_id);
CREATE INDEX ix_memory_usages_task_id ON memory_usages (task_id);
CREATE INDEX ix_memory_usages_agent_id ON memory_usages (agent_id);
CREATE INDEX ix_memory_usages_access_kind ON memory_usages (access_kind);
CREATE INDEX ix_memory_usages_created_at ON memory_usages (created_at);

CREATE TABLE deep_events (
	id UUID NOT NULL,
	submission_id UUID NOT NULL,
	sequence INTEGER NOT NULL,
	kind VARCHAR(24) NOT NULL,
	payload JSONB NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(submission_id) REFERENCES deep_submissions (id) ON DELETE CASCADE,
	CONSTRAINT uq_deep_event_sequence UNIQUE (submission_id, sequence)
);

CREATE TABLE conversation_delivery_resolutions (
	id UUID NOT NULL,
	round_id UUID NOT NULL,
	actor_user_id INTEGER,
	decision VARCHAR(20) NOT NULL,
	evidence TEXT NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (round_id),
	FOREIGN KEY(round_id) REFERENCES conversation_rounds (id) ON DELETE CASCADE,
	FOREIGN KEY(actor_user_id) REFERENCES users (id) ON DELETE SET NULL
);

CREATE TABLE conversation_round_messages (
	round_id UUID NOT NULL,
	message_id UUID NOT NULL,
	role VARCHAR(10) NOT NULL,
	response_sequence INTEGER,
	sequence INTEGER NOT NULL,
	consumed_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (round_id, message_id),
	CONSTRAINT ck_conversation_round_message_sequence CHECK (sequence > 0),
	CONSTRAINT ck_conversation_round_message_consumed_input CHECK (role = 'input' OR consumed_at IS NULL),
	FOREIGN KEY(message_id) REFERENCES messenger_messages (id) ON DELETE CASCADE,
	CONSTRAINT ck_conversation_round_message_role CHECK (role IN ('input', 'output')),
	FOREIGN KEY(round_id) REFERENCES conversation_rounds (id) ON DELETE CASCADE,
	CONSTRAINT ck_conversation_round_message_response CHECK ((role = 'input' AND response_sequence IS NULL) OR (role = 'output' AND response_sequence IS NOT NULL AND response_sequence > 0))
);
CREATE UNIQUE INDEX uq_conversation_round_output_sequence ON conversation_round_messages (round_id, response_sequence, sequence) WHERE role = 'output';
CREATE UNIQUE INDEX uq_conversation_round_input_sequence ON conversation_round_messages (round_id, sequence) WHERE role = 'input';
CREATE INDEX ix_conversation_round_messages_consumed_at ON conversation_round_messages (consumed_at);
CREATE INDEX ix_conversation_round_messages_message_id ON conversation_round_messages (message_id);

CREATE TABLE conversation_round_attempts (
	id UUID NOT NULL,
	round_id UUID NOT NULL,
	attempt_number INTEGER NOT NULL,
	worker_id VARCHAR(200) NOT NULL,
	lease_token UUID NOT NULL,
	inference_admission JSONB,
	status VARCHAR(30) DEFAULT 'CLAIMED' NOT NULL,
	error TEXT,
	started_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	finished_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	UNIQUE (lease_token),
	FOREIGN KEY(round_id) REFERENCES conversation_rounds (id) ON DELETE CASCADE,
	CONSTRAINT uq_conversation_round_attempt UNIQUE (round_id, attempt_number)
);
CREATE INDEX ix_conversation_round_attempts_round_id ON conversation_round_attempts (round_id);

CREATE TABLE conversation_task_links (
	id UUID NOT NULL,
	round_id UUID NOT NULL,
	task_id UUID NOT NULL,
	action_key VARCHAR(200) NOT NULL,
	notification_state VARCHAR(30) DEFAULT 'IDLE' NOT NULL,
	notification_message_id UUID,
	notification_lease_token UUID,
	notification_lease_expires_at TIMESTAMP WITH TIME ZONE,
	notification_attempt_count INTEGER DEFAULT '0' NOT NULL,
	notification_task_attempt_count INTEGER,
	notification_error TEXT,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE CASCADE,
	CONSTRAINT uq_conversation_task_action UNIQUE (round_id, action_key),
	FOREIGN KEY(notification_message_id) REFERENCES messenger_messages (id) ON DELETE SET NULL,
	FOREIGN KEY(round_id) REFERENCES conversation_rounds (id) ON DELETE CASCADE
);
CREATE INDEX ix_conversation_task_links_notification_message_id ON conversation_task_links (notification_message_id);
CREATE UNIQUE INDEX ix_conversation_task_links_task_id ON conversation_task_links (task_id);
CREATE INDEX ix_conversation_task_links_notification_lease_expires_at ON conversation_task_links (notification_lease_expires_at);
CREATE INDEX ix_conversation_task_links_round_id ON conversation_task_links (round_id);
CREATE INDEX ix_conversation_task_links_notification_lease_token ON conversation_task_links (notification_lease_token);

CREATE TABLE conversation_process_links (
	id UUID NOT NULL,
	round_id UUID NOT NULL,
	process_run_id UUID NOT NULL,
	action_key VARCHAR(200) NOT NULL,
	notification_state VARCHAR(30) DEFAULT 'PENDING' NOT NULL,
	notification_message_id UUID,
	notification_lease_token UUID,
	notification_lease_expires_at TIMESTAMP WITH TIME ZONE,
	notification_attempt_count INTEGER DEFAULT '0' NOT NULL,
	notification_error TEXT,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(process_run_id) REFERENCES process_runs (id) ON DELETE CASCADE,
	CONSTRAINT uq_conversation_process_action UNIQUE (round_id, action_key),
	FOREIGN KEY(notification_message_id) REFERENCES messenger_messages (id) ON DELETE SET NULL,
	FOREIGN KEY(round_id) REFERENCES conversation_rounds (id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX ix_conversation_process_links_process_run_id ON conversation_process_links (process_run_id);
CREATE INDEX ix_conversation_process_links_notification_lease_token ON conversation_process_links (notification_lease_token);
CREATE INDEX ix_conversation_process_links_notification_message_id ON conversation_process_links (notification_message_id);
CREATE INDEX ix_conversation_process_links_round_id ON conversation_process_links (round_id);
CREATE INDEX ix_conversation_process_links_notification_lease_expires_at ON conversation_process_links (notification_lease_expires_at);

CREATE TABLE code_conversation_links (
	id UUID NOT NULL,
	workspace_id UUID NOT NULL,
	room_id UUID NOT NULL,
	task_id UUID,
	requested_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE,
	UNIQUE (workspace_id, room_id),
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE SET NULL,
	FOREIGN KEY(workspace_id) REFERENCES code_workspaces (id) ON DELETE CASCADE
);
CREATE INDEX ix_code_conversation_links_task_id ON code_conversation_links (task_id);
CREATE INDEX ix_code_conversation_links_room_id ON code_conversation_links (room_id);
CREATE INDEX ix_code_conversation_links_workspace_id ON code_conversation_links (workspace_id);

CREATE TABLE code_display_requests (
	id SERIAL NOT NULL,
	workspace_id UUID NOT NULL,
	room_id UUID NOT NULL,
	task_id UUID,
	file VARCHAR(1024),
	view VARCHAR(10) NOT NULL,
	requested_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(workspace_id) REFERENCES code_workspaces (id) ON DELETE CASCADE,
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE SET NULL,
	FOREIGN KEY(room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE
);
CREATE INDEX ix_code_display_requests_workspace_id ON code_display_requests (workspace_id);
CREATE INDEX ix_code_display_requests_room_id ON code_display_requests (room_id);

CREATE TABLE goal_cycles (
	id UUID NOT NULL,
	memory_item_id UUID,
	goal_id UUID NOT NULL,
	sequence INTEGER NOT NULL,
	trigger_kind goalcycletriggerkind DEFAULT 'TEMPORAL' NOT NULL,
	source_cycle_id UUID,
	task_id UUID,
	process_run_reference UUID,
	process_run_engine VARCHAR(50),
	process_finished_at TIMESTAMP WITH TIME ZONE,
	status goalcyclestatus DEFAULT 'RUNNING' NOT NULL,
	verdict goalverdict,
	reason TEXT,
	progress_changed BOOLEAN,
	progress_summary TEXT,
	evidence JSONB DEFAULT '[]'::jsonb NOT NULL,
	continuation_context TEXT,
	task_finished_at TIMESTAMP WITH TIME ZONE,
	task_cost FLOAT DEFAULT '0' NOT NULL,
	judge_cost FLOAT DEFAULT '0' NOT NULL,
	judge_llm_id INTEGER,
	judge_attempt_count INTEGER DEFAULT '0' NOT NULL,
	judge_started_at TIMESTAMP WITH TIME ZONE,
	judge_finished_at TIMESTAMP WITH TIME ZONE,
	lease_token UUID,
	lease_owner VARCHAR(200),
	lease_expires_at TIMESTAMP WITH TIME ZONE,
	error TEXT,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (process_run_reference),
	CONSTRAINT uq_goal_cycle_relational_source UNIQUE (goal_id, source_cycle_id),
	FOREIGN KEY(goal_id) REFERENCES goals (id) ON DELETE CASCADE,
	FOREIGN KEY(judge_llm_id) REFERENCES llms (id) ON DELETE SET NULL,
	FOREIGN KEY(source_cycle_id) REFERENCES goal_cycles (id) ON DELETE SET NULL,
	CONSTRAINT ck_goal_cycle_single_work CHECK (task_id IS NULL OR process_run_reference IS NULL),
	CONSTRAINT uq_goal_cycle_sequence UNIQUE (goal_id, sequence),
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE SET NULL
);
CREATE INDEX ix_goal_cycles_lease_expires_at ON goal_cycles (lease_expires_at);
CREATE INDEX ix_goal_cycles_status ON goal_cycles (status);
CREATE UNIQUE INDEX ix_goal_cycles_memory_item_id ON goal_cycles (memory_item_id);
CREATE INDEX ix_goal_cycles_trigger_kind ON goal_cycles (trigger_kind);
CREATE INDEX ix_goal_cycles_task_finished_at ON goal_cycles (task_finished_at);
CREATE INDEX ix_goal_cycles_verdict ON goal_cycles (verdict);
CREATE UNIQUE INDEX ix_goal_cycles_task_id ON goal_cycles (task_id);
CREATE INDEX ix_goal_cycles_lease_token ON goal_cycles (lease_token);
CREATE INDEX ix_goal_cycles_judge_llm_id ON goal_cycles (judge_llm_id);
CREATE INDEX ix_goal_cycles_source_cycle_id ON goal_cycles (source_cycle_id);
CREATE INDEX ix_goal_cycles_goal_id ON goal_cycles (goal_id);

CREATE TABLE lab_operations (
	id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	task_id UUID,
	idempotency_key VARCHAR(255),
	input JSONB NOT NULL,
	checkpoint JSONB DEFAULT '{}'::jsonb NOT NULL,
	dispatch JSONB DEFAULT '{}'::jsonb NOT NULL,
	authority JSONB DEFAULT '{}'::jsonb NOT NULL,
	authorization_settled BOOLEAN DEFAULT false NOT NULL,
	status VARCHAR(20) NOT NULL,
	output JSONB,
	error JSONB,
	lease_token UUID,
	lease_expires_at TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (agent_id, idempotency_key),
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE SET NULL,
	FOREIGN KEY(agent_id) REFERENCES agents (id)
);
CREATE INDEX ix_lab_operations_task_id ON lab_operations (task_id);
CREATE INDEX ix_lab_operations_lease_expires_at ON lab_operations (lease_expires_at);
CREATE INDEX ix_lab_operations_agent_id ON lab_operations (agent_id);
CREATE INDEX ix_lab_operations_status ON lab_operations (status);

CREATE TABLE lab_tasks (
	task_id UUID NOT NULL,
	PRIMARY KEY (task_id),
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE CASCADE
);

CREATE TABLE lab_task_diagnoses (
	id UUID NOT NULL,
	task_id UUID NOT NULL,
	task_revision INTEGER NOT NULL,
	language VARCHAR(2) NOT NULL,
	prompt_version VARCHAR(100) NOT NULL,
	model VARCHAR(500) NOT NULL,
	verdict VARCHAR(20) NOT NULL,
	confidence FLOAT NOT NULL,
	content JSONB DEFAULT '{}'::jsonb NOT NULL,
	evidence_coverage JSONB DEFAULT '{}'::jsonb NOT NULL,
	duration FLOAT DEFAULT '0' NOT NULL,
	cost FLOAT DEFAULT '0' NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE CASCADE
);
CREATE INDEX ix_lab_task_diagnoses_task_created ON lab_task_diagnoses (task_id, created_at);

CREATE TABLE lab_evaluation_runs (
	requester_agent_id INTEGER,
	requester_task_id UUID,
	requester_action VARCHAR(100),
	repetitions INTEGER DEFAULT '1' NOT NULL,
	max_cost FLOAT,
	stop_reason VARCHAR(40),
	phase VARCHAR(20) DEFAULT 'execution' NOT NULL,
	judged_cases INTEGER DEFAULT '0' NOT NULL,
	candidate_cost FLOAT DEFAULT '0' NOT NULL,
	judge_cost FLOAT DEFAULT '0' NOT NULL,
	id UUID NOT NULL,
	dataset_id UUID NOT NULL,
	llm_id INTEGER,
	judge_llm_id INTEGER,
	status VARCHAR(30) DEFAULT 'queued' NOT NULL,
	score_version VARCHAR(100) DEFAULT 'dispatcher-score:v1' NOT NULL,
	llm_snapshot JSONB DEFAULT '{}'::jsonb NOT NULL,
	judge_llm_snapshot JSONB DEFAULT '{}'::jsonb NOT NULL,
	configuration_snapshot JSONB DEFAULT '{}'::jsonb NOT NULL,
	case_snapshots JSONB DEFAULT '[]'::jsonb NOT NULL,
	total_cases INTEGER DEFAULT '0' NOT NULL,
	completed_cases INTEGER DEFAULT '0' NOT NULL,
	score_percent FLOAT,
	structured_score_percent FLOAT,
	cost FLOAT DEFAULT '0' NOT NULL,
	analysis_markdown TEXT,
	analysis_llm_snapshot JSONB DEFAULT '{}'::jsonb NOT NULL,
	analysis_cost FLOAT DEFAULT '0' NOT NULL,
	analysis_language VARCHAR(10),
	analysis_created_at TIMESTAMP WITH TIME ZONE,
	error TEXT,
	cancel_requested BOOLEAN DEFAULT 'false' NOT NULL,
	lease_token UUID,
	lease_expires_at TIMESTAMP WITH TIME ZONE,
	started_at TIMESTAMP WITH TIME ZONE,
	finished_at TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(llm_id) REFERENCES llms (id) ON DELETE SET NULL,
	FOREIGN KEY(requester_task_id) REFERENCES tasks (id) ON DELETE SET NULL,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(judge_llm_id) REFERENCES llms (id) ON DELETE SET NULL,
	FOREIGN KEY(dataset_id) REFERENCES lab_evaluation_datasets (id) ON DELETE CASCADE,
	FOREIGN KEY(requester_agent_id) REFERENCES agents (id) ON DELETE SET NULL
);
CREATE INDEX ix_lab_evaluation_runs_llm_id ON lab_evaluation_runs (llm_id);
CREATE INDEX ix_lab_evaluation_runs_status ON lab_evaluation_runs (status);
CREATE INDEX ix_lab_evaluation_runs_judge_llm_id ON lab_evaluation_runs (judge_llm_id);
CREATE INDEX ix_lab_evaluation_runs_dataset_id ON lab_evaluation_runs (dataset_id);
CREATE INDEX ix_lab_evaluation_runs_lease_expires_at ON lab_evaluation_runs (lease_expires_at);
CREATE INDEX ix_lab_evaluation_runs_lease_token ON lab_evaluation_runs (lease_token);
CREATE INDEX ix_lab_evaluation_runs_dataset_created ON lab_evaluation_runs (dataset_id, created_at);

CREATE TABLE lab_commands (
	id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	task_id UUID,
	action VARCHAR(100) NOT NULL,
	invocation_key VARCHAR(200) NOT NULL,
	fingerprint VARCHAR(64) NOT NULL,
	response JSONB NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(agent_id) REFERENCES agents (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE SET NULL,
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT uq_lab_command UNIQUE (agent_id, action, invocation_key)
);
CREATE INDEX ix_lab_commands_agent_id ON lab_commands (agent_id);

CREATE TABLE chat_desktop_screen_requests (
	id UUID NOT NULL,
	session_id UUID NOT NULL,
	round_id UUID NOT NULL,
	room_id UUID NOT NULL,
	agent_label VARCHAR(255) NOT NULL,
	reason VARCHAR(400) NOT NULL,
	expires_at TIMESTAMP WITH TIME ZONE NOT NULL,
	claimed_at TIMESTAMP WITH TIME ZONE,
	outcome VARCHAR(20),
	image_ciphertext TEXT,
	PRIMARY KEY (id),
	FOREIGN KEY(room_id) REFERENCES messenger_rooms (id) ON DELETE CASCADE,
	FOREIGN KEY(round_id) REFERENCES conversation_rounds (id) ON DELETE CASCADE,
	FOREIGN KEY(session_id) REFERENCES chat_desktop_screen_sessions (id) ON DELETE CASCADE
);
CREATE INDEX ix_chat_desktop_screen_requests_session_id ON chat_desktop_screen_requests (session_id);
CREATE INDEX ix_chat_desktop_screen_requests_round_id ON chat_desktop_screen_requests (round_id);
CREATE INDEX ix_chat_desktop_screen_requests_room_id ON chat_desktop_screen_requests (room_id);
CREATE INDEX ix_chat_desktop_screen_requests_expires_at ON chat_desktop_screen_requests (expires_at);

CREATE TABLE multimedia_generations (
	id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	task_id UUID,
	idempotency_key VARCHAR(320),
	input JSONB NOT NULL,
	checkpoint JSONB DEFAULT '{}'::jsonb NOT NULL,
	dispatch JSONB DEFAULT '{}'::jsonb NOT NULL,
	authority JSONB DEFAULT '{}'::jsonb NOT NULL,
	authorization_settled BOOLEAN DEFAULT false NOT NULL,
	callback_token VARCHAR(64) NOT NULL,
	status VARCHAR(20) NOT NULL,
	output JSONB,
	error JSONB,
	lease_token UUID,
	lease_expires_at TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (agent_id, idempotency_key),
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE SET NULL,
	FOREIGN KEY(agent_id) REFERENCES agents (id)
);
CREATE INDEX ix_multimedia_generations_status ON multimedia_generations (status);
CREATE INDEX ix_multimedia_generations_task_id ON multimedia_generations (task_id);
CREATE INDEX ix_multimedia_generations_agent_id ON multimedia_generations (agent_id);
CREATE INDEX ix_multimedia_generations_lease_expires_at ON multimedia_generations (lease_expires_at);

CREATE TABLE llm_calls (
	id UUID NOT NULL,
	inference_attempt_id UUID,
	deep_session_id UUID,
	deep_submission_id UUID,
	task_id UUID,
	task_attempt_id UUID,
	agent_run_id UUID,
	conversation_round_id UUID,
	process_run_id UUID,
	media_generation_id UUID,
	requester_user_id INTEGER,
	user_id INTEGER,
	correlation_ref VARCHAR(300),
	api_token_label TEXT,
	purpose VARCHAR(120),
	agent_id INTEGER,
	llm_id INTEGER,
	provider_name VARCHAR(200) NOT NULL,
	fallback_profile_id INTEGER,
	fallback_from_llm_id INTEGER,
	fallback_reason TEXT,
	provider_code VARCHAR(100),
	requested_model VARCHAR(300) NOT NULL,
	effective_model VARCHAR(300) NOT NULL,
	reasoning_effort VARCHAR(20),
	status VARCHAR(30) NOT NULL,
	stream BOOLEAN NOT NULL,
	request_messages JSONB NOT NULL,
	prompt TEXT NOT NULL,
	system_prompt TEXT NOT NULL,
	response_text TEXT NOT NULL,
	reasoning TEXT NOT NULL,
	tool_calls JSONB NOT NULL,
	raw_response TEXT DEFAULT '' NOT NULL,
	finish_reason VARCHAR(100),
	usage JSONB NOT NULL,
	input_tokens INTEGER NOT NULL,
	output_tokens INTEGER NOT NULL,
	total_tokens INTEGER NOT NULL,
	cache_read_tokens INTEGER NOT NULL,
	cache_write_tokens INTEGER NOT NULL,
	reasoning_tokens INTEGER NOT NULL,
	cost FLOAT DEFAULT 0 NOT NULL,
	inference_cost FLOAT DEFAULT 0 NOT NULL,
	cost_estimated BOOLEAN DEFAULT true NOT NULL,
	is_subscription BOOLEAN DEFAULT false NOT NULL,
	upstream_request_id VARCHAR(300),
	error TEXT,
	started_at TIMESTAMP WITH TIME ZONE NOT NULL,
	first_token_at TIMESTAMP WITH TIME ZONE,
	first_output_at TIMESTAMP WITH TIME ZONE,
	completed_at TIMESTAMP WITH TIME ZONE,
	duration FLOAT NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE NOT NULL,
	updated_at TIMESTAMP WITH TIME ZONE NOT NULL,
	created_by INTEGER,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(fallback_from_llm_id) REFERENCES llms (id) ON DELETE SET NULL,
	FOREIGN KEY(llm_id) REFERENCES llms (id) ON DELETE SET NULL,
	FOREIGN KEY(user_id) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(media_generation_id) REFERENCES multimedia_generations (id) ON DELETE SET NULL,
	FOREIGN KEY(conversation_round_id) REFERENCES conversation_rounds (id) ON DELETE SET NULL,
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE SET NULL,
	FOREIGN KEY(deep_session_id) REFERENCES deep_sessions (id) ON DELETE SET NULL,
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(fallback_profile_id) REFERENCES llm_profiles (id) ON DELETE SET NULL,
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE SET NULL,
	FOREIGN KEY(requester_user_id) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(process_run_id) REFERENCES process_runs (id) ON DELETE SET NULL,
	FOREIGN KEY(task_attempt_id) REFERENCES task_attempts (id) ON DELETE SET NULL,
	FOREIGN KEY(deep_submission_id) REFERENCES deep_submissions (id) ON DELETE SET NULL,
	FOREIGN KEY(inference_attempt_id) REFERENCES llm_inference_attempts (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL
);
CREATE INDEX ix_llm_calls_deep_submission_id ON llm_calls (deep_submission_id);
CREATE INDEX ix_llm_calls_agent_id ON llm_calls (agent_id);
CREATE INDEX ix_llm_calls_deep_session_id ON llm_calls (deep_session_id);
CREATE INDEX ix_llm_calls_llm_id ON llm_calls (llm_id);
CREATE INDEX ix_llm_calls_task_id ON llm_calls (task_id);
CREATE INDEX ix_llm_calls_status ON llm_calls (status);
CREATE INDEX ix_llm_calls_task_attempt_id ON llm_calls (task_attempt_id);
CREATE INDEX ix_llm_calls_started_at ON llm_calls (started_at);
CREATE INDEX ix_llm_calls_agent_run_id ON llm_calls (agent_run_id);
CREATE INDEX ix_llm_calls_user_running ON llm_calls (user_id) WHERE user_id IS NOT NULL AND status = 'running';
CREATE INDEX ix_llm_calls_conversation_round_id ON llm_calls (conversation_round_id);
CREATE INDEX ix_llm_calls_process_run_id ON llm_calls (process_run_id);
CREATE INDEX ix_llm_calls_user_started ON llm_calls (user_id, started_at) WHERE user_id IS NOT NULL;
CREATE INDEX ix_llm_calls_media_generation_id ON llm_calls (media_generation_id);
CREATE INDEX ix_llm_calls_requester_user_id ON llm_calls (requester_user_id);
CREATE INDEX ix_llm_calls_inference_attempt_id ON llm_calls (inference_attempt_id);
CREATE INDEX ix_llm_calls_user_id ON llm_calls (user_id);
CREATE INDEX ix_llm_calls_id ON llm_calls (id);
CREATE INDEX ix_llm_calls_correlation_ref ON llm_calls (correlation_ref);
CREATE INDEX ix_llm_calls_purpose ON llm_calls (purpose);

CREATE TABLE dataset_revisions (
	id UUID NOT NULL,
	dataset_id UUID NOT NULL,
	revision INTEGER NOT NULL,
	content TEXT NOT NULL,
	author_agent_id INTEGER,
	author_user_id INTEGER,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	document_source_revision_id UUID,
	PRIMARY KEY (id),
	UNIQUE (document_source_revision_id),
	FOREIGN KEY(author_user_id) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(dataset_id) REFERENCES datasets (id) ON DELETE RESTRICT,
	FOREIGN KEY(document_source_revision_id) REFERENCES document_revisions (id) ON DELETE RESTRICT,
	FOREIGN KEY(author_agent_id) REFERENCES agents (id) ON DELETE SET NULL,
	UNIQUE (dataset_id, revision)
);
CREATE INDEX ix_dataset_revisions_dataset_id ON dataset_revisions (dataset_id);

CREATE TABLE conversation_notification_resolutions (
	id UUID NOT NULL,
	task_link_id UUID,
	process_link_id UUID,
	attempt_number INTEGER NOT NULL,
	actor_user_id INTEGER,
	decision VARCHAR(20) NOT NULL,
	evidence TEXT NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(process_link_id) REFERENCES conversation_process_links (id) ON DELETE CASCADE,
	CONSTRAINT uq_notification_resolution_process_attempt UNIQUE (process_link_id, attempt_number),
	CONSTRAINT uq_notification_resolution_task_attempt UNIQUE (task_link_id, attempt_number),
	FOREIGN KEY(actor_user_id) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(task_link_id) REFERENCES conversation_task_links (id) ON DELETE CASCADE,
	CONSTRAINT ck_notification_resolution_target CHECK ((task_link_id IS NULL) <> (process_link_id IS NULL))
);

CREATE TABLE goal_occurrences (
	id UUID NOT NULL,
	goal_id UUID NOT NULL,
	plan_id UUID,
	cycle_id UUID,
	scheduled_at TIMESTAMP WITH TIME ZONE NOT NULL,
	title VARCHAR(400) NOT NULL,
	timezone VARCHAR(100) NOT NULL,
	state VARCHAR(20) DEFAULT 'waiting' NOT NULL,
	expires_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	UNIQUE (cycle_id),
	CONSTRAINT ck_goal_occurrence_state CHECK (state IN ('waiting', 'linked', 'skipped', 'cancelled')),
	FOREIGN KEY(cycle_id) REFERENCES goal_cycles (id) ON DELETE RESTRICT,
	FOREIGN KEY(goal_id) REFERENCES goals (id) ON DELETE CASCADE,
	CONSTRAINT uq_goal_occurrence_passage UNIQUE (plan_id, scheduled_at),
	FOREIGN KEY(plan_id) REFERENCES goal_calendar_plans (id) ON DELETE RESTRICT
);
CREATE INDEX ix_goal_occurrence_expiry ON goal_occurrences (expires_at) WHERE state = 'waiting';
CREATE INDEX ix_goal_occurrences_scheduled_at ON goal_occurrences (scheduled_at);
CREATE INDEX ix_goal_occurrence_waiting ON goal_occurrences (goal_id, scheduled_at) WHERE state = 'waiting';
CREATE INDEX ix_goal_occurrences_goal_id ON goal_occurrences (goal_id);

CREATE TABLE goal_cycle_triggers (
	id UUID NOT NULL,
	goal_id UUID NOT NULL,
	source_cycle_id UUID NOT NULL,
	consumed_cycle_id UUID,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	consumed_at TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	FOREIGN KEY(consumed_cycle_id) REFERENCES goal_cycles (id) ON DELETE SET NULL,
	FOREIGN KEY(goal_id) REFERENCES goals (id) ON DELETE CASCADE,
	CONSTRAINT uq_goal_cycle_trigger_source UNIQUE (goal_id, source_cycle_id),
	FOREIGN KEY(source_cycle_id) REFERENCES goal_cycles (id) ON DELETE CASCADE
);
CREATE INDEX ix_goal_cycle_triggers_source_cycle_id ON goal_cycle_triggers (source_cycle_id);
CREATE UNIQUE INDEX ix_goal_cycle_triggers_consumed_cycle_id ON goal_cycle_triggers (consumed_cycle_id);
CREATE INDEX ix_goal_cycle_triggers_goal_id ON goal_cycle_triggers (goal_id);
CREATE INDEX ix_goal_cycle_triggers_created_at ON goal_cycle_triggers (created_at);

CREATE TABLE lab_evaluation_run_cases (
	repetition INTEGER DEFAULT '1' NOT NULL,
	verdict VARCHAR(20),
	id UUID NOT NULL,
	run_id UUID NOT NULL,
	case_id UUID,
	case_snapshot JSONB DEFAULT '{}'::jsonb NOT NULL,
	actual_output JSONB,
	score_details JSONB DEFAULT '{}'::jsonb NOT NULL,
	judge_output JSONB,
	score_percent FLOAT,
	structured_score_percent FLOAT DEFAULT '0' NOT NULL,
	cost FLOAT DEFAULT '0' NOT NULL,
	duration FLOAT DEFAULT '0' NOT NULL,
	error TEXT,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(run_id) REFERENCES lab_evaluation_runs (id) ON DELETE CASCADE,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(case_id) REFERENCES lab_evaluation_cases (id) ON DELETE SET NULL,
	CONSTRAINT uq_lab_evaluation_run_case_repetition UNIQUE (run_id, case_id, repetition),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL
);
CREATE INDEX ix_lab_evaluation_run_cases_case_id ON lab_evaluation_run_cases (case_id);
CREATE INDEX ix_lab_evaluation_run_cases_run_id ON lab_evaluation_run_cases (run_id);
CREATE INDEX ix_lab_evaluation_run_cases_run_created ON lab_evaluation_run_cases (run_id, created_at);

CREATE TABLE lab_judgment_campaigns (
	sequence INTEGER DEFAULT '1' NOT NULL,
	id UUID NOT NULL,
	run_id UUID NOT NULL,
	judge_llm_id INTEGER,
	configuration JSONB DEFAULT '{}'::jsonb NOT NULL,
	status VARCHAR(20) DEFAULT 'queued' NOT NULL,
	finished_at TIMESTAMP WITH TIME ZONE,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(run_id) REFERENCES lab_evaluation_runs (id) ON DELETE CASCADE,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(judge_llm_id) REFERENCES llms (id) ON DELETE SET NULL,
	CONSTRAINT uq_lab_judgment_campaign_sequence UNIQUE (run_id, sequence),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL
);
CREATE INDEX ix_lab_judgment_campaigns_run_id ON lab_judgment_campaigns (run_id);

CREATE TABLE lab_operation_results (
	id UUID NOT NULL,
	operation_id UUID NOT NULL,
	payload JSONB NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	UNIQUE (operation_id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(operation_id) REFERENCES lab_operations (id) ON DELETE CASCADE
);

CREATE TABLE multimedia_output_receipts (
	id UUID NOT NULL,
	generation_id UUID NOT NULL,
	ordinal INTEGER NOT NULL,
	external_id VARCHAR(255) NOT NULL,
	media_type VARCHAR(100) NOT NULL,
	content BYTEA,
	delivery_started BOOLEAN NOT NULL,
	uri VARCHAR(2048),
	delivery_attempts INTEGER DEFAULT '0' NOT NULL,
	delivery_lease_until TIMESTAMP WITH TIME ZONE,
	PRIMARY KEY (id),
	FOREIGN KEY(generation_id) REFERENCES multimedia_generations (id) ON DELETE CASCADE,
	UNIQUE (generation_id, ordinal)
);
CREATE INDEX ix_multimedia_output_receipts_generation_id ON multimedia_output_receipts (generation_id);

CREATE TABLE failure_incidents (
	id UUID NOT NULL,
	pattern_id UUID NOT NULL,
	causal_incident_id UUID,
	idempotency_key VARCHAR(300) NOT NULL,
	kind VARCHAR(20) NOT NULL,
	category VARCHAR(60) NOT NULL,
	phase VARCHAR(100) NOT NULL,
	severity VARCHAR(20) NOT NULL,
	error_type VARCHAR(300) NOT NULL,
	error_code VARCHAR(200),
	error_message TEXT NOT NULL,
	retryable BOOLEAN,
	attempt_number INTEGER,
	retry_limit INTEGER,
	will_retry BOOLEAN,
	recovered_at TIMESTAMP WITH TIME ZONE,
	task_id UUID,
	task_attempt_id UUID,
	llm_call_id UUID,
	conversation_round_id UUID,
	process_run_id UUID,
	agent_id INTEGER,
	run_uuid UUID,
	driver_code VARCHAR(100),
	provider_code VARCHAR(100),
	model_code VARCHAR(500),
	tool_name VARCHAR(500),
	tool_call_external_id VARCHAR(500),
	occurred_at TIMESTAMP WITH TIME ZONE NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (idempotency_key),
	FOREIGN KEY(agent_id) REFERENCES agents (id) ON DELETE SET NULL,
	FOREIGN KEY(conversation_round_id) REFERENCES conversation_rounds (id) ON DELETE SET NULL,
	FOREIGN KEY(task_attempt_id) REFERENCES task_attempts (id) ON DELETE SET NULL,
	FOREIGN KEY(pattern_id) REFERENCES failure_patterns (id) ON DELETE RESTRICT,
	FOREIGN KEY(process_run_id) REFERENCES process_runs (id) ON DELETE SET NULL,
	FOREIGN KEY(llm_call_id) REFERENCES llm_calls (id) ON DELETE SET NULL,
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE SET NULL,
	FOREIGN KEY(causal_incident_id) REFERENCES failure_incidents (id) ON DELETE SET NULL
);
CREATE INDEX ix_failure_incidents_driver_code ON failure_incidents (driver_code);
CREATE INDEX ix_failure_incidents_pattern_id ON failure_incidents (pattern_id);
CREATE INDEX ix_failure_incidents_severity ON failure_incidents (severity);
CREATE INDEX ix_failure_incidents_provider_code ON failure_incidents (provider_code);
CREATE INDEX ix_failure_incidents_error_type ON failure_incidents (error_type);
CREATE INDEX ix_failure_incidents_model_code ON failure_incidents (model_code);
CREATE INDEX ix_failure_incidents_error_code ON failure_incidents (error_code);
CREATE INDEX ix_failure_incidents_tool_name ON failure_incidents (tool_name);
CREATE INDEX ix_failure_incidents_recovered_at ON failure_incidents (recovered_at);
CREATE INDEX ix_failure_incidents_occurred_at ON failure_incidents (occurred_at);
CREATE INDEX ix_failure_incidents_task_id ON failure_incidents (task_id);
CREATE INDEX ix_failure_incidents_created_at ON failure_incidents (created_at);
CREATE INDEX ix_failure_incidents_task_attempt_id ON failure_incidents (task_attempt_id);
CREATE INDEX ix_failure_incidents_component ON failure_incidents (tool_name, provider_code);
CREATE INDEX ix_failure_incidents_llm_call_id ON failure_incidents (llm_call_id);
CREATE INDEX ix_failure_incidents_queue ON failure_incidents (kind, occurred_at);
CREATE INDEX ix_failure_incidents_conversation_round_id ON failure_incidents (conversation_round_id);
CREATE INDEX ix_failure_incidents_causal_incident_id ON failure_incidents (causal_incident_id);
CREATE INDEX ix_failure_incidents_process_run_id ON failure_incidents (process_run_id);
CREATE INDEX ix_failure_incidents_category ON failure_incidents (category);
CREATE INDEX ix_failure_incidents_agent_id ON failure_incidents (agent_id);
CREATE INDEX ix_failure_incidents_kind ON failure_incidents (kind);
CREATE INDEX ix_failure_incidents_run_uuid ON failure_incidents (run_uuid);
CREATE INDEX ix_failure_incidents_phase ON failure_incidents (phase);

CREATE TABLE llm_call_events (
	id UUID NOT NULL,
	call_id UUID NOT NULL,
	sequence INTEGER NOT NULL,
	inference_id UUID,
	inference_sequence INTEGER,
	payload JSONB NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (inference_id, inference_sequence),
	FOREIGN KEY(inference_id) REFERENCES llm_inferences (id),
	UNIQUE (call_id, sequence),
	FOREIGN KEY(call_id) REFERENCES llm_calls (id) ON DELETE CASCADE
);
CREATE INDEX ix_llm_call_events_call_id ON llm_call_events (call_id);
CREATE INDEX ix_llm_call_events_inference_id ON llm_call_events (inference_id);
CREATE INDEX ix_llm_call_events_call_created ON llm_call_events (call_id, created_at) WHERE payload ->> 'kind' = 'message' AND (
    (payload -> 'message' ->> 'type' = 'text'
     AND length(regexp_replace(payload -> 'message' ->> 'content', '[[:space:]]', '', 'g')) > 0)
    OR (payload -> 'message' ->> 'type' = 'tool'
        AND length(btrim(payload -> 'message' ->> 'tool_name')) > 0)
);
CREATE INDEX ix_llm_call_events_retention ON llm_call_events (created_at);

CREATE TABLE llm_provider_permits (
	call_id UUID NOT NULL,
	provider_id INTEGER NOT NULL,
	priority INTEGER NOT NULL,
	expires_at TIMESTAMP WITH TIME ZONE NOT NULL,
	PRIMARY KEY (call_id),
	FOREIGN KEY(provider_id) REFERENCES llm_providers (id) ON DELETE CASCADE,
	FOREIGN KEY(call_id) REFERENCES llm_calls (id) ON DELETE CASCADE
);
CREATE INDEX ix_llm_provider_permits_provider_id ON llm_provider_permits (provider_id);
CREATE INDEX ix_llm_provider_permits_expires_at ON llm_provider_permits (expires_at);

CREATE TABLE lab_judgment_results (
	id UUID NOT NULL,
	campaign_id UUID NOT NULL,
	result_id UUID NOT NULL,
	status VARCHAR(20) NOT NULL,
	verdict VARCHAR(20) NOT NULL,
	output JSONB,
	score_percent FLOAT,
	cost FLOAT DEFAULT '0' NOT NULL,
	duration FLOAT DEFAULT '0' NOT NULL,
	error TEXT,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(result_id) REFERENCES lab_evaluation_run_cases (id) ON DELETE CASCADE,
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	CONSTRAINT uq_lab_judgment_campaign_result UNIQUE (campaign_id, result_id),
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(campaign_id) REFERENCES lab_judgment_campaigns (id) ON DELETE CASCADE
);
CREATE INDEX ix_lab_judgment_results_campaign_id ON lab_judgment_results (campaign_id);
CREATE INDEX ix_lab_judgment_results_result_id ON lab_judgment_results (result_id);

CREATE TABLE lab_human_reviews (
	id UUID NOT NULL,
	result_id UUID NOT NULL,
	campaign_id UUID NOT NULL,
	reviewer_id INTEGER NOT NULL,
	assessment JSONB NOT NULL,
	score_percent FLOAT NOT NULL,
	verdict VARCHAR(20) NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(campaign_id) REFERENCES lab_judgment_campaigns (id) ON DELETE CASCADE,
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(reviewer_id) REFERENCES users (id),
	CONSTRAINT uq_lab_human_review UNIQUE (campaign_id, result_id, reviewer_id),
	FOREIGN KEY(result_id) REFERENCES lab_evaluation_run_cases (id) ON DELETE CASCADE
);
CREATE INDEX ix_lab_human_reviews_reviewer_id ON lab_human_reviews (reviewer_id);
CREATE INDEX ix_lab_human_reviews_result_id ON lab_human_reviews (result_id);
CREATE INDEX ix_lab_human_reviews_campaign_id ON lab_human_reviews (campaign_id);

CREATE TABLE lab_agent_reviews (
	id UUID NOT NULL,
	agent_id INTEGER NOT NULL,
	task_id UUID,
	result_id UUID NOT NULL,
	campaign_id UUID NOT NULL,
	assessment JSONB NOT NULL,
	score_percent FLOAT NOT NULL,
	verdict VARCHAR(20) NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	created_by INTEGER,
	updated_at TIMESTAMP WITH TIME ZONE,
	updated_by INTEGER,
	deleted_at TIMESTAMP WITH TIME ZONE,
	deleted_by INTEGER,
	PRIMARY KEY (id),
	FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(campaign_id) REFERENCES lab_judgment_campaigns (id) ON DELETE CASCADE,
	FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE SET NULL,
	CONSTRAINT uq_lab_agent_review UNIQUE (agent_id, campaign_id, result_id),
	FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL,
	FOREIGN KEY(result_id) REFERENCES lab_evaluation_run_cases (id) ON DELETE CASCADE,
	FOREIGN KEY(agent_id) REFERENCES agents (id)
);
CREATE INDEX ix_lab_agent_reviews_result_id ON lab_agent_reviews (result_id);
CREATE INDEX ix_lab_agent_reviews_agent_id ON lab_agent_reviews (agent_id);
CREATE INDEX ix_lab_agent_reviews_campaign_id ON lab_agent_reviews (campaign_id);

CREATE TABLE multimedia_delivery_resolutions (
	id UUID NOT NULL,
	receipt_id UUID NOT NULL,
	actor_user_id INTEGER,
	attempt_number INTEGER NOT NULL,
	decision VARCHAR(30) NOT NULL,
	evidence VARCHAR(4000) NOT NULL,
	uri VARCHAR(2048),
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (id),
	FOREIGN KEY(receipt_id) REFERENCES multimedia_output_receipts (id) ON DELETE CASCADE,
	UNIQUE (receipt_id, attempt_number),
	FOREIGN KEY(actor_user_id) REFERENCES users (id) ON DELETE SET NULL
);

CREATE TABLE failure_incident_traces (
	incident_id UUID NOT NULL,
	schema_version VARCHAR(100) NOT NULL,
	payload JSONB DEFAULT '{}'::jsonb NOT NULL,
	redacted_fields JSONB DEFAULT '[]'::jsonb NOT NULL,
	truncated_fields JSONB DEFAULT '[]'::jsonb NOT NULL,
	content_hash VARCHAR(64) NOT NULL,
	byte_size INTEGER NOT NULL,
	created_at TIMESTAMP WITH TIME ZONE DEFAULT now() NOT NULL,
	PRIMARY KEY (incident_id),
	FOREIGN KEY(incident_id) REFERENCES failure_incidents (id) ON DELETE CASCADE,
	CONSTRAINT uq_failure_incident_trace UNIQUE (incident_id)
);
ALTER TABLE memory_items ADD FOREIGN KEY(topic_id) REFERENCES topics (id) ON DELETE CASCADE;
ALTER TABLE messenger_room_users ADD FOREIGN KEY(last_read_message_id) REFERENCES messenger_messages (id) ON DELETE SET NULL;
ALTER TABLE process_runs ADD FOREIGN KEY(parent_run_id) REFERENCES process_runs (id) ON DELETE RESTRICT;
ALTER TABLE topics ADD FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL;
ALTER TABLE process_runs ADD FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL;
ALTER TABLE process_node_runs ADD FOREIGN KEY(run_id) REFERENCES process_runs (id) ON DELETE CASCADE;
ALTER TABLE process_runs ADD FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE SET NULL;
ALTER TABLE memory_items ADD FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL;
ALTER TABLE goal_cycles ADD CONSTRAINT fk_goal_cycles_memory_item_id FOREIGN KEY(memory_item_id) REFERENCES memory_items (id) ON DELETE SET NULL;
ALTER TABLE topics ADD FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL;
ALTER TABLE process_runs ADD FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL;
ALTER TABLE memory_items ADD FOREIGN KEY(deleted_by) REFERENCES users (id) ON DELETE SET NULL;
ALTER TABLE process_runs ADD FOREIGN KEY(await_task_id) REFERENCES tasks (id) ON DELETE SET NULL;
ALTER TABLE process_node_attempts ADD FOREIGN KEY(child_run_id) REFERENCES process_runs (id) ON DELETE RESTRICT;
ALTER TABLE agents ADD CONSTRAINT fk_agents_task_harness_id FOREIGN KEY(task_harness_id) REFERENCES harnesses (id) ON DELETE SET NULL;
ALTER TABLE process_runs ADD FOREIGN KEY(launcher_agent_id) REFERENCES agents (id);
ALTER TABLE goals ADD CONSTRAINT fk_goals_tracking_document_id FOREIGN KEY(tracking_document_id) REFERENCES documents (id) ON DELETE RESTRICT;
ALTER TABLE memory_items ADD FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL;
ALTER TABLE memory_items ADD FOREIGN KEY(owner_agent_id) REFERENCES agents (id) ON DELETE RESTRICT;
ALTER TABLE process_runs ADD FOREIGN KEY(requester_user_id) REFERENCES users (id);
ALTER TABLE topics ADD FOREIGN KEY(updated_by) REFERENCES users (id) ON DELETE SET NULL;
ALTER TABLE goals ADD CONSTRAINT fk_goals_memory_item_id FOREIGN KEY(memory_item_id) REFERENCES memory_items (id) ON DELETE SET NULL;
ALTER TABLE process_node_attempts ADD FOREIGN KEY(task_id) REFERENCES tasks (id) ON DELETE RESTRICT;
ALTER TABLE agents ADD CONSTRAINT fk_agents_memory_item_id FOREIGN KEY(memory_item_id) REFERENCES memory_items (id) ON DELETE SET NULL;
ALTER TABLE process_runs ADD FOREIGN KEY(root_run_id) REFERENCES process_runs (id) ON DELETE RESTRICT;
ALTER TABLE memory_items ADD CONSTRAINT fk_memory_items_primary_url FOREIGN KEY(id, primary_url) REFERENCES memory_urls (memory_node_id, url) DEFERRABLE INITIALLY DEFERRED;
ALTER TABLE memory_items ADD FOREIGN KEY(owner_user_id) REFERENCES users (id) ON DELETE RESTRICT;
ALTER TABLE process_runs ADD FOREIGN KEY(caller_node_attempt_id) REFERENCES process_node_attempts (id) ON DELETE RESTRICT;
ALTER TABLE topics ADD FOREIGN KEY(memory_item_id) REFERENCES memory_items (id) ON DELETE SET NULL;
ALTER TABLE process_node_attempts ADD FOREIGN KEY(node_run_id) REFERENCES process_node_runs (id) ON DELETE CASCADE;
ALTER TABLE process_runs ADD FOREIGN KEY(process_id) REFERENCES process_definitions (id);
ALTER TABLE process_runs ADD FOREIGN KEY(created_by) REFERENCES users (id) ON DELETE SET NULL;
