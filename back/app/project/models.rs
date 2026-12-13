use crate::core::dbadmin::model::{Column as C, Enum, Index as I, Model};

pub(super) const MODELS: &[&Model] = &[
    &PROJECT_TASK_STATUS,
    &PROJECT_TRACKERS,
    &PROJECT_CATEGORIES,
    &PROJECTS,
    &PREFERENCES,
    &PROJECT_TASKS,
    &PROJECT_TASK_EVENTS,
    &PROJECT_TASK_COMMENTS,
    &PROJECT_TASK_ATTACHMENTS,
    &PROJECT_TIME_ENTRIES,
    &PROJECT_TASK_RELATIONS,
    &PROJECT_TASK_TOPICS,
];

pub(super) const ENUMS: &[&Enum] = &[
    &Enum {
        name: "project_task_priority",
        values: &["LOW", "NORMAL", "HIGH"],
        replacements: None,
    },
    &Enum {
        name: "project_task_relation_type",
        values: &["RELATED", "DUPLICATES", "BLOCKS", "PRECEDES", "COPIED_TO"],
        replacements: None,
    },
];

const PROJECT_TASK_STATUS: Model = Model {
    table: "project_task_status",
    columns: &[
        C::required("id", "integer").generated("GENERATED ALWAYS AS IDENTITY"),
        C::required("code", "varchar(60)"),
        C::required("label", "varchar(150)"),
        C::optional("description", "text"),
        C::required("position", "integer"),
        C::required("is_default", "boolean").default("false"),
        C::required("min_progress", "smallint"),
        C::required("max_progress", "smallint"),
        C::optional("archived_at", "timestamptz"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "UNIQUE (code)",
        "CHECK (btrim(code) <> '')",
        "CHECK (btrim(label) <> '')",
        "CHECK (min_progress BETWEEN 0 AND 100)",
        "CHECK (max_progress BETWEEN min_progress AND 100)",
        "CHECK (NOT is_default OR (archived_at IS NULL AND min_progress = 0))",
    ],
    foreign_keys: &[],
    indexes: &[I::sql(
        "uq_project_task_status_default",
        true,
        "(is_default) WHERE is_default",
    )],
};

const PROJECT_TRACKERS: Model = Model {
    table: "project_trackers",
    columns: &[
        C::required("id", "integer").generated("GENERATED ALWAYS AS IDENTITY"),
        C::required("code", "varchar(60)"),
        C::required("label", "varchar(150)"),
        C::optional("description", "text"),
        C::required("position", "integer"),
        C::required("is_default", "boolean").default("false"),
        C::optional("archived_at", "timestamptz"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "UNIQUE (code)",
        "CHECK (btrim(code) <> '')",
        "CHECK (btrim(label) <> '')",
        "CHECK (NOT is_default OR archived_at IS NULL)",
    ],
    foreign_keys: &[],
    indexes: &[I::sql(
        "uq_project_trackers_default",
        true,
        "(is_default) WHERE is_default",
    )],
};

const PROJECT_CATEGORIES: Model = Model {
    table: "project_categories",
    columns: &[
        C::required("id", "integer").generated("GENERATED ALWAYS AS IDENTITY"),
        C::required("code", "varchar(60)"),
        C::required("label", "varchar(150)"),
        C::optional("icon", "text"),
        C::optional("description", "text"),
        C::required("position", "integer"),
        C::optional("archived_at", "timestamptz"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "UNIQUE (code)",
        "CHECK (btrim(code) <> '')",
        "CHECK (btrim(label) <> '')",
    ],
    foreign_keys: &[],
    indexes: &[],
};

const PROJECTS: Model = Model {
    table: "projects",
    columns: &[
        C::required("id", "serial"),
        C::required("label", "varchar(150)"),
        C::optional("icon", "text"),
        C::required("description", "text").default("''"),
        C::required("owner_user_id", "integer").references("users(id)"),
        C::required("share_id", "uuid"),
        C::required("share_kind", "varchar(30)").default("'project'"),
        C::required("lock_version", "integer").default("1"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer").references("users(id)"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer").references("users(id)"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer").references("users(id)"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "UNIQUE (share_id)",
        "CHECK (share_kind = 'project')",
        "CHECK (btrim(label) <> '')",
    ],
    foreign_keys: &[
        "FOREIGN KEY (share_id, share_kind) REFERENCES share_configs(id, resource_kind)",
    ],
    indexes: &[I::new("ix_projects_owner", &["owner_user_id"])],
};

const PREFERENCES: Model = Model {
    table: "user_project_preferences",
    columns: &[
        C::required("user_id", "integer").references("users(id)"),
        C::required("current_project_id", "integer").references("projects(id)"),
    ],
    constraints: &["PRIMARY KEY (user_id)"],
    foreign_keys: &[],
    indexes: &[I::new(
        "ix_user_project_preferences_project",
        &["current_project_id"],
    )],
};

const PROJECT_TASKS: Model = Model {
    table: "project_tasks",
    columns: &[
        C::required("id", "serial"),
        C::required("project_id", "integer").references("projects(id)"),
        C::optional("parent_id", "integer").references("project_tasks(id)"),
        C::required("title", "varchar(400)"),
        C::required("description", "text").default("''"),
        C::required("tracker_id", "integer").references("project_trackers(id)"),
        C::optional("category_id", "integer").references("project_categories(id)"),
        C::optional("owner_user_id", "integer").references("users(id)"),
        C::optional("owner_agent_id", "integer").references("agents(id)"),
        C::required("share_id", "uuid"),
        C::required("share_kind", "varchar(30)").default("'project_task'"),
        C::required("status_id", "integer").references("project_task_status(id)"),
        C::required("priority", "project_task_priority").default("'NORMAL'"),
        C::required("progress", "smallint").default("0"),
        C::optional("start_date", "date"),
        C::optional("due_date", "date"),
        C::optional("completed_at", "timestamptz"),
        C::optional("closed_at", "timestamptz"),
        C::optional("archived_at", "timestamptz"),
        C::required("lock_version", "integer").default("1"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer").references("users(id)"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer").references("users(id)"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer").references("users(id)"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "CHECK (btrim(title) <> '')",
        "UNIQUE (share_id)",
        "CHECK (share_kind = 'project_task')",
        "CHECK (progress BETWEEN 0 AND 100)",
        "CHECK (lock_version > 0)",
        "CHECK (num_nonnulls(owner_user_id, owner_agent_id) = 1)",
        "CHECK (parent_id <> id)",
        "CHECK (start_date <= due_date)",
        "CHECK (completed_at IS NULL OR progress = 100)",
        "CHECK (closed_at IS NULL OR (completed_at IS NOT NULL AND completed_at <= closed_at))",
    ],
    foreign_keys: &[
        "FOREIGN KEY (share_id, share_kind) REFERENCES share_configs(id, resource_kind)",
    ],
    indexes: &[
        I::new(
            "ix_project_tasks_project_parent",
            &["project_id", "parent_id"],
        ),
        I::new("ix_project_tasks_parent", &["parent_id"]),
        I::sql(
            "ix_project_tasks_user",
            false,
            "(owner_user_id, status_id, due_date) WHERE deleted_at IS NULL AND archived_at IS NULL",
        ),
        I::sql(
            "ix_project_tasks_agent",
            false,
            "(owner_agent_id, status_id, due_date) WHERE deleted_at IS NULL AND archived_at IS NULL",
        ),
    ],
};

const PROJECT_TASK_EVENTS: Model = Model {
    table: "project_task_events",
    columns: &[
        C::required("id", "uuid").default("gen_random_uuid()"),
        C::required("task_id", "integer").references("project_tasks(id)"),
        C::optional("version", "integer"),
        C::optional("snapshot", "jsonb"),
        C::required("event_type", "varchar(60)"),
        C::optional("actor_user_id", "integer").references("users(id)"),
        C::optional("actor_agent_id", "integer").references("agents(id)"),
        C::optional("cause_event_id", "uuid").references("project_task_events(id)"),
        C::required("changes", "jsonb").default("'{}'"),
        C::required("occurred_at", "timestamptz").default("clock_timestamp()"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "CHECK (version > 0)",
        "CHECK (jsonb_typeof(snapshot) = 'object')",
        "CHECK (btrim(event_type) <> '')",
        "CHECK (jsonb_typeof(changes) = 'object')",
        "UNIQUE (task_id, version)",
        "CHECK ((version IS NULL) = (snapshot IS NULL))",
        "CHECK (NOT (snapshot @? '$.**.description'))",
        "CHECK (NOT (changes @? '$.**.description'))",
        "CHECK (NOT (changes ? 'description_changed') OR changes @> '{\"description_changed\": true}')",
        "CHECK (num_nonnulls(actor_user_id, actor_agent_id) = 1)",
        "CHECK (cause_event_id <> id)",
    ],
    foreign_keys: &[],
    indexes: &[I::new(
        "ix_project_task_events_history",
        &["task_id", "occurred_at", "id"],
    )],
};

const PROJECT_TASK_COMMENTS: Model = Model {
    table: "project_task_comments",
    columns: &[
        C::required("id", "uuid").default("gen_random_uuid()"),
        C::required("task_id", "integer").references("project_tasks(id)"),
        C::required("content", "text"),
        C::optional("author_user_id", "integer").references("users(id)"),
        C::optional("author_agent_id", "integer").references("agents(id)"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer").references("users(id)"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer").references("users(id)"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer").references("users(id)"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "CHECK (num_nonnulls(author_user_id, author_agent_id) = 1)",
        "UNIQUE (task_id, id)",
    ],
    foreign_keys: &[],
    indexes: &[],
};

const PROJECT_TASK_ATTACHMENTS: Model = Model {
    table: "project_task_attachments",
    columns: &[
        C::required("id", "uuid").default("gen_random_uuid()"),
        C::required("task_id", "integer").references("project_tasks(id)"),
        C::optional("comment_id", "uuid"),
        C::required("resource_uri", "text"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer").references("users(id)"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer").references("users(id)"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer").references("users(id)"),
    ],
    constraints: &["PRIMARY KEY (id)", "CHECK (btrim(resource_uri) <> '')"],
    foreign_keys: &[
        "FOREIGN KEY (task_id, comment_id) REFERENCES project_task_comments(task_id, id)",
    ],
    indexes: &[I::new(
        "ix_project_task_attachments_target",
        &["task_id", "comment_id"],
    )],
};

const PROJECT_TIME_ENTRIES: Model = Model {
    table: "project_time_entries",
    columns: &[
        C::required("id", "uuid").default("gen_random_uuid()"),
        C::required("task_id", "integer").references("project_tasks(id)"),
        C::optional("author_user_id", "integer").references("users(id)"),
        C::optional("author_agent_id", "integer").references("agents(id)"),
        C::required("spent_on", "date"),
        C::required("duration_minutes", "integer"),
        C::optional("comment", "text"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer").references("users(id)"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer").references("users(id)"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer").references("users(id)"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "CHECK (duration_minutes > 0)",
        "CHECK (num_nonnulls(author_user_id, author_agent_id) = 1)",
    ],
    foreign_keys: &[],
    indexes: &[I::new(
        "ix_project_time_entries_task",
        &["task_id", "spent_on"],
    )],
};

const PROJECT_TASK_RELATIONS: Model = Model {
    table: "project_task_relations",
    columns: &[
        C::required("id", "uuid").default("gen_random_uuid()"),
        C::required("source_task_id", "integer").references("project_tasks(id)"),
        C::required("target_task_id", "integer").references("project_tasks(id)"),
        C::required("relation_type", "project_task_relation_type"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer").references("users(id)"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer").references("users(id)"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer").references("users(id)"),
        C::optional("created_by_agent_id", "integer").references("agents(id)"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "CHECK (num_nonnulls(created_by, created_by_agent_id) = 1)",
        "CHECK (source_task_id <> target_task_id)",
        "CHECK (relation_type <> 'RELATED' OR source_task_id < target_task_id)",
    ],
    foreign_keys: &[],
    indexes: &[
        I::sql(
            "uq_project_task_relations_active",
            true,
            "(source_task_id, target_task_id, relation_type) WHERE deleted_at IS NULL",
        ),
        I::new("ix_project_task_relations_target", &["target_task_id"]),
    ],
};

const PROJECT_TASK_TOPICS: Model = Model {
    table: "project_task_topics",
    columns: &[
        C::required("id", "uuid").default("gen_random_uuid()"),
        C::required("task_id", "integer").references("project_tasks(id)"),
        C::required("topic_id", "uuid").references("topics(id)"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (task_id, topic_id)"],
    foreign_keys: &[],
    indexes: &[I::new("ix_project_task_topics_topic", &["topic_id"])],
};
