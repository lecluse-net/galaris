use super::*;
use std::sync::LazyLock;

pub(super) static SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    let list = json!({"type":"array","items":{"type":"string"}});
    let text = json!({"type":"string","minLength":1});
    json!({"type":"object","required":["summary","case_analyses","conclusion"],"properties":{
        "summary":text,"conclusion":text,
        "strengths":list,"weaknesses":list,"improvements":list,
        "case_analyses":{"type":"array","items":{"type":"object",
        "required":["case_name","assessment"],"properties":{
            "case_name":text,"assessment":text,
            "score_percent":{"anyOf":[{"type":"number","minimum":0,"maximum":100},{"type":"null"}]},
            "strengths":list,"weaknesses":list,"improvements":list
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
    fn benchmark_analysis_requires_every_case_without_truncating_the_report() {
        let result = json!({"summary":"Summary","conclusion":"Conclusion","case_analyses":[{"case_name":"Case","assessment":"Complete"}]});
        assert!(validate(result.clone(), 1).is_ok());
        assert!(validate(result, 2).is_err());
        let evidence = "é水📚".repeat(4_001);
        let case = json!({"case_name":"Case","assessment":"Complete"});
        let report =
            json!({"summary":evidence,"conclusion":"Conclusion","case_analyses":vec![case;501]});
        assert_eq!(validate(report, 501).unwrap()["summary"], evidence);
    }
}
