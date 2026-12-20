//! Dataset summary freshness follows core.util.resource_summary on canonical JSON.
use super::*;
use std::collections::HashMap;

pub(super) async fn pending(
    db: &mut PgConnection,
    row: &Dataset,
    normalized: String,
) -> Result<bool, ApiError> {
    refresh_pending(
        db,
        row.id,
        row.summary_content.as_deref(),
        &row.summary_media_type,
        normalized,
    )
    .await
}

/// Document metadata changes and Data edits both refresh the source projection.
pub(in crate::app::document) async fn refresh_pending(
    db: &mut PgConnection,
    id: Uuid,
    summary: Option<&str>,
    media_type: &str,
    normalized: String,
) -> Result<bool, ApiError> {
    let mut settings = crate::core::params::stored_values_in(&mut *db, &[
        "DREAM_RESOURCE_SUMMARY_MIN_CHARS", "DREAM_RESOURCE_SUMMARY_MIN_CHANGED_CHARS",
    ]).await?;
    let threshold = summary_threshold(settings.remove("DREAM_RESOURCE_SUMMARY_MIN_CHARS").flatten());
    if normalized.chars().count() <= threshold {
        return Ok(false);
    }
    let (generated, baseline, size): (bool, Option<String>, i64) = sqlx::query_as(
        "SELECT summary_generated, CASE WHEN summary_generated THEN summary_source_text END,
                summary_size_bytes FROM public.documents WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&mut *db)
    .await?;
    let present = match summary {
        None => size > 0,
        Some(text) if media_type == "text/plain" => !text.trim().is_empty(),
        Some(html) => !super::super::summary_source::editorial_text(html)
            .map_err(invalid)?
            .trim()
            .is_empty(),
    };
    if !present || !generated {
        return Ok(!present);
    }
    let Some(previous) = baseline else {
        return Ok(true);
    };
    let minimum = settings.remove("DREAM_RESOURCE_SUMMARY_MIN_CHANGED_CHARS")
        .flatten()
        .and_then(|value| value.parse().ok())
        .unwrap_or(100);
    tokio::task::spawn_blocking(move || changed(&previous, &normalized, minimum))
        .await
        .map_err(|_| ApiError::internal())
}

fn changed(before: &str, after: &str, minimum: usize) -> bool {
    if before == after {
        return false;
    }
    let previous = before.chars().count();
    let current = after.chars().count();
    if previous.abs_diff(current) >= minimum {
        return true;
    }
    let prefix = before
        .chars()
        .zip(after.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let suffix = before
        .chars()
        .rev()
        .zip(after.chars().rev())
        .take(previous.min(current) - prefix)
        .take_while(|(a, b)| a == b)
        .count();
    let middle = |s: &str, n: usize| {
        s.chars()
            .skip(prefix)
            .take(n - prefix - suffix)
            .collect::<Vec<_>>()
    };
    let left = middle(before, previous);
    let right = middle(after, current);
    let size = left.len().max(right.len());
    if size < minimum {
        return false;
    }
    let required = size - minimum + 1;
    let aligned = if previous == current {
        left.iter().zip(&right).filter(|(a, b)| a == b).count()
    } else {
        nearby(&left, &right, required)
    };
    aligned < required && !matching_blocks(&left, &right, required)
}

fn nearby(mut old: &[char], mut new: &[char], mut required: usize) -> usize {
    let mut matched = 0;
    while required > 0 && old.len().min(new.len()) >= required {
        if old[0] == new[0] {
            matched += 1;
            required -= 1;
        } else {
            let anchor = 8.min(old.len()).min(new.len());
            let find = |haystack: &[char], needle: &[char]| {
                haystack[1..257.min(haystack.len())]
                    .windows(anchor)
                    .position(|part| part == &needle[..anchor])
                    .map(|index| index + 1)
            };
            let inserted = find(new, old);
            let deleted = find(old, new);
            if let Some(n) = inserted.filter(|&n| deleted.is_none_or(|d| n <= d)) {
                new = &new[n..];
                continue;
            }
            if let Some(n) = deleted {
                old = &old[n..];
                continue;
            }
        }
        old = &old[1..];
        new = &new[1..];
    }
    matched
}

// SequenceMatcher's earliest longest common blocks, with its automatic
// exclusion of popular characters as anchors on long inputs.
fn matching_blocks(old: &[char], new: &[char], mut required: usize) -> bool {
    let mut positions = HashMap::<char, Vec<usize>>::new();
    for (j, &ch) in new.iter().enumerate() {
        positions.entry(ch).or_default().push(j);
    }
    if new.len() >= 200 {
        positions.retain(|_, indices| indices.len() <= new.len() / 100 + 1);
    }
    // Avoid quadratic work under the writer lock for adversarial input.
    // If exhausted, mark the generated summary for refresh.
    let mut remaining = 16_000_000usize;
    let mut ranges = vec![(0..old.len(), 0..new.len())];
    let mut runs = vec![0usize; new.len() + 1];
    let mut stamps = vec![0usize; new.len() + 1];
    let mut stamp = 0;
    while let Some((a, b)) = ranges.pop() {
        let (mut x, mut y, mut len) = (a.start, b.start, 0);
        stamp += 1;
        for i in a.clone() {
            stamp += 1;
            if remaining == 0 {
                return false;
            }
            remaining -= 1;
            let Some(indices) = positions.get(&old[i]) else {
                continue;
            };
            let lo = indices.partition_point(|&j| j < b.start);
            let hi = indices.partition_point(|&j| j < b.end);
            if hi - lo > remaining {
                return false;
            }
            remaining -= hi - lo;
            for &j in indices[lo..hi].iter().rev() {
                let k = if stamps[j] == stamp - 1 {
                    runs[j] + 1
                } else {
                    1
                };
                runs[j + 1] = k;
                stamps[j + 1] = stamp;
                if k > len || (k == len && i + 1 - k == x) {
                    (x, y, len) = (i + 1 - k, j + 1 - k, k);
                }
            }
        }
        while x > a.start && y > b.start && old[x - 1] == new[y - 1] {
            x -= 1;
            y -= 1;
            len += 1;
        }
        while x + len < a.end && y + len < b.end && old[x + len] == new[y + len] {
            len += 1;
        }
        if len == 0 {
            continue;
        }
        if len >= required {
            return true;
        }
        required -= len;
        if x > a.start && y > b.start {
            ranges.push((a.start..x, b.start..y));
        }
        if x + len < a.end && y + len < b.end {
            ranges.push((x + len..a.end, y + len..b.end));
        }
    }
    false
}

#[test]
fn dataset_refresh_threshold_counts_unicode_edits_and_repeated_values() {
    let baseline = "é".repeat(1024);
    let revised = format!("ø{}ø", "é".repeat(1022));
    assert!(!changed(&baseline, &revised, 3));
    assert!(changed(&baseline, &revised, 2));
    assert!(!changed("abcde", "bcdea", 2));
    assert!(changed("abcde", "bcdea", 1));
    let inserted = format!("a{baseline}bc");
    assert!(!changed(&baseline, &inserted, 4));
    assert!(changed(&baseline, &inserted, 3));
}
