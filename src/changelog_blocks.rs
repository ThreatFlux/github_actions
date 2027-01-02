//! Where the blocks and the link definitions of a changelog are.

use std::ops::Range;

use pulldown_cmark::{Event, Options, Parser};

/// Where the blocks are that are in no other.
pub(super) fn outer_blocks(source: &str) -> Vec<Range<usize>> {
    let mut depth = 0_usize;
    let events = Parser::new_ext(source, Options::empty()).into_offset_iter();
    let outer = events.filter_map(|(event, range)| {
        let is_outer = depth == 0;
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
        is_outer.then_some(range)
    });
    outer.collect()
}

/// Where the link definitions are. The last one comes first.
pub(super) fn definitions(source: &str) -> Vec<Range<usize>> {
    let parser = Parser::new_ext(source, Options::empty());
    let mut definitions: Vec<_> =
        parser.reference_definitions().iter().map(|(_, link)| link.span.clone()).collect();
    definitions.sort_by_key(|span| std::cmp::Reverse(span.start));
    definitions
}

/// The end of this part without the link definitions at its end. A quote that holds
/// nothing else goes with them, and one that does stays whole.
pub(super) fn end_of_text(source: &str, definitions: &[Range<usize>], part: Range<usize>) -> usize {
    let below = definitions.iter().filter(|span| span.start >= part.start);
    let end = below.fold(part.end, |end, span| {
        let line = source[..span.start].rfind('\n').map_or(0, |end| end + 1);
        let start = match source[line..span.start].trim() {
            "" => span.start,
            marks if marks.trim_matches([' ', '>']).is_empty() => line,
            _ => return end,
        };
        let is_last = span.end <= end && source[span.end..end].trim().is_empty();
        if is_last { start } else { end }
    });
    let is_quote = |line: Option<&str>| line.is_some_and(|line| line.trim_start().starts_with('>'));
    let is_split = is_quote(source[end..].lines().next()) && is_quote(source[..end].lines().last());
    if is_split { part.end } else { end }
}
