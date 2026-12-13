//! Offline operator commands. All changes use the same domain transactions
//! and enqueue the same jobs as the standalone server.
use super::{indexing, link_reconciliation, projection};
use crate::core::params::crypto::Encryption;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, PartialEq)]
enum Command {
    Sources {
        all: bool,
        recreate: bool,
    },
    Index {
        all: bool,
    },
    Links {
        item: Option<Uuid>,
        suggestions: bool,
    },
}

fn parse(args: &[String]) -> Result<Command, String> {
    let usage = "Usage: memory rebuild-source-memory [--all] [--recreate] [--provider native] | rebuild-memory-index [--all] | rebuild-memory-links [--item-id UUID] [--without-suggestions]";
    let Some((name, options)) = args.split_first() else {
        return Err(usage.into());
    };
    let mut options = options.iter().map(String::as_str);
    let mut all = false;
    let mut recreate = false;
    let mut item = None;
    let mut suggestions = true;
    while let Some(argument) = options.next() {
        let (key, value) = argument
            .split_once('=')
            .map_or((argument, None), |(k, v)| (k, Some(v)));
        match (name.as_str(), key, value) {
            ("rebuild-source-memory" | "rebuild-memory-index", "--all", None) => all = true,
            ("rebuild-source-memory", "--recreate", None) => recreate = true,
            ("rebuild-source-memory", "--provider", v) => {
                if !v
                    .or_else(|| options.next())
                    .is_some_and(|p| p.trim().eq_ignore_ascii_case("native"))
                {
                    return Err("Source projections require --provider native".into());
                }
            }
            ("rebuild-memory-links", "--without-suggestions", None) => suggestions = false,
            ("rebuild-memory-links", "--item-id", v) if item.is_none() => {
                let id = v.or_else(|| options.next()).ok_or(usage)?;
                item = Some(Uuid::parse_str(id).map_err(|_| "Invalid memory item UUID")?);
            }
            _ => return Err(usage.into()),
        }
    }
    match name.as_str() {
        "rebuild-source-memory" => Ok(Command::Sources {
            all: all || recreate,
            recreate,
        }),
        "rebuild-memory-index" => Ok(Command::Index { all }),
        "rebuild-memory-links" => Ok(Command::Links { item, suggestions }),
        _ => Err(usage.into()),
    }
}

pub(crate) async fn rebuild(
    pool: &PgPool,
    encryption: Option<&Encryption>,
    args: &[String],
) -> Result<Value, String> {
    let command = parse(args)?;
    let result = match command {
        Command::Sources { all, recreate } => {
            projection::sources::rebuild(pool, all, recreate).await
        }
        Command::Index { all } => indexing::repair::rebuild(pool, all).await,
        Command::Links { item, suggestions } => {
            link_reconciliation::rebuild(pool, encryption, item, suggestions).await
        }
    }
    .map_err(|e| match e {
        sqlx::Error::RowNotFound if matches!(command, Command::Links { item: Some(_), .. }) => {
            "Memory item does not exist".to_owned()
        }
        _ => format!("Memory rebuild failed: {e}"),
    })?;
    if result["failures"].as_array().is_some_and(|v| !v.is_empty()) {
        return Err(format!("Source-memory rebuild incomplete: {result}"));
    }
    Ok(result)
}

#[test]
fn memory_rebuild_arguments_never_fall_back_to_a_global_scope() {
    let parse_cmd = |args: &str| {
        parse(
            &args
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(
        parse_cmd("rebuild-source-memory --provider=native --recreate"),
        Ok(Command::Sources {
            all: true,
            recreate: true
        })
    );
    let item = Uuid::new_v4();
    assert_eq!(
        parse_cmd(&format!(
            "rebuild-memory-links --without-suggestions --item-id {item}"
        )),
        Ok(Command::Links {
            item: Some(item),
            suggestions: false
        })
    );
    for args in [
        "rebuild-memory-links --item-id",
        "rebuild-memory-links --item-id=123",
        "rebuild-memory-index --recreate",
        "rebuild-source-memory --provider unknown",
        "rebuild-memory-links --all",
    ] {
        assert!(parse_cmd(args).is_err());
    }
}
