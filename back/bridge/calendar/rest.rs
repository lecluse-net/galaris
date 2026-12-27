//! Google Calendar and Microsoft Graph transport. Continuations and item URLs
//! remain bound to the exact provider and collection that admitted them.

use std::collections::{BTreeMap, BTreeSet};

use reqwest::{
    Method, StatusCode,
    header::{self, HeaderMap, HeaderValue},
};
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;

use crate::app::calendar::provider_codec::{self as codec, GRAPH_PROPERTY};

use super::monitor::{Event, report};
use super::{
    caldav::{Change, Changes, Collection, Error},
    transport::{self, Authorization, Request, Response},
};

const GOOGLE: &str = "https://www.googleapis.com/calendar/v3/";
const GRAPH: &str = "https://graph.microsoft.com/v1.0/me/";
const LOCAL_PROPERTY: &str = "String {9b889a18-a508-4b2c-983a-0fe0de5a6f45} Name GalarisLocalKey";
const GRAPH_FIELDS: &str = "id,iCalUId,subject,body,location,start,end,isAllDay,isCancelled,showAs,isReminderOn,reminderMinutesBeforeStart,type,recurrence,originalStart,cancelledOccurrences,singleValueExtendedProperties";

pub(crate) struct Provider<'a> {
    google: bool,
    bearer: &'a str,
}

impl<'a> Provider<'a> {
    pub(super) fn new(google: bool, bearer: &'a str) -> Self {
        Self { google, bearer }
    }

    fn root(&self) -> Url {
        Url::parse(if self.google { GOOGLE } else { GRAPH }).expect("literal provider root")
    }

    fn valid(&self, url: &Url) -> Result<(), Error> {
        let root = self.root();
        if url.origin() != root.origin()
            || !url.path().starts_with(root.path())
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::OutsideCollection);
        }
        Ok(())
    }

    pub(super) fn item(&self, collection: &Url, url: &str) -> Result<Url, Error> {
        let url = Url::parse(url).map_err(|_| Error::OutsideCollection)?;
        self.valid(collection)?;
        self.valid(&url)?;
        let prefix = format!("{}/", collection.path().trim_end_matches('/'));
        if url.query().is_some()
            || !url
                .path()
                .strip_prefix(&prefix)
                .is_some_and(|id| !id.is_empty() && !id.contains('/'))
        {
            return Err(Error::OutsideCollection);
        }
        Ok(url)
    }

    async fn request(
        &self,
        method: Method,
        url: &Url,
        payload: Option<&Value>,
        etag: Option<&str>,
    ) -> Result<Response, Error> {
        self.valid(url)?;
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        if !self.google {
            headers.insert(
                "prefer",
                HeaderValue::from_static(
                    "IdType=\"ImmutableId\", outlook.body-content-type=\"text\"",
                ),
            );
        }
        if let Some(tag) = etag {
            if tag.is_empty() || tag == "*" {
                return Err(Error::Conflict);
            }
            headers.insert(
                header::IF_MATCH,
                HeaderValue::from_str(tag).map_err(|_| Error::InvalidResponse)?,
            );
        }
        let content = payload
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|_| Error::InvalidResponse)?;
        let accepted = [
            StatusCode::NOT_FOUND,
            StatusCode::GONE,
            StatusCode::CONFLICT,
            StatusCode::PRECONDITION_FAILED,
        ];
        let response = transport::request_with_network_policy(
            Request {
                method,
                url,
                auth: Authorization::Bearer(self.bearer),
                headers,
                body: content.as_deref(),
                accept_status: &accepted,
                allow_redirects: false,
                icloud: false,
            },
            false,
        )
        .await?;
        if [StatusCode::CONFLICT, StatusCode::PRECONDITION_FAILED].contains(&response.status) {
            Err(Error::Conflict)
        } else {
            Ok(response)
        }
    }

    async fn pages(&self, first: Url) -> Result<Vec<Value>, Error> {
        let mut url = first.clone();
        let mut visited = BTreeSet::new();
        let mut items = Vec::new();
        loop {
            if !visited.insert(url.clone()) {
                return Err(Error::InvalidResponse);
            }
            let response = self.request(Method::GET, &url, None, None).await?;
            if response.status != StatusCode::OK {
                return Err(Error::InvalidResponse);
            }
            let mut data = parse(&response)?;
            let rows = data[if self.google { "items" } else { "value" }]
                .as_array_mut()
                .ok_or(Error::InvalidResponse)?;
            if rows.iter().any(|row| !row.is_object()) {
                return Err(Error::InvalidResponse);
            }
            items.append(rows);
            let key = if self.google {
                "nextPageToken"
            } else {
                "@odata.nextLink"
            };
            let Some(next) = data.get(key).filter(|value| !value.is_null()) else {
                return Ok(items);
            };
            let next = next.as_str().ok_or(Error::InvalidResponse)?;
            if next.is_empty() {
                return Ok(items);
            }
            url = if self.google {
                let mut url = first.clone();
                url.query_pairs_mut().append_pair("pageToken", next);
                url
            } else {
                let candidate = Url::parse(next).map_err(|_| Error::OutsideCollection)?;
                self.valid(&candidate)?;
                if candidate.path() != first.path() {
                    return Err(Error::OutsideCollection);
                }
                candidate
            };
        }
    }

    pub(super) async fn discover(&self, url: &Url) -> Result<Vec<Collection>, Error> {
        self.valid(url)?;
        let list = self
            .root()
            .join(if self.google {
                "users/me/calendarList"
            } else {
                "calendars"
            })
            .map_err(|_| Error::OutsideCollection)?;
        let mut result = Vec::new();
        for row in self.pages(list).await? {
            if self.google && (row["accessRole"] == "freeBusyReader" || row["deleted"] == true) {
                continue;
            }
            let href = add_segments(self.root(), &["calendars", identity(&row)?, "events"])?;
            let label = row[if self.google { "summary" } else { "name" }]
                .as_str()
                .filter(|label| !label.is_empty())
                .unwrap_or(if self.google {
                    "Google Calendar"
                } else {
                    "Outlook"
                })
                .to_owned();
            let writable = if self.google {
                matches!(row["accessRole"].as_str(), Some("owner" | "writer"))
            } else {
                row["canEdit"] == true
            };
            result.push(Collection {
                href,
                label,
                writable,
            });
        }
        if result.is_empty() {
            return Err(Error::InvalidResponse);
        }
        report(Event::Discover(result.len())).await;
        Ok(result)
    }

    fn graph_query(&self, mut url: Url, exceptions: bool) -> Url {
        let expand = if exceptions {
            "exceptionOccurrences,"
        } else {
            ""
        };
        url.query_pairs_mut()
            .append_pair("$select", GRAPH_FIELDS)
            .append_pair(
                "$expand",
                &format!("{expand}singleValueExtendedProperties($filter=id eq '{GRAPH_PROPERTY}')"),
            );
        url
    }

    async fn graph_master(&self, url: &Url) -> Result<Value, Error> {
        let response = self
            .request(
                Method::GET,
                &self.graph_query(url.clone(), true),
                None,
                None,
            )
            .await?;
        let data = parse(&response)?;
        if response.status != StatusCode::OK
            || data["cancelledOccurrences"].as_array().is_none()
            || data["exceptionOccurrences"].as_array().is_none()
            || !data["exceptionOccurrences@odata.nextLink"].is_null()
        {
            return Err(Error::InvalidResponse);
        }
        Ok(data)
    }

    pub(super) async fn changes(&self, url: &Url) -> Result<Changes, Error> {
        let mut page = if self.google {
            url.clone()
        } else {
            self.graph_query(url.clone(), false)
        };
        if self.google {
            page.query_pairs_mut()
                .append_pair("maxResults", "2500")
                .append_pair("singleEvents", "false")
                .append_pair("showDeleted", "true");
        } else {
            page.query_pairs_mut().append_pair("$top", "1000");
        }
        let mut originals = Vec::new();
        let mut exceptions = BTreeMap::<String, Vec<Value>>::new();
        for value in self.pages(page).await? {
            if self.google
                && let Some(parent) = value["recurringEventId"].as_str()
            {
                exceptions.entry(parent.to_owned()).or_default().push(value);
            } else if !self.google || value["status"] != "cancelled" {
                originals.push(value);
            }
        }
        let mut changes = Vec::new();
        let total = originals.len();
        for mut value in originals {
            let href = add_segments(url.clone(), &[identity(&value)?])?;
            if !self.google && value["type"] == "seriesMaster" {
                value = self.graph_master(&href).await?;
            }
            let related = if self.google {
                exceptions.remove(identity(&value)?).unwrap_or_default()
            } else {
                value["exceptionOccurrences"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            };
            let content =
                codec::decode(&value, self.google, &related).map_err(|_| Error::InvalidResponse)?;
            changes.push(Change {
                href,
                etag: Some(self.etag(&value)?.into()),
                content: Some(content),
                deleted: false,
            });
            if changes.len() % 100 == 0 {
                report(Event::Download(changes.len(), Some(total))).await;
            }
        }
        report(Event::Download(changes.len(), Some(total))).await;
        Ok(Changes {
            changes,
            token: None,
            full: true,
        })
    }

    fn etag<'v>(&self, data: &'v Value) -> Result<&'v str, Error> {
        data[if self.google { "etag" } else { "@odata.etag" }]
            .as_str()
            .filter(|value| !value.is_empty() && value.chars().count() <= 500)
            .ok_or(Error::InvalidResponse)
    }

    async fn resolve_local(&self, url: &Url) -> Result<(Url, Option<Url>, Option<String>), Error> {
        self.valid(url)?;
        let mut collection = url.clone();
        let path = url.path();
        let (base, last) = path.rsplit_once('/').ok_or(Error::OutsideCollection)?;
        collection.set_path(base);
        collection.set_query(None);
        let local = last
            .strip_suffix(".ics")
            .and_then(|id| Uuid::parse_str(id).ok());
        let Some(local) = local else {
            return Ok((collection, Some(url.clone()), None));
        };
        let local = local.simple().to_string();
        if self.google {
            let found = add_segments(collection.clone(), &[&local])?;
            return Ok((collection, Some(found), Some(local)));
        }
        let mut query = collection.clone();
        query.query_pairs_mut().append_pair("$filter",&format!("singleValueExtendedProperties/Any(ep: ep/id eq '{LOCAL_PROPERTY}' and ep/value eq '{local}')"))
            .append_pair("$select","id");
        let items = self.pages(query).await?;
        if items.len() > 1 {
            return Err(Error::Conflict);
        }
        let found = items
            .first()
            .map(|value| add_segments(collection.clone(), &[identity(value)?]))
            .transpose()?;
        Ok((collection, found, Some(local)))
    }

    pub(super) async fn fetch(&self, url: &Url) -> Result<Option<Response>, Error> {
        let (collection, Some(found), _) = self.resolve_local(url).await? else {
            return Ok(None);
        };
        let request = if self.google {
            found.clone()
        } else {
            self.graph_query(found.clone(), false)
        };
        let mut response = self.request(Method::GET, &request, None, None).await?;
        if absent(response.status) {
            return Ok(None);
        }
        let mut event = parse(&response)?;
        if self.google && event["status"] == "cancelled" {
            return Ok(None);
        }
        if !self.google && event["type"] == "seriesMaster" {
            event = self.graph_master(&found).await?;
        }
        let exceptions = if self.google
            && event["recurrence"]
                .as_array()
                .is_some_and(|r| !r.is_empty())
        {
            let uid = event["iCalUID"].as_str().ok_or(Error::InvalidResponse)?;
            let mut query = collection;
            query
                .query_pairs_mut()
                .append_pair("iCalUID", uid)
                .append_pair("showDeleted", "true")
                .append_pair("singleEvents", "false")
                .append_pair("maxResults", "2500");
            let id = identity(&event)?;
            self.pages(query)
                .await?
                .into_iter()
                .filter(|item| item["recurringEventId"] == id)
                .collect()
        } else {
            event["exceptionOccurrences"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        };
        response.headers.insert(
            header::ETAG,
            HeaderValue::from_str(self.etag(&event)?).map_err(|_| Error::InvalidResponse)?,
        );
        response.final_url = found;
        response.content =
            codec::decode(&event, self.google, &exceptions).map_err(|_| Error::InvalidResponse)?;
        Ok(Some(response))
    }

    pub(super) async fn put(
        &self,
        url: &Url,
        content: &[u8],
        etag: Option<&str>,
    ) -> Result<Response, Error> {
        let mut payload =
            codec::encode(content, self.google).map_err(|_| Error::InvalidResponse)?;
        let (base, found, local) = self.resolve_local(url).await?;
        let mut response = if let Some(tag) = etag {
            let mut found = found.ok_or(Error::Conflict)?;
            let current = self.request(Method::GET, &found, None, None).await?;
            if absent(current.status) {
                return Err(Error::Conflict);
            }
            let current = parse(&current)?;
            if self.etag(&current)? != tag {
                return Err(Error::Conflict);
            }
            let mut before =
                codec::projection(&current, self.google).map_err(|_| Error::InvalidResponse)?;
            if !before["recurrence"].is_null() {
                return Err(Error::InvalidResponse);
            }
            let after =
                codec::projection(&payload, self.google).map_err(|_| Error::InvalidResponse)?;
            if self.google
                && let Some(previous) = current["extendedProperties"]["private"].as_object()
                && let Some(parts) = payload["extendedProperties"]["private"].as_object_mut()
            {
                // PATCH leaves omitted properties intact. Explicitly delete
                // stale fragments, preserving unrelated private properties.
                for name in previous.keys() {
                    if name
                        .strip_prefix("galaris_ics_")
                        .is_some_and(|n| n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit()))
                        && !parts.contains_key(name)
                    {
                        parts.insert(name.clone(), Value::Null);
                    }
                }
            }
            // Compare reminders as the editor received them. Calendar defaults
            // have no VALARM in iCalendar and must survive unrelated edits.
            if before["reminders"] != after["reminders"] {
                let mut imported = codec::decode(&current, self.google, &[])
                    .and_then(|bytes| codec::encode(&bytes, self.google))
                    .and_then(|payload| codec::projection(&payload, self.google))
                    .map_err(|_| Error::InvalidResponse)?;
                before["reminders"] = imported["reminders"].take();
            }
            let fields = if self.google {
                [
                    ("summary", &["summary"][..]),
                    ("description", &["description"]),
                    ("location", &["location"]),
                    ("start", &["start"]),
                    ("end", &["end"]),
                    ("free", &["transparency"]),
                    ("status", &["status"]),
                    ("reminders", &["reminders"]),
                ]
            } else {
                [
                    ("summary", &["subject"][..]),
                    ("description", &["body"]),
                    ("location", &["location"]),
                    ("start", &["start"]),
                    ("end", &["end"]),
                    ("free", &["showAs"]),
                    ("status", &[]),
                    ("reminders", &["isReminderOn", "reminderMinutesBeforeStart"]),
                ]
            };
            for (field, keys) in fields {
                if before[field] == after[field] {
                    for key in keys {
                        payload
                            .as_object_mut()
                            .ok_or(Error::InvalidResponse)?
                            .remove(*key);
                    }
                }
            }
            found.set_query(None);
            self.request(Method::PATCH, &found, Some(&payload), Some(tag))
                .await?
        } else {
            let local = local.ok_or(Error::Conflict)?;
            if self.google {
                payload["id"] = json!(local);
            } else {
                if found.is_some() {
                    return Err(Error::Conflict);
                }
                payload["transactionId"] = json!(local);
                payload["singleValueExtendedProperties"]
                    .as_array_mut()
                    .ok_or(Error::InvalidResponse)?
                    .push(json!({"id":LOCAL_PROPERTY,"value":local}));
            }
            self.request(Method::POST, &base, Some(&payload), None)
                .await?
        };
        if absent(response.status) {
            return Err(Error::Conflict);
        }
        let event = parse(&response)?;
        response.final_url = add_segments(base, &[identity(&event)?])?;
        if let Ok(tag) = self.etag(&event) {
            response.headers.insert(
                header::ETAG,
                HeaderValue::from_str(tag).map_err(|_| Error::InvalidResponse)?,
            );
        }
        response.content.clear();
        Ok(response)
    }

    pub(super) async fn remove(&self, url: &Url, etag: &str) -> Result<(), Error> {
        if let (_, Some(found), _) = self.resolve_local(url).await? {
            self.request(Method::DELETE, &found, None, Some(etag))
                .await?;
        }
        Ok(())
    }
}

fn absent(status: StatusCode) -> bool {
    matches!(status, StatusCode::NOT_FOUND | StatusCode::GONE)
}

fn parse(response: &Response) -> Result<Value, Error> {
    serde_json::from_slice::<Value>(&response.content)
        .map_err(|_| Error::InvalidResponse)
        .and_then(|value| {
            if value.is_object() {
                Ok(value)
            } else {
                Err(Error::InvalidResponse)
            }
        })
}

fn identity(value: &Value) -> Result<&str, Error> {
    value["id"]
        .as_str()
        .filter(|id| !id.is_empty() && !matches!(*id, "." | ".."))
        .ok_or(Error::InvalidResponse)
}

fn add_segments(mut base: Url, parts: &[&str]) -> Result<Url, Error> {
    base.set_query(None);
    {
        let mut path = base
            .path_segments_mut()
            .map_err(|_| Error::OutsideCollection)?;
        path.pop_if_empty();
        for part in parts {
            path.push(part);
        }
    }
    Ok(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_requests_cannot_leave_their_bound_native_collection() {
        let provider = Provider::new(true, "synthetic");
        let base =
            Url::parse("https://www.googleapis.com/calendar/v3/calendars/owned/events").unwrap();
        assert!(
            provider
                .item(
                    &base,
                    "https://www.googleapis.com/calendar/v3/calendars/owned/events/item"
                )
                .is_ok()
        );
        for url in [
            "https://www.googleapis.com/calendar/v3/calendars/other/events/item",
            "https://www.googleapis.com/calendar/v3/calendars/owned/events/../item",
            "https://www.googleapis.com/calendar/v3/calendars/owned/events/item?alt=media",
            "https://unrelated.example.invalid/calendar/v3/calendars/owned/events/item",
        ] {
            assert!(provider.item(&base, url).is_err());
        }
    }
}
