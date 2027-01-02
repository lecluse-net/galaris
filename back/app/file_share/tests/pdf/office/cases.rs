#[tokio::test]
async fn office_export_converts_an_rtf_document_with_a_private_profile() {
    // The quick local test image omits LibreOffice. The regular backend test
    // image, like the distributed backend, includes the actual converters.
    if !Path::new(PROGRAM).is_file() {
        return;
    }
    let bytes = convert(br"{\rtf1\ansi Synthetic sample.}", "rtf")
        .await
        .unwrap();
    assert_eq!(crate::app::file_share::pdf_reader::page_count(&bytes).await.unwrap(), 1);
}
