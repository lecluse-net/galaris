//! Byte-level comparison of historical Skill publications with differently ordered YAML sets.

use granit_parser::{Event, Parser, ScalarStyle, StructureStyle, options};

struct MemberBlocks<'a> {
    start: usize,
    end: usize,
    members: Vec<&'a str>,
}

#[derive(Default)]
struct PendingSet<'a> {
    start: Option<usize>,
    end: usize,
    key_start: Option<usize>,
    members: Vec<&'a str>,
}

fn frontmatter(archive: &str) -> Option<(&str, &str)> {
    let rest = archive.strip_prefix("---\n")?;
    let mut end = 0;
    for line in rest.split_inclusive('\n') {
        if line == "---\n" {
            return Some(rest.split_at(end));
        }
        end += line.len();
    }
    None
}

fn set_blocks(yaml: &str) -> Option<Vec<MemberBlocks<'_>>> {
    if yaml.len() > super::MAX_YAML_BYTES {
        return None;
    }
    let options = options! {
        disallow_directives: true,
        emit_comments: false,
        flow_nesting_limit: 24,
        block_nesting_limit: 24,
    };
    let mut blocks = Vec::new();
    let mut active: Option<PendingSet<'_>> = None;
    let mut ended = false;
    for event in Parser::new_from_str_with_options(yaml, options).take(8193) {
        let (event, span) = event.ok()?;
        if let Some(mut set) = active.take() {
            match (event, set.key_start.take()) {
                (Event::MappingEnd, None) => {
                    if set.members.len() > 1 {
                        blocks.push(MemberBlocks {
                            start: set.start?,
                            end: set.end,
                            members: set.members,
                        });
                    }
                }
                (Event::Scalar(_, _, 0, None), None) => {
                    let before_key = yaml.get(..span.start.byte_offset()?)?;
                    set.key_start = Some(before_key.rfind('\n').map_or(0, |index| index + 1));
                    active = Some(set);
                }
                (Event::Scalar(value, ScalarStyle::Plain, 0, None), Some(start))
                    if value == "null" && span.slice(yaml) == Some("null") =>
                {
                    let value_end = span.end.byte_offset()?;
                    if yaml.as_bytes().get(value_end) != Some(&b'\n')
                        || set.start.is_some() && start != set.end
                    {
                        return None;
                    }
                    set.start.get_or_insert(start);
                    set.end = value_end + 1;
                    set.members.push(yaml.get(start..set.end)?);
                    active = Some(set);
                }
                _ => return None,
            }
        } else {
            match event {
                Event::MappingStart(StructureStyle::Block, _, Some(tag))
                    if tag.suffix_in_namespace("tag:yaml.org,2002:").as_deref() == Some("set") =>
                {
                    active = Some(PendingSet::default());
                }
                Event::StreamEnd => ended = true,
                _ => (),
            }
        }
    }
    (ended && active.is_none()).then_some(blocks)
}

/// A former SafeDumper may emit its set members in a different order. Only
/// move complete byte-identical member blocks, never re-render either file.
pub(crate) fn same_unordered_archive(expected: &str, existing: &str) -> bool {
    let (Some((left, left_body)), Some((right, right_body))) =
        (frontmatter(expected), frontmatter(existing))
    else {
        return false;
    };
    if left_body != right_body || left.len() != right.len() {
        return false;
    }
    let (Some(left_blocks), Some(right_blocks)) = (set_blocks(left), set_blocks(right)) else {
        return false;
    };
    if left_blocks.is_empty() || left_blocks.len() != right_blocks.len() {
        return false;
    }
    let (mut l, mut r) = (0, 0);
    for (mut a, mut b) in left_blocks.into_iter().zip(right_blocks) {
        let (Some(left_prefix), Some(right_prefix)) = (left.get(l..a.start), right.get(r..b.start))
        else {
            return false;
        };
        if left_prefix != right_prefix {
            return false;
        }
        a.members.sort_unstable();
        b.members.sort_unstable();
        if a.members != b.members {
            return false;
        }
        (l, r) = (a.end, b.end);
    }
    matches!((left.get(l..), right.get(r..)), (Some(left), Some(right)) if left == right)
}

#[cfg(test)]
mod tests {
    use super::same_unordered_archive;

    #[test]
    fn only_exact_members_inside_their_own_tagged_block_may_move() {
        let header = "---\nname: synthetic\ndescription: Some docs.\nflags: !!set\n";
        let mut tail = "nested:\n- !!set\n  red: null\n  blue: null\n---\nBody.\n".to_owned();
        let first = "  alpha: null\n";
        let multiline = "  ? 'long\n\n    key'\n  : null\n";
        let expected = format!("{header}{first}{multiline}{tail}");
        let reordered = format!("{header}{multiline}{first}{tail}");
        assert!(same_unordered_archive(&expected, &reordered));
        tail = tail.replace("  red: null\n  blue: null\n", "  blue: null\n  red: null\n");
        assert!(same_unordered_archive(
            &expected,
            &format!("{header}{multiline}{first}{tail}"),
        ));
        for edited in [
            reordered.replace("  alpha: null", "  alpha: note"),
            reordered.replace("  alpha: null", "  alpha: null # note"),
            reordered.replace("description: Some docs.", "description: 'Some docs.'"),
            reordered.replace("Body.\n", "Edited body.\n"),
        ] {
            assert!(!same_unordered_archive(&expected, &edited));
        }
    }
}
