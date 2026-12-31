mod privileges;
pub use privileges::DEFINITIONS as PRIVILEGES;

use std::{io, process::Stdio};
use tokio::process::Command;

pub const TRANSCRIPTION_CHUNK_SECONDS: u32 = 600;

pub fn codec_command(executable: &str) -> Command {
    let mut command = Command::new(executable);
    command.kill_on_drop(true).env_clear().stderr(Stdio::null());
    #[cfg(target_os = "linux")]
    {
        let capacity = galaris_core_buffers::allocation_capacity() as libc::rlim_t;
        // SAFETY: the post-fork hook invokes only getrlimit/setrlimit and errno.
        // Never raise an inherited operating-system limit. A malformed image
        // cannot require more address space than the host or container provides.
        unsafe {
            command.pre_exec(move || {
                let mut limit = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                if libc::getrlimit(libc::RLIMIT_AS, &mut limit) != 0 {
                    return Err(io::Error::last_os_error());
                }
                limit.rlim_cur = limit.rlim_cur.min(capacity);
                if libc::setrlimit(libc::RLIMIT_AS, &limit) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    command
}
