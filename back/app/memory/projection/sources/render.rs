//! Preserve rich fields from their canonical editor. Text fields are escaped
//! separately, so a report cannot introduce markup into profile headings.
use super::{Draft, ProjectionError};
use crate::core::editorial::{
    fragment::{Profile, normalize_fragment, parse_fragment},
    redact_secrets, safe_text,
};
use caseless::Caseless;
use serde_json::{Value, json};

const EMPTY: &str = "Non renseigné.";
const HIDDEN: &str = "[contenu sensible retiré]";

fn text(v: &Value, max: usize) -> String {
    let raw = match v {
        Value::String(s) => s.trim().to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    if raw.is_empty() {
        return EMPTY.into();
    }
    let Some(s) = redact_secrets(&raw) else {
        return HIDDEN.into();
    };
    if let Some((pos, _)) = s.char_indices().nth(max) {
        format!("{}\n\n[contenu tronqué]", s[..pos].trim_end())
    } else {
        s
    }
}
fn inline(v: &Value) -> String {
    text(v, 500).split_whitespace().collect::<Vec<_>>().join(" ")
}
fn name(v: &Value) -> String {
    let display = [inline(&v["first_name"]), inline(&v["last_name"])]
        .into_iter()
        .filter(|part| part != EMPTY)
        .collect::<Vec<_>>()
        .join(" ");
    if display.is_empty() {
        format!("Agent #{}", v["id"])
    } else {
        display
    }
}
fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
struct Html(String);
impl Html {
    fn new(title: &str, note: &str) -> Self {
        Self(format!(
            "<h1>{}</h1><blockquote><p>{}</p></blockquote>",
            escape(title),
            escape(note)
        ))
    }
    fn heading(&mut self, title: &str) {
        self.0.push_str(&format!("<h2>{title}</h2>"));
    }
    fn bullets(&mut self, title: &str, fields: &[(&str, &Value)]) {
        self.heading(title);
        self.0.push_str("<ul>");
        for (label, v) in fields {
            let value = inline(v);
            let value = if value == EMPTY {
                format!("<em>{EMPTY}</em>")
            } else {
                escape(&value)
            };
            self.0
                .push_str(&format!("<li><strong>{label} :</strong> {value}</li>"));
        }
        self.0.push_str("</ul>");
    }
    fn fragment(&mut self, v: &Value, limit: usize) {
        let s = text(v, limit);
        if s == EMPTY {
            self.0.push_str("<p><em>Non renseigné.</em></p>");
            return;
        }
        if s.starts_with('<')
            && !s.ends_with("[contenu tronqué]")
            && let Ok(html) = normalize_fragment(&s, Profile::RichText, true)
        {
            self.0.push_str(&html);
        } else {
            self.0.push_str(&format!("<p>{}</p>", escape(&s)));
        }
    }
    fn dates(&mut self, v: &Value) {
        self.bullets(
            "Repères",
            &[("Créé le", &v["created_at"]), ("Mis à jour le", &v["updated_at"])],
        );
    }
    fn finish(self) -> Result<(String, String), ProjectionError> {
        let html =
            normalize_fragment(&self.0, Profile::RichText, true).map_err(|_| ProjectionError::Conflict)?;
        let visible = parse_fragment(&html, Profile::RichText, true)
            .and_then(|f| f.visible_text())
            .map_err(|_| ProjectionError::Conflict)?;
        if !safe_text(&visible) || !safe_text(&html) {
            return Err(ProjectionError::Conflict);
        }
        Ok((html, visible))
    }
}
pub(super) fn profile(id: i32, v: &Value) -> Result<Draft, ProjectionError> {
    let title = format!("Profil agent — {}", name(v));
    let code = inline(&v["code"]).chars().default_case_fold().collect::<String>();
    let mut body = Html::new(
        &title,
        "Projection générée automatiquement depuis la fiche Agent de Galaris. La fiche Agent reste la source de vérité.",
    );
    body.bullets(
        "Identité",
        &[
            ("ID Galaris", &v["id"]),
            ("Code", &v["code"]),
            ("Civilité", &v["title"]),
            ("Prénom", &v["first_name"]),
            ("Nom", &v["last_name"]),
            ("Équipes", &v["teams"]),
        ],
    );
    body.bullets(
        "Fonction",
        &[
            ("Intitulé du poste", &v["job_title"]),
            ("Moteur agentique", &v["driver"]),
        ],
    );
    body.0.push_str("<h3>Fiche de poste</h3>");
    body.fragment(&v["job_description"], 100_000);
    body.heading("Personnalité");
    body.fragment(&v["personality"], 100_000);
    body.dates(v);
    let mut keywords = [
        "agent",
        "profile",
        "profil",
        "identity",
        "identité",
        "personality",
        "personnalité",
        "job",
        "poste",
    ]
    .map(String::from)
    .to_vec();
    keywords.extend([format!("agent:{id}"), format!("agent-code:{code}")]);
    Ok(Draft {
        title,
        content: body.finish()?,
        keywords,
        metadata: json!({"projection_version":2,"source_kind":"agent","agent_id":id,"agent_code":code}),
    })
}

impl Html {
    fn report(&mut self, heading: &str, v: &Value, limit: usize) {
        use pulldown_cmark::{Event, Options, Parser, html};
        self.heading(heading);
        if v.is_null() || v == "" {
            self.0.push_str("<p><em>Non renseigné.</em></p>");
            return;
        }
        let raw = text(v, limit);
        let events = Parser::new_ext(&raw, Options::ENABLE_TABLES).map(|event| match event {
            Event::Html(s) | Event::InlineHtml(s) => Event::Text(s),
            event => event,
        });
        html::push_html(&mut self.0, events);
    }

    fn list(&mut self, heading: &str, v: &Value, tools: bool) {
        self.heading(heading);
        let mut items = Vec::new();
        for entry in v
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| v.is_string())
            .take(500)
        {
            let label = escape(&text(entry, if tools { 500 } else { 2000 }));
            if tools {
                let element = format!("<li><code>{label}</code></li>");
                if !items.contains(&element) {
                    items.push(element)
                }
            } else {
                items.push(format!("<li>{label}</li>"))
            }
        }
        if items.is_empty() {
            self.0.push_str("<p><em>Non renseigné.</em></p>")
        } else {
            self.0.push_str("<ul>");
            self.0.push_str(&items.concat());
            self.0.push_str("</ul>");
        }
    }
}

pub(super) fn goal(owner: i32, v: &Value) -> Result<Draft, ProjectionError> {
    let title = format!("Objectif — {}", inline(&v["title"]));
    let mut body = Html::new(
        &title,
        "Projection générée automatiquement depuis le Goal Galaris. Le Goal reste la source de vérité.",
    );
    let referrer = match v["referrer_type"].as_str() {
        Some("AGENT") if !v["referrer"]["id"].is_null() => name(&v["referrer"]),
        Some("MESSENGER") => {
            let mut display = inline(&v["referrer_name"]);
            let platform = inline(&v["platform"]);
            if platform != EMPTY {
                display.push_str(&format!(" ({platform})"))
            }
            display
        }
        _ => EMPTY.to_owned(),
    };
    body.bullets(
        "Références",
        &[
            ("Goal UUID", &v["id"]),
            ("Agent responsable", &json!(name(&v["agent"]))),
            ("Agent ID", &json!(owner)),
            ("Demandeur", &json!(referrer)),
        ],
    );
    body.bullets(
        "État",
        &[
            ("Statut", &v["status"]),
            ("Révision source", &v["revision"]),
            ("Délai entre cycles (secondes)", &v["delay"]),
            ("Prochain cycle", &v["next_cycle_at"]),
            ("Terminé le", &v["completed_at"]),
            ("Motif de pause", &v["pause_reason"]),
        ],
    );
    body.heading("Description de l’objectif");
    body.fragment(&v["description"], 100_000);
    body.heading("Suivi courant");
    body.fragment(&v["tracking"], 30_000);
    body.report("Dernière erreur", &v["last_error"], 20_000);
    body.dates(v);
    let mut keywords = ["goal", "objectif", "tracking", "suivi"]
        .map(String::from)
        .to_vec();
    keywords.extend([
        format!("goal:{}", inline(&v["id"])),
        format!("agent:{owner}"),
        format!("status:{}", inline(&v["status"]).to_ascii_lowercase()),
    ]);
    Ok(Draft {
        title,
        content: body.finish()?,
        keywords,
        metadata: json!({"projection_version":2,"source_kind":"goal","goal_id":v["id"],"agent_id":owner,"status":v["status"],"source_revision":v["revision"]}),
    })
}

pub(super) fn cycle(owner: i32, goal: &Value, v: &Value) -> Result<Draft, ProjectionError> {
    let sequence = inline(&v["sequence"]);
    let title = format!("Cycle {sequence} — {}", inline(&goal["title"]));
    let mut body = Html::new(
        &title,
        "Compte rendu généré automatiquement depuis un cycle de Goal Galaris. Le Goal, le cycle et sa Work restent les sources de vérité.",
    );
    let work = v["work_id"].as_str().map(|id| format!("galaris://work/{id}"));
    body.bullets(
        "Références",
        &[
            ("Cycle UUID", &v["id"]),
            ("Goal UUID", &goal["id"]),
            ("Numéro de cycle", &v["sequence"]),
            ("Agent responsable", &json!(name(&goal["agent"]))),
            ("Ressource Work", &json!(work)),
            ("Libellé de Work", &v["label"]),
        ],
    );
    body.bullets(
        "État du cycle",
        &[
            ("Statut du cycle", &v["status"]),
            ("Verdict", &v["verdict"]),
            ("Statut de la Work", &v["work_status"]),
            ("Progression constatée", &v["progress_changed"]),
            ("Work terminée le", &v["work_finished_at"]),
            ("Évaluation terminée le", &v["judge_finished_at"]),
        ],
    );
    body.report("Compte rendu de progression", &v["progress_summary"], 30_000);
    body.report("Résultat de la Work", &v["result"], 100_000);
    body.list("Éléments de preuve", &v["evidence"], false);
    body.report("Motif du verdict", &v["reason"], 30_000);
    body.report("Contexte de continuation", &v["continuation_context"], 30_000);
    body.list("Outils utilisés", &v["tools"], true);
    let cost = |field: &str| json!(format!("{:.6}", v[field].as_f64().unwrap_or_default()));
    body.bullets(
        "Coûts techniques",
        &[("Work", &cost("work_cost")), ("Évaluation", &cost("judge_cost"))],
    );
    body.report("Erreur", &v["error"], 20_000);
    body.dates(v);
    let mut keywords = [
        "goal",
        "objectif",
        "cycle",
        "report",
        "compte-rendu",
        "progress",
        "progression",
    ]
    .map(String::from)
    .to_vec();
    keywords.extend([
        format!("goal:{}", inline(&goal["id"])),
        format!("goal-cycle:{}", inline(&v["id"])),
        format!("cycle:{sequence}"),
        format!("agent:{owner}"),
        format!("status:{}", inline(&v["status"]).to_ascii_lowercase()),
    ]);
    if let Some(verdict) = v["verdict"].as_str() {
        keywords.push(format!("verdict:{}", verdict.to_ascii_lowercase()));
    }
    Ok(Draft {
        title,
        content: body.finish()?,
        keywords,
        metadata: json!({"projection_version":2,"source_kind":"goal_cycle","goal_cycle_id":v["id"],"goal_id":goal["id"],"agent_id":owner,"sequence":v["sequence"],"status":v["status"],"verdict":v["verdict"],"work_id":v["work_id"]}),
    })
}

pub(super) fn procedure(id: i32, label: &str, description: &str) -> Result<Draft, ProjectionError> {
    let mut body = Html::new(
        label.trim(),
        "The canonical Process definition governs this procedure.",
    );
    if !description.trim().is_empty() {
        body.heading("Description");
        body.0.push_str(&format!("<p>{}</p>", escape(description.trim()).replace('\n', "<br>")));
    }
    Ok(Draft {
        title: format!("Procedure · {label}"),
        content: body.finish()?,
        keywords: vec!["process".into(), "procedure".into(), id.to_string(), label.into()],
        metadata: json!({"projection_version":1,"process_definition_id":id}),
    })
}

pub(super) fn result(
    id: uuid::Uuid,
    definition: i32,
    label: &str,
    output: &Value,
) -> Result<Draft, ProjectionError> {
    let mut body = Html::new(
        &format!("Process result · {label}"),
        "Private result from a successful Process run.",
    );
    body.0.push_str(&format!("<p>Run <code>{id}</code></p>"));
    body.heading("Output");
    let safe = crate::app::process::memory_output(output);
    body.0.push_str(&format!("<pre><code class=\"language-json\">{}</code></pre>", escape(&safe)));
    Ok(Draft {
        title: format!("Process result · {label}"),
        content: body.finish()?,
        keywords: vec!["process".into(), "result".into(), "success".into(), label.into(), definition.to_string()],
        metadata: json!({"projection_version":1,"process_definition_id":definition,"process_run_id":id}),
    })
}
