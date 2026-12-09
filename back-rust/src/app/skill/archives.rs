use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Cursor, Read, Write},
};

use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use super::storage::{Error, MAX_EXPANDED, MAX_FILE_COUNT, MAX_UPLOAD, Package, check_relative};

const MAX_COMPRESSION_RATIO: u64 = 250;
pub(super) type Files = BTreeMap<String, Vec<u8>>;

fn invalid_zip<T>(_: T) -> Error {
    Error::Invalid("Le fichier ZIP est invalide")
}

pub(super) fn read_upload(filename: &str, data: Vec<u8>) -> Result<Files, Error> {
    if data.len() as u64 > MAX_UPLOAD {
        return Err(Error::Invalid(
            "Le fichier téléversé dépasse la taille maximale de 50 Mio",
        ));
    }
    let filename = filename.to_ascii_lowercase();
    if filename.ends_with(".md") || filename.ends_with(".markdown") {
        return Ok(Files::from([("SKILL.md".to_string(), data)]));
    }
    if !filename.ends_with(".zip") {
        return Err(Error::Invalid(
            "Seuls les fichiers ZIP et Markdown sont acceptés",
        ));
    }
    let mut archive = ZipArchive::new(Cursor::new(data)).map_err(invalid_zip)?;
    if archive.len() > MAX_FILE_COUNT * 2 || archive.has_duplicate_names() {
        return Err(Error::Invalid(
            "L’archive contient trop d’entrées ou des noms répétés",
        ));
    }
    let mut total = 0_u64;
    let mut file_count = 0;
    let mut files = Files::new();
    let mut dirs = BTreeSet::<String>::new();
    for index in 0..archive.len() {
        let file = archive.by_index(index).map_err(invalid_zip)?;
        let name = file.name().map_err(invalid_zip)?;
        let path = name.strip_suffix('/').unwrap_or(&name);
        check_relative(path)?;
        let expected_type = if file.is_dir() {
            libc::S_IFDIR
        } else {
            libc::S_IFREG
        };
        if file.encrypted()
            || file.is_symlink()
            || file.unix_mode().is_some_and(|mode| {
                let mode = mode & libc::S_IFMT;
                mode != 0 && mode != expected_type
            })
        {
            return Err(Error::Invalid(
                "L’archive contient une entrée non ordinaire ou chiffrée",
            ));
        }
        let path = path.to_owned();
        if file.is_dir() {
            dirs.insert(path);
            continue;
        }
        file_count += 1;
        let size = file.size();
        total = total.saturating_add(size);
        if file_count > MAX_FILE_COUNT || total > MAX_EXPANDED {
            return Err(Error::Invalid(
                "La taille décompressée ou le nombre de fichiers est excessif",
            ));
        }
        if size > file.compressed_size().saturating_mul(MAX_COMPRESSION_RATIO)
            || !matches!(
                file.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
        {
            return Err(Error::Invalid(
                "Compression de fichier ZIP non prise en charge",
            ));
        }
        if path.split('/').any(|part| part == "__MACOSX")
            || path.rsplit('/').next() == Some(".DS_Store")
        {
            continue;
        }
        let mut bytes = Vec::new();
        file.take(size + 1)
            .read_to_end(&mut bytes)
            .map_err(invalid_zip)?;
        if bytes.len() as u64 != size {
            return Err(Error::Invalid(
                "Taille décompressée du fichier ZIP incohérente",
            ));
        }
        if files.insert(path, bytes).is_some() {
            return Err(Error::Invalid("L’archive contient des chemins répétés"));
        }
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
    if files.contains_key("SKILL.md") {
        return Ok(files);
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
    Ok(files
        .into_iter()
        .map(|(path, bytes)| (path[prefix.len()..].to_string(), bytes))
        .collect())
}

pub(super) fn make_download(code: &str, package: &Package) -> Result<Vec<u8>, Error> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut remaining = MAX_EXPANDED;
    for entry in package.list()? {
        let bytes = package.read_limit(&entry.path, remaining)?;
        remaining -= bytes.len() as u64;
        writer
            .start_file(format!("{code}/{}", entry.path), options)
            .map_err(invalid_zip)?;
        writer.write_all(&bytes)?;
    }
    Ok(writer.finish().map_err(invalid_zip)?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn archive_rejects_noncanonical_and_conflicting_paths() {
        for path in ["./extra", "dir//extra", "nested/../extra", "dir\\filename"] {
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
