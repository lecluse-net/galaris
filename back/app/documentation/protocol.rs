//! Typed local command boundary for isolated operator and migration qualification.

use galaris_database::Settings;
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    path::PathBuf,
};

use crate::{DISTRIBUTION_ROOT, Search, load_corpus, offline_check, refresh, search};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    database: Settings,
    #[serde(default = "root")]
    root: PathBuf,
    operation: Operation,
}

fn root() -> PathBuf {
    DISTRIBUTION_ROOT.into()
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Refresh {
        expected_revision: Option<String>,
    },
    Check {
        expected_revision: Option<String>,
    },
    Search {
        request: Search,
    },
    Read {
        path: String,
        offset: usize,
        max_chars: usize,
    },
}

pub fn run_index_command(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid documentation index command")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("start documentation index command runtime: {error}"))?;
    let value = runtime.block_on(run(request))?;
    send(output, value).map_err(str::to_owned)
}

async fn run(request: Request) -> Result<Value, String> {
    let result = match request.operation {
        Operation::Refresh { expected_revision } => serde_json::to_value(
            refresh(
                &request.database,
                &request.root,
                expected_revision.as_deref(),
            )
            .await
            .map_err(|error| error.to_string())?,
        ),
        Operation::Check { expected_revision } => serde_json::to_value(
            offline_check(&request.root, expected_revision.as_deref())
                .map_err(|error| error.to_string())?,
        ),
        Operation::Search { request: options } => {
            let corpus = load_corpus(&request.root).map_err(|error| error.to_string())?;
            let mut connection = request
                .database
                .connect_read_only("galaris-documentation-search")
                .await?;
            serde_json::to_value(
                search(&mut connection, &corpus, &options)
                    .await
                    .map_err(|error| error.to_string())?,
            )
        }
        Operation::Read {
            path,
            offset,
            max_chars,
        } => {
            let corpus = load_corpus(&request.root).map_err(|error| error.to_string())?;
            let page = corpus.page_at(&path).ok_or_else(|| {
                "Documentation source not found in the current corpus.".to_owned()
            })?;
            let total = page.content.chars().count();
            let start = offset.min(total);
            let content = page.text_range(start, max_chars.clamp(1, 100_000));
            let end = start + content.chars().count();
            let media = if path.ends_with(".json") {
                "application/json"
            } else if path.ends_with(".html") {
                "text/html"
            } else {
                "text/markdown"
            };
            Ok(
                json!({"uri": page.uri(), "content": content, "media_type": media, "start": start, "end": end,
                "total": total, "next_offset": (end < total).then_some(end), "checksum": page.checksum,
                "corpus_revision": corpus.revision, "build_version": corpus.build_version, "offset_unit": "character"}),
            )
        }
    };
    result.map_err(|_| "Cannot encode documentation index receipt.".into())
}
