//! SMB2/3 using the distribution client. Only the configured URL selects the
//! server. A sealed descriptor, never argv or the environment, carries secrets.
mod playback;
use crate::bridge::file_locator::{Entry, decode};
use axum::http::StatusCode;
use chrono::NaiveDateTime;
use sha2::{Digest, Sha256};
use std::process::Stdio;
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};
use unicode_normalization::UnicodeNormalization;
use url::{Host, Url};

type Result<T> = std::result::Result<T, StatusCode>;
const INVALID: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;
const UNAVAILABLE: StatusCode = StatusCode::NOT_FOUND;
const FAILED: StatusCode = StatusCode::BAD_GATEWAY;
const CHANGED: StatusCode = StatusCode::CONFLICT;

pub(crate) struct Client {
    host: String,
    port: u16,
    root: String,
    credentials: String,
    encrypted: bool,
}

fn path(encoded: &str) -> Result<String> {
    let decoded = decode(encoded).ok_or(INVALID)?;
    let text = decoded.strip_suffix('/').unwrap_or(&decoded);
    if text.is_empty() && decoded.is_empty() {
        return Ok(String::new());
    }
    if !text.split('/').all(segment) {
        return Err(INVALID);
    }
    Ok(text.nfc().collect())
}

fn segment(value: &str) -> bool {
    // smbclient parses its own command separator, masks and quotes even though
    // we never invoke a shell. Never allow these in interpolated components.
    !value.is_empty()
        && !value.ends_with(['.', ' '])
        && !value
            .chars()
            .any(|c| c.is_control() || r#":*?"<>|;\/"#.contains(c))
}

fn entry(
    path: String,
    directory: bool,
    size: u64,
    modified: Option<String>,
    etag: Option<String>,
) -> Entry {
    let mime = if directory {
        "inode/directory"
    } else {
        mime_guess::from_path(&path)
            .first_raw()
            .unwrap_or("application/octet-stream")
    };
    Entry {
        capabilities: crate::bridge::file_locator::MUTABLE,
        path,
        directory,
        size: if directory { 0 } else { size },
        modified,
        etag,
        mime: mime.into(),
    }
}

fn timestamp(text: &str) -> Option<String> {
    let value =
        NaiveDateTime::parse_from_str(text.trim().trim_end_matches(" UTC"), "%a %b %e %T %Y")
            .ok()?;
    Some(value.and_utc().to_rfc3339())
}

fn metadata(text: &str, logical: &str) -> Result<Entry> {
    let field = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key))
            .map(str::trim)
    };
    let attr = field("attributes:")
        .and_then(|v| v.rsplit_once('('))
        .and_then(|(_, v)| v.strip_suffix(')'))
        .and_then(|v| u32::from_str_radix(v, 16).ok())
        .ok_or(UNAVAILABLE)?;
    if attr & 0x400 != 0 {
        return Err(UNAVAILABLE);
    }
    let dir = attr & 0x10 != 0;
    let size = if dir {
        0
    } else {
        field("stream: [::$DATA],")
            .and_then(|v| v.strip_suffix(" bytes"))
            .and_then(|v| v.parse().ok())
            .ok_or(FAILED)?
    };
    let modified = field("write_time:").and_then(timestamp).ok_or(FAILED)?;
    let change = field("change_time:").ok_or(FAILED)?;
    // Directory modification times change as children are unlinked. Keep
    // the creation stamp to detect replacement during bottom-up removal.
    let etag = if dir {
        let created = field("create_time:").and_then(timestamp).ok_or(FAILED)?;
        hex::encode(Sha256::digest(format!("directory:{created}:{attr}")))
    } else {
        hex::encode(Sha256::digest(format!("{size}:{modified}:{change}:{attr}")))
    };
    Ok(entry(
        logical.into(),
        dir,
        size,
        Some(modified),
        Some(format!("\"{etag}\"")),
    ))
}

fn listing(text: &str, parent: &str, for_removal: bool) -> Result<Vec<Entry>> {
    static ROW: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^  (.+?) +([A-Z]+) +([0-9]+) +([A-Z][a-z]{2} [A-Z][a-z]{2} +[0-9]+ [0-9:]+ [0-9]{4})$").unwrap()
    });
    let mut entries = Vec::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with('\t') {
            continue;
        }
        let row = ROW.captures(line).ok_or(FAILED)?;
        let name = &row[1];
        if matches!(name, "." | "..") {
            continue;
        }
        if !segment(name) || row[2].contains('L') {
            // An inaccessible sibling must not hide the rest of the folder.
            // Removal, however, requires a complete safe inventory up front.
            if for_removal {
                return Err(UNAVAILABLE);
            }
            continue;
        }
        let logical = if parent.is_empty() {
            name.to_owned()
        } else {
            format!("{parent}/{name}")
        };
        entries.push(entry(
            logical,
            row[2].contains('D'),
            row[3].parse().map_err(|_| FAILED)?,
            timestamp(&row[4]),
            None,
        ));
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

// Read command output to EOF, or exactly the requested file range. A digest
// uses the same range checks without retaining the file bytes in memory.
async fn collect_output(
    output: &mut (impl AsyncRead + Unpin),
    mut remaining: Option<u64>,
    hash: bool,
) -> Result<Vec<u8>> {
    let mut result = Vec::new();
    let mut digest = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    while remaining != Some(0) {
        let size = remaining.map_or(buffer.len(), |left| left.min(buffer.len() as u64) as usize);
        let n = output.read(&mut buffer[..size]).await.map_err(|_| FAILED)?;
        if n == 0 {
            if remaining.is_some() {
                return Err(CHANGED);
            }
            break;
        }
        if hash {
            digest.update(&buffer[..n]);
        } else {
            result
                .try_reserve(n)
                .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
            result.extend_from_slice(&buffer[..n]);
        }
        remaining = remaining.map(|left| left - n as u64);
    }
    Ok(if hash {
        digest.finalize().to_vec()
    } else {
        result
    })
}

impl Client {
    // Inventory the whole tree before the first deletion. Never pass an
    // untrusted tree to deltree, which could follow a reparse point.
    async fn remove_tree(&self, share: &str, remote: &str, root: Entry) -> Result<()> {
        let mut pending = vec![(remote.to_owned(), root)];
        let mut entries = Vec::new();
        while let Some((path, node)) = pending.pop() {
            if node.directory {
                let listing_text = self.execute(share, &format!("ls \"{path}\\*\"")).await?;
                for child in listing(&listing_text, &node.path, true)? {
                    let (child_share, child_path) = self.remote(&child.path)?;
                    if child_share != share
                        || child_path.rsplit_once('\\').map(|p| p.0) != Some(path.as_str())
                    {
                        return Err(INVALID);
                    }
                    let live = self.inspect(share, &child_path, &child.path).await?;
                    if live.directory != child.directory || live.size != child.size {
                        return Err(CHANGED);
                    }
                    pending.push((child_path, live));
                }
            }
            entries.push((path, node));
        }
        for (path, node) in entries.into_iter().rev() {
            let live = self.inspect(share, &path, &node.path).await?;
            if live.etag != node.etag || live.directory != node.directory {
                return Err(CHANGED);
            }
            let verb = if node.directory { "rmdir" } else { "del" };
            let reply = self.execute(share, &format!("{verb} \"{path}\"")).await?;
            if !reply.trim().is_empty() {
                return Err(CHANGED);
            }
        }
        Ok(())
    }
    pub(crate) fn new(
        base: &str,
        login: String,
        password: String,
        encrypted: bool,
    ) -> Option<Self> {
        if login.is_empty()
            || password.is_empty()
            || login.contains(['\0', '\r', '\n'])
            || password.contains(['\0', '\r', '\n'])
            || base.chars().any(char::is_control)
            || base.contains('\\')
        {
            return None;
        }
        let url = Url::parse(base).ok()?;
        // A non-special URL scheme retains escaped Unicode host labels.
        // Resolve them as a host, keeping the authority separate from paths.
        let host = match Host::parse(url.host_str()?).ok()? {
            Host::Domain(name) => name,
            Host::Ipv4(address) => address.to_string(),
            Host::Ipv6(address) => address.to_string(),
        };
        if url.scheme() != "smb"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.port() == Some(0)
            || host.is_empty()
            || host.starts_with('-')
        {
            return None;
        }
        let (_, raw) = base.split_once("://")?;
        let root = path(raw.split_once('/').map_or("", |(_, p)| p)).ok()?;
        let (domain, user) = login.split_once('\\').unwrap_or(("", login.as_str()));
        if user.trim().is_empty() || user.contains('\\') {
            return None;
        }
        let mut credentials = format!("username = {user}\npassword = {password}\n");
        if !domain.is_empty() {
            credentials.push_str(&format!("domain = {domain}\n"));
        }
        Some(Self {
            host,
            port: url.port().unwrap_or(445),
            root,
            credentials,
            encrypted,
        })
    }

    fn remote(&self, logical: &str) -> Result<(String, String)> {
        let full = [self.root.as_str(), logical]
            .into_iter()
            .filter(|v| !v.is_empty())
            .collect::<Vec<_>>()
            .join("/");
        let (share, relative) = full.split_once('/').unwrap_or((&full, ""));
        if !segment(share) || share.ends_with('$') && self.root.is_empty() {
            return Err(INVALID);
        }
        Ok((share.to_string(), relative.replace('/', "\\")))
    }

    #[cfg(target_os = "linux")]
    fn command(&self, share: &str, operation: &str) -> Result<Command> {
        let credentials =
            crate::core::storage::sealed_file(self.credentials.as_bytes()).map_err(|_| FAILED)?;
        let mut cmd = Command::new("/usr/bin/smbclient");
        cmd.env_clear()
            .env("LC_ALL", "C.UTF-8")
            .env("TZ", "UTC")
            .kill_on_drop(true)
            .stdin(credentials)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .args([
                "-A",
                "/proc/self/fd/0",
                "-d",
                "0",
                "-p",
                &self.port.to_string(),
                "--option=client min protocol=SMB2_02",
                "--use-kerberos=off",
                if self.encrypted {
                    "--client-protection=encrypt"
                } else {
                    "--client-protection=sign"
                },
            ]);
        if operation.starts_with("get ") {
            cmd.arg("-E");
        }
        if share.is_empty() {
            cmd.args(["-g", "-L", &self.host]);
        } else {
            cmd.arg(format!("//{}/{share}", self.host))
                .args(["-c", operation]);
        }
        Ok(cmd)
    }

    #[cfg(not(target_os = "linux"))]
    fn command(&self, _share: &str, _operation: &str) -> Result<Command> {
        Err(FAILED)
    }

    async fn execute(&self, share: &str, operation: &str) -> Result<String> {
        self.run(self.command(share, operation)?).await
    }

    async fn run(&self, mut command: Command) -> Result<String> {
        let mut child = command.spawn().map_err(|_| FAILED)?;
        let mut output = child.stdout.take().ok_or(FAILED)?;
        let bytes = collect_output(&mut output, None, false).await?;
        let ok = child.wait().await.map_err(|_| FAILED)?.success();
        let text = String::from_utf8(bytes).map_err(|_| FAILED)?;
        if !ok || text.lines().any(|l| l.starts_with("NT_STATUS_")) {
            return Err(if text.contains("OBJECT_NAME_COLLISION") {
                CHANGED
            } else if text.contains("NOT_FOUND")
                || text.contains("ACCESS_DENIED")
                || text.contains("NO_SUCH_FILE")
            {
                UNAVAILABLE
            } else {
                FAILED
            });
        }
        Ok(text)
    }

    async fn shares(&self) -> Result<Vec<Entry>> {
        let text = self.execute("", "").await?;
        Ok(text
            .lines()
            .filter_map(|line| {
                let disk = line.strip_prefix("Disk|")?.split_once('|')?.0;
                (segment(disk) && !disk.ends_with('$'))
                    .then(|| entry(disk.into(), true, 0, None, None))
            })
            .collect())
    }

    async fn inspect(&self, share: &str, remote: &str, logical: &str) -> Result<Entry> {
        if remote.is_empty() {
            self.execute(share, "pwd").await?;
            return Ok(entry(logical.into(), true, 0, None, None));
        }
        let mut result = None;
        let mut path = String::new();
        for segment in remote.split('\\') {
            if !path.is_empty() {
                path.push('\\');
            }
            path.push_str(segment);
            let details = self.execute(share, &format!("allinfo \"{path}\"")).await?;
            let current = metadata(&details, logical)?;
            if path != remote && !current.directory {
                return Err(UNAVAILABLE);
            }
            result = Some(current);
        }
        result.ok_or(INVALID)
    }

    pub(crate) async fn browse(&self, encoded: &str, list: bool) -> Result<Vec<Entry>> {
        let logical = path(encoded)?;
        if self.root.is_empty() && logical.is_empty() {
            let shares = self.shares().await?;
            return Ok(if list {
                shares
            } else {
                vec![entry(String::new(), true, 0, None, None)]
            });
        }
        let (share, remote) = self.remote(&logical)?;
        if self.root.is_empty() && !self.shares().await?.iter().any(|e| e.path == share) {
            return Err(UNAVAILABLE);
        }
        let current = self.inspect(&share, &remote, &logical).await?;
        if !list {
            return Ok(vec![current]);
        }
        if !current.directory {
            return Err(INVALID);
        }
        let command = if remote.is_empty() {
            "ls".to_owned()
        } else {
            format!("ls \"{remote}\\*\"")
        };
        listing(&self.execute(&share, &command).await?, &logical, false)
    }

    async fn transfer(
        &self,
        encoded: &str,
        offset: u64,
        length: u64,
        hash: bool,
    ) -> Result<Vec<u8>> {
        let logical = path(encoded)?;
        let (share, remote) = self.remote(&logical)?;
        let before = self
            .browse(encoded, false)
            .await?
            .pop()
            .ok_or(UNAVAILABLE)?;
        if before.directory || offset > before.size || length > before.size - offset {
            return Err(StatusCode::RANGE_NOT_SATISFIABLE);
        }
        let result = {
            let mut child = self
                .command(&share, &format!("get \"{remote}\" -"))?
                .spawn()
                .map_err(|_| FAILED)?;
            let mut output = child.stdout.take().ok_or(FAILED)?;
            if offset > 0
                && tokio::io::copy(&mut (&mut output).take(offset), &mut tokio::io::sink())
                    .await
                    .map_err(|_| FAILED)?
                    != offset
            {
                return Err(CHANGED);
            }
            let result = collect_output(&mut output, Some(length), hash).await?;
            if length + offset == before.size {
                if output.read(&mut [0u8]).await.map_err(|_| FAILED)? != 0
                    || !child.wait().await.map_err(|_| FAILED)?.success()
                {
                    return Err(CHANGED);
                }
            } else {
                let _ = child.kill().await;
            }
            result
        };
        let after = self
            .browse(encoded, false)
            .await?
            .pop()
            .ok_or(UNAVAILABLE)?;
        if before.etag != after.etag || before.size != after.size {
            return Err(CHANGED);
        }
        Ok(result)
    }

    pub(crate) async fn read(&self, encoded: &str, offset: u64, length: u64) -> Result<Vec<u8>> {
        self.transfer(encoded, offset, length, false).await
    }

    pub(crate) async fn checksum(&self, encoded: &str) -> Option<String> {
        let source = self.browse(encoded, false).await.ok()?.pop()?;
        if source.directory {
            return None;
        }
        self.transfer(encoded, 0, source.size, true)
            .await
            .ok()
            .map(hex::encode)
    }

    #[cfg(target_os = "linux")]
    pub(crate) async fn put(
        &self,
        logical: &str,
        content: Vec<u8>,
        expected: Option<&str>,
    ) -> Result<Option<String>> {
        if !logical.split('/').all(segment) {
            return Err(INVALID);
        }
        let (share, remote) = self.remote(logical)?;
        if remote.is_empty() {
            return Err(INVALID);
        }
        // Stage new files under a unique sibling so a racing create is
        // rejected by the server's non-replacing rename.
        let destination = if let Some(version) = expected {
            let current = self.inspect(&share, &remote, logical).await?;
            if current.directory || current.etag.as_deref() != Some(version) {
                return Err(CHANGED);
            }
            remote.clone()
        } else {
            let name = format!(".galaris-{}", uuid::Uuid::new_v4());
            remote
                .rsplit_once('\\')
                .map_or_else(|| name.clone(), |(dir, _)| format!("{dir}\\{name}"))
        };
        // FD 0 carries the credentials. Use the otherwise discarded FD 2
        // for the sealed input so neither file needs a local pathname.
        let file = crate::core::storage::sealed_file(&content).map_err(|_| FAILED)?;
        let mut command =
            self.command(&share, &format!("put /proc/self/fd/2 \"{destination}\""))?;
        command.stderr(file);
        self.run(command).await?;
        if expected.is_none() {
            let rename = format!("rename \"{destination}\" \"{remote}\"");
            if let Err(error) = self.execute(&share, &rename).await {
                let _ = self
                    .execute(&share, &format!("del \"{destination}\""))
                    .await;
                return Err(error);
            }
        }
        let after = self.inspect(&share, &remote, logical).await?;
        if after.size != content.len() as u64 {
            return Err(CHANGED);
        }
        Ok(after.etag)
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) async fn put(&self, _: &str, _: Vec<u8>, _: Option<&str>) -> Result<Option<String>> {
        Err(FAILED)
    }

    pub(crate) async fn mutate(&self, source: &Entry, destination: Option<&str>) -> Result<()> {
        if source.path.is_empty() || !source.path.split('/').all(segment) {
            return Err(INVALID);
        }
        let (share, remote) = self.remote(&source.path)?;
        if remote.is_empty() {
            return Err(INVALID);
        }
        let current = self.inspect(&share, &remote, &source.path).await?;
        if current.etag != source.etag || current.directory != source.directory {
            return Err(CHANGED);
        }
        let operation = if let Some(name) = destination {
            if !segment(name) {
                return Err(INVALID);
            }
            let to = remote.rsplit_once('\\').map_or_else(
                || name.to_owned(),
                |(parent, _)| format!("{parent}\\{name}"),
            );
            format!("rename \"{remote}\" \"{to}\"")
        } else if source.directory {
            return self.remove_tree(&share, &remote, current).await;
        } else {
            format!("del \"{remote}\"")
        };
        let result = self.execute(&share, &operation).await?;
        if !result.trim().is_empty() {
            return Err(CHANGED);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatted_paths_and_browsable_siblings_survive_without_widening_removal() {
        let component = format!("{}/", "é".repeat(34));
        let nested = format!("{} résumé.txt", component.repeat(65));
        assert!(nested.len() > 4096);
        assert_eq!(path(&nested).unwrap(), nested);
        assert_eq!(path("%20notes").unwrap(), " notes");
        let login = |base| Client::new(base, "user".into(), "fixture".into(), true);
        assert_eq!(login("smb://[::1]:1445/share").unwrap().host, "::1");
        assert_eq!(
            login("smb://bücher.example/share").unwrap().host,
            "xn--bcher-kva.example"
        );
        assert!(login("smb://bad%2fother/share").is_none());
        assert!(login("smb://-option/share").is_none());
        let mut rows = String::new();
        for index in 0..10_001 {
            rows.push_str(&format!(
                "  item-{index:05}   A   1  Mon May  4 05:00:00 2026\n"
            ));
        }
        rows.push_str("  link   DL   0  Mon May  4 05:00:00 2026\n");
        rows.push_str("  bad;command   A   1  Mon May  4 05:00:00 2026\n");
        let visible = listing(&rows, "folder", false).unwrap();
        assert_eq!(visible.len(), 10_001);
        assert_eq!(visible.last().unwrap().path, "folder/item-10000");
        assert!(matches!(listing(&rows, "folder", true), Err(UNAVAILABLE)));
    }

    #[tokio::test]
    async fn output_and_byte_ranges_reach_the_requested_end_and_detect_short_reads() {
        let mut output = tokio::io::repeat(7).take(8 * 1024 * 1024 + 1);
        assert_eq!(
            collect_output(&mut output, None, false)
                .await
                .unwrap()
                .len(),
            8 * 1024 * 1024 + 1
        );
        let length = 64 * 1024 * 1024 + 1;
        let bytes = collect_output(&mut tokio::io::repeat(5), Some(length), false)
            .await
            .unwrap();
        assert_eq!(bytes.len() as u64, length);
        assert_eq!(bytes.last(), Some(&5));
        drop(bytes);
        let digest = collect_output(&mut tokio::io::repeat(0), Some(512 * 1024 * 1024 + 1), true)
            .await
            .unwrap();
        assert_eq!(
            hex::encode(digest),
            "7c40fe5ce847740d0f0d0cdde3949d6585804cdec3ae61a15b923165699c8137"
        );
        for hash in [true, false] {
            assert_eq!(
                collect_output(&mut tokio::io::empty(), Some(1), hash).await,
                Err(CHANGED)
            );
        }
    }

    #[test]
    fn nested_paths_stay_under_the_selected_share_and_cannot_change_commands() {
        let client = Client::new(
            "smb://storage.example.invalid:1445/Files/Area",
            "ORG\\synthetic".into(),
            "demo".into(),
            true,
        )
        .unwrap();
        let logical = path("Research/June%20Notes.txt").unwrap();
        assert_eq!(
            client.remote(&logical).unwrap(),
            ("Files".into(), "Area\\Research\\June Notes.txt".into())
        );
        for invalid in [
            "/outside",
            "../private",
            "x/%2e%2e/file",
            "path%0d%0a",
            "%5c%5cserver",
            "*.doc",
            "notes%3Bother",
            "%22",
            "x:y",
            "a//b",
            "a./b",
        ] {
            assert!(path(invalid).is_err(), "{invalid}");
        }
        assert!(
            Client::new(
                "smb://user@storage.example.invalid/test",
                "synthetic".into(),
                "demo".into(),
                false
            )
            .is_none()
        );
        assert!(
            Client::new(
                "smb://storage.example.invalid/test",
                "synthetic".into(),
                "demo\nother=bad".into(),
                false
            )
            .is_none()
        );
    }
    #[test]
    fn directories_and_reparse_points_do_not_authorize_byte_reads() {
        let data = "write_time: Mon May  4 05:00:00 2026 UTC\nchange_time: Mon May  4 05:00:00 2026 UTC\nattributes: A (20)\nstream: [::$DATA], 17 bytes\n";
        let info = metadata(data, "hello.txt").unwrap();
        assert_eq!(info.size, 17);
        assert_eq!(info.modified.as_deref(), Some("2026-05-04T05:00:00+00:00"));
        assert!(metadata(&data.replace("(20)", "(420)"), "link").is_err());
        assert!(metadata("NT_STATUS_OBJECT_NAME_NOT_FOUND", "missing").is_err());
        let listing=listing("  .    D    0  Mon May  4 05:00:00 2026\n  Test folder   D    0  Mon May  4 05:00:00 2026\n  File name.txt   A   17  Mon May  4 05:00:00 2026\n","Demo",false).unwrap();
        assert_eq!(listing.len(), 2);
        assert_eq!(listing[0].path, "Demo/File name.txt");
        assert!(listing[1].directory);
    }
}
