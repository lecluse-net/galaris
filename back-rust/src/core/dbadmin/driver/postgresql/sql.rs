pub(in crate::core::dbadmin) fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub(in crate::core::dbadmin) fn qualified(schema: &str, name: &str) -> String {
    format!("{}.{}", ident(schema), ident(name))
}

pub(in crate::core::dbadmin) fn valid_schema(name: &str) -> bool {
    name != "information_schema" && !name.starts_with("pg_") && !name.is_empty()
}

pub(in crate::core::dbadmin) fn literal(value: &str) -> String {
    format!("E'{}'", value.replace('\\', "\\\\").replace('\'', "''"))
}
