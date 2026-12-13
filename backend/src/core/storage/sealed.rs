//! Seekable, immutable materialization for bounded external decoders.
use std::{
    fs::File,
    io::{self, Seek, Write},
    os::fd::FromRawFd,
};

pub(crate) fn sealed_file(bytes: &[u8]) -> io::Result<File> {
    // SAFETY: the name is NUL terminated. A successful call creates a new fd.
    let fd = unsafe {
        libc::memfd_create(
            c"galaris-decoder".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor is valid and uniquely owned.
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.write_all(bytes)?;
    // SAFETY: fd is still owned by file and all F_ADD_SEALS flags are integers.
    let result = unsafe {
        libc::fcntl(
            fd,
            libc::F_ADD_SEALS,
            libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL,
        )
    };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    file.rewind()?;
    Ok(file)
}
