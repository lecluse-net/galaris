//! Source upgrades from the last Python deployments. The host streams Compose
//! and Docker metadata here. Never echo settings or run the retired entrypoint.
use super::{Check, Value, catalogue, mounts};
use crate::core::backup_validation::{check_database_target, checked_mount};

fn setting<'a>(container: &'a Value, key: &str) -> Check<Option<&'a str>> {
    let mut values = container["Config"]["Env"]
        .as_array()
        .ok_or("Missing installed environment")?
        .iter()
        .filter_map(|s| s.as_str()?.split_once('='))
        .filter_map(|(name, value)| (name == key).then_some(value));
    let value = values.next();
    if values.next().is_some() {
        return Err("Ambiguous installed setting");
    }
    Ok(value)
}

fn service<'a>(containers: &'a [Value], name: &str, project: &str, dir: &str) -> Check<&'a Value> {
    let mut matches = containers
        .iter()
        .filter(|c| c["Config"]["Labels"]["com.docker.compose.service"] == name);
    let container = matches.next().ok_or("Missing installed service")?;
    let labels = &container["Config"]["Labels"];
    let files = labels["com.docker.compose.project.config_files"]
        .as_str()
        .ok_or("Missing installed configuration")?;
    if matches.next().is_some()
        || labels["com.docker.compose.project"] != project
        || labels["com.docker.compose.project.working_dir"] != dir
        || !labels["com.docker.compose.oneoff"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("false"))
        || !labels["io.galaris.deployment"].is_null()
        || files.split(',').next() != Some(format!("{dir}/compose.yaml").as_str())
        || files
            .split(',')
            .any(|f| f.ends_with("/compose.release.yaml") || f.ends_with("/compose.rust-only.yaml"))
        || !(container["State"]["Status"] == "exited"
            || (name == "postgres" && container["State"]["Status"] == "running"))
    {
        return Err("Expected the stopped Python source installation in this project");
    }
    Ok(container)
}

// Only the historical data root and optional dedicated file store are covered
// by this transition. Never infer a new root from a partially matching layout.
fn data_targets<'a>(list: &'a [Value], target: &str) -> Check<Vec<&'a str>> {
    let mut paths = Vec::new();
    for volume in list {
        let path = volume[target].as_str().ok_or("Missing mount destination")?;
        if path == "/data" || path == "/data/files" {
            paths.push(path);
        } else if path.starts_with("/data/") {
            return Err("Unsupported nested Python storage mount");
        }
    }
    paths.sort_unstable();
    if paths != ["/data"] && paths != ["/data", "/data/files"] {
        return Err("Expected the original Python data directory");
    }
    Ok(paths)
}

pub(super) fn layout(input: &Value, dir: &str, project: &str) -> Check<String> {
    let [base, inspected] = input
        .as_array()
        .ok_or("Missing Python configuration")?
        .as_slice()
    else {
        return Err("Incomplete Python configuration");
    };
    let containers = inspected.as_array().ok_or("Missing installed containers")?;
    let services = &base["services"];
    let old = service(containers, "backend", project, dir)?;
    service(containers, "frontend", project, dir)?;
    let reference = &services["backend"];
    let rust = &services["back"];
    let env = &reference["environment"];
    let development = env["APP_ENV"] == "dev";
    let config = &old["Config"];
    let production_image =
        config["User"] == "app" && config["Entrypoint"][0] == "/app/entrypoint.sh";
    let dev_image = development
        && config["Cmd"][0] == "bash"
        && config["Cmd"][2]
            .as_str()
            .is_some_and(|s| s.contains("python -m core.dbadmin synchronize"));
    if base["name"] != project
        || !(production_image || dev_image)
        || setting(old, "APP_ENV")? != env["APP_ENV"].as_str()
        || setting(old, "PLUGIN_CATALOG_DIRECTORY")?.unwrap_or(super::CATALOGUE) != catalogue(base)?
    {
        return Err("The installed Python runtime or catalogue differs from the target");
    }
    check_database_target(old, reference, rust)?;
    let network = base["networks"]["galaris_net"]["name"]
        .as_str()
        .ok_or("Missing network")?;
    if network.is_empty()
        || network.starts_with('-')
        || !network
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        || !old["NetworkSettings"]["Networks"][network].is_object()
        || rust["networks"].get("galaris_net").is_none()
    {
        return Err("Installed Python database network changed");
    }
    let mut out = format!("network {network}\n");
    let paths = data_targets(mounts(reference)?, "target")?;
    let installed = old["Mounts"].as_array().ok_or("Missing installed mounts")?;
    if paths != data_targets(installed, "Destination")? {
        return Err("Installed Python storage layout changed");
    }
    for path in paths {
        let (kind, source, _) = checked_mount(base, reference, old, path)?;
        out.push_str(&format!("{kind} {source}\n"));
    }
    if let Some(ssh) = services.get("ssh-executor") {
        let witness = service(containers, "ssh-executor", project, dir)?;
        if checked_mount(base, ssh, witness, "/data")?
            != checked_mount(base, reference, old, "/data")?
        {
            return Err("SSH executor does not share the installed data root");
        }
    }
    let embedded = services.get("postgres").is_some();
    let mode = if embedded { "embedded" } else { "external" };
    if setting(old, "POSTGRES_MODE")?.unwrap_or("embedded") != mode {
        return Err("Cannot change database mode during a Python upgrade");
    }
    if embedded {
        let pg = service(containers, "postgres", project, dir)?;
        let postgres = &services["postgres"];
        if env["POSTGRES_HOST"] != "postgres"
            || env["POSTGRES_PORT"] != "5432"
            || !pg["NetworkSettings"]["Networks"][network].is_object()
            || ["POSTGRES_USER", "POSTGRES_PASSWORD", "POSTGRES_DB"]
                .iter()
                .any(|key| {
                    postgres["environment"][key] != env[key]
                        || setting(pg, key).ok().flatten() != env[key].as_str()
                })
        {
            return Err("Installed PostgreSQL configuration changed");
        }
        // Compare the installed PG17 mount before the offline upgrade moves
        // the same named volume to the PostgreSQL 19 parent directory.
        let mut installed = postgres.clone();
        let target = if setting(pg, "PG_MAJOR")? == Some("17")
            && postgres["image"] == "pgvector/pgvector:pg19@sha256:982950097fbc56a7e66f3e2a064d767c7421bd58cf879d9ea1e4be403e2bb837"
            && mounts(postgres)?.len() == 1
            && postgres["volumes"][0]["target"] == "/var/lib/postgresql"
            && postgres["volumes"][0]["type"] == "volume"
        {
            installed["volumes"][0]["target"] = Value::from("/var/lib/postgresql/data");
            "/var/lib/postgresql/data"
        } else if mounts(postgres)?.iter().any(|m| m["target"] == "/var/lib/postgresql") {
            "/var/lib/postgresql"
        } else {
            "/var/lib/postgresql/data"
        };
        let (kind, source, _) = checked_mount(base, &installed, pg, target)?;
        out.push_str(&format!("{kind} {source}\n"));
    }
    Ok(out)
}

#[cfg(test)]
#[path = "../tests/volume/python/mod.rs"]
mod tests;
