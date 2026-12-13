use serde_json::{Value, json};

#[derive(sqlx::FromRow)]
pub(super) struct Preview {
    language: String,
    sender_address: String,
    to_addresses: Value,
    cc_addresses: Value,
    bcc_addresses: Value,
    subject: String,
    body: String,
    html: Option<String>,
    attachment_metadata: Value,
}

impl Preview {
    pub(super) fn render(self) -> (&'static str, &'static str, String, Value) {
        let [
            language,
            title,
            approve,
            reject,
            sender,
            to,
            cc,
            bcc,
            subject,
            body,
            html,
            attachments,
            filename,
            size,
            instructions,
        ] = match self.language.trim().split('-').next() {
            Some(lang) if lang.eq_ignore_ascii_case("fr") => [
                "fr",
                "Autoriser l’envoi de ce mail ?",
                "Autoriser l’envoi",
                "Refuser",
                "Expéditeur",
                "Destinataires",
                "Copie",
                "Copie cachée",
                "Objet",
                "Contenu texte",
                "Version HTML",
                "Pièces jointes",
                "Nom",
                "Taille en octets",
                "Cette décision concerne uniquement ce mail préparé, avec ses pièces jointes. Les corps ci-dessous sont limités à 6 000 caractères chacun. Consultez le contenu complet et le résultat dans le [Journal des mails](/connection/mail). Sans réponse, aucun envoi n’a lieu. Cette demande expire après sept jours. Le journal reste disponible pour décider.",
            ],
            _ => [
                "en",
                "Allow this email to be sent?",
                "Allow sending",
                "Reject",
                "Sender",
                "Recipients",
                "Cc",
                "Bcc",
                "Subject",
                "Text content",
                "HTML version",
                "Attachments",
                "Name",
                "Size in bytes",
                "This decision applies only to this prepared email and its attachments. Each body preview below is limited to 6,000 characters. Review the full content and delivery result in the [Mail journal](/connection/mail). No reply means no sending. This request expires after seven days. You can still decide from the journal.",
            ],
        };
        let files: Vec<Value> = self
            .attachment_metadata
            .as_array()
            .into_iter()
            .flatten()
            .map(|file| json!({(filename):file["filename"],(size):file["size"]}))
            .collect();
        let data = json!({(sender):self.sender_address,(to):self.to_addresses,(cc):self.cc_addresses,
            (bcc):self.bcc_addresses,(subject):self.subject,(body):self.body,(html):self.html,(attachments):files});
        // Keep arbitrary email HTML and Markdown inside a JSON code fence.
        let preview = format!("{data:#}");
        let longest = preview
            .split(|ch| ch != '`')
            .map(str::len)
            .max()
            .unwrap_or(0);
        let fence = "`".repeat(longest + 3);
        let detail = format!("{instructions}\n\n{fence}json\n{preview}\n{fence}");
        let options = json!([{"id":"approve","label":approve,"aliases":[]},{"id":"reject","label":reject,"aliases":[]}]);
        (language, title, detail, options)
    }
}
