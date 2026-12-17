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
            pack(&self.data, &dir.join(PAYLOADS[1]))?;
            fs::copy(&self.configuration, dir.join(PAYLOADS[2]))?;
            serde_json::to_writer(output(&dir.join(PAYLOADS[3]))?, &self.secrets)?;
            let mut hashes = BTreeMap::new();
            for name in PAYLOADS {
                hashes.insert(name, digest(&dir.join(name))?);
            }
            let manifest = json!({
                "format":"galaris-backup","version":1,"excluded":["/data/files"],
                "image":env::var("GALARIS_BACKUP_IMAGE").unwrap_or_else(|_|"unknown".into()),
                "postgres_version":self.postgres.version()?,
                "encryption_key_sha256":key_hash(&self.secrets[KEYS[0]]),
                "sha256":hashes
            });
            serde_json::to_writer_pretty(output(&dir.join(MANIFEST))?, &manifest)?;
            let candidate = dir.join("archive.tar.gz");
            let mut tar = Builder::new(GzEncoder::new(
                BufWriter::new(output(&candidate)?),
                Compression::default(),
            ));
            for name in PAYLOADS.into_iter().chain([MANIFEST]) {
                tar.append_path_with_name(dir.join(name), name)?;
            }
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

    pub(super) fn verify(&self, archive: &Path, dir: &Path) -> Result<()> {
        let manifest = unpack(archive, dir)?;
        check(
            manifest["encryption_key_sha256"] == key_hash(&self.verify_key),
            "Encryption key differs: recover ENCRYPTION_MASTER_KEY from secrets.json before restoration",
        )?;
        let version = |s: &str| {
            s.parse::<u32>()
                .map(|n| n / 10000)
                .map_err(|_| failure("Invalid PostgreSQL version"))
        };
        check(
            version(manifest["postgres_version"].as_str().unwrap_or_default())?
                == version(&self.postgres.version()?)?,
            "Restoration requires the same PostgreSQL major version",
        )?;
        self.postgres.inspect(&dir.join(PAYLOADS[0]))?;
        extract(&dir.join(PAYLOADS[1]), &dir.join("data"))
    }
}

fn unpack(archive: &Path, dir: &Path) -> Result<Value> {
    check(
        fs::symlink_metadata(archive)?.is_file(),
        "Expected a regular backup archive",
    )?;
    let mut tar = Archive::new(GzDecoder::new(BufReader::new(File::open(archive)?)));
    let mut missing = BTreeSet::from(PAYLOADS);
    missing.insert(MANIFEST);
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let name = path.to_str().unwrap_or_default();
        check(
            entry.header().entry_type().is_file() && missing.remove(name),
            "Invalid archive members",
        )?;
        if name == MANIFEST {
            check(entry.size() <= 1024 * 1024, "Oversized backup manifest")?;
        }
        let size = io::copy(&mut entry, &mut output(&dir.join(name))?)?;
        check(size == entry.size(), "Incomplete archive member")?;
    }
    check(missing.is_empty(), "Missing archive members")?;
    // tar stops at the first zero header. Consume the gzip trailer to validate
    // its CRC and reject non-padding data after the five named members.
    check_padding(tar.into_inner())?;
    let manifest: Value = serde_json::from_reader(File::open(dir.join(MANIFEST))?)?;
    check(
        manifest["format"] == "galaris-backup"
            && manifest["version"] == 1
            && manifest["excluded"] == json!(["/data/files"]),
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
            manifest["sha256"][name] == digest(&dir.join(name))?,
            &format!("Checksum mismatch: {name}"),
        )?;
    }
    Ok(manifest)
}

pub(super) fn pack(data: &Path, path: &Path) -> Result<()> {
    let mut tar = Builder::new(BufWriter::new(output(path)?));
    tar.follow_symlinks(false);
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
                    .filter(|name| name != Path::new("files")),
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

fn relative(path: &Path) -> Result<PathBuf> {
    check(
        !path.starts_with("files")
            && path
                .components()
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
        !name.as_os_str().is_empty() && !name.starts_with("files"),
        "Unsafe data archive member",
    )?;
    Ok(name)
}

// Validate the complete graph first, regardless of entry order. In particular
// absolute symlinks are legitimate leaves, never writable parent directories.
fn inspect(source: &Path) -> Result<BTreeMap<PathBuf, EntryType>> {
    let input = File::open(source)?;
    let mut tar = Archive::new(BufReader::new(input));
    let mut members = BTreeMap::new();
    let mut links = Vec::new();
    for entry in tar.entries()? {
        let mut entry = entry?;
        let name = relative(&entry.path()?)?;
        let kind = entry.header().entry_type();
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
                links.push(relative(&target)?);
            }
        }
        let size = io::copy(&mut entry, &mut io::sink())?;
        check(size == entry.size(), "Incomplete data archive")?;
    }
    check_padding(tar.into_inner())?;
    for path in members.keys() {
        for parent in path.ancestors().skip(1) {
            check(
                members.get(parent).map_or(!parent.starts_with("runs"), |m| m.is_dir()),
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
    Ok(members)
}

pub(super) fn extract(source: &Path, destination: &Path) -> Result<()> {
    let members = inspect(source)?;
    let mut tar = Archive::new(BufReader::new(File::open(source)?));
    let mut dirs = Vec::new();
    let mut hardlinks = Vec::new();
    fs::DirBuilder::new().mode(0o700).create(destination)?;
    for item in tar.entries()? {
        let mut entry = item?;
        let name = relative(&entry.path()?)?;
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
                hardlinks.push((path, destination.join(relative(&target)?)));
            }
        }
    }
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
