//! Forward an authorized SSH session to its own installation's private editor service.

use std::fs::File;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub fn installed_release(
    executable: &Path,
    installation: &str,
    connection_directory: &str,
) -> io::Result<(PathBuf, PathBuf, PathBuf)> {
    let release = executable.parent().ok_or_else(invalid_path)?;
    let releases = release.parent().ok_or_else(invalid_path)?;
    let connection = releases.parent().ok_or_else(invalid_path)?;
    let helper_root = connection.parent().ok_or_else(invalid_path)?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(invalid_path)?;
    let home = home.canonicalize()?;
    if executable.file_name().and_then(|name| name.to_str()) != Some("galaris-exec")
        || release.file_name().and_then(|name| name.to_str()) != Some(installation)
        || releases.file_name().and_then(|name| name.to_str()) != Some("releases")
        || helper_root != home.join(".galaris").join("exec")
        || connection.file_name().and_then(|name| name.to_str()) != Some(connection_directory)
    {
        return Err(invalid_path());
    }

    let owner = unsafe { libc::geteuid() };
    if std::fs::metadata(executable)?.uid() != owner {
        return Err(invalid_path());
    }
    for path in [helper_root, connection, releases, release] {
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_dir() || metadata.uid() != owner || metadata.mode() & 0o077 != 0 {
            return Err(invalid_path());
        }
    }
    Ok((home, connection.to_owned(), release.to_owned()))
}

pub fn forward(
    installation: &str,
    connection_directory: &str,
    session: Option<Uuid>,
) -> io::Result<()> {
    let executable = std::env::current_exe()?.canonicalize()?;
    let (_, _, release) = installed_release(&executable, installation, connection_directory)?;
    // A retired executable and key must never be able to open the new release's broker.
    let directory = session.map_or(release.clone(), |session| {
        release.join("session-sockets").join(session.to_string())
    });
    let candidate = directory.join("editor.sock");
    if directory.canonicalize()? != directory {
        return Err(invalid_path());
    }
    let metadata = std::fs::symlink_metadata(&candidate)?;
    if !metadata.file_type().is_socket()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        return Err(invalid_path());
    }
    // Keep the address short even when the SSH account has a long home path.
    let directory = File::open(directory)?;
    let mut socket = UnixStream::connect(format!(
        "/proc/self/fd/{}/editor.sock",
        directory.as_raw_fd()
    ))?;
    let mut outgoing = socket.try_clone()?;
    // HTTP and WebSocket responses must reach SSH even when the upstream stays open.
    let mut output = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    output.write_all(b"OK\n")?;
    std::thread::spawn(move || {
        let _ = copy_chunks(io::stdin().lock(), &mut outgoing);
        let _ = outgoing.shutdown(Shutdown::Write);
    });
    copy_chunks(&mut socket, &mut output)
}

fn copy_chunks(mut source: impl Read, mut target: impl Write) -> io::Result<()> {
    // On Linux, copying a silent socket to a pipe with splice can hold the pipe
    // lock. SSH must be able to read the acknowledgement before sending data.
    let mut buffer = [0; 65536];
    loop {
        match source.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(size) => target.write_all(&buffer[..size])?,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}

fn invalid_path() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "The private editor installation path is invalid",
    )
}
