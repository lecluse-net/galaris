use super::*;
use std::sync::LazyLock;

pub(super) static SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    let list = |limit| json!({"type":"array","maxItems":limit,"items":{"type":"string"}});
    let text = |limit| json!({"type":"string","minLength":1,"maxLength":limit});
    json!({"type":"object","required":["summary","case_analyses","conclusion"],"properties":{
        "summary":text(8000),"conclusion":text(8000),
        "strengths":list(30),"weaknesses":list(30),"improvements":list(30),
        "case_analyses":{"type":"array","maxItems":500,"items":{"type":"object",
        "required":["case_name","assessment"],"properties":{
            "case_name":text(400),"assessment":text(4000),
            "score_percent":{"anyOf":[{"type":"number","minimum":0,"maximum":100},{"type":"null"}]},
            "strengths":list(10),"weaknesses":list(10),"improvements":list(10)
        }}}
    }})
});

pub(super) fn validate(output: Value, count: usize) -> Result<Value, String> {
    static CHECK: LazyLock<jsonschema::Validator> =
        LazyLock::new(|| jsonschema::validator_for(&SCHEMA).expect("Lab analysis schema"));
    if !CHECK.is_valid(&output) || output["case_analyses"].as_array().map(Vec::len) != Some(count) {
        return Err(format!(
            "Return exactly {count} case_analyses entries in the supplied order and respect the analysis schema."
        ));
    }
    Ok(output)
}

fn bullets(value: &Value, empty: &str) -> String {
    let lines = value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("- {s}"))
        .collect::<Vec<_>>();
    if lines.is_empty() {
        format!("- {empty}")
    } else {
        lines.join("\n")
    }
}

pub(super) fn markdown(
    subject: &str,
    language: &str,
    analysis: &Value,
    results: &[ResultRow],
    semantic: bool,
) -> String {
    let dispatcher = subject == "Dispatcher";
    let fr = language == "fr";
    let title = if fr {
        format!("Analyse du benchmark {subject}")
    } else {
        format!("{subject} benchmark analysis")
    };
    let [summary, by_case, assessment] = if fr {
        ["Synthèse", "Analyse par cas", "Évaluation"]
    } else {
        ["Executive summary", "Case-by-case analysis", "Assessment"]
    };
    let labels = if fr {
        ["Forces", "Faiblesses", "Pistes d’amélioration"]
    } else {
        ["Strengths", "Weaknesses", "Improvement opportunities"]
    };
    let empty = match (dispatcher, fr) {
        (false, true) => ["Aucun élément notable."; 3],
        (false, false) => ["No notable item."; 3],
        (true, true) => [
            "Aucune force notable identifiée.",
            "Aucune faiblesse notable identifiée.",
            "Aucune amélioration nécessaire identifiée.",
        ],
        (true, false) => [
            "No notable strength identified.",
            "No notable weakness identified.",
            "No necessary improvement identified.",
        ],
    };
    let fields = ["strengths", "weaknesses", "improvements"];
    let mut sections = vec![
        format!("# {title}"),
        format!(
            "## {summary}\n\n{}",
            analysis["summary"].as_str().unwrap_or_default().trim()
        ),
    ];
    for (i, field) in fields.iter().enumerate() {
        sections.push(format!(
            "## {}\n\n{}",
            labels[i],
            bullets(&analysis[*field], empty[i])
        ));
    }
    sections.push(format!("## {by_case}"));
    for (case, result) in analysis["case_analyses"]
        .as_array()
        .into_iter()
        .flatten()
        .zip(results)
    {
        let name = if dispatcher {
            case["case_name"].as_str().unwrap_or_default().to_owned()
        } else {
            name(result)
        };
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        let score = if dispatcher {
            case["score_percent"].as_f64()
        } else if semantic {
            result.score_percent
        } else {
            None
        };
        let score = score.map_or_else(
            || "—".to_owned(),
            |v| format!("{} %", v.round_ties_even() as i32),
        );
        let mut lines = vec![
            format!("### {name}\n**Score :** {score}"),
            format!(
                "**{assessment} :** {}",
                case["assessment"].as_str().unwrap_or_default().trim()
            ),
        ];
        for (i, field) in fields.iter().enumerate() {
            lines.push(format!(
                "**{} :**\n{}",
                labels[i],
                bullets(&case[*field], empty[i])
            ));
        }
        sections.push(lines.join(if dispatcher { "\n" } else { "\n\n" }));
    }
    sections.push(format!(
        "## Conclusion\n\n{}",
        analysis["conclusion"].as_str().unwrap_or_default().trim()
    ));
    format!("{}\n", sections.join("\n\n").trim())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn benchmark_analysis_requires_every_case_and_bounds_unicode_evidence() {
        let result = json!({"summary":"Summary","conclusion":"Conclusion","case_analyses":[{"case_name":"Case","assessment":"Complete"}]});
        assert!(validate(result.clone(), 1).is_ok());
        assert!(validate(result, 2).is_err());
        let evidence = json!("é水📚abcdefghijkl");
        let preview = bounded(&evidence, 8);
        assert_eq!(preview["original_characters"], 17);
        assert_eq!(
            preview["preview"],
            "\"é水📚ab\n…[deterministic truncation]…\nl\""
        );
        assert_eq!(bounded(&evidence, 17), evidence);
    }
}
