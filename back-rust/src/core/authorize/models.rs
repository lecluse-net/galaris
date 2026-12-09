use crate::core::dbadmin::model::{Column as C, Index as I, Model};

pub const PRIVILEGE_LIST: Model = Model {
    table: "privilege_lists",
    columns: &[
        C::required("id", "serial"),
        C::required("display_name", "varchar(255)"),
        C::optional("translation_key", "varchar(255)"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (display_name)"],
    foreign_keys: &[],
    indexes: &[I::new("ix_privilege_lists_id", &["id"])],
};

pub const PRIVILEGE_LIST_DEFAULT: Model = Model {
    table: "privilege_list_defaults",
    columns: &[
        C::required("id", "serial"),
        C::required("code", "varchar(100)"),
        C::optional("initialized_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)", "UNIQUE (code)"],
    foreign_keys: &[],
    indexes: &[],
};

pub const PRIVILEGE: Model = Model {
    table: "privileges",
    columns: &[
        C::required("id", "serial"),
        C::required("code", "varchar(100)"),
        C::optional("display_name", "varchar(255)"),
        C::optional("privilege_list_id", "integer")
            .references("privilege_lists(id) ON DELETE SET NULL"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[],
    indexes: &[
        I::new("ix_privileges_id", &["id"]),
        I::unique("ix_privileges_code", &["code"]),
    ],
};

pub const ROLE: Model = Model {
    table: "roles",
    columns: &[
        C::required("id", "serial"),
        C::required("code", "varchar(100)"),
        C::optional("display_name", "varchar(150)"),
        C::optional("domain_privileges_initialized_at", "timestamptz"),
        C::optional("functional_isolation_initialized_at", "timestamptz"),
    ],
    constraints: &["PRIMARY KEY (id)"],
    foreign_keys: &[],
    indexes: &[
        I::new("ix_roles_id", &["id"]),
        I::unique("ix_roles_code", &["code"]),
    ],
};

pub const ROLE_PRIVILEGE: Model = Model {
    table: "role_privileges",
    columns: &[
        C::required("role_id", "integer").references("roles(id) ON DELETE CASCADE"),
        C::required("privilege_id", "integer").references("privileges(id) ON DELETE CASCADE"),
    ],
    constraints: &["PRIMARY KEY (role_id, privilege_id)"],
    foreign_keys: &[],
    indexes: &[],
};

pub const ASSIGNMENT: Model = Model {
    table: "assignments",
    columns: &[
        C::required("id", "serial"),
        C::required("user_id", "integer").references("users(id) ON DELETE CASCADE"),
        C::required("role_id", "integer").references("roles(id) ON DELETE CASCADE"),
        C::required("is_default", "boolean"),
        C::required("created_at", "timestamptz").default("now()"),
        C::optional("created_by", "integer").references("users(id) ON DELETE SET NULL"),
        C::optional("updated_at", "timestamptz"),
        C::optional("updated_by", "integer").references("users(id) ON DELETE SET NULL"),
        C::optional("deleted_at", "timestamptz"),
        C::optional("deleted_by", "integer").references("users(id) ON DELETE SET NULL"),
    ],
    constraints: &[
        "PRIMARY KEY (id)",
        "CONSTRAINT uq_user_role UNIQUE (user_id, role_id)",
    ],
    foreign_keys: &[],
    indexes: &[
        I::new("ix_assignments_id", &["id"]),
        I::new("ix_assignments_user_id", &["user_id"]),
        I::new("ix_assignments_role_id", &["role_id"]),
    ],
};
