//! Offline deployment tooling. Never print the resolved configuration or credentials.
mod compose;
mod installation;
mod release;
mod volume;

use serde_json::Value;

fn input() -> Result<Value, String> {
    serde_json::from_reader(std::io::stdin().lock())
        .map_err(|_| "Invalid installation metadata".into())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [command, rest @ ..] = args.as_slice() else {
        return Err("Missing operation".into());
    };
    match (command.as_str(), rest) {
        ("release", options) => release::run(options)?,
        ("validate-installation", [directory, project]) => installation::validate(directory, project)?,
        ("validate-standalone-compose", []) => {
            let config = serde_json::from_value(input()?).map_err(|_| "Expected two Compose models")?;
            compose::validate_standalone_compose(config)?;
        }
        ("storage-compose" | "storage-compose-standalone", [identity]) => {
            let config = input()?;
            let overlay = if command == "storage-compose-standalone" {
                compose::standalone_storage_overlay(&config, identity)?
            } else {
                compose::storage_overlay(&config, identity)?
            };
            // Compose interpolates even quoted values, including literal dollars in bind paths.
            println!("{}", overlay.to_string().replace('$', "$$"));
        }
        ("database-settings", []) => {
            let config = input()?;
            let env = &config["services"]["back"]["environment"];
            let mut settings = serde_json::Map::new();
            for key in ["POSTGRES_HOST", "POSTGRES_PORT", "POSTGRES_DB", "POSTGRES_USER",
                        "POSTGRES_PASSWORD", "DB_PROBE_TIMEOUT_SECONDS"] {
                settings.insert(key.to_owned(), env[key].clone());
            }
            serde_json::to_writer(std::io::stdout().lock(), &settings)?;
        }
        (task, options) => volume::command(task, options)?,
    }
    Ok(())
}
