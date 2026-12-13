//! Reproduce the transient HTML behind the historical Contact digest. It is
//! never a stored body. The canonical data live in metadata and identities.

use caseless::Caseless;
use serde_json::Value;

use super::{ApiError, Coordinates, Identity, clean_space, invalid};
use crate::core::editorial::safe_text;

fn safe_metadata(value: &Value) -> bool {
    match value {
        Value::String(value) => safe_text(value),
        Value::Array(values) => values.iter().all(safe_metadata),
        Value::Object(entries) => entries.values().all(safe_metadata),
        _ => true,
    }
}

fn labeled(mut value: String, label: &str) -> String {
    if !label.is_empty() {
        value.push_str(" — ");
        value.push_str(&clean_space(label));
    }
    value
}

/// The controlled list becomes a loose CommonMark list when the first
/// coordinate follows a blank line. The line breaks affect the digest.
pub(super) fn render(
    name: &str,
    identities: &[Identity],
    coordinates: &Coordinates,
    metadata: &Value,
) -> Result<(String, Vec<String>), ApiError> {
    let presentation = if name.is_empty() {
        metadata["user_id"].as_str().unwrap_or_default()
    } else {
        name
    };
    let mut rows = vec![format!("Nom affiché : {}", clean_space(presentation))];
    let mut words = vec!["contact".to_owned(), "messenger".to_owned()];
    if metadata["identities_managed"] == true {
        words.push(name.to_owned());
        for identity in identities {
            let namespace = clean_space(&identity.namespace);
            let external = clean_space(&identity.external_id);
            rows.push(labeled(format!("{namespace} : {external}"), &identity.display_name));
            words.extend([
                identity.namespace.clone(),
                identity.external_id.clone(),
                identity.display_name.clone(),
            ]);
        }
    } else {
        // Observed contacts keep their original Messenger evidence until
        // their identities are explicitly managed by the address book.
        let channel = metadata["messaging_id"].as_str().unwrap_or_default();
        let user = metadata["user_id"].as_str().unwrap_or_default();
        let account = metadata["galaris_user_id"].as_i64();
        if channel != "internal" || account.is_none() {
            rows.push(format!("Messagerie : {}", clean_space(channel)));
            rows.push(format!("Identifiant utilisateur : {}", clean_space(user)));
            words.extend([format!("messaging:{channel}"), format!("user:{user}")]);
            words.push(name.to_owned());
        }
        if let Some(id) = account {
            rows.push(format!("Compte Galaris : {id}"));
            words.push(format!("galaris_user:{id}"));
            if channel == "internal" {
                words.push(name.to_owned());
            }
        }
    }
    for phone in &coordinates.phone_numbers {
        let country = phone.country.as_deref().unwrap_or_default();
        let mut row = format!("Téléphone : {}", clean_space(&phone.number));
        if !country.is_empty() {
            row.push_str(&format!(" ({})", clean_space(country)));
        }
        rows.push(labeled(row, &phone.label));
        words.extend([phone.number.clone(), country.to_owned(), phone.label.clone()]);
    }
    for address in &coordinates.postal_addresses {
        let parts = [
            address.street.as_str(),
            address.postal_code.as_str(),
            address.city.as_str(),
            address.region.as_str(),
            address.country.as_deref().unwrap_or_default(),
        ];
        let location = parts.iter().filter(|part| !part.is_empty())
            .map(|part| clean_space(part)).collect::<Vec<_>>().join(", ");
        rows.push(labeled(format!("Adresse : {location}"), &address.label));
        words.extend(parts.map(str::to_owned));
        words.push(address.label.clone());
    }
    if !safe_metadata(metadata) || words.iter().chain(&rows).any(|word| !safe_text(word)) {
        return Err(invalid("Contact content contains credential-like material."));
    }

    let mut html = "<h1>Contact Messenger</h1><ul>".to_owned();
    let (open, close) = if coordinates.is_empty() {
        ("<li>", "</li>")
    } else {
        ("<li>\n<p>", "</p>\n</li>")
    };
    for row in rows {
        html.push_str(open);
        html.push_str(&row.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"));
        html.push_str(close);
    }
    html.push_str("</ul>");
    let mut seen = std::collections::BTreeSet::new();
    let keywords = words.iter()
        .map(|word| word.trim().chars().take(100).collect::<String>())
        .filter(|word| !word.is_empty() && seen.insert(word.chars().default_case_fold().collect::<String>()))
        .take(50)
        .collect();
    Ok((html, keywords))
}
