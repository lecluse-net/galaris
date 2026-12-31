pub(in super::super::super) fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub(in super::super::super) fn qualified(schema: &str, name: &str) -> String {
    format!("{}.{}", ident(schema), ident(name))
}

pub(in super::super::super) fn valid_schema(name: &str) -> bool {
    name != "information_schema" && !name.starts_with("pg_") && !name.is_empty()
}

pub(in super::super::super) fn literal(value: &str) -> String {
    format!("E'{}'", value.replace('\\', "\\\\").replace('\'', "''"))
}
