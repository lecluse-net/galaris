use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Cursor, Read},
};

use zip::{
    CompressionMethod, ZipReadOptions, ZipWriter, unstable::read::ZipIterable,
    write::SimpleFileOptions,
};

use super::storage::{Error, Package, check_relative};
use crate::core::buffers::Reservation;

pub(super) type Files = BTreeMap<String, Vec<u8>>;

pub(super) struct Upload {
    pub files: Files,
    pub memory: Reservation,
}

impl std::ops::Deref for Upload {
    type Target = Files;

    fn deref(&self) -> &Files {
        &self.files
    }
}

fn invalid_zip<T>(_: T) -> Error {
    Error::Invalid("Le fichier ZIP est invalide")
}

#[cfg(test)]
pub(super) fn read_upload(filename: &str, data: Vec<u8>) -> Result<Upload, Error> {
    let mut memory = Reservation::default();
    assert!(memory.grow(data.len()));
    unpack(filename, data, memory)
}

pub(super) fn unpack(filename: &str, data: Vec<u8>, mut memory: Reservation) -> Result<Upload, Error> {
    const MEMORY: Error = Error::Invalid("Skill files cannot fit in memory");
    let filename = filename.to_ascii_lowercase();
    if filename.ends_with(".md") || filename.ends_with(".markdown") {
        return Ok(Upload { files: Files::from([("SKILL.md".to_string(), data)]), memory });
    }
    if !filename.ends_with(".zip") {
        return Err(Error::Invalid(
            "Seuls les fichiers ZIP et Markdown sont acceptés",
        ));
    }
    // ZipArchive indexes by name and loses earlier duplicates. Inspect
    // every central-directory record, coalescing only byte-identical copies.
    let mut archive = ZipIterable::try_new(Cursor::new(data.as_slice()), Default::default())
        .map_err(invalid_zip)?;
    let mut entries = archive
        .files_with_cloned_reader(ZipReadOptions::new())
        .map_err(invalid_zip)?;
    let mut files = Files::new();
    let mut dirs = BTreeSet::<String>::new();
    while let Some(file) = entries.next() {
        let file = file.map_err(invalid_zip)?;
        let name = file.name().map_err(invalid_zip)?;
        if name.starts_with('/') || name.contains(['\\', '\0']) {
            return Err(Error::Invalid("Invalid path in skill archive"));
        }
        let path = name
            .split('/')
            .filter(|part| !matches!(*part, "" | "."))
            .collect::<Vec<_>>()
            .join("/");
        let kind = file.unix_mode().unwrap_or_default() & libc::S_IFMT;
        if file.encrypted()
            || file.is_symlink()
            || !matches!(kind, 0 | libc::S_IFDIR | libc::S_IFREG)
        {
            return Err(Error::Invalid("Encrypted or special file in skill archive"));
        }
        if file.is_dir() || kind == libc::S_IFDIR {
            if path.is_empty() {
                continue;
            }
            check_relative(&path)?;
            if !dirs.contains(&path) {
                if !memory.grow(path.capacity() + size_of::<String>()) {
                    return Err(MEMORY);
                }
                dirs.insert(path);
            }
            continue;
        }
        check_relative(&path)?;
        if path.split('/').any(|part| part == "__MACOSX")
            || path.rsplit('/').next() == Some(".DS_Store")
        {
            continue;
        }
        let size = usize::try_from(file.size()).map_err(|_| MEMORY)?;
        if let Some(previous) = files.get(&path) {
            // Compare duplicates in place. A second full copy could be as
            // large as all the memory used by this archive so far.
            let mut reader = file.take((size as u64).saturating_add(1));
            let mut chunk = [0; 8192];
            for expected in previous.chunks(chunk.len()) {
                reader.read_exact(&mut chunk[..expected.len()]).map_err(invalid_zip)?;
                if *expected != chunk[..expected.len()] {
                    return Err(Error::Invalid("Conflicting copies of a file in skill archive"));
                }
            }
            if size != previous.len() || reader.read(&mut chunk).map_err(invalid_zip)? != 0 {
                return Err(Error::Invalid("Conflicting copies of a file in skill archive"));
            }
            continue;
        }
        let capacity = size.checked_add(1).ok_or(MEMORY)?;
        if !memory.grow(capacity) {
            return Err(MEMORY);
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(capacity).map_err(|_| MEMORY)?;
        file.take(capacity as u64)
            .read_to_end(&mut bytes)
            .map_err(invalid_zip)?;
        if bytes.len() != size {
            return Err(Error::Invalid("Inconsistent ZIP entry size"));
        }
        if !memory.grow(path.capacity() + size_of::<(String, Vec<u8>)>()) {
            return Err(MEMORY);
        }
        files.insert(path, bytes);
    }
    for name in files.keys() {
        if dirs.contains(name)
            || name
                .match_indices('/')
                .any(|(index, _)| files.contains_key(&name[..index]))
        {
            return Err(Error::Invalid(
                "L’archive contient des chemins contradictoires",
            ));
        }
    }
    memory.release(data.len());
    if files.contains_key("SKILL.md") {
        return Ok(Upload { files, memory });
    }
    let wrapper = files
        .first_key_value()
        .and_then(|(first, _)| first.split_once('/'))
        .map(|(root, _)| root)
        .ok_or(Error::Invalid(
            "Le ZIP doit contenir exactement une compétence avec un SKILL.md à sa racine",
        ))?;
    let prefix = format!("{wrapper}/");
    if !files.contains_key(&format!("{prefix}SKILL.md"))
        || !files.keys().all(|path| path.starts_with(&prefix))
    {
        return Err(Error::Invalid(
            "Le ZIP doit contenir exactement une compétence avec un SKILL.md à sa racine",
        ));
    }
    let files = files
        .into_iter()
        .map(|(path, bytes)| (path[prefix.len()..].to_string(), bytes))
        .collect();
    Ok(Upload { files, memory })
}

pub(super) fn make_download(code: &str, package: &Package) -> Result<Vec<u8>, Error> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new())).set_auto_large_file();
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for entry in package.list()? {
        let mut source = package.open_file(&entry.path)?;
        writer
            .start_file(format!("{code}/{}", entry.path), options)
            .map_err(invalid_zip)?;
        std::io::copy(&mut source, &mut writer)?;
    }
    Ok(writer.finish().map_err(invalid_zip)?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn archive_loads_exactly_one_directory_and_preserves_binary_bytes() {
        let canonical = b"---\nname: sample\ndescription: Used in a test.\n---";
        let data = zip(&[
            ("sample/SKILL.md", canonical),
            ("sample/assets/example.bin", &[0, 0xff, 1]),
            ("__MACOSX/metadata", b"ignored"),
        ]);
        let files = read_upload("sample.ZIP", data).unwrap();
        assert_eq!(files["SKILL.md"], canonical);
        assert_eq!(files["assets/example.bin"], [0, 0xff, 1]);
        assert_eq!(files.len(), 2);
        assert!(
            read_upload(
                "sample.zip",
                zip(&[("a/SKILL.md", canonical), ("b/SKILL.md", canonical)])
            )
            .is_err()
        );
    }

    #[test]
    fn identical_copies_and_large_compressible_files_survive_import() {
        let zip_with_duplicates = |second: &'static [u8]| {
            let mut bytes = zip(&[
                ("SKILL.md", b"text"),
                ("copy-A.dat", b"one"),
                ("copy-B.dat", second),
            ]);
            // The test writer itself requires unique names. Use identical
            // length names in the local and central records for this fixture.
            for index in 0..bytes.len() - b"copy-B.dat".len() {
                if bytes[index..].starts_with(b"copy-B.dat") {
                    bytes[index + 5] = b'A';
                }
            }
            bytes
        };
        let one = read_upload("skill.zip", zip_with_duplicates(b"one")).unwrap();
        assert_eq!(one["copy-A.dat"], b"one");
        assert!(read_upload("skill.zip", zip_with_duplicates(b"two")).is_err());
        let data = vec![b'x'; 2_097_153];
        let packed = zip(&[
            ("./SKILL.md", b"content"),
            ("extra//sample.txt", &data),
            ("./extra/sample.txt", &data),
        ]);
        assert!(packed.len() * 250 < data.len());
        let files = read_upload("sample.zip", packed).unwrap();
        assert_eq!(files["extra/sample.txt"], data);
        assert_eq!(files.len(), 2);
    }

    #[test]
    fn archive_rejects_escaping_and_conflicting_paths() {
        for path in ["/extra", "dir/../extra", "nested/../extra", "dir\\filename"] {
            assert!(
                read_upload("sample.zip", zip(&[("SKILL.md", b"text"), (path, b"text")])).is_err()
            );
        }
        assert!(
            read_upload(
                "sample.zip",
                zip(&[("SKILL.md", b"text"), ("x", b"text"), ("x/y", b"text")])
            )
            .is_err()
        );
    }
}
