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
