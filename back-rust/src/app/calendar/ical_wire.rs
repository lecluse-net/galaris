//! Assemble persisted iCalendar resources without losing folded content lines.

use std::ops::Range;

const MAX_RESOURCE_BYTES: usize = 5 * 1024 * 1024;
const MAX_COMPONENT_DEPTH: usize = 12;

#[derive(Debug)]
pub(super) struct InvalidResource;

struct Document {
    events: Vec<Range<usize>>,
    end: usize,
}

/// Wire-level scan, not an event parser. Recognize component boundaries only
/// at physical line starts, never inside a folded text or parameter value.
fn scan(content: &str) -> Result<Document, InvalidResource> {
    if content.len() > MAX_RESOURCE_BYTES {
        return Err(InvalidResource);
    }
    let mut stack: Vec<&str> = Vec::new();
    let mut events = Vec::new();
    let mut event = None;
    let mut offset = 0;
    let mut end = None;
    for physical in content.split_inclusive('\n') {
        let line = physical.trim_end_matches(['\r', '\n']);
        let start = offset;
        offset += physical.len();
        if line.is_empty() || line.starts_with([' ', '\t']) {
            if !line.is_empty() && stack.is_empty() {
                return Err(InvalidResource);
            }
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(InvalidResource);
        };
        if name.eq_ignore_ascii_case("BEGIN") {
            if end.is_some() || stack.len() >= MAX_COMPONENT_DEPTH {
                return Err(InvalidResource);
            }
            if stack.is_empty() && !value.eq_ignore_ascii_case("VCALENDAR") {
                return Err(InvalidResource);
            }
            if stack.len() == 1 && value.eq_ignore_ascii_case("VEVENT") {
                event = Some(start);
            }
            stack.push(value);
        } else if name.eq_ignore_ascii_case("END") {
            if !stack
                .pop()
                .is_some_and(|open| open.eq_ignore_ascii_case(value))
            {
                return Err(InvalidResource);
            }
            if stack.len() == 1 && value.eq_ignore_ascii_case("VEVENT") {
                events.push(event.take().ok_or(InvalidResource)?..offset);
            }
            if stack.is_empty() {
                end = Some(start);
            }
        } else if stack.is_empty() {
            return Err(InvalidResource);
        }
    }
    if !stack.is_empty() {
        return Err(InvalidResource);
    }
    Ok(Document {
        events,
        end: end.ok_or(InvalidResource)?,
    })
}

pub(super) fn join(master: String, exceptions: Vec<String>) -> Result<String, InvalidResource> {
    let document = scan(&master)?;
    if document.events.len() != 1 {
        return Err(InvalidResource);
    }
    let mut size = master.len();
    let mut output = master[..document.end].to_owned();
    for exception in exceptions {
        let document = scan(&exception)?;
        if document.events.len() != 1 {
            return Err(InvalidResource);
        }
        for event in document.events {
            size = size.checked_add(event.len()).ok_or(InvalidResource)?;
            if size > MAX_RESOURCE_BYTES {
                return Err(InvalidResource);
            }
            output.push_str(&exception[event]);
        }
    }
    output.push_str(&master[document.end..]);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_preserves_nested_alarms_and_folded_exception_lines_without_a_second_envelope() {
        let master =
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:one\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let exception = concat!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:one\r\nRECURRENCE-ID:20400101T090000Z\r\n",
            "DESCRIPTION:contents\r\n END:VEVENT\r\nBEGIN:VALARM\r\nTRIGGER:-PT15M\r\n",
            "END:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        );
        let joined = join(master.into(), vec![exception.into()]).unwrap();
        assert_eq!(scan(&joined).unwrap().events.len(), 2);
        assert_eq!(joined.matches("BEGIN:VCALENDAR").count(), 1);
        assert!(joined.contains("DESCRIPTION:contents\r\n END:VEVENT"));
        assert!(joined.contains("BEGIN:VALARM\r\nTRIGGER:-PT15M\r\nEND:VALARM"));
        assert!(join(master.into(), vec!["BEGIN:VCALENDAR\nEND:VEVENT\n".into()]).is_err());
    }
}
