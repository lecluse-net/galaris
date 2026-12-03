//! Historical Markdown tables, with the original per-table padding budget.
//!
//! The older Python contract is markdown-it-py 4.2.0's table rule (MIT).
//! Use the Rust crate's table nodes for rendering, but check a row before
//! constructing its empty cells. A row outside the table starts normal block
//! parsing, even if a previous table used the whole padding budget.

use markdown_it::parser::{
    block::{BlockRule, BlockState},
    inline::InlineRoot,
};
use markdown_it::plugins::{
    cmark::block::{heading::HeadingScanner, list::ListScanner},
    extra::tables::{ColumnAlignment, Table, TableBody, TableCell, TableHead, TableRow, TableScanner},
};
use markdown_it::{MarkdownIt, Node};

const PAD_LIMIT: i64 = 65_536;

pub(super) fn configure(parser: &mut MarkdownIt) {
    parser.block.add_rule::<HistoricalTable>().alias::<TableScanner>()
        .before::<ListScanner>().before::<HeadingScanner>();
}

struct HistoricalTable;

fn whitespace(ch: char) -> bool {
    ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch)
}

fn row(line: &str) -> Vec<String> {
    let line = line.trim_matches(whitespace);
    let mut cells = vec![String::new()];
    let mut previous_escape = false;
    for ch in line.chars() {
        let current = cells.last_mut().expect("a table has a current cell");
        if ch == '|' && previous_escape {
            current.pop();
            current.push(ch);
        } else if ch == '|' {
            cells.push(String::new());
        } else {
            current.push(ch);
        }
        previous_escape = ch == '\\';
    }
    if cells.first().is_some_and(String::is_empty) { cells.remove(0); }
    if cells.last().is_some_and(String::is_empty) { cells.pop(); }
    cells
}

fn header(state: &BlockState) -> Option<(Vec<String>, Vec<ColumnAlignment>)> {
    let delimiter_line = state.line + 1;
    if delimiter_line >= state.line_max || state.line_indent(state.line) >= state.md.max_indent
        || !(0..state.md.max_indent).contains(&state.line_indent(delimiter_line))
    {
        return None;
    }
    let header = state.get_line(state.line);
    let delimiter = state.get_line(delimiter_line);
    let bytes = delimiter.as_bytes();
    if !header.contains('|') || bytes.len() < 2
        || !matches!(bytes[0], b'-' | b':' | b'|')
        || bytes[0] == b'-' && matches!(bytes[1], b' ' | b'\t')
        || !bytes.iter().all(|byte| matches!(byte, b'-' | b':' | b'|' | b' ' | b'\t'))
    {
        return None;
    }
    let delimiter = delimiter.trim_matches([' ', '\t']);
    let delimiter = delimiter.strip_prefix('|').unwrap_or(delimiter);
    let delimiter = delimiter.strip_suffix('|').unwrap_or(delimiter);
    let alignments: Vec<ColumnAlignment> = delimiter.split('|').map(|cell| {
        let cell = cell.trim_matches([' ', '\t']);
        let left = cell.starts_with(':');
        let right = cell.ends_with(':');
        let inner = cell.strip_prefix(':').unwrap_or(cell);
        let inner = if right { inner.strip_suffix(':')? } else { inner };
        (!inner.is_empty() && inner.bytes().all(|byte| byte == b'-')).then_some(match (left, right) {
            (true, true) => ColumnAlignment::Center,
            (true, false) => ColumnAlignment::Left,
            (false, true) => ColumnAlignment::Right,
            (false, false) => ColumnAlignment::None,
        })
    }).collect::<Option<_>>()?;
    let header = row(header);
    (!header.is_empty() && header.len() == alignments.len()).then_some((header, alignments))
}

fn table_row(state: &BlockState<'_, '_>, columns: usize, cells: Vec<String>) -> Node {
    let mut row = Node::new(TableRow);
    row.srcmap = state.get_map(state.line, state.line);
    let start = state.line_offsets[state.line].first_nonspace;
    let mut cells = cells.into_iter();
    for _ in 0..columns {
        let mut cell = Node::new(TableCell);
        if let Some(content) = cells.next().map(|value| value.trim_matches(whitespace).to_owned())
            && !content.is_empty()
        {
            // This migration uses the AST only to render, not to expose a
            // diagnostic position. Anchor inline positions to the source row.
            cell.children.push(Node::new(InlineRoot::new(content, vec![(0, start)])));
        }
        row.children.push(cell);
    }
    row
}

impl BlockRule for HistoricalTable {
    fn check(state: &mut BlockState) -> Option<()> {
        if state.node.is::<TableBody>() { return None; }
        header(state).map(|_| ())
    }

    fn run(state: &mut BlockState) -> Option<(Node, usize)> {
        let (heading, alignments) = header(state)?;
        let width = alignments.len();
        let first = state.line;
        let mut table = Node::new(Table { alignments });
        let mut head = Node::new(TableHead);
        head.children.push(table_row(state, width, heading));
        table.children.push(head);
        let outside = std::mem::replace(&mut state.node, Node::new(TableBody));
        let mut deficit = 0i64;
        state.line += 2;
        while state.line < state.line_max {
            if !(0..state.md.max_indent).contains(&state.line_indent(state.line))
                || state.is_empty(state.line) || state.test_rules_at_line()
            {
                break;
            }
            let cells = row(state.get_line(state.line));
            deficit += width as i64 - cells.len() as i64;
            if deficit > PAD_LIMIT { break; }
            let next = table_row(state, width, cells);
            state.node.children.push(next);
            state.line += 1;
        }
        let body = std::mem::replace(&mut state.node, outside);
        if !body.children.is_empty() { table.children.push(body); }
        let used = state.line - first;
        state.line = first;
        Some((table, used))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_row_over_the_padding_budget_remains_in_the_document() {
        let mut parser = crate::markdown_parser();
        super::super::nesting::configure(&mut parser);
        configure(&mut parser);
        let width = 257;
        let mut source = format!("|{}\n|{}\n", " h |".repeat(width), " --- |".repeat(width));
        source.push_str(&"synthetic row\n".repeat(256));
        source.push_str("outside padding\nlast paragraph line");
        let rendered = parser.parse(&source).render();
        let (table, remainder) = rendered.split_once("</table>").unwrap();
        assert_eq!(table.matches("<tr>").count(), 257);
        assert!(!table.contains("outside padding"));
        assert!(remainder.contains("<p>outside padding\nlast paragraph line</p>"));
    }
}
