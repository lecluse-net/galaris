use crate::modules::Module;

#[cfg(test)]
pub(crate) mod normalization;
mod privileges;
#[cfg(test)]
pub(crate) mod transcription;

pub(crate) const MODULE: Module = Module {
    privileges: privileges::DEFINITIONS,
    ..Module::new("app.audio")
};

use std::{io, process::Stdio};
use tokio::process::Command;

pub(crate) const TRANSCRIPTION_CHUNK_SECONDS: u32 = 600;

pub(crate) fn codec_command(executable: &str) -> Command {
    let mut command = Command::new(executable);
    command.kill_on_drop(true).env_clear().stderr(Stdio::null());
    #[cfg(target_os = "linux")]
    // SAFETY: this hook only invokes setrlimit and reads errno before exec.
    unsafe {
        command.pre_exec(|| {
            for (resource, maximum) in [
                (libc::RLIMIT_AS, 1024 * 1024 * 1024),
                (libc::RLIMIT_CPU, 110),
                (libc::RLIMIT_FSIZE, 32 * 1024 * 1024),
            ] {
                let limit = libc::rlimit {
                    rlim_cur: maximum,
                    rlim_max: maximum,
                };
                if libc::setrlimit(resource, &limit) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    command
}
