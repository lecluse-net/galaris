//! A bounded image is an authorized journal reference, not a stored prompt part.

use std::{future::Future, pin::Pin};

use galaris_database::{Error, Postgres, Transaction};

type Tx<'a> = Transaction<'a, Postgres>;

pub const IMAGE_BYTES_LIMIT: usize = 8 * 1024 * 1024;
pub const DOCUMENT_PRIVILEGES: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];

#[derive(Clone, Copy)]
pub struct Access<'a> {
    pub requester: i32,
    pub role: i32,
    pub agent: i32,
    pub document: &'a str,
    pub attachment: &'a str,
}

pub struct Source {
    pub sha256: String,
    pub read: Box<dyn FnOnce() -> Option<Vec<u8>> + Send>,
}

pub type Resolution<'a> = Pin<Box<dyn Future<Output = Result<Option<Source>, Error>> + Send + 'a>>;

/// The application supplies Document authority and the managed reader.
/// Conversation only owns placement, timing, and the receipt fence.
pub trait Resolver: Send + Sync {
    fn resolve<'a>(&'a self, tx: &'a mut Tx<'_>, access: Access<'a>) -> Resolution<'a>;
}

fn uuid(value: &str) -> bool {
    value.len() == 36 && value.bytes().enumerate().all(|(index, ch)| match index {
        8 | 13 | 18 | 23 => ch == b'-',
        _ => ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch),
    })
}

pub fn document_png_uri(uri: &str) -> Option<(&str, &str)> {
    let (document, attachment) = uri.strip_prefix("document://")?.split_once("/attachments/")?;
    (uuid(document) && uuid(attachment)).then_some((document, attachment))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_uri_preserves_exact_resource_identity() {
        let document = "cf951a1e-2074-4139-8bd5-2cedfb224350";
        let attachment = "38b07265-dae7-47dd-a48a-7ac1ec1454ff";
        let uri = format!("document://{document}/attachments/{attachment}");
        assert_eq!(document_png_uri(&uri), Some((document, attachment)));
        for malformed in [uri.to_uppercase(), format!("{uri}?revision=2"), format!("{uri}/"),
            format!("file://{attachment}"), format!("document://{attachment}")] {
            assert_eq!(document_png_uri(&malformed), None);
        }
    }
}
