pub fn normalized_email(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let raw = match raw.strip_suffix('>').and_then(|name| name.split_once('<')) {
        Some((label, address))
            if !label.contains(['<', '>']) && !label.contains(char::is_control) =>
        {
            address.trim()
        }
        _ => raw,
    };
    let (local, domain) = raw.rsplit_once('@')?;
    if local.is_empty()
        || local.starts_with('.')
        || local.ends_with('.')
        || local.contains("..")
        || !local.chars().all(|ch| {
            ch.is_alphanumeric()
                || "!#$%&'*+-/=?^_`{|}~.".contains(ch)
                || (!ch.is_ascii() && !ch.is_whitespace() && !ch.is_control())
        })
    {
        return None;
    }
    let url::Host::Domain(ascii) = url::Host::parse(domain).ok()? else {
        return None;
    };
    if !ascii.contains('.')
        || ascii.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
        })
    {
        return None;
    }
    Some(format!("{local}@{}", domain.to_lowercase()))
}
