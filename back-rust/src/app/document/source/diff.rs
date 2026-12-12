//! Compare historical text using the same longest contiguous match, earliest
//! old/new tie break and three context lines as the editor's Python contract.
use std::{
    collections::{HashMap, hash_map::RandomState},
    hash::BuildHasher,
    ops::Range,
};

use axum::response::IntoResponse;
use serde::Serialize;

use super::*;
use crate::core::editorial::fragment::{Profile, parse_fragment};

pub(in crate::app::document) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/documents/{document_id}/content-revisions/{revision}/diff",
        get(compare),
    )
}

#[derive(sqlx::FromRow)]
struct Current {
    revision: i32,
    content_hash: String,
    media_type: String,
    content_type: String,
    content: Option<String>,
    file_id: Option<Uuid>,
    provider_code: String,
    resource_id: String,
}

async fn compare(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap,
    Path((id, revision)): Path<(Uuid,i32)>,
) -> Result<Response, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx).await?;
    let (global, admin) = scope(&mut tx, &actor, None, true).await?;
    let previous: RevisionSnapshot = sqlx::query_as(concat!(
        include_str!("../access.sql"), include_str!("../history-detail.sql")
    ))
    .bind(id).bind(actor.user.id).bind(None::<i32>).bind(admin).bind(global)
    .bind(true).bind(revision).fetch_optional(&mut *tx).await?
    .filter(|row: &RevisionSnapshot| row.allowed).ok_or_else(denied)?;
    let metadata = previous.metadata.ok_or_else(|| {
        ApiError::new(StatusCode::NOT_FOUND, "Document content revision not found.")
    })?;
    let current: Current = sqlx::query_as(
        "SELECT revision,content_hash,media_type,content_type,content,file_id,provider_code,resource_id
         FROM public.documents WHERE id=$1"
    ).bind(id).fetch_one(&mut *tx).await?;
    let changed = metadata["content_hash"] != current.content_hash;
    let current_revision = current.revision;
    if previous.content_type.as_deref() == Some("binary") || current.content_type == "binary" {
        tx.commit().await?;
        return Ok(Json(Diff {
            revision, current_revision, binary_changed: changed, ..Default::default()
        }).into_response());
    }
    let old = read_content(&mut tx, previous.provider_code.as_deref(), previous.resource_id.as_deref(),
                           previous.content, previous.file_id).await?;
    let new = read_content(&mut tx, Some(&current.provider_code), Some(&current.resource_id),
                           current.content, current.file_id).await?;
    tx.commit().await?;
    tokio::task::spawn_blocking(move || {
        let old_html = previous.media_type.as_deref() == Some("text/html");
        let new_html = current.media_type == "text/html";
        let old = String::from_utf8(old).map_err(|_| invalid())?;
        let new = String::from_utf8(new).map_err(|_| invalid())?;
        let left = visible(&old, old_html)?;
        let right = visible(&new, new_html)?;
        if left.chars().count() + right.chars().count() > 2_000_000 {
            return Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY,
                "The selected document versions are too large to compare."));
        }
        let mut result = compare_lines(&left, &right);
        result.revision = revision;
        result.current_revision = current_revision;
        result.structure_changed = changed && (old_html || new_html);
        result.previous_html = old_html.then_some(old.as_str());
        result.current_html = new_html.then_some(new.as_str());
        Ok(Json(result).into_response())
    }).await.map_err(|_| ApiError::internal())?
}

fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid document content")
}

fn visible(text: &str, html: bool) -> Result<std::borrow::Cow<'_,str>, ApiError> {
    if !html {
        return Ok(text.into());
    }
    let legacy = text.strip_prefix(r#"<pre data-html-page="true"><code class="language-html">"#)
        .map(|code| format!(r#"<pre><code class="language-html">{code}"#));
    parse_fragment(legacy.as_deref().unwrap_or(text), Profile::Document, false)
        .and_then(|root| root.visible_text())
        .map(Into::into).map_err(|_| invalid())
}

#[derive(Default,Serialize)]
struct Diff<'a> {
    revision: i32,
    current_revision: i32,
    binary_changed: bool,
    structure_changed: bool,
    previous_html: Option<&'a str>,
    current_html: Option<&'a str>,
    additions: usize,
    deletions: usize,
    hunks: Vec<Hunk<'a>>,
}

#[derive(Serialize)]
struct Hunk<'a> {
    old_start: usize,
    new_start: usize,
    old_count: usize,
    new_count: usize,
    lines: Vec<Line<'a>>,
}

#[derive(Serialize)]
struct Line<'a> {
    kind: &'static str,
    text: &'a str,
    old_line: Option<usize>,
    new_line: Option<usize>,
}

fn split_lines(text: &str) -> Vec<&str> {
    let mut start = 0;
    let mut result = Vec::new();
    for (i,c) in text.char_indices() {
        if c=='\r' && text.as_bytes().get(i+1)==Some(&b'\n') {
            continue;
        }
        if matches!(c,'\n'|'\r'|'\x0b'|'\x0c'|'\x1c'..='\x1e'|'\u{85}'|'\u{2028}'|'\u{2029}') {
            let end=i+c.len_utf8();
            result.push(&text[start..end]);
            start=end;
        }
    }
    if start < text.len() {
        result.push(&text[start..]);
    }
    result
}

// Index entire spans, not individual lines. Repeated blank lines would
// otherwise require visiting every pair of occurrences. Hashes only locate
// candidates; the exact text comparison determines equality.
struct Sequence<'a> {
    lines: Vec<&'a str>,
    prefix: Vec<u64>,
}

const BASE: u64 = 1_000_000_007;

impl<'a> Sequence<'a> {
    fn new(text: &'a str, state: &RandomState) -> Self {
        let lines = split_lines(text);
        let mut prefix = Vec::with_capacity(lines.len()+1);
        let mut hash = 0u64;
        prefix.push(hash);
        for line in &lines {
            hash = hash.wrapping_mul(BASE).wrapping_add(state.hash_one(line));
            prefix.push(hash);
        }
        Self { lines, prefix }
    }

    fn key(&self, index: usize, n: usize, factor: u64) -> u64 {
        self.prefix[index+n].wrapping_sub(self.prefix[index].wrapping_mul(factor))
    }
}

fn longest(
    old: &Sequence<'_>, new: &Sequence<'_>, a: &Range<usize>, b: &Range<usize>,
) -> (usize,usize,usize) {
    let mut limit = a.len().min(b.len());
    if old.lines[a.start..a.start+limit] == new.lines[b.start..b.start+limit] {
        return (a.start,b.start,limit);
    }
    let mut best = (0,0,0);
    let mut starts = HashMap::new();
    let mut next = vec![None; b.len()];
    while best.2 < limit {
        let n = best.2 + (limit-best.2).div_ceil(2);
        let factor = BASE.wrapping_pow(n as u32);
        starts.clear();
        // Keep equal-key positions in ascending order for stable tie breaks.
        for j in (b.start..=b.end-n).rev() {
            next[j-b.start] = starts.insert(new.key(j,n,factor),j);
        }
        let mut found = false;
        'search: for i in a.start..=a.end-n {
            let mut candidate = starts.get(&old.key(i,n,factor)).copied();
            while let Some(j) = candidate {
                if old.lines[i..i+n] == new.lines[j..j+n] {
                    best = (i,j,n);
                    found = true;
                    break 'search;
                }
                candidate = next[j-b.start];
            }
        }
        if !found {
            limit = n-1;
        }
    }
    best
}

pub(crate) fn line_changes(before: &str, after: &str) -> (usize, usize) {
    let diff = compare_lines(before, after);
    (diff.additions, diff.deletions)
}

fn compare_lines<'a>(before: &'a str, after: &'a str) -> Diff<'a> {
    let mut diff = Diff::default();
    if before == after {
        return diff;
    }
    let seed = RandomState::new();
    let old = Sequence::new(before,&seed);
    let new = Sequence::new(after,&seed);
    let mut stack = vec![(0..old.lines.len(),0..new.lines.len())];
    let mut changes = Vec::new();
    while let Some((a,b))=stack.pop() {
        let (i,j,n)=longest(&old,&new,&a,&b);
        if n==0 {
            changes.push((a,b));
            continue;
        }
        if i+n<a.end || j+n<b.end {
            stack.push((i+n..a.end,j+n..b.end));
        }
        if i>a.start || j>b.start {
            stack.push((a.start..i,b.start..j));
        }
    }

    // Merge overlapping context around consecutive edits.
    let mut edits = changes.into_iter().peekable();
    while let Some((first,second)) = edits.peek() {
        let mut i = first.start.saturating_sub(3);
        let mut j = second.start.saturating_sub(3);
        let (old_start,new_start) = (i+1,j+1);
        let mut lines = Vec::new();
        loop {
            let Some((a,b)) = edits.next() else { break };
            for k in i..a.start {
                lines.push(Line {kind:"context",text:old.lines[k],old_line:Some(k+1),new_line:Some(j+1)});
                j+=1;
            }
            diff.deletions += a.len();
            diff.additions += b.len();
            i=a.end;
            j=b.end;
            lines.extend(a.map(|k| Line {kind:"removed",text:old.lines[k],old_line:Some(k+1),new_line:None}));
            lines.extend(b.map(|k| Line {kind:"added",text:new.lines[k],old_line:None,new_line:Some(k+1)}));
            if edits.peek().is_none_or(|(next,_)| next.start > i+6) {
                break;
            }
        }
        for _ in 0..3.min(old.lines.len()-i) {
            lines.push(Line {kind:"context",text:old.lines[i],old_line:Some(i+1),new_line:Some(j+1)});
            i+=1;
            j+=1;
        }
        diff.hunks.push(Hunk {old_start,new_start,old_count:i+1-old_start,new_count:j+1-new_start,lines});
    }
    diff
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_preserves_final_newlines_and_separates_distant_edits() {
        let diff = compare_lines("line\r\n","line");
        assert_eq!((diff.additions,diff.deletions),(1,1));
        assert_eq!(diff.hunks[0].lines[0].text,"line\r\n");
        let diff = compare_lines("a\n1\n2\n3\n4\n5\n6\n7\nb\n","1\n2\n3\n4\n5\n6\n7\nc\n");
        assert_eq!((diff.additions,diff.deletions),(1,2));
        assert_eq!(diff.hunks.len(),2);
        assert_eq!((diff.hunks[1].old_start,diff.hunks[1].new_start),(6,5));
        assert_eq!(diff.hunks[1].lines.last().unwrap().new_line,Some(8));
    }
}
