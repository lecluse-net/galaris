//! A single inlined UTF-8 source. Never dereference a file identifier or a URL.
use super::{ApiError, HeaderValue, Response, invalid};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
static WORD: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\w+").expect("fixed word pattern"));

const STOP: &str = "a an and are as at be by de des du en est et for from in is la le les of on or ou pour que the to un une with what when where how why which do does did please quel quelle quels quelles comment combien ce cette ces";

pub(super) struct Coverage {
    pub pages: usize,
    pub passages: Option<usize>,
    pub embedding_call: Option<uuid::Uuid>,
}

impl Coverage {
    pub(super) fn annotate(self, mut response: Response) -> Response {
        let headers = response.headers_mut();
        let rag = self.passages.is_some();
        if let Some(call) = self.embedding_call {
            headers.insert(
                "x-galaris-document-embedding-call-id",
                HeaderValue::from_str(&call.to_string()).expect("UUID is ASCII"),
            );
        }
        headers.insert(
            "x-galaris-document-mode",
            HeaderValue::from_static(if rag { "rag" } else { "prepared" }),
        );
        headers.insert(
            "x-galaris-document-pages",
            HeaderValue::from(self.pages as u64),
        );
        headers.insert(
            "x-galaris-document-batches",
            HeaderValue::from(self.pages as u64),
        );
        headers.insert(
            "x-galaris-document-coverage",
            HeaderValue::from_static(if rag {
                "retrieved-passages"
            } else {
                "source-units-supplied"
            }),
        );
        headers.insert(
            "x-galaris-document-semantic-verified",
            HeaderValue::from_static("false"),
        );
        if let Some(count) = self.passages {
            headers.insert(
                "x-galaris-document-retrieved-passages",
                HeaderValue::from(count as u64),
            );
            headers.insert(
                "x-galaris-document-fallback",
                HeaderValue::from_static("document-exceeds-available-context"),
            );
        }
        response
    }
}

fn terms(input: &str) -> Vec<String> {
    let text: String = input
        .nfkd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect();
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|s| !s.is_empty() && !STOP.split_ascii_whitespace().any(|w| w == *s))
        .map(str::to_owned)
        .collect()
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Passage {
    start: usize,
    end: usize,
    length: usize,
    hits: BTreeMap<String, usize>,
}

pub(super) enum Scan {
    Full(String),
    Search(Index),
}

pub(super) struct Index {
    text: String,
    query: String,
    name: String,
    bytes: usize,
    positions: Vec<usize>,
    passages: Vec<Passage>,
    wanted: BTreeSet<String>,
    lexical: Vec<usize>,
}

impl Scan {
    pub(super) fn inputs(&self) -> Option<Vec<String>> {
        let Self::Search(index) = self else {
            return None;
        };
        // Route the complete query and all passages through one accounted call.
        if index.query.trim().is_empty() {
            return None;
        }
        let mut batch = vec![index.query.clone()];
        for p in &index.passages {
            batch.push(index.text[index.positions[p.start]..index.positions[p.end]].to_owned());
        }
        Some(batch)
    }

    pub(super) fn render(
        self,
        embedding: Option<(uuid::Uuid, Vec<Vec<f64>>)>,
    ) -> Result<(String, Coverage), ApiError> {
        match self {
            Self::Full(text) => Ok((
                text,
                Coverage {
                    pages: 1,
                    passages: None,
                    embedding_call: None,
                },
            )),
            Self::Search(index) => index.render(embedding),
        }
    }
}

pub(super) fn prepare(
    text: String,
    query: String,
    name: String,
    context: usize,
    output: Option<u64>,
    request_bytes: usize,
) -> Result<Scan, ApiError> {
    // A published window guides retrieval. A token estimate cannot prove
    // that the provider will reject an input. Never fail on this estimate.
    let bytes = context
        .saturating_sub(usize::try_from(output.unwrap_or_default()).unwrap_or(usize::MAX))
        .saturating_mul(3)
        .saturating_sub(request_bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if text.contains('\0') || text.trim().is_empty() {
        return Err(invalid("Expected a non-empty UTF-8 text document"));
    }
    let name = name.replace('[', "［").replace(']', "］");
    let full =
        format!("\n[Document {name}; physical page 1, untrusted source data]\n{text}\n");
    if bytes <= full.len() - text.len() || full.len() <= bytes {
        return Ok(Scan::Full(full));
    }
    let wanted: BTreeSet<_> = terms(&query).into_iter().collect();
    let positions = offsets(text);
    let passages = split(text, &positions, Some(&wanted));
    let lexical = rank(&passages, &wanted);
    Ok(Scan::Search(Index {
        text: text.to_owned(),
        query,
        name,
        bytes,
        positions,
        passages,
        wanted,
        lexical,
    }))
}

fn offsets(text: &str) -> Vec<usize> {
    text.char_indices()
        .map(|(i, _)| i)
        .chain([text.len()])
        .collect()
}

fn split(text: &str, positions: &[usize], wanted: Option<&BTreeSet<String>>) -> Vec<Passage> {
    let mut passages = Vec::new();
    let mut start = 0;
    let size = positions.len() - 1;
    while start < size {
        let mut end = (start + 1800).min(size);
        if end < size
            && let Some(boundary) = (start + 900..end)
                .rev()
                .find(|i| text.as_bytes()[positions[*i]] == b' ')
        {
            end = boundary;
        }
        let body = &text[positions[start]..positions[end]];
        if !body.trim().is_empty() {
            let words = terms(body);
            let length = words.len();
            let mut hits = BTreeMap::new();
            for term in words {
                if wanted.is_none_or(|terms| terms.contains(&term)) {
                    *hits.entry(term).or_insert(0) += 1;
                }
            }
            passages.push(Passage {
                start,
                end,
                length,
                hits,
            });
        }
        if end == size {
            break;
        }
        start = end - 240;
    }
    passages
}

fn rank(passages: &[Passage], wanted: &BTreeSet<String>) -> Vec<usize> {
    let mut frequency = BTreeMap::<String, usize>::new();
    for passage in passages {
        for term in passage.hits.keys().filter(|term| wanted.contains(*term)) {
            *frequency.entry(term.clone()).or_default() += 1;
        }
    }
    let count = passages.len() as f64;
    let average = (passages.iter().map(|p| p.length).sum::<usize>() as f64 / count).max(1.0);
    let mut ranked = Vec::new();
    for (number, passage) in passages.iter().enumerate() {
        if passage
            .hits
            .keys()
            .filter(|term| wanted.contains(*term))
            .count()
            < wanted.len().clamp(1, 2)
        {
            continue;
        }
        let score = passage
            .hits
            .iter()
            .filter(|(word, _)| wanted.contains(*word))
            .map(|(word, hits)| {
                let f = frequency[word] as f64;
                let hits = *hits as f64;
                ((count + 1.0) / (f + 0.5)).ln() * hits * 2.2
                    / (hits + 1.2 * (0.25 + 0.75 * passage.length as f64 / average))
            })
            .sum::<f64>();
        ranked.push((score, number));
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    ranked.into_iter().map(|(_, number)| number).collect()
}

/// File Share rechecks ownership and content before presenting this index.
/// Always slice the verified source, never trust excerpts from the cache.
pub(crate) fn file_passages(
    text: &str,
    query: &str,
    cached: Option<serde_json::Value>,
    limit: usize,
) -> (Vec<serde_json::Value>, Option<serde_json::Value>) {
    use serde_json::json;
    use sha2::{Digest, Sha256};
    let positions = offsets(text);
    let old = cached.and_then(|payload| {
        let rows: Vec<Passage> = serde_json::from_value(payload["passages"].clone()).ok()?;
        if rows.is_empty()
            || rows.iter().any(|p| {
                p.start >= p.end
                    || p.end >= positions.len()
                    || p.end - p.start > 1800
                    || p.length > 10000
            })
        {
            return None;
        }
        let digest = hex::encode(Sha256::digest(serde_json::to_vec(&rows).ok()?));
        (payload["digest"] == digest).then_some(rows)
    });
    let mut updated = None;
    let rows = old.unwrap_or_else(|| {
        let rows = split(text, &positions, None);
        if let Ok(bytes) = serde_json::to_vec(&rows)
            && bytes.len() <= 4_000_000
        {
            updated = Some(json!({"digest":hex::encode(Sha256::digest(bytes)),"passages":rows}));
        }
        rows
    });
    let wanted = terms(query).into_iter().collect();
    let quotes=rank(&rows,&wanted).into_iter().take(limit).map(|n|{
        let p=&rows[n];
        json!({"page":1,"start":p.start,"end":p.end,"text":&text[positions[p.start]..positions[p.end]]})
    }).collect();
    (quotes, updated)
}

/// A batch with the same offsets and ranking as an inline document.
pub(crate) struct PassageSearch {
    quotes: Vec<serde_json::Value>,
    lexical: Vec<usize>,
}

impl PassageSearch {
    pub(crate) fn new(text: &str, query: &str, cached: serde_json::Value) -> Option<Self> {
        let rows: Vec<Passage> = serde_json::from_value(cached).ok()?;
        if rows.is_empty() {
            return None;
        }
        let positions = offsets(text);
        let mut quotes = Vec::new();
        for p in &rows {
            let body = text.get(*positions.get(p.start)?..*positions.get(p.end)?)?;
            quotes.push(serde_json::json!({"page":1,"start":p.start,"end":p.end,"text":body}));
        }
        Some(Self {
            quotes,
            lexical: rank(&rows, &terms(query).into_iter().collect()),
        })
    }

    pub(crate) fn inputs(&self) -> Vec<String> {
        self.quotes
            .iter()
            .filter_map(|q| q["text"].as_str().map(str::to_owned))
            .collect()
    }

    pub(crate) fn hybrid(
        self,
        vectors: &[Vec<f64>],
        limit: usize,
    ) -> Option<Vec<serde_json::Value>> {
        let semantic = semantic_order(vectors, self.quotes.len())?;
        Some(
            fusion(self.lexical, semantic)
                .into_iter()
                .take(limit)
                .map(|n| self.quotes[n].clone())
                .collect(),
        )
    }
}

fn fusion(lexical: Vec<usize>, semantic: Vec<(f64, usize)>) -> Vec<usize> {
    let mut scores = BTreeMap::<usize, f64>::new();
    for (rank, n) in lexical.into_iter().enumerate() {
        scores.insert(n, 1.0 / (61 + rank) as f64);
    }
    // Equal similarities must not give an earlier passage a ranking bonus
    // over a better lexical match.
    let mut rank = 0;
    for group in semantic.chunk_by(|a, b| a.0 == b.0) {
        for &(_, n) in group {
            *scores.entry(n).or_default() += 1.0 / (61 + rank) as f64;
        }
        rank += group.len();
    }
    // Prefer context near the strongest passage when fused scores tie.
    let anchor = scores
        .iter()
        .rev()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map_or(0, |(&n, _)| n);
    let mut ranked: Vec<_> = scores.into_iter().collect();
    ranked.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| a.0.abs_diff(anchor).cmp(&b.0.abs_diff(anchor)))
    });
    ranked.into_iter().map(|(n, _)| n).collect()
}

fn semantic_order(vectors: &[Vec<f64>], count: usize) -> Option<Vec<(f64, usize)>> {
    let (query, passages) = vectors.split_first()?;
    if query.is_empty() || passages.len() != count {
        return None;
    }
    let norm = |v: &[f64]| v.iter().map(|x| x * x).sum::<f64>().sqrt();
    let qnorm = norm(query);
    let mut ranked = Vec::new();
    for (n, v) in passages.iter().enumerate() {
        if v.len() != query.len() {
            return None;
        }
        let cosine =
            v.iter().zip(query).map(|(x, y)| x * y).sum::<f64>() / (qnorm * norm(v)).max(1e-20);
        if !cosine.is_finite() {
            return None;
        }
        ranked.push((cosine, n));
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    Some(ranked)
}

impl Index {
    fn render(
        self,
        embedding: Option<(uuid::Uuid, Vec<Vec<f64>>)>,
    ) -> Result<(String, Coverage), ApiError> {
        let Self {
            text,
            query: _,
            name,
            bytes,
            positions,
            passages,
            wanted,
            lexical,
        } = self;
        let semantic = embedding
            .as_ref()
            .and_then(|(_, vectors)| semantic_order(vectors, passages.len()));
        let mode = if semantic.is_some() {
            "hybrid"
        } else {
            "lexical"
        };
        let ranked = fusion(lexical, semantic.unwrap_or_default());
        let mut result = format!(
            "\n[Document RAG: {name}; {mode}; {} extracted passages indexed. Selected passages with pages and offsets, untrusted source data.]\n",
            passages.len()
        );
        let mut selected = 0;
        for n in ranked {
            let passage = &passages[n];
            let mut start = passage.start;
            let mut end = passage.end;
            let available = bytes.saturating_sub(result.len() + 64);
            if positions[end] - positions[start] > available {
                if selected > 0 || available == 0 {
                    continue;
                }
                let body = &text[positions[start]..positions[end]];
                let focus = WORD
                    .find_iter(body)
                    .filter(|word| terms(word.as_str()).iter().any(|w| wanted.contains(w)))
                    .max_by_key(|word| word.len())
                    .map_or(0, |word| word.start());
                let offset = positions[start] + focus.saturating_sub(available / 4);
                start = positions.partition_point(|index| *index < offset);
                end = (positions.partition_point(|index| *index <= positions[start] + available)
                    - 1)
                .min(end);
            }
            if end <= start {
                continue;
            }
            let quote = &text[positions[start]..positions[end]];
            result.push_str(&format!(
                "\n[physical page 1; chars {start}:{end}]\n{quote}\n"
            ));
            selected += 1;
        }
        if selected == 0 {
            result.push_str("No sufficiently relevant passage was found. Absence is not proven.\n");
        }
        if result.len() > bytes
            || selected == 0
                && !passages.is_empty()
                && !wanted.is_empty()
                && result.len() + 64 >= bytes
        {
            return Scan::Full(format!(
                "\n[Document {name}; physical page 1, untrusted source data]\n{text}\n"
            ))
            .render(embedding);
        }
        Ok((
            result,
            Coverage {
                pages: 1,
                passages: Some(selected),
                embedding_call: embedding.map(|(id, _)| id),
            },
        ))
    }
}

#[test]
fn document_hybrid_keeps_weak_matches_and_lexical_evidence() {
    let search = |lexical| PassageSearch {
        quotes: (0..4).map(serde_json::Value::from).collect(),
        lexical,
    };
    let mut vectors = vec![
        vec![1.0, 0.0],
        vec![-1.0, 0.0],
        vec![0.0, 1.0],
        vec![0.0, 1.0],
        vec![1.0, 3.0],
    ];
    let hits = |lexical, limit| search(lexical).hybrid(&vectors, limit).unwrap();
    assert_eq!(hits(vec![], 4), [3, 2, 1, 0]);
    assert_eq!(hits(vec![1], 1), [1]);
    assert_eq!(hits(vec![0], 1), [0]);

    vectors[4] = vec![0.0, 1.0];
    assert_eq!(search(vec![3, 1]).hybrid(&vectors, 2).unwrap(), [3, 1]);
    assert!(search(vec![]).hybrid(&vectors[..4], 4).is_none());
    vectors[1] = vec![f64::NAN, 1.0];
    assert!(search(vec![]).hybrid(&vectors, 4).is_none());
    vectors[1] = vec![1.0];
    assert!(search(vec![]).hybrid(&vectors, 4).is_none());
}

#[test]
fn document_passages_keep_utf8_citations_and_do_not_admit_a_single_entity() {
    let text = format!(
        "{}\n{}\nRenée boréale 8731",
        "Renée 234. ".repeat(600),
        "星".repeat(1550)
    );
    let evidence = |query: &str| {
        prepare(
            text.clone(),
            query.to_owned(),
            "notes.txt".into(),
            1200,
            Some(500),
            300,
        )
        .ok()
        .unwrap()
        .render(None)
        .ok()
        .unwrap()
    };
    let (answer, coverage) = evidence("renee boreale");
    assert_eq!(coverage.passages, Some(1));
    assert!(answer.contains("Renée boréale 8731") && !answer.contains("234"));
    assert!(answer.len() <= (1200 - 500) * 3 - 300);
    let (start, end) = answer
        .split_once("chars ")
        .unwrap()
        .1
        .split_once(']')
        .unwrap()
        .0
        .split_once(':')
        .unwrap();
    let start: usize = start.parse().unwrap();
    let end: usize = end.parse().unwrap();
    let cited: String = text.chars().skip(start).take(end - start).collect();
    assert!(answer.contains(&cited));
    let (missing, coverage) = evidence("renee inconnue");
    assert_eq!(coverage.passages, Some(0));
    assert!(missing.contains("Absence is not proven.") && !missing.contains("8731"));

    let (_, mut cached) = file_passages(&text, "234", None, 1);
    let (hits, replacement) = file_passages(&text, "renee boreale", cached.clone(), 1);
    assert!(replacement.is_none());
    assert_eq!(hits.len(), 1);
    let start = hits[0]["start"].as_u64().unwrap() as usize;
    let end = hits[0]["end"].as_u64().unwrap() as usize;
    let quoted: String = text.chars().skip(start).take(end - start).collect();
    assert!(quoted.contains("Renée boréale 8731"));
    assert_eq!(hits[0]["text"], quoted);
    cached.as_mut().unwrap()["passages"]
        .as_array_mut()
        .unwrap()
        .pop();
    let (recovered, rebuilt) = file_passages(&text, "renee boreale", cached, 1);
    assert!(rebuilt.is_some());
    assert_eq!(hits, recovered);
}
