//! Consent is checked by the owner before opening the connection. Fetch one
//! matching UID only, with the read-only flag and a preflight byte limit.
use super::*;
use mail_parser::{MessageParser, MimeHeaders, PartType};

static LARGE_MESSAGE: Semaphore = Semaphore::const_new(1);

#[derive(Clone, PartialEq, Eq)]
pub(in crate::bridge::mail) struct Body {
    pub(in crate::bridge::mail) reference: String,
    mailbox: String,
    validity: u32,
    uid: u32,
    start: usize,
    limit: usize,
    maximum: usize,
    max_attachment: usize,
    prefix: String,
    webmail: bool,
}

impl Body {
    pub(in crate::bridge::mail) fn for_webmail(mut self) -> Self {
        self.webmail = true;
        self
    }

    pub(in crate::bridge::mail) fn new(
        args: Value,
        settings: &Value,
        prefix: String,
    ) -> Result<Self, Failure> {
        let body = Self::browser(args, settings, prefix)?;
        if !body.mailbox.eq_ignore_ascii_case("INBOX") {
            return Err(Failure::Configuration);
        }
        Ok(body)
    }

    pub(in crate::bridge::mail) fn allowed(&self, folders: &[String]) -> bool {
        folders.is_empty() || folders.iter().any(|name| same(name, &self.mailbox))
    }

    pub(in crate::bridge::mail) fn attachment(
        &self,
        bytes: &[u8],
        part: &str,
        maximum: usize,
    ) -> Result<Vec<u8>, Failure> {
        attachment(bytes, part, maximum.min(self.max_attachment))
    }

    // Human browsing has its own management scope and folder allowlist.
    // Autonomous processing above remains restricted to the inbox.
    pub(in crate::bridge::mail) fn browser(
        args: Value,
        settings: &Value,
        prefix: String,
    ) -> Result<Self, Failure> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            message_ref: String,
            body_offset: Option<i64>,
            body_limit: Option<i64>,
        }
        let input: Request = serde_json::from_value(args).map_err(|_| Failure::Configuration)?;
        let id = identity(&input.message_ref)?;
        if id.mailbox.is_empty()
            || id.mailbox.chars().count() > 512
            || id.mailbox.chars().any(char::is_control)
        {
            return Err(Failure::Configuration);
        }
        let megabytes = |name: &str, default: u64, limit: u64| match &settings[name] {
            Value::Null => Ok(default),
            Value::String(s) if s.trim().is_empty() => Ok(default),
            v => v
                .as_u64()
                .or_else(|| v.as_str()?.trim().parse().ok())
                .filter(|n| (1..=limit).contains(n))
                .ok_or(Failure::Configuration),
        };
        Ok(Self {
            reference: input.message_ref,
            mailbox: id.mailbox,
            validity: id.uid_validity,
            uid: id.uid,
            start: input.body_offset.unwrap_or(0).max(0) as usize,
            limit: input.body_limit.unwrap_or(20000).clamp(1, 50000) as usize,
            maximum: megabytes("max_total_attachment_mb", 20, 50)? as usize * 1024 * 1024
                + 1_000_000,
            max_attachment: megabytes("max_attachment_mb", 10, 25)? as usize * 1024 * 1024,
            prefix,
            webmail: false,
        })
    }
}

pub(in crate::bridge::mail) async fn read(
    settings: Settings,
    body: Body,
) -> Result<Value, Failure> {
    read_with(settings, body, |body, flags, bytes| {
        detail(body, flags, &bytes)
    })
    .await
}

pub(in crate::bridge::mail) async fn read_with<T: Send + 'static>(
    settings: Settings,
    body: Body,
    decode: impl FnOnce(&Body, &str, Vec<u8>) -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    #[cfg(test)]
    let trust = fixture::trust();
    #[cfg(not(test))]
    let trust = system_client().await?;
    let permit = timeout(TOTAL_TIMEOUT, LARGE_MESSAGE.acquire())
        .await
        .map_err(|_| Failure::Timeout)?
        .map_err(|_| Failure::Unavailable)?;
    session(settings, trust, move |wire, budget| {
        let _hold = permit;
        if select(wire, budget, &body.mailbox)? != body.validity {
            return Err(Failure::Unavailable);
        }
        let mut size = None;
        command(
            wire,
            budget,
            "S1",
            &format!("UID FETCH {} (UID RFC822.SIZE)", body.uid),
            |line, _| {
                let text = std::str::from_utf8(line)
                    .map_err(|_| Failure::Unavailable)?
                    .to_ascii_uppercase();
                if !text.contains("RFC822.SIZE") {
                    return Ok(());
                }
                let fields = text
                    .split_once(" FETCH (")
                    .and_then(|(_, s)| s.strip_suffix(')'))
                    .ok_or(Failure::Unavailable)?;
                let fields = fields.split_ascii_whitespace().collect::<Vec<_>>();
                let (uid, bytes) = match fields.as_slice() {
                    ["UID", uid, "RFC822.SIZE", bytes] | ["RFC822.SIZE", bytes, "UID", uid] => {
                        (uid, bytes)
                    }
                    _ => return Err(Failure::Unavailable),
                };
                let n = number(bytes.as_bytes())? as usize;
                if number(uid.as_bytes())? != body.uid
                    || n > body.maximum
                    || size.replace(n).is_some()
                {
                    return Err(Failure::Unavailable);
                }
                Ok(())
            },
        )?;
        let size = size.ok_or(Failure::Unavailable)?;
        *budget += size;
        let (flags, bytes) = fetch(wire, budget, "B1", body.uid, Some(size))?;
        decode(&body, &flags, bytes)
    })
    .await
}

fn attachment(bytes: &[u8], part: &str, maximum: usize) -> Result<Vec<u8>, Failure> {
    let index = part
        .strip_prefix("part-")
        .and_then(|n| n.parse::<usize>().ok())
        .and_then(|n| n.checked_sub(1))
        .filter(|n| format!("part-{}", n + 1) == part)
        .ok_or(Failure::Configuration)?;
    let message = MessageParser::default()
        .parse(bytes)
        .ok_or(Failure::Unavailable)?;
    if message.parts.len() > 500
        || message
            .parts
            .iter()
            .any(|p| matches!(&p.body, PartType::Message(_)))
    {
        return Err(Failure::Unavailable);
    }
    let item = message.parts.get(index).ok_or(Failure::Configuration)?;
    if matches!(&item.body, PartType::Multipart(_))
        || !(item
            .content_disposition()
            .is_some_and(|c| c.is_attachment())
            || item.attachment_name().is_some()
            || item.content_id().is_some() && item.content_type().is_some_and(|t| t.ctype().eq_ignore_ascii_case("image")))
        || item.contents().len() > maximum
    {
        return Err(Failure::Configuration);
    }
    Ok(item.contents().to_vec())
}

fn detail(body: &Body, flags: &str, bytes: &[u8]) -> Result<Value, Failure> {
    let message = MessageParser::default()
        .parse(bytes)
        .ok_or(Failure::Unavailable)?;
    if message.parts.len() > 500 {
        return Err(Failure::Unavailable);
    }
    let mut result = summary(bytes, &body.mailbox, body.validity, body.uid, flags)?;
    let mut plain = Vec::new();
    let mut html = Vec::new();
    let mut attachments = Vec::new();
    for (index, part) in message.parts.iter().enumerate() {
        match &part.body {
            PartType::Multipart(_) => continue,
            PartType::Message(_) => return Err(Failure::Unavailable),
            _ => {}
        }
        let mime = part
            .content_type()
            .and_then(|c| Some(format!("{}/{}", c.ctype(), c.subtype()?)))
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_else(|| "text/plain".into());
        if part
            .content_disposition()
            .is_some_and(|c| c.is_attachment())
            || part.attachment_name().is_some()
            || body.webmail && mime.starts_with("image/") && part.content_id().is_some()
        {
            let id = format!("part-{}", index + 1);
            let name = part
                .attachment_name()
                .unwrap_or_default()
                .trim()
                .chars()
                .take(255)
                .map(|c| {
                    if c.is_control() || matches!(c, '/' | '\\') {
                        '_'
                    } else {
                        c
                    }
                })
                .collect::<String>();
            let filename = if matches!(name.as_str(), "" | "." | "..") {
                format!("{id}.bin")
            } else {
                name
            };
            let encoded = filename
                .bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                        (b as char).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect::<String>();
            let uri = format!(
                "{}attachment/{}/{id}/{encoded}",
                body.prefix, body.reference
            );
            attachments.push(json!({"part_id":id,"filename":filename,"uri":uri,"media_type":mime,
                "size":part.contents().len(),"content_id":part.content_id().map(|s|format!("<{s}>"))}));
        } else if mime == "text/plain" {
            plain.push(part.text_contents().unwrap_or_default());
        } else if mime == "text/html" {
            html.push(part.text_contents().unwrap_or_default());
        }
    }
    // Never project raw HTML to agent tools or to file summaries.
    if body.webmail && body.start == 0 && !html.is_empty()
        && html.iter().map(|s| s.len()).sum::<usize>() <= 2_000_000
    {
        result["html_body"] = Value::String(html.join("\n"));
    }
    let (text, format) = if !plain.is_empty() {
        (plain.join("\n\n"), "plain")
    } else if !html.is_empty() {
        (html_text(&html.join("\n"))?, "html-converted")
    } else {
        (String::new(), "empty")
    };
    let text = text.replace('\0', "");
    let text = text.trim();
    let total = text.chars().count();
    let start = body.start.min(total);
    let end = (start + body.limit).min(total);
    let page = text
        .chars()
        .skip(start)
        .take(end - start)
        .collect::<String>();
    let safe = |s: &str| {
        s.chars()
            .take(2000)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>()
            .trim()
            .to_owned()
    };
    let recipients = |value: Option<&mail_parser::Address<'_>>| {
        value
            .into_iter()
            .flat_map(|x| x.iter())
            .filter_map(|x| x.address())
            .take(100)
            .map(|s| safe(s).chars().take(320).collect::<String>())
            .collect::<Vec<_>>()
    };
    let references = safe(message.header_raw("References").unwrap_or_default());
    let fields = json!({"body_start":start,"body_end":end,"body_total":total,
        "body":page,"body_format":format,"attachments":attachments,
        "next_body_offset":(end<total).then_some(end),"untrusted_content":true,
        "cc_addresses":recipients(message.cc()),"reply_to_addresses":recipients(message.reply_to()),
        "in_reply_to":message.header_raw("In-Reply-To").map(safe).filter(|s|!s.is_empty()),
        "references":references.split_whitespace().take(100).collect::<Vec<_>>()});
    result
        .as_object_mut()
        .ok_or(Failure::Unavailable)?
        .extend(fields.as_object().ok_or(Failure::Unavailable)?.clone());
    Ok(result)
}

fn html_text(html: &str) -> Result<String, Failure> {
    use scraper::{Html, Node};
    if html.len() > 2_000_000 {
        return Err(Failure::Unavailable);
    }
    let document = Html::parse_fragment(html);
    let mut stack = vec![(document.tree.root(), false)];
    let mut text = String::new();
    while let Some((node, leave)) = stack.pop() {
        match node.value() {
            Node::Element(el) => {
                let tag = el.name();
                if matches!(tag, "style" | "script" | "noscript" | "svg") {
                    continue;
                }
                if matches!(tag, "p" | "div" | "li" | "tr")
                    || (!leave && matches!(tag, "br" | "hr"))
                {
                    text.push('\n')
                }
                if leave {
                    continue;
                }
                stack.push((node, true));
            }
            Node::Text(s) => text.push_str(s),
            _ => {}
        }
        stack.extend(node.children().rev().map(|n| (n, false)));
    }
    let mut result = String::new();
    for c in text.chars() {
        match c {
            '\r' => {}
            '\n' if result.ends_with("\n\n") => {}
            ' ' | '\t' if result.ends_with(' ') => {}
            '\t' => result.push(' '),
            _ => result.push(c),
        }
    }
    Ok(result)
}

#[cfg(test)]
mod attachment_tests {
    use super::*;
    #[test]
    fn only_the_web_reader_receives_original_html() {
        let wire = b"Content-Type: text/html; charset=utf-8\r\n\r\n<p>Hello</p>";
        let reference = format!("m1_{}",URL_SAFE_NO_PAD.encode(br#"{"mailbox":"INBOX","uid_validity":1,"uid":2}"#));
        let body = Body::new(json!({"message_ref":reference}),&json!({}),String::new()).unwrap();
        assert!(detail(&body,"",wire).unwrap().get("html_body").is_none());
        let shown = detail(&body.for_webmail(),"",wire).unwrap();
        assert_eq!(shown["html_body"],"<p>Hello</p>");
        assert_eq!(shown["body"],"Hello");
    }

    #[test]
    fn exact_attachment_never_projects_the_message_text_or_an_oversize_part() {
        let wire=b"Content-Type: multipart/mixed; boundary=test\r\n\r\n--test\r\nContent-Type: text/plain\r\n\r\nsecret body\r\n--test\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=demo.bin\r\nContent-Transfer-Encoding: base64\r\n\r\naGk=\r\n--test--\r\n";
        assert_eq!(attachment(wire, "part-3", 2).unwrap(), b"hi");
        for invalid in ["part-1", "part-2", "part-03", "part-4"] {
            assert!(attachment(wire, invalid, 100).is_err());
        }
        assert!(attachment(wire, "part-3", 1).is_err());
    }
}
