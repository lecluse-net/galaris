//! Convert the native calendar APIs at the boundary, retaining the canonical
//! UID and provider-lossy iCalendar properties in a private envelope.

use std::{collections::BTreeMap, sync::LazyLock};

use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, TimeDelta, Utc};
use chrono_tz::Tz;
use serde_json::{Value, json};

use super::ical::{self, Component, Property, Temporal};

pub(crate) const GRAPH_PROPERTY: &str =
    "String {9b889a18-a508-4b2c-983a-0fe0de5a6f45} Name GalarisCalendar";
type Result<T> = std::result::Result<T, &'static str>;

pub(super) fn zone(value: &str) -> Result<Tz> {
    // This finite CLDR catalogue is compiled into the binary. Its entries
    // borrow static strings, and no provider-supplied key is ever retained.
    static WINDOWS: LazyLock<BTreeMap<&str, &str>> = LazyLock::new(|| {
        include_str!("windows-zones.tsv").lines()
            .filter_map(|line| line.split_once('\t'))
            .collect()
    });
    let value = WINDOWS.get(value).copied().unwrap_or(value);
    value
        .parse()
        .map_err(|_| "Unknown calendar provider timezone")
}

fn text<'a>(data: &'a Value, key: &str) -> &'a str {
    data[key].as_str().unwrap_or_default()
}

fn needed<'a>(data: &'a Value, key: &str) -> Result<&'a str> {
    data[key]
        .as_str()
        .filter(|v| !v.is_empty())
        .ok_or("Incomplete calendar provider resource")
}

fn bool_field(data: &Value, key: &str) -> bool {
    data[key].as_bool().unwrap_or(false)
}

fn temporal(data: &Value, all_day: bool) -> Result<(Temporal, Tz)> {
    let timezone = zone(data["timeZone"].as_str().unwrap_or("UTC"))?;
    if let Some(date) = data["date"].as_str() {
        return Ok((
            Temporal::Day(date.parse().map_err(|_| "Invalid provider date")?),
            timezone,
        ));
    }
    let value = needed(data, "dateTime")?;
    if all_day {
        let day = value
            .get(..10)
            .ok_or("Invalid provider date")?
            .parse()
            .map_err(|_| "Invalid provider date")?;
        return Ok((Temporal::Day(day), timezone));
    }
    let timed = if let Ok(date) = DateTime::parse_from_rfc3339(value) {
        date
    } else {
        let naive = NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f")
            .map_err(|_| "Invalid provider datetime")?;
        ical::local(timezone, naive)?.fixed_offset()
    };
    Ok((Temporal::Timed(timed), timezone))
}

fn day(value: &str) -> Result<&'static str> {
    match value {
        "monday" => Ok("MO"),
        "tuesday" => Ok("TU"),
        "wednesday" => Ok("WE"),
        "thursday" => Ok("TH"),
        "friday" => Ok("FR"),
        "saturday" => Ok("SA"),
        "sunday" => Ok("SU"),
        _ => Err("Invalid Graph recurrence weekday"),
    }
}

fn graph_rule(data: &Value, start: Temporal, default_zone: Tz) -> Result<String> {
    let pattern = &data["pattern"];
    let span = &data["range"];
    let kind = needed(pattern, "type")?;
    let freq = match kind {
        "daily" => "DAILY",
        "weekly" => "WEEKLY",
        "absoluteMonthly" | "relativeMonthly" => "MONTHLY",
        "absoluteYearly" | "relativeYearly" => "YEARLY",
        _ => return Err("Invalid Graph recurrence"),
    };
    let integer = |data: &Value, key: &str| {
        data[key]
            .as_u64()
            .filter(|n| *n > 0 && *n <= i32::MAX as u64)
            .ok_or("Invalid Graph recurrence interval")
    };
    let mut rule = vec![
        format!("FREQ={freq}"),
        format!("INTERVAL={}", integer(pattern, "interval")?),
    ];
    if let Some(days) = pattern["daysOfWeek"]
        .as_array()
        .filter(|days| !days.is_empty())
    {
        let days = days
            .iter()
            .map(|value| day(value.as_str().unwrap_or_default()))
            .collect::<Result<Vec<_>>>()?;
        rule.push(format!("BYDAY={}", days.join(",")));
    }
    if kind.starts_with("relative") {
        let index = match text(pattern, "index") {
            "first" => 1,
            "second" => 2,
            "third" => 3,
            "fourth" => 4,
            "last" => -1,
            _ => return Err("Invalid Graph recurrence position"),
        };
        rule.push(format!("BYSETPOS={index}"));
    }
    if kind.starts_with("absolute") {
        rule.push(format!("BYMONTHDAY={}", integer(pattern, "dayOfMonth")?));
    }
    if kind.ends_with("Yearly") {
        rule.push(format!("BYMONTH={}", integer(pattern, "month")?));
    }
    if kind == "weekly" {
        rule.push(format!(
            "WKST={}",
            day(pattern["firstDayOfWeek"].as_str().unwrap_or("sunday"))?
        ));
    }
    match text(span, "type") {
        "numbered" => rule.push(format!("COUNT={}", integer(span, "numberOfOccurrences")?)),
        "endDate" => {
            let end: NaiveDate = needed(span, "endDate")?
                .parse()
                .map_err(|_| "Invalid Graph recurrence boundary")?;
            let until = if start.day().is_some() {
                end.format("%Y%m%d").to_string()
            } else {
                let timezone = span["recurrenceTimeZone"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(zone)
                    .transpose()?
                    .unwrap_or(default_zone);
                ical::local(
                    timezone,
                    end.and_hms_opt(23, 59, 59)
                        .ok_or("Invalid Graph recurrence boundary")?,
                )?
                .with_timezone(&Utc)
                .format("%Y%m%dT%H%M%SZ")
                .to_string()
            };
            rule.push(format!("UNTIL={until}"));
        }
        "noEnd" => (),
        _ => return Err("Invalid Graph recurrence range"),
    }
    Ok(rule.join(";"))
}

pub(crate) fn projection(data: &Value, google: bool) -> Result<Value> {
    let all_day = bool_field(data, "isAllDay");
    let (start, z) = temporal(&data["start"], all_day)?;
    let (end, _) = temporal(&data["end"], all_day)?;
    fn stamp(value: Temporal, z: Tz) -> Result<String> {
        if let Some(day) = value.day() {
            Ok(day.to_string())
        } else {
            Ok(value.utc(z)?.to_rfc3339_opts(SecondsFormat::AutoSi, false))
        }
    }
    let reminders = if google {
        let mut overrides = data["reminders"]["overrides"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        overrides.sort_by(|a, b| {
            (a["minutes"].as_i64().unwrap_or_default(), text(a, "method"))
                .cmp(&(b["minutes"].as_i64().unwrap_or_default(), text(b, "method")))
        });
        json!({"useDefault":bool_field(&data["reminders"],"useDefault"),"overrides":overrides})
    } else {
        let on = bool_field(data, "isReminderOn");
        json!({"on":on,"minutes":if on {data["reminderMinutesBeforeStart"].as_i64().unwrap_or_default()} else {0}})
    };
    let status = if google {
        data["status"].as_str().unwrap_or("confirmed")
    } else {
        "confirmed"
    };
    let recurrence = data.get("recurrence").filter(|value| match value {
        Value::Array(values) => !values.is_empty(),
        Value::Object(values) => !values.is_empty(),
        _ => false,
    });
    Ok(json!({
        "summary":text(data,if google {"summary"} else {"subject"}),
        "description":if google {text(data,"description")} else {text(&data["body"],"content")},
        "location":if google {text(data,"location")} else {text(&data["location"],"displayName")},
        "start":stamp(start,z)?,"end":stamp(end,z)?,
        "free":if google {text(data,"transparency")=="transparent"} else {text(data,"showAs")=="free"},
        "cancelled":if google {status=="cancelled"} else {bool_field(data,"isCancelled")},
        "status":status,"reminders":reminders,"recurrence":recurrence,
    }))
}

fn component(data: &Value, google: bool, uid: &str, mut event: Component) -> Result<Component> {
    event.remove(&[
        "UID",
        "SUMMARY",
        "DESCRIPTION",
        "LOCATION",
        "DTSTART",
        "DTEND",
        "STATUS",
        "TRANSP",
        "RRULE",
        "RDATE",
        "EXDATE",
        "RECURRENCE-ID",
    ]);
    let view = projection(data, google)?;
    let all_day = bool_field(data, "isAllDay");
    let (start, start_zone) = temporal(&data["start"], all_day)?;
    let (end, end_zone) = temporal(&data["end"], all_day)?;
    for (name, value) in [
        ("UID", uid),
        ("SUMMARY", text(&view, "summary")),
        ("DESCRIPTION", text(&view, "description")),
        ("LOCATION", text(&view, "location")),
    ] {
        event.set(Property::text(name, value));
    }
    let status = if bool_field(&view, "cancelled") {
        "CANCELLED"
    } else if text(&view, "status") == "tentative" {
        "TENTATIVE"
    } else {
        "CONFIRMED"
    };
    event.set(Property::raw("STATUS", status));
    event.set(Property::raw(
        "TRANSP",
        if bool_field(&view, "free") {
            "TRANSPARENT"
        } else {
            "OPAQUE"
        },
    ));
    let recurrence_zone = if !google {
        data["recurrence"]["range"]["recurrenceTimeZone"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(zone)
            .transpose()?
    } else {
        None
    };
    event.set(start.property("DTSTART", recurrence_zone.unwrap_or(start_zone)));
    event.set(end.property("DTEND", recurrence_zone.unwrap_or(end_zone)));
    if google {
        if let Some(lines) = data["recurrence"].as_array() {
            for value in lines {
                let line = value.as_str().ok_or("Invalid Google recurrence")?;
                if line.contains(['\n', '\r']) {
                    return Err("Invalid Google recurrence");
                }
                let name = line.split([';', ':']).next().unwrap_or_default();
                if matches!(name, "RRULE" | "RDATE" | "EXDATE" | "EXRULE") {
                    let mut parsed = ical::parse(&format!(
                        "BEGIN:VCALENDAR\nBEGIN:VEVENT\n{line}\nEND:VEVENT\nEND:VCALENDAR\n"
                    ))?;
                    event.properties.append(&mut parsed.children[0].properties);
                }
            }
        }
    } else if data["recurrence"].is_object() {
        event.set(Property::raw(
            "RRULE",
            graph_rule(
                &data["recurrence"],
                start,
                recurrence_zone.unwrap_or(start_zone),
            )?,
        ));
    }
    event
        .children
        .retain(|component| component.name != "VALARM");
    let reminders = if google {
        view["reminders"]["overrides"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    } else if bool_field(&view["reminders"], "on") {
        vec![json!({"minutes":view["reminders"]["minutes"]})]
    } else {
        Vec::new()
    };
    for reminder in reminders {
        let minutes = reminder["minutes"]
            .as_i64()
            .filter(|&n| n >= 0)
            .ok_or("Invalid provider reminder")?;
        let mut alarm = Component::new("VALARM");
        alarm.set(Property::raw(
            "ACTION",
            if google && text(&reminder, "method") == "email" {
                "EMAIL"
            } else {
                "DISPLAY"
            },
        ));
        alarm.set(Property::text("DESCRIPTION", text(&view, "summary")));
        alarm.set(Property::raw("TRIGGER", format!("-PT{minutes}M")));
        event.children.push(alarm);
    }
    Ok(event)
}

fn envelope(data: &Value, google: bool) -> Option<Value> {
    let wire = if google {
        let values = data["extendedProperties"]["private"].as_object()?;
        let mut wire = String::new();
        for index in 0..values.len() {
            let Some(part) = values
                .get(&format!("galaris_ics_{index:03}"))
                .and_then(Value::as_str)
            else {
                break;
            };
            wire.push_str(part);
        }
        wire
    } else {
        let values = data["singleValueExtendedProperties"].as_array()?;
        text(
            values
                .iter()
                .find(|value| text(value, "id") == GRAPH_PROPERTY)?,
            "value",
        )
        .to_owned()
    };
    let bytes = STANDARD.decode(wire).ok()?;
    let reader = flate2::read::ZlibDecoder::new(bytes.as_slice());
    serde_json::from_reader::<_, Value>(std::io::BufReader::new(reader))
        .ok()
        .filter(Value::is_object)
}

fn pack(value: &Value) -> Result<String> {
    let mut zip = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    serde_json::to_writer(&mut zip, value).map_err(|_| "Could not encode Calendar event")?;
    Ok(STANDARD.encode(
        zip.finish()
            .map_err(|_| "Could not encode Calendar event")?,
    ))
}

// Google silently truncates a value beyond 1024 characters. The shared
// 32 kB budget counts names as well as values. Google knows how much has
// already been used by other copies of the event.
fn google_parts(packed: &str) -> Option<Value> {
    let mut size = packed.len();
    let mut parts = serde_json::Map::new();
    for (i, chunk) in packed.as_bytes().chunks(1024).enumerate() {
        let key = format!("galaris_ics_{i:03}");
        size = size.checked_add(key.len())?;
        if size > 32 * 1024 {
            return None;
        }
        parts.insert(
            key,
            Value::String(std::str::from_utf8(chunk).ok()?.to_owned()),
        );
    }
    Some(Value::Object(parts))
}

const MIRRORED_TEXT: [(&str, &str); 3] = [
    ("SUMMARY", "summary"),
    ("DESCRIPTION", "description"),
    ("LOCATION", "location"),
];

fn mirror(component: &mut Component, fields: Option<&Value>) {
    for (name, field) in MIRRORED_TEXT {
        if let Some(mut prop) = component.get(name).cloned() {
            prop.value = fields.map_or_else(String::new, |view| {
                Property::text(name, text(view, field)).value
            });
            component.set(prop);
        }
    }
}

fn google_extension(
    root: &Component,
    index: usize,
    original: &str,
    view: &Value,
    full: &str,
) -> Result<Value> {
    if let Some(fields) = google_parts(full) {
        return Ok(fields);
    }
    let too_large = "Calendar event exceeds Google's extended property budget";
    let uid = root.children[index].text("UID");
    let signature = ical::digest(&view.to_string());
    let compact = pack(&json!({"uid":uid,"ics":original,"projection_hash":signature}))?;
    if let Some(fields) = google_parts(&compact) {
        return Ok(fields);
    }
    // Long visible fields already travel on the event. Only omit their
    // duplicate copies if rehydrating them reproduces the exact resource.
    let mut reduced = root.clone();
    mirror(&mut reduced.children[index], None);
    let ics = reduced.encode();
    mirror(&mut reduced.children[index], Some(view));
    if reduced.encode() != original {
        return Err(too_large);
    }
    let stream = pack(&json!({"uid":uid,"ics":ics,"projection_hash":signature,"mirrored":true}))?;
    google_parts(&stream).ok_or(too_large)
}

pub(crate) fn decode(data: &Value, google: bool, exceptions: &[Value]) -> Result<Vec<u8>> {
    let envelope = envelope(data, google);
    let original = envelope.as_ref().and_then(|value| value["ics"].as_str());
    let uid = envelope
        .as_ref()
        .and_then(|value| value["uid"].as_str())
        .or_else(|| data[if google { "iCalUID" } else { "iCalUId" }].as_str())
        .unwrap_or_else(|| text(data, "id"));
    if uid.is_empty() {
        return Err("Provider event lacks identity");
    }
    let projection = projection(data, google)?;
    if exceptions.is_empty()
        && projection["recurrence"].is_null()
        && let (Some(value), Some(wire)) = (envelope.as_ref(), original)
        && (value["projection"] == projection
            || value["projection_hash"]
                .as_str()
                .is_some_and(|s| s == ical::digest(&projection.to_string())))
    {
        // Validate the envelope before returning its exact bytes.
        if let Ok(mut root) = ical::parse(wire)
            && let Ok(i) = ical::master(&root)
            && root.children[i].text("UID") == uid
        {
            if value["mirrored"] == true {
                mirror(&mut root.children[i], Some(&projection));
                return Ok(root.encode().into_bytes());
            }
            return Ok(wire.as_bytes().to_vec());
        }
    }
    let base = original
        .and_then(|wire| ical::parse(wire).ok())
        .and_then(|root| ical::master(&root).ok().map(|i| root.children[i].clone()));
    let mut event = component(
        data,
        google,
        uid,
        base.unwrap_or_else(|| Component::new("VEVENT")),
    )?;
    let (start, start_zone) = temporal(&data["start"], bool_field(data, "isAllDay"))?;
    let recurrence_zone = data["recurrence"]["range"]["recurrenceTimeZone"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(zone)
        .transpose()?
        .unwrap_or(start_zone);
    let mut calendar = ical::calendar();
    for exception in exceptions {
        let recurrence = if google {
            temporal(&exception["originalStartTime"], false)?.0
        } else {
            let original = needed(exception, "originalStart")?;
            if start.day().is_some() {
                Temporal::Day(
                    original
                        .get(..10)
                        .ok_or("Invalid Graph occurrence")?
                        .parse()
                        .map_err(|_| "Invalid Graph occurrence")?,
                )
            } else {
                Temporal::Timed(
                    DateTime::parse_from_rfc3339(original)
                        .map_err(|_| "Invalid Graph occurrence")?,
                )
            }
        };
        if text(exception, "status") == "cancelled" || bool_field(exception, "isCancelled") {
            event
                .properties
                .push(recurrence.property("EXDATE", recurrence_zone));
        } else {
            let mut item = component(exception, google, uid, Component::new("VEVENT"))?;
            item.set(recurrence.property("RECURRENCE-ID", recurrence_zone));
            calendar.children.push(item);
        }
    }
    if !google {
        if let Some(cancelled) = data["cancelledOccurrences"].as_array() {
            for value in cancelled {
                let value = value.as_str().ok_or("Invalid Graph occurrence")?;
                let day: NaiveDate = value
                    .rsplit('.')
                    .next()
                    .unwrap_or_default()
                    .parse()
                    .map_err(|_| "Invalid Graph cancelled occurrence")?;
                let excluded = match start {
                    Temporal::Day(_) => Temporal::Day(day),
                    Temporal::Timed(time) => Temporal::Timed(
                        ical::local(
                            recurrence_zone,
                            day.and_time(time.with_timezone(&recurrence_zone).time()),
                        )?
                        .fixed_offset(),
                    ),
                };
                event
                    .properties
                    .push(excluded.property("EXDATE", recurrence_zone));
            }
        }
    }
    calendar.children.insert(0, event);
    Ok(calendar.encode().into_bytes())
}

pub(crate) fn encode(content: &[u8], google: bool) -> Result<Value> {
    let content = std::str::from_utf8(content).map_err(|_| "Invalid Calendar document")?;
    let root = ical::parse(content)?;
    let index = ical::master(&root)?;
    if ical::recurring(&root, index) {
        return Err("Recurring series must be edited in the provider calendar");
    }
    let event = &root.children[index];
    let (start, end) = ical::range(event, chrono_tz::UTC)?;
    let zone = event
        .get("DTSTART")
        .and_then(|p| p.param("TZID"))
        .map(zone)
        .transpose()?
        .unwrap_or(chrono_tz::UTC);
    fn encode_time(value: Temporal, google: bool, zone: Tz) -> Result<Value> {
        if let Some(day) = value.day() {
            return Ok(if google {
                json!({"date":day})
            } else {
                json!({"dateTime":format!("{day}T00:00:00"),"timeZone":"UTC"})
            });
        }
        let utc = value.utc(zone)?;
        Ok(if google {
            json!({"dateTime":utc.with_timezone(&zone).to_rfc3339_opts(SecondsFormat::AutoSi,false),"timeZone":zone.name()})
        } else {
            json!({"dateTime":utc.naive_utc().format("%Y-%m-%dT%H:%M:%S").to_string(),"timeZone":"UTC"})
        })
    }
    let mut reminders = Vec::new();
    for alarm in event
        .children
        .iter()
        .filter(|component| component.name == "VALARM")
    {
        let trigger = alarm.get("TRIGGER").ok_or("Invalid Calendar alarm")?;
        let delta = ical::duration(&trigger.value)?;
        if delta > TimeDelta::zero()
            || delta.num_seconds() % 60 != 0
            || trigger.param("RELATED").is_some_and(|s| s != "START")
        {
            return Err("Native calendar reminders require whole minutes before the event start");
        }
        reminders.push(json!({"method":if google && alarm.text("ACTION")=="EMAIL" {"email"} else {"popup"},"minutes":-delta.num_minutes()}));
    }
    if reminders.len() > if google { 5 } else { 1 } {
        return Err("Event exceeds the provider reminder limit");
    }
    let free = event.text("TRANSP") == "TRANSPARENT";
    let (summary, description, location) = (
        event.text("SUMMARY"),
        event.text("DESCRIPTION"),
        event.text("LOCATION"),
    );
    let status = event
        .get("STATUS")
        .map_or("CONFIRMED", |p| p.value.as_str());
    let mut payload = if google {
        json!({"summary":summary,"description":description,"location":location,"transparency":if free {"transparent"} else {"opaque"},
            "status":status.to_ascii_lowercase(),"reminders":{"useDefault":false,"overrides":reminders}})
    } else {
        if status != "CONFIRMED" {
            return Err("Microsoft event cancellation must be performed in Outlook");
        }
        json!({"subject":summary,"body":{"contentType":"text","content":description},"location":{"displayName":location},
            "showAs":if free {"free"} else {"busy"},"isAllDay":start.day().is_some(),"isReminderOn":!reminders.is_empty(),
            "reminderMinutesBeforeStart":reminders.first().and_then(|r|r["minutes"].as_i64()).unwrap_or_default()})
    };
    payload["start"] = encode_time(start, google, zone)?;
    payload["end"] = encode_time(end, google, zone)?;
    let view = projection(&payload, google)?;
    let packed = pack(&json!({"uid":event.text("UID"),"ics":content,"projection":view}))?;
    if google {
        let parts = google_extension(&root, index, content, &view, &packed)?;
        payload["extendedProperties"] = json!({"private":parts});
    } else {
        payload["singleValueExtendedProperties"] = json!([{"id":GRAPH_PROPERTY,"value":packed}]);
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_extensions_follow_actual_storage_and_preserve_unbounded_native_text() {
        let wire = |text: &str| {
            let mut root = ical::calendar();
            let mut event = Component::new("VEVENT");
            event.set(Property::text("UID", "long"));
            event.set(Property::raw("DTSTART", "20400101T090000Z"));
            event.set(Property::raw("DTEND", "20400101T093000Z"));
            event.set(Property::text("DESCRIPTION", text));
            event.set(Property::text("X-LOCAL", "retained"));
            root.children.push(event);
            root.encode()
        };
        let large = wire(&"x".repeat(300_001));
        let content = (0..1000)
            .map(|i| ical::digest(&i.to_string()))
            .collect::<String>();
        let dense = wire(&content);
        for google in [true, false] {
            for original in [&large, &dense] {
                let payload = encode(original.as_bytes(), google).unwrap();
                if google {
                    let parts = payload["extendedProperties"]["private"]
                        .as_object()
                        .unwrap();
                    assert!(parts.values().all(|v| v.as_str().unwrap().len() <= 1024));
                    if original == &dense {
                        assert_eq!(envelope(&payload, true).unwrap()["mirrored"], true);
                    }
                }
                assert_eq!(decode(&payload, google, &[]).unwrap(), original.as_bytes());
            }
        }
        let packed = pack(&json!({"comment":&content[..30000]})).unwrap();
        let fields = google_parts(&packed).unwrap();
        assert!(fields.as_object().unwrap().len() > 20);
        let google = json!({"extendedProperties":{"private":fields}});
        assert_eq!(
            envelope(&google, true).unwrap()["comment"],
            &content[..30000]
        );
    }

    #[test]
    fn both_api_formats_preserve_the_local_uid_and_original_resource() {
        let content=b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:local\r\nDTSTART:20400101T090000Z\r\nDTEND:20400101T093000Z\r\nSUMMARY:Synthetic\r\nX-FUTURE-PROPERTY:kept\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        for google in [true, false] {
            let mut wire = encode(content, google).unwrap();
            wire[if google { "iCalUID" } else { "iCalUId" }] = json!("remote");
            assert_eq!(decode(&wire, google, &[]).unwrap(), content);
            wire[if google { "summary" } else { "subject" }] = json!("Provider edit");
            let updated = String::from_utf8(decode(&wire, google, &[]).unwrap()).unwrap();
            assert!(updated.contains("SUMMARY:Provider edit"));
            assert!(updated.contains("UID:local"));
            assert!(updated.contains("X-FUTURE-PROPERTY:kept"));
        }
    }

    #[test]
    fn graph_series_uses_its_windows_zone_and_preserves_a_cancelled_instance() {
        let event = json!({
            "id":"graph-master","iCalUId":"synthetic-series","subject":"Synthetic",
            "start":{"dateTime":"2027-03-21T08:00:00","timeZone":"UTC"},
            "end":{"dateTime":"2027-03-21T08:30:00","timeZone":"UTC"},
            "recurrence":{
                "pattern":{"type":"weekly","interval":1,"daysOfWeek":["sunday"],"firstDayOfWeek":"monday"},
                "range":{"type":"numbered","numberOfOccurrences":3,"recurrenceTimeZone":"W. Europe Standard Time"}
            },
            "cancelledOccurrences":["synthetic.2027-03-28"],
            "exceptionOccurrences":[]
        });
        let content = decode(&event, false, &[]).unwrap();
        let calendar = ical::parse(std::str::from_utf8(&content).unwrap()).unwrap();
        let times = ical::expand(
            &calendar,
            chrono_tz::UTC,
            "2027-03-20T00:00:00Z".parse().unwrap(),
            "2027-04-06T00:00:00Z".parse().unwrap(),
        )
        .unwrap();
        let times = times
            .iter()
            .map(|(_, event)| event.start.to_rfc3339())
            .collect::<Vec<_>>();
        assert_eq!(
            times,
            ["2027-03-21T08:00:00+00:00", "2027-04-04T07:00:00+00:00"]
        );
        assert!(
            encode(&content, false).is_err(),
            "an atomic Graph write must not discard a series"
        );
    }
}
