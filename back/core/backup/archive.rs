use super::*;
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use std::{
    collections::BTreeSet,
    fs::{FileTimes, OpenOptions, Permissions},
    io::{BufReader, BufWriter, Read, Write},
    os::unix::fs::{self as unix, OpenOptionsExt, PermissionsExt},
    path::Component,
    time::{Duration, UNIX_EPOCH},
};
use tar::{Archive, Builder, EntryType, Header};
const PAYLOADS: [&str; 4] = [
    "database.dump",
    "data.tar",
    "configuration.env",
    "secrets.json",
];
const MANIFEST: &str = "manifest.json";

fn digest(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(hex::encode(hash.finalize()))
}

fn key_hash(key: &str) -> String {
    hex::encode(Sha256::digest(key.as_bytes()))
}

fn output(path: &Path) -> Result<File> {
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
}

fn backup_id(name: &str) -> Result<Option<u32>> {
    match env::var(name) {
        Ok(value) => value
            .parse::<u32>()
            .ok()
            .filter(|v| *v != u32::MAX)
            .map(Some)
            .ok_or_else(|| failure(format!("Invalid {name}"))),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(_) => Err(failure(format!("Invalid {name}"))),
    }
}

impl Context {
    pub(super) fn save(&self, archive: &Path) -> Result<()> {
        check(
            !archive.try_exists()? && !archive.is_symlink(),
            "Backup destination already exists",
        )?;
        let directory = parent(archive);
        for ancestor in directory.ancestors() {
            if ancestor.try_exists()? {
                check(
                    !ancestor
                        .canonicalize()?
                        .starts_with(self.data.canonicalize()?),
                    "Backup archives must be stored outside /data",
                )?;
                break;
            }
        }
        fs::create_dir_all(directory)?;
        check(
            !directory
                .canonicalize()?
                .starts_with(self.data.canonicalize()?),
            "Backup archives must be stored outside /data",
        )?;
        workspace(directory, "save", |dir| {
            self.postgres.dump(&dir.join(PAYLOADS[0]))?;
            if !self.selection.full() {
                pack(&self.data, &dir.join(PAYLOADS[1]), &self.selection)?;
            }
            fs::copy(&self.configuration, dir.join(PAYLOADS[2]))?;
            serde_json::to_writer(output(&dir.join(PAYLOADS[3]))?, &self.secrets)?;
            let mut hashes = BTreeMap::new();
            let candidate = dir.join("archive.tar.gz");
            let mut tar = Builder::new(GzEncoder::new(
                BufWriter::new(output(&candidate)?),
                Compression::default(),
            ));
            for name in PAYLOADS {
                if self.selection.full() && name == "data.tar" {
                    let mut stream = Parts::new(&mut tar);
                    write_data(&self.data, &mut stream, &self.selection)?;
                    hashes.insert(name, hex::encode(stream.hash.finalize()));
                    continue;
                }
                tar.append_path_with_name(dir.join(name), name)?;
                hashes.insert(name, digest(&dir.join(name))?);
            }
            let mut manifest = json!({
                "format":"galaris-backup","version":1,"excluded":self.selection.manifest(),
                "image":env::var("GALARIS_BACKUP_REVISION").unwrap_or_else(|_|"unknown".into()),
                "postgres_version":self.postgres.version()?,
                "encryption_key_sha256":key_hash(&self.secrets[KEYS[0]]),
                "sha256":hashes
            });
            if self.selection.full() {
                manifest["version"] = json!(2);
                manifest["excluded"] = json!([]);
            }
            serde_json::to_writer_pretty(output(&dir.join(MANIFEST))?, &manifest)?;
            tar.append_path_with_name(dir.join(MANIFEST), MANIFEST)?;
            let mut writer = tar.into_inner()?.finish()?;
            writer.flush()?;
            unix::chown(
                &candidate,
                backup_id("GALARIS_BACKUP_UID")?,
                backup_id("GALARIS_BACKUP_GID")?,
            )?;
            writer.get_ref().sync_all()?;
            fs::hard_link(candidate, archive)?;
            File::open(directory)?.sync_all()
        })
    }

    pub(super) fn verify(&self, archive: &Path, dir: &Path) -> Result<Verified> {
        let (digest, (members, bytes)) =
            stream_data(archive, Some(dir), &self.selection, |input| {
                inspect(input, &self.selection)
            })?;
        let manifest: Value = serde_json::from_reader(File::open(dir.join(MANIFEST))?)?;
        check(
            manifest["encryption_key_sha256"] == key_hash(&self.verify_key),
            "Encryption key differs: recover ENCRYPTION_MASTER_KEY from secrets.json before restoration",
        )?;
        // Server and image versions describe the source. The staged import
        // determines compatibility before any live data is replaced.
        self.postgres.inspect(&dir.join(PAYLOADS[0]))?;
        check_capacity(&self.data, bytes)?;
        Ok(Verified { digest, members })
    }
}

// A tar member needs its length up front. Split the inner tar into ordered
// parts so a full save never stages the uncompressed file store on disk.
const PART_SIZE: usize = 8 * 1024 * 1024;

struct Parts<'a, W: Write> {
    outer: &'a mut Builder<W>,
    hash: Sha256,
    buffer: Vec<u8>,
    index: u64,
}

impl<'a, W: Write> Parts<'a, W> {
    fn new(outer: &'a mut Builder<W>) -> Self {
        Self {
            outer,
            hash: Sha256::new(),
            buffer: Vec::with_capacity(PART_SIZE),
            index: 0,
        }
    }
}

impl<W: Write> Write for Parts<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        let n = bytes.len().min(PART_SIZE - self.buffer.len());
        self.buffer.extend_from_slice(&bytes[..n]);
        if self.buffer.len() == PART_SIZE {
            self.flush()?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> Result<()> {
        if !self.buffer.is_empty() {
            let mut header = Header::new_gnu();
            header.set_mode(0o600);
            header.set_size(self.buffer.len() as u64);
            self.outer.append_data(
                &mut header,
                format!("data.tar.{:012}", self.index),
                self.buffer.as_slice(),
            )?;
            self.hash.update(&self.buffer);
            self.index += 1;
            self.buffer.clear();
        }
        Ok(())
    }
}

// Minimum for regular files only. PostgreSQL, metadata, recovery archives and
// concurrent storage use can still exhaust space after this check.
fn check_capacity(root: &Path, bytes: u64) -> Result<()> {
    use std::os::fd::AsRawFd;
    let file = File::open(root)?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: fstatvfs initializes the output on success for this live fd.
    if unsafe { libc::fstatvfs(file.as_raw_fd(), stats.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let stats = unsafe { stats.assume_init() };
    let available = stats.f_bavail.saturating_mul(stats.f_frsize);
    if available < bytes {
        return Err(failure(format!(
            "Insufficient restore space: {available} bytes free, at least {bytes} required for data files"
        )));
    }
    Ok(())
}

pub(super) struct Verified {
    digest: String,
    members: BTreeMap<PathBuf, EntryType>,
}

impl Verified {
    pub(super) fn extract(
        self,
        archive: &Path,
        destination: &Path,
        selection: &Selection,
    ) -> Result<()> {
        let (digest, ()) = stream_data(archive, None, selection, |input| {
            extract_checked(input, destination, selection, &self.members)
        })?;
        check(
            digest == self.digest,
            "Archive data changed after verification",
        )
    }
}

// Backpressure limits buffering. Never materialize the uncompressed data tar.
// The second pass writes only to the private staging tree, then checks the
// digest of the bytes actually extracted before any installed path is moved.
fn stream_data<T: Send>(
    archive: &Path,
    dir: Option<&Path>,
    selection: &Selection,
    read: impl FnOnce(io::PipeReader) -> Result<T> + Send,
) -> Result<(String, T)> {
    let (reader, writer) = io::pipe()?;
    std::thread::scope(|scope| {
        let consumer = scope.spawn(move || read(reader));
        let result = unpack(archive, dir, selection, writer);
        let parsed = consumer
            .join()
            .map_err(|_| failure("Data archive reader failed"))?;
        if result
            .as_ref()
            .is_err_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
        {
            parsed?;
            return Err(failure("Archive reader closed early"));
        }
        Ok((result?, parsed?))
    })
}

fn unpack(
    archive: &Path,
    dir: Option<&Path>,
    selection: &Selection,
    mut pipe: io::PipeWriter,
) -> Result<String> {
    check(
        fs::symlink_metadata(archive)?.is_file(),
        "Expected a regular backup archive",
    )?;
    let mut tar = Archive::new(GzDecoder::new(BufReader::new(File::open(archive)?)));
    let mut missing = BTreeSet::from(PAYLOADS);
    missing.insert(MANIFEST);
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 128 * 1024];
    let mut index = 0u64;
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let name = path.to_str().unwrap_or_default();
        if name.starts_with("data.tar.") {
            check(
                selection.full(),
                "Full archive requires INCLUDE_FILES=1 to replace /data/files",
            )?;
            check(
                name == format!("data.tar.{index:012}")
                    && entry.header().entry_type().is_file()
                    && (1..=PART_SIZE as u64).contains(&entry.size()),
                "Invalid data archive part",
            )?;
            if index == 0 {
                missing.remove("data.tar");
            }
            index += 1;
        } else {
            check(
                name != "data.tar" || !selection.full(),
                "Archive excludes /data/files, omit INCLUDE_FILES=1",
            )?;
            check(
                entry.header().entry_type().is_file() && missing.remove(name),
                "Invalid archive members",
            )?;
        }
        if name == "data.tar" || name.starts_with("data.tar.") {
            let mut size = 0u64;
            loop {
                let n = entry.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                pipe.write_all(&buffer[..n])?;
                hash.update(&buffer[..n]);
                size += n as u64;
            }
            check(size == entry.size(), "Incomplete data archive part")?;
            continue;
        }
        if name == MANIFEST {
            check(entry.size() <= 1024 * 1024, "Oversized backup manifest")?;
        }
        let size = if let Some(dir) = dir {
            io::copy(&mut entry, &mut output(&dir.join(name))?)?
        } else {
            io::copy(&mut entry, &mut io::sink())?
        };
        check(size == entry.size(), "Incomplete archive member")?;
    }
    check(missing.is_empty(), "Missing archive members")?;
    // tar stops at the first zero header. Consume the gzip trailer to validate
    // its CRC and reject non-padding data after the named members.
    check_padding(tar.into_inner())?;
    drop(pipe);
    let data_hash = hex::encode(hash.finalize());
    let Some(dir) = dir else {
        return Ok(data_hash);
    };
    let manifest: Value = serde_json::from_reader(File::open(dir.join(MANIFEST))?)?;
    check(
        manifest["format"] == "galaris-backup"
            && if selection.full() {
                manifest["version"] == 2 && manifest["excluded"] == json!([])
            } else {
                manifest["version"] == 1 && manifest["excluded"] == json!(selection.manifest())
            },
        "Unsupported backup manifest",
    )?;
    check(
        manifest["sha256"]
            .as_object()
            .is_some_and(|o| o.len() == PAYLOADS.len()),
        "Incomplete backup checksums",
    )?;
    for name in PAYLOADS {
        check(
            manifest["sha256"][name]
                == if name == "data.tar" {
                    data_hash.clone()
                } else {
                    digest(&dir.join(name))?
                },
            &format!("Checksum mismatch: {name}"),
        )?;
    }
    Ok(data_hash)
}

pub(super) fn pack(data: &Path, path: &Path, selection: &Selection) -> Result<()> {
    write_data(data, BufWriter::new(output(path)?), selection)
}

fn write_data(data: &Path, writer: impl Write, selection: &Selection) -> Result<()> {
    let mut tar = Builder::new(writer);
    tar.follow_symlinks(false);
    // Both archive versions restore regular files, never GNU sparse entries.
    tar.sparse(false);
    let mut seen = BTreeMap::new();
    let mut todo = vec![PathBuf::new()];
    while let Some(relative) = todo.pop() {
        let full = data.join(&relative);
        let meta = fs::symlink_metadata(&full)?;
        if relative.starts_with("runs") {
            // The archive travels with the database. A link could either omit
            // referenced bytes or publish private content in a public store.
            check(
                (meta.is_dir() && meta.mode() & 0o7777 == 0o700)
                    || (relative != Path::new("runs")
                        && meta.is_file()
                        && meta.nlink() == 1
                        && meta.mode() & 0o7777 == 0o600),
                "Unsafe private run storage",
            )?;
        }
        if meta.is_dir() {
            if !relative.as_os_str().is_empty() {
                tar.append_dir(&relative, &full)?;
            }
            let mut children = fs::read_dir(full)?
                .map(|e| e.map(|e| relative.join(e.file_name())))
                .collect::<Result<Vec<_>>>()?;
            children.sort_unstable();
            todo.extend(
                children
                    .into_iter()
                    .rev()
                    .filter(|name| !selection.excludes(name)),
            );
        } else if meta.is_file() || meta.is_symlink() {
            if meta.is_file() && meta.nlink() > 1 {
                let key = (meta.dev(), meta.ino());
                if let Some(first) = seen.get(&key) {
                    let mut header = Header::new_gnu();
                    header.set_metadata(&meta);
                    header.set_entry_type(EntryType::Link);
                    header.set_size(0);
                    tar.append_link(&mut header, &relative, first)?;
                    continue;
                }
                seen.insert(key, relative.clone());
            }
            tar.append_path_with_name(&full, &relative)?;
        } else {
            use std::os::unix::fs::FileTypeExt;
            check(
                meta.file_type().is_socket(),
                "Unsupported special file in data tree",
            )?;
        }
    }
    tar.into_inner()?.flush()
}

fn relative(path: &Path, selection: &Selection) -> Result<PathBuf> {
    check(
        path.components()
            .all(|part| matches!(part, Component::CurDir | Component::Normal(_))),
        "Unsafe data archive member",
    )?;
    let name = path
        .components()
        .filter_map(|part| {
            if let Component::Normal(name) = part {
                Some(name)
            } else {
                None
            }
        })
        .collect::<PathBuf>();
    check(
        !name.as_os_str().is_empty() && !selection.excludes(&name),
        "Unsafe data archive member",
    )?;
    Ok(name)
}

// Validate the complete graph first, regardless of entry order. In particular
// absolute symlinks are legitimate leaves, never writable parent directories.
fn inspect(input: impl Read, selection: &Selection) -> Result<(BTreeMap<PathBuf, EntryType>, u64)> {
    let mut bytes = 0u64;
    let mut tar = Archive::new(BufReader::new(input));
    let mut members = BTreeMap::new();
    let mut links = Vec::new();
    for entry in tar.entries()? {
        let mut entry = entry?;
        let name = relative(&entry.path()?, selection)?;
        let kind = entry.header().entry_type();
        Attributes::read(entry.header())?;
        if name.starts_with("runs") {
            let mode = entry.header().mode()? & 0o7777;
            check(
                (kind.is_dir() && mode == 0o700)
                    || (name != Path::new("runs") && kind.is_file() && mode == 0o600),
                "Unsafe private run archive member",
            )?;
        }
        check(
            (kind.is_dir() || kind.is_file() || kind.is_symlink() || kind.is_hard_link())
                && members.insert(name, kind).is_none(),
            "Unsafe or duplicate data archive member",
        )?;
        if kind.is_symlink() || kind.is_hard_link() {
            let target = entry
                .link_name()?
                .ok_or_else(|| failure("Missing archive link target"))?;
            if kind.is_hard_link() {
                links.push(relative(&target, selection)?);
            }
        }
        if kind.is_file() {
            bytes = bytes
                .checked_add(entry.size())
                .ok_or_else(|| failure("Archive size overflow"))?;
        }
        let size = io::copy(&mut entry, &mut io::sink())?;
        check(size == entry.size(), "Incomplete data archive")?;
    }
    check_padding(tar.into_inner())?;
    for path in members.keys() {
        for parent in path.ancestors().skip(1) {
            check(
                members
                    .get(parent)
                    .map_or(!parent.starts_with("runs"), |m| m.is_dir()),
                "Data archive traverses a non-directory",
            )?;
        }
    }
    for target in links {
        check(
            !target.starts_with("runs") && members.get(&target).is_some_and(|m| m.is_file()),
            "Unsafe data archive hardlink",
        )?;
    }
    if selection.full() {
        check(
            members
                .get(Path::new("files"))
                .is_some_and(|kind| kind.is_dir()),
            "Full archive lacks files directory",
        )?;
    }
    Ok((members, bytes))
}

#[cfg(test)]
pub(super) fn extract(source: &Path, destination: &Path, selection: &Selection) -> Result<()> {
    let (members, _) = inspect(File::open(source)?, selection)?;
    extract_checked(File::open(source)?, destination, selection, &members)
}

fn extract_checked(
    input: impl Read,
    destination: &Path,
    selection: &Selection,
    members: &BTreeMap<PathBuf, EntryType>,
) -> Result<()> {
    let mut tar = Archive::new(BufReader::new(input));
    let mut dirs = Vec::new();
    let mut hardlinks = Vec::new();
    fs::DirBuilder::new().mode(0o700).create(destination)?;
    for item in tar.entries()? {
        let mut entry = item?;
        let name = relative(&entry.path()?, selection)?;
        let kind = entry.header().entry_type();
        check(
            members.get(&name) == Some(&kind),
            "Archive changed during restoration",
        )?;
        let path = destination.join(name);
        fs::create_dir_all(parent(&path))?;
        let attrs = Attributes::read(entry.header())?;
        if kind.is_dir() {
            fs::create_dir_all(&path)?;
            dirs.push((path, attrs));
        } else if kind.is_file() {
            let mut file = output(&path)?;
            let n = io::copy(&mut entry, &mut file)?;
            check(n == entry.size(), "Incomplete file in data archive")?;
            attrs.apply(&file, &path)?;
        } else {
            let target = entry
                .link_name()?
                .ok_or_else(|| failure("Missing archive link target"))?;
            if kind.is_symlink() {
                unix::symlink(&target, &path)?;
                unix::lchown(&path, Some(attrs.uid), Some(attrs.gid))?;
            } else {
                let target = relative(&target, selection)?;
                check(
                    !target.starts_with("runs")
                        && members.get(&target).is_some_and(|kind| kind.is_file()),
                    "Unsafe hardlink",
                )?;
                hardlinks.push((path, destination.join(target)));
            }
        }
    }
    check_padding(tar.into_inner())?;
    for (path, target) in hardlinks {
        fs::hard_link(target, path)?;
    }
    dirs.sort_by(|a, b| b.0.cmp(&a.0));
    for (path, attrs) in dirs {
        attrs.apply(&File::open(&path)?, &path)?;
    }
    Ok(())
}

struct Attributes {
    uid: u32,
    gid: u32,
    mode: u32,
    mtime: u64,
}
impl Attributes {
    fn read(header: &Header) -> Result<Self> {
        let id = |n: u64| {
            u32::try_from(n)
                .ok()
                .filter(|v| *v != u32::MAX)
                .ok_or_else(|| failure("Invalid archive owner"))
        };
        Ok(Self {
            uid: id(header.uid()?)?,
            gid: id(header.gid()?)?,
            mode: header.mode()? & 0o1777,
            mtime: header.mtime()?,
        })
    }
    fn apply(self, file: &File, path: &Path) -> Result<()> {
        unix::chown(path, Some(self.uid), Some(self.gid))?;
        file.set_permissions(Permissions::from_mode(self.mode))?;
        let time = UNIX_EPOCH
            .checked_add(Duration::from_secs(self.mtime))
            .ok_or_else(|| failure("Invalid archive timestamp"))?;
        file.set_times(FileTimes::new().set_modified(time))
    }
}

fn check_padding(mut reader: impl Read) -> Result<()> {
    let mut buffer = [0; 8192];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        check(
            buffer[..n].iter().all(|b| *b == 0),
            "Unexpected archive trailer",
        )?;
    }
    // tar consumed the first 512-byte terminator.
    check(
        total >= 512 && total.is_multiple_of(512),
        "Missing archive terminator",
    )
}
