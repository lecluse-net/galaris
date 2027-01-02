//! Extract text through the server-selected PDF reader.
crate::execution_ports::execution_port! {
    types {
        type Error;
    }
    constants {}
    sync {}
    async {
        async fn extract_text(
            bytes: Vec<u8>, cancel: &tokio_util::sync::CancellationToken,
        ) -> Result<Vec<String>, Error>;
    }
}
