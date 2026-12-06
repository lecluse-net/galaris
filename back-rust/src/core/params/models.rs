use crate::core::dbadmin::model::{Column as C, Model};

pub const PARAM: Model = Model {
    table: "params",
    columns: &[
        C::required("name", "varchar(100)"),
        C::optional("value", "text"),
        C::optional("default_digest", "varchar(64)"),
    ],
    constraints: &["PRIMARY KEY (name)"],
    foreign_keys: &[],
    indexes: &[],
};
