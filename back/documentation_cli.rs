//! Operator surface for the packaged documentation corpus.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

use galaris_database::Settings;
use galaris_documentation::{DISTRIBUTION_ROOT, Ready, offline_check};

pub async fn refresh(database: &Settings, expected: Option<&str>) -> Result<Ready, String> {
    galaris_documentation::refresh(database, Path::new(DISTRIBUTION_ROOT), expected)
        .await
        .map_err(|error| database.scrub_secrets(&error.to_string()))
}

pub fn run(args: Vec<OsString>) -> i32 {
    let usage = || {
        eprintln!(
            "Usage: galaris-runtime documentation check|revision|refresh [--expected-revision REVISION] [--root PATH]"
        );
        2
    };
    let mut args = args.into_iter();
    let Some(command) = args.next().and_then(|value| value.into_string().ok()) else {
        return usage();
    };
    let mut root = None;
    let mut expected = None;
    while let Some(flag) = args.next() {
        let Some(value) = args.next() else {
            return usage();
        };
        match flag.to_str() {
            Some("--root") if root.is_none() => root = Some(PathBuf::from(value)),
            Some("--expected-revision") if expected.is_none() => {
                let Ok(value) = value.into_string() else {
                    return usage();
                };
                expected = Some(value);
            }
            _ => return usage(),
        }
    }
    let encode_error = |_: serde_json::Error| "encode documentation readiness".to_owned();
    let report = match command.as_str() {
        "check" | "revision" => offline_check(
            root.as_deref()
                .unwrap_or_else(|| Path::new(DISTRIBUTION_ROOT)),
            expected.as_deref(),
        )
        .map_err(|error| error.to_string())
        .and_then(|check| {
            if command == "revision" {
                Ok(check.content_revision)
            } else {
                serde_json::to_string(&check).map_err(encode_error)
            }
        }),
        "refresh" if root.is_none() => (|| {
            let database = Settings::from_environment()?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| "initialize documentation refresh runtime")?;
            let ready = runtime.block_on(refresh(&database, expected.as_deref()))?;
            serde_json::to_string(&ready).map_err(encode_error)
        })(),
        _ => return usage(),
    };
    match report {
        Ok(report) => {
            println!("{report}");
            0
        }
        Err(error) => {
            eprintln!("Documentation check failed: {error}");
            1
        }
    }
}
