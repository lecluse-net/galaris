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
