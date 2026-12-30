//! Retire the shared v2 helper only after its payload has been removed.
use super::{ConsoleCredentials, ReadError, home_uid, sftp};
use crate::modules::CONSOLE_PAYLOAD;
use ssh2::{Session, Sftp};
use std::path::Path;

pub(crate) struct LegacyRelease<'a> {
    pub(crate) session: &'a Session,
    pub(crate) client: &'a Sftp,
    pub(crate) directory: &'a Path,
    pub(crate) uid: u32,
    pub(crate) deadline: sftp::Deadline,
    pub(crate) installed: bool,
}

pub(crate) async fn remove(
    ssh: ConsoleCredentials,
    token: Option<String>,
    force: bool,
) -> Result<bool, ReadError> {
    sftp::with_session(ssh, move |session, deadline| {
        let client = session
            .sftp()
            .map_err(|error| sftp::transport_error(&error))?;
        let home = sftp::home(session, &client, deadline)?;
        let uid = home_uid(&client, &home)?;
        let directory = home.join(".galaris");
        if !directory_exists(session, &client, &directory, uid, deadline)? {
            return Ok(false);
        }
        let bin = directory.join("bin");
        let helper = bin.join("galaris-exec");
        let installed = directory_exists(session, &client, &bin, uid, deadline)?
            && checked_file(session, &client, &helper, uid, deadline)?;
        let removed = CONSOLE_PAYLOAD.remove_legacy(
            LegacyRelease { session, client: &client, directory: &directory, uid, deadline, installed },
            token.as_deref(),
            force,
        )?;
        if installed {
            if !checked_file(session, &client, &helper, uid, deadline)? {
                return Err(ReadError::Changed);
            }
            client.unlink(&helper).map_err(|error| sftp::transport_error(&error))?;
        }
        Ok(removed)
    })
    .await
}

pub(crate) fn directory_exists(
    session: &Session,
    client: &Sftp,
    path: &Path,
    uid: u32,
    deadline: sftp::Deadline,
) -> Result<bool, ReadError> {
    sftp::set_timeout(session, deadline)?;
    match client.lstat(path) {
        Ok(stat)
            if stat.is_dir()
                && stat.uid == Some(uid)
                && stat.perm.is_some_and(|mode| mode & 0o022 == 0) =>
        {
            sftp::check_realpath(session, client, path, deadline)?;
            Ok(true)
        }
        Ok(_) => Err(ReadError::UnsafePath),
        Err(error) if sftp::missing(&error) => Ok(false),
        Err(error) => Err(sftp::transport_error(&error)),
    }
}

pub(crate) fn checked_file(
    session: &Session,
    client: &Sftp,
    path: &Path,
    uid: u32,
    deadline: sftp::Deadline,
) -> Result<bool, ReadError> {
    sftp::set_timeout(session, deadline)?;
    match client.lstat(path) {
        Ok(stat)
            if stat.is_file()
                && stat.uid == Some(uid)
                && stat.perm.is_some_and(|mode| mode & 0o022 == 0) =>
        {
            sftp::check_realpath(session, client, path, deadline)?;
            Ok(true)
        }
        Ok(_) => Err(ReadError::UnsafePath),
        Err(error) if sftp::missing(&error) => Ok(false),
        Err(error) => Err(sftp::transport_error(&error)),
    }
}
