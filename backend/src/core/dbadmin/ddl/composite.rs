use std::collections::{BTreeMap, BTreeSet};

use super::{
    Ddl, Kind, ident, object_key,
    sql_tokens::{identifier, top_level},
};

struct Attribute<'a> {
    name: String,
    data_type: &'a str,
}

pub(super) struct Change {
    pub sql: Option<String>,
    pub removed: Vec<String>,
}

pub(super) fn attributes_in(ddl: &Ddl, schema: &str, name: &str) -> Option<Vec<String>> {
    let key = object_key(Kind::CompositeType, "", name, None);
    let definition = &ddl.schemas.get(schema)?.objects.get(&key)?.definition;
    Some(
        attributes(definition)?
            .into_iter()
            .map(|attribute| attribute.name)
            .collect(),
    )
}

pub(super) fn change(
    name: &str,
    previous: &str,
    desired: &str,
    prune: bool,
) -> Result<Change, String> {
    let before = attributes(previous).ok_or("Invalid existing composite definition")?;
    let after = attributes(desired).ok_or("Invalid target composite definition")?;
    let before_types: BTreeMap<_, _> = before
        .iter()
        .map(|attribute| (attribute.name.as_str(), attribute.data_type))
        .collect();
    let desired_names: BTreeSet<_> = after
        .iter()
        .map(|attribute| attribute.name.as_str())
        .collect();
    let retained = before
        .iter()
        .filter(|attribute| desired_names.contains(attribute.name.as_str()));
    let added = after
        .iter()
        .filter(|attribute| !before_types.contains_key(attribute.name.as_str()));
    // PostgreSQL can append attributes while preserving the original field
    // positions. Reordering would require dropping and replacing live fields.
    if retained
        .chain(added)
        .map(|attribute| &attribute.name)
        .ne(after.iter().map(|attribute| &attribute.name))
    {
        return Err(
            "Changing the order of composite attributes requires an explicit migration".into(),
        );
    }

    let removed: Vec<_> = before
        .iter()
        .filter(|attribute| !desired_names.contains(attribute.name.as_str()))
        .map(|attribute| attribute.name.clone())
        .collect();
    if !prune && !removed.is_empty() {
        return Err(format!(
            "Removal needs explicit authorization for composite attributes: {}",
            removed
                .iter()
                .map(|name| ident(name))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    let mut clauses: Vec<_> = removed
        .iter()
        .map(|attribute| format!("DROP ATTRIBUTE {} RESTRICT", ident(attribute)))
        .collect();
    for attribute in &after {
        let data_type = attribute.data_type;
        match before_types.get(attribute.name.as_str()) {
            None => clauses.push(format!(
                "ADD ATTRIBUTE {} {data_type} RESTRICT",
                ident(&attribute.name),
            )),
            Some(previous) if *previous != data_type => clauses.push(format!(
                "ALTER ATTRIBUTE {} TYPE {data_type} RESTRICT",
                ident(&attribute.name),
            )),
            _ => {}
        }
    }
    Ok(Change {
        sql: (!clauses.is_empty()).then(|| format!("ALTER TYPE {name} {}", clauses.join(", "))),
        removed,
    })
}

fn attributes(definition: &str) -> Option<Vec<Attribute<'_>>> {
    let fields = definition.trim().strip_prefix('(')?.strip_suffix(')')?;
    let tokens = top_level(fields)?;
    if tokens.is_empty() {
        return Some(Vec::new());
    }
    let mut seen = BTreeSet::new();
    tokens
        .split(|(_, token)| *token == ",")
        .map(|tokens| {
            let name = identifier(tokens.first()?.1)?;
            if !seen.insert(name.clone()) {
                return None;
            }
            let start = tokens.get(1)?.0;
            let (last, end) = *tokens.last()?;
            Some(Attribute {
                name,
                data_type: &fields[start..last + end.len()],
            })
        })
        .collect()
}
