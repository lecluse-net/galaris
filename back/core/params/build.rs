use std::{env, fs, io, path::PathBuf};

fn main() -> io::Result<()> {
    let defaults = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("prompt_defaults");
    println!("cargo:rerun-if-changed={}", defaults.display());
    let mut entries = fs::read_dir(defaults)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    let mut result = String::from("&[\n");
    for entry in entries {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("md") {
            continue;
        }
        let name = path.file_stem().and_then(|value| value.to_str()).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "invalid parameter prompt file name")
        })?;
        // Embed the bytes in the build output, not paths to another runtime or checkout.
        let prompt = fs::read_to_string(&path)?.replace("\r\n", "\n").replace('\r', "\n");
        result.push_str(&format!("    ({name:?}, {:?}),\n", prompt.trim_end_matches('\n')));
    }
    result.push_str("]\n");
    fs::write(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("prompts.rs"), result)
}
