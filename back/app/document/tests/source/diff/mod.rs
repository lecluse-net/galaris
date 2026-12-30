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
