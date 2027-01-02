use crate::modules::Module;

pub(crate) mod caldav;
pub(crate) mod monitor;
mod rest;
pub(crate) mod transport;

use caldav::{Changes, Collection, Error};
use transport::{Authorization, Response};
use url::Url;
use serde_json::Value;

/// Conversion between provider JSON and the caller's iCalendar documents.
pub(crate) struct Codec {
    pub graph_property: &'static str,
    pub decode: fn(&Value, bool, &[Value]) -> Result<Vec<u8>, &'static str>,
    pub encode: fn(&[u8], bool) -> Result<Value, &'static str>,
    pub projection: fn(&Value, bool) -> Result<Value, &'static str>,
}

pub(crate) enum Provider<'a> {
    Dav(caldav::Provider<'a>),
    Rest(rest::Provider<'a>),
}

impl<'a> Provider<'a> {
    pub(crate) fn new(kind: &str, auth: Authorization<'a>, codec: &'static Codec) -> Result<Self, Error> {
        match kind {
            "google" | "microsoft" => match auth {
                Authorization::Bearer(token) => {
                    Ok(Self::Rest(rest::Provider::new(kind == "google", token, codec)))
                }
                _ => Err(Error::InvalidResponse),
            },
            "ical" | "caldav" | "icloud" => Ok(Self::Dav(caldav::Provider {
                auth,
                icloud: kind == "icloud",
            })),
            _ => Err(Error::InvalidResponse),
        }
    }
    pub(crate) fn item(&self, base: &Url, value: &str) -> Result<Url, Error> {
        match self {
            Self::Dav(provider) => caldav::resource_href(base, value, provider.icloud),
            Self::Rest(provider) => provider.item(base, value),
        }
    }
    pub(crate) async fn discover(&self, url: &Url) -> Result<Vec<Collection>, Error> {
        match self {
            Self::Dav(provider) => provider.discover(url).await,
            Self::Rest(provider) => provider.discover(url).await,
        }
    }
    pub(crate) async fn changes(&self, url: &Url, token: Option<&str>) -> Result<Changes, Error> {
        match self {
            Self::Dav(provider) => provider.changes(url, token).await,
            Self::Rest(provider) => provider.changes(url).await,
        }
    }
    pub(crate) async fn fetch(&self, url: &Url) -> Result<Option<Response>, Error> {
        match self {
            Self::Dav(provider) => provider.fetch(url).await,
            Self::Rest(provider) => provider.fetch(url).await,
        }
    }
    pub(crate) async fn put(
        &self,
        url: &Url,
        content: &[u8],
        etag: Option<&str>,
    ) -> Result<Response, Error> {
        match self {
            Self::Dav(provider) => provider.put(url, content, etag).await,
            Self::Rest(provider) => provider.put(url, content, etag).await,
        }
    }
    pub(crate) async fn remove(&self, url: &Url, etag: &str) -> Result<(), Error> {
        match self {
            Self::Dav(provider) => provider.remove(url, etag).await,
            Self::Rest(provider) => provider.remove(url, etag).await,
        }
    }
}

pub(crate) const MODULE: Module = Module::new("bridge.calendar");
