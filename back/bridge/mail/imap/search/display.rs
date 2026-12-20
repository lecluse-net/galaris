//! Optional, bounded webmail projections. No receipt or Seen flag is created.
use super::*;
use std::collections::BTreeMap;

pub(in crate::bridge::mail) async fn unread_counts(
    settings: Settings,
    names: Vec<String>,
) -> Result<Vec<Value>, Failure> {
    #[cfg(test)]
    let trust = fixture::trust();
    #[cfg(not(test))]
    let trust = system_client().await?;
    session(settings, trust, move |wire, budget| {
        let mut rows = vec![];
        for (i, name) in names.into_iter().enumerate() {
            let cmd = format!("STATUS {} (UNSEEN)", quoted(&name)?);
            command(wire, budget, &format!("S{i}"), &cmd, |line, _| {
                let Some(rest) = line.strip_prefix(b"* STATUS ") else { return Ok(()) };
                let Some((folder, rest)) = atom(rest) else { return Ok(()) };
                if folder != name.as_bytes() { return Ok(()); }
                if let Some(count) = rest.trim_ascii().to_ascii_uppercase()
                    .strip_prefix(b"(UNSEEN ").and_then(|v| v.strip_suffix(b")"))
                    .and_then(|v| std::str::from_utf8(v).ok()?.parse::<u32>().ok()) {
                    rows.push(json!({"name":name, "unread":count}));
                }
                Ok(())
            })?;
        }
        Ok(rows)
    }).await
}

// Ask for a small prefix of each authorized UID in one round trip. Ignore
// incomplete MIME structures instead of displaying raw boundaries or base64.
pub(super) fn previews(wire: &mut Wire, budget: &mut usize, rows: &mut [Value]) -> Result<(), Failure> {
    let mut positions = BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        let id = identity(row["ref"].as_str().ok_or(Failure::Unavailable)?)?;
        positions.insert(id.uid, index);
    }
    let ids = positions.keys().map(u32::to_string).collect::<Vec<_>>().join(",");
    write_command(wire, "V1", &format!("UID FETCH {ids} (UID BODY.PEEK[]<0.3072>)"))?;
    loop {
        let line = read_line(wire, budget)?;
        if let Some(status) = tagged(&line, b"V1") {
            return if status.eq_ignore_ascii_case(b"OK") { Ok(()) } else { Err(Failure::Unavailable) };
        }
        let Some((head, len)) = literal_size(&line) else { continue };
        if len > 3072 || len > *budget { return Err(Failure::Unavailable); }
        let mut raw = vec![0; len];
        wire.read_exact(&mut raw)?;
        *budget -= len;
        let tail = read_line(wire, budget)?;
        let head = head.to_ascii_uppercase();
        let Some(fields) = head.strip_suffix(b"BODY[]<0>") else { continue };
        let fields = format!("{} {}", String::from_utf8_lossy(fields), String::from_utf8_lossy(&tail));
        let fields = fields.to_ascii_uppercase();
        let Some((_, rest)) = fields.split_once(" FETCH (") else { continue };
        let mut fields = rest.trim_end_matches(')').split_ascii_whitespace();
        if fields.next() != Some("UID") { continue; }
        let Some(index) = fields.next().and_then(|s| s.parse::<u32>().ok()).and_then(|n| positions.remove(&n)) else { continue };
        if fields.next().is_some() { continue; }
        if let Some(message) = mail_parser::MessageParser::default().parse(&raw)
            && let Some(text) = message.body_text(0)
        {
            rows[index]["preview"] = Value::String(text.split_whitespace().take(80)
                .collect::<Vec<_>>().join(" ").chars().take(200).collect());
        }
    }
}
