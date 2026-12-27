//! An atomic replacement on OpenSSH SFTP v3. libssh2's ordinary RENAME
//! serializes overwrite flags only on SFTP v5 and later.

use std::{
    io::{Read, Write},
    path::Path,
};

use ssh2::{Channel, Session};

use super::{FileError, ReadError, sftp};

const EXTENSION: &[u8] = b"posix-rename@openssh.com";
const REQUEST_ID: u32 = 1;

pub(super) fn replace(
    session: &Session,
    deadline: sftp::Deadline,
    from: &Path,
    to: &Path,
) -> Result<(), FileError> {
    sftp::set_timeout(session, deadline)?;
    let mut channel = session.channel_session()?;
    channel.subsystem("sftp")?;
    // SSH_FXP_INIT, SFTP v3.
    send(&mut channel, &[1, 0, 0, 0, 3])?;
    let version = receive(&mut channel)?;
    let Some(mut extensions) = version.strip_prefix(&[2, 0, 0, 0, 3]) else {
        return Err(FileError::AtomicReplaceUnavailable);
    };
    let mut advertised = false;
    while !extensions.is_empty() {
        let name = string(&mut extensions).ok_or(ReadError::InvalidText)?;
        let value = string(&mut extensions).ok_or(ReadError::InvalidText)?;
        advertised |= name == EXTENSION && value == b"1";
    }
    if !advertised {
        return Err(FileError::AtomicReplaceUnavailable);
    }

    let mut request = vec![200]; // SSH_FXP_EXTENDED
    request.extend(REQUEST_ID.to_be_bytes());
    for bytes in [
        EXTENSION,
        from.as_os_str().as_encoded_bytes(),
        to.as_os_str().as_encoded_bytes(),
    ] {
        request.extend(
            u32::try_from(bytes.len())
                .map_err(|_| ReadError::TooLarge)?
                .to_be_bytes(),
        );
        request.extend(bytes);
    }
    sftp::set_timeout(session, deadline)?;
    send(&mut channel, &request).map_err(|_| FileError::Uncertain)?;
    let reply = receive(&mut channel).map_err(|_| FileError::Uncertain)?;
    // SSH_FXP_STATUS, the request ID, and a success status. Do not expose
    // remote diagnostic strings or infer publication from a lost reply.
    if reply.get(..5) != Some(&[101, 0, 0, 0, 1]) {
        return Err(FileError::Uncertain);
    }
    match reply.get(5..9) {
        Some([0, 0, 0, 0]) => Ok(()),
        Some(_) => Err(ReadError::Transport.into()),
        None => Err(FileError::Uncertain),
    }
}

fn send(channel: &mut Channel, packet: &[u8]) -> Result<(), ReadError> {
    let size = u32::try_from(packet.len()).map_err(|_| ReadError::TooLarge)?;
    if packet.is_empty() {
        return Err(ReadError::TooLarge);
    }
    channel
        .write_all(&size.to_be_bytes())
        .map_err(|_| ReadError::Transport)?;
    channel.write_all(packet).map_err(|_| ReadError::Transport)
}

fn receive(channel: &mut Channel) -> Result<Vec<u8>, ReadError> {
    let mut size = [0; 4];
    channel
        .read_exact(&mut size)
        .map_err(|_| ReadError::Transport)?;
    let size = u32::from_be_bytes(size) as usize;
    // Do not allocate an advertised length before receiving the bytes.
    let mut packet = Vec::new();
    channel
        .take(size as u64)
        .read_to_end(&mut packet)
        .map_err(|_| ReadError::Transport)?;
    if packet.is_empty() || packet.len() != size {
        return Err(ReadError::InvalidText);
    }
    Ok(packet)
}

fn string<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (length, rest) = input.split_at_checked(4)?;
    let (value, rest) =
        rest.split_at_checked(u32::from_be_bytes(length.try_into().ok()?) as usize)?;
    *input = rest;
    Some(value)
}
