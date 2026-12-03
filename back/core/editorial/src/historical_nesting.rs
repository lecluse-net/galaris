//! Block-level depth in the historical Python CommonMark dialect.

use std::collections::BTreeMap;

use markdown_it::parser::{
    block::{BlockParser, BlockRule, BlockState}, extset::RootExt, inline::InlineRoot,
};
use markdown_it::plugins::cmark::block::{
    self, blockquote::{Blockquote, BlockquoteScanner}, hr::HrScanner, list::ListScanner,
    paragraph::ParagraphScanner, reference::Definition,
};
use markdown_it::{MarkdownIt, Node, NodeValue, Renderer};

/// Keep the same ordered CommonMark and table rules as the live parser.
/// Only the historical containers charge the emitted opening tags against
/// the existing tokenizer's nesting budget.
pub(super) fn configure(parser: &mut MarkdownIt) {
    parser.block = BlockParser::new();
    block::code::add(parser);
    block::fence::add(parser);
    parser.block.add_rule::<Quote>().alias::<BlockquoteScanner>();
    block::hr::add(parser);
    parser.block.add_rule::<List>().alias::<ListScanner>().after::<HrScanner>();
    block::reference::add(parser);
    block::heading::add(parser);
    block::lheading::add(parser);
    parser.block.add_rule::<HistoricalParagraph>().alias::<ParagraphScanner>().after_all();
}

fn nested<R: BlockRule>(state: &mut BlockState, opening_tags: u32) -> Option<(Node, usize)> {
    let enclosing = state.level;
    state.level += opening_tags;
    let result = R::run(state);
    state.level = enclosing;
    result
}

struct Quote;

// markdown-it-py 4.2.0 measures the optional whitespace following '>'
// against its enclosing virtual tab origin, not the physical byte column.
// The Rust parser only exposes the resulting line indent, so store the
// virtual origins independently and restore them on exit from each quote.
#[derive(Debug, Default)]
struct QuoteOrigins(BTreeMap<usize, Origin>);
impl RootExt for QuoteOrigins {}

#[derive(Clone, Copy, Debug)]
struct Origin {
    start: usize,
    tab_shift: i32,
}

fn strip_marker(state: &mut BlockState, line: usize) -> (bool, Option<Origin>) {
    let source = state.src;
    let bounds = &mut state.line_offsets[line];
    let before = bounds.indent_nonspace + 1;
    let prior = state.root_ext.get::<QuoteOrigins>().and_then(|origins| origins.0.get(&line)).copied();
    let origin = prior.map_or(0, |prior| prior.tab_shift);
    let mut cursor = bounds.first_nonspace + 1;
    let bytes = source.as_bytes();
    let optional = bytes.get(cursor).copied();
    let separates = matches!(optional, Some(b' ' | b'\t'));
    let consumes = optional == Some(b' ') || optional == Some(b'\t') && (origin + before) % 4 == 3;
    if consumes { cursor += 1; }
    let start = cursor;
    let initial = before + i32::from(consumes);
    let mut column = initial;
    let adjust = i32::from(optional == Some(b'\t') && !consumes);
    while cursor < bounds.line_end {
        column += match bytes[cursor] {
            b' ' => 1,
            b'\t' => 4 - (origin + column + adjust) % 4,
            _ => break,
        };
        cursor += 1;
    }
    bounds.first_nonspace = cursor;
    bounds.indent_nonspace = column - initial;
    state.root_ext.get_or_insert_default::<QuoteOrigins>().0.insert(line, Origin {
        start, tab_shift: before + i32::from(separates),
    });
    (cursor == bounds.line_end, prior)
}

impl BlockRule for Quote {
    fn check(state: &mut BlockState) -> Option<()> {
        if state.line_indent(state.line) < 0 { return None; }
        BlockquoteScanner::check(state)
    }

    fn run(state: &mut BlockState) -> Option<(Node, usize)> {
        Self::check(state)?;
        let first = state.line;
        let mut next = first;
        let mut saved = Vec::new();
        let mut empty_inside = false;
        while next < state.line_max {
            if state.is_empty(next) { break; }
            if state.line_indent(next) >= 0 && state.get_line(next).starts_with('>') {
                let old = state.line_offsets[next].clone();
                let (empty, origin) = strip_marker(state, next);
                saved.push((next, old, Some(origin)));
                empty_inside = empty;
            } else {
                state.line = next;
                if empty_inside || state.test_rules_at_line() { break; }
                saved.push((next, state.line_offsets[next].clone(), None));
                state.line_offsets[next].indent_nonspace = -1;
            }
            next += 1;
        }
        let parent = std::mem::replace(&mut state.node, Node::new(Blockquote));
        let end = std::mem::replace(&mut state.line_max, next);
        let indent = std::mem::replace(&mut state.blk_indent, 0);
        let level = state.level;
        state.level += 1;
        state.line = first;
        state.md.block.tokenize(state);
        let consumed = state.line - first;
        state.line = first;
        state.line_max = end;
        state.blk_indent = indent;
        state.level = level;
        let origins = state.root_ext.get_or_insert_default::<QuoteOrigins>();
        for (line, previous, origin) in saved {
            state.line_offsets[line] = previous;
            match origin {
                Some(Some(origin)) => { origins.0.insert(line, origin); }
                Some(None) => { origins.0.remove(&line); }
                None => {}
            }
        }
        let mut quote = std::mem::replace(&mut state.node, parent);
        if quote.children.iter().all(|node| node.is::<Definition>()) {
            quote.replace(EmptyQuote);
        }
        Some((quote, consumed))
    }
}

struct HistoricalParagraph;

impl BlockRule for HistoricalParagraph {
    fn check(_: &mut BlockState) -> Option<()> { None }

    fn run(state: &mut BlockState) -> Option<(Node, usize)> {
        let (mut paragraph, lines) = ParagraphScanner::run(state)?;
        let range = state.line..state.line + lines;
        let Some(origins) = state.root_ext.get::<QuoteOrigins>() else { return Some((paragraph, lines)); };
        if origins.0.range(range.clone()).next().is_none() {
            return Some((paragraph, lines));
        }
        let mut content = String::new();
        let mut mapping = Vec::with_capacity(lines);
        for line in range.clone() {
            if let Some(origin) = origins.0.get(&line) {
                let bounds = &state.line_offsets[line];
                let mut start = origin.start;
                let mut column = 0;
                let indent = state.blk_indent as i32;
                while start < bounds.first_nonspace && column < indent {
                    // Whitespace here includes the list marker already
                    // consumed by the block scanner. A single physical tab
                    // can spend all of the list's indent before that marker.
                    column += if state.src.as_bytes()[start] == b'\t' {
                        4 - (origin.tab_shift + column) % 4
                    } else { 1 };
                    start += 1;
                }
                mapping.push((content.len(), start));
                for _ in indent..column { content.push(' '); }
                content.push_str(&state.src[start..bounds.line_end]);
                if line + 1 < range.end { content.push('\n'); }
            } else {
                let (body, position) = state.get_lines(line, line + 1, state.blk_indent, line + 1 < range.end);
                mapping.push((content.len(), position[0].1));
                content.push_str(&body);
            }
        }
        paragraph.children = vec![Node::new(InlineRoot::new(content, mapping))];
        Some((paragraph, lines))
    }
}

#[derive(Debug)]
struct EmptyQuote;

impl NodeValue for EmptyQuote {
    fn render(&self, node: &Node, renderer: &mut dyn Renderer) {
        // The incumbent opening token writes no separator when its next
        // token is the immediately matching close.
        renderer.cr();
        renderer.open("blockquote", &node.attrs);
        renderer.close("blockquote");
        renderer.cr();
    }
}

struct List;

impl BlockRule for List {
    fn check(state: &mut BlockState) -> Option<()> {
        ListScanner::check(state)
    }

    fn run(state: &mut BlockState) -> Option<(Node, usize)> {
        // The list and the active item each open a level before parsing the
        // item's contents. The same charge applies to every sibling item.
        nested::<ListScanner>(state, 2)
    }
}
