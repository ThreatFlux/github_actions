//! The changelog of a version that replaces one that was merged and never tagged.

use std::ops::Range;

use pulldown_cmark::{Event, Options, Parser, Tag};
use semver::Version;

use super::{
    MAINTENANCE_ENTRY, Release,
    blocks::definitions,
    line_start,
    links::{compare_from_tag, without_compare_link},
    replace,
    section::{Section, detached, sections},
    without_blank_lines,
};

/// The subheading for entries that had none.
const CHANGED: &str = "### Changed";

/// The versions that were merged after the last tag and never got one.
pub struct Untagged<'a> {
    /// The last version that was released, and its tag.
    pub released: &'a Version,
    pub tag: &'a str,
    /// The version that is merged now.
    pub merged: &'a Version,
}

impl Untagged<'_> {
    pub(super) fn holds(&self, version: &str) -> bool {
        Version::parse(version).is_ok_and(|own| own > *self.released && own <= *self.merged)
    }

    /// `1.1.0-2026-12-31` in a heading can be 1.1.0 with a date, unless it is released.
    fn holds_section(&self, section: &Section) -> bool {
        self.holds(section.name()) && !section.is_exactly(self.released)
    }
}

/// What someone wrote in the `body` of a section, without the lines in `listed`.
///
/// A release that had no entries lists its commits. Each of those items names a
/// commit, so the same item in the notes of the next version says the same. Any
/// other text stays, whatever it looks like. Empty if readers see nothing of it.
fn written(body: &str, listed: &[&str]) -> String {
    let lines = Lines::find(body, listed);
    let mut kept: Vec<&str> = Vec::new();
    // Where the last heading is, as long as nothing else is kept below it.
    let mut heading = Some(0);
    let mut emptied = false;
    let mut at = 0;
    for line in body.split_inclusive('\n') {
        let start = at;
        at += line.len();
        if lines.headings.contains(&start) {
            kept.truncate(heading.filter(|_| emptied).unwrap_or(kept.len()));
            heading = Some(kept.len());
            emptied = false;
        } else if lines.listed.contains(&start) {
            emptied = true;
            continue;
        } else if !line.trim().is_empty() {
            heading = None;
        }
        kept.push(line);
    }
    kept.truncate(heading.filter(|_| emptied).unwrap_or(kept.len()));
    let text = without_blank_lines(&kept.concat()).to_owned();
    if shows(&text) {
        return text;
    }
    // Other sections can use a link that is defined in this one.
    let definitions = definitions(&text);
    definitions
        .iter()
        .rev()
        .map(|span| detached(&text[span.clone()]))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Whether readers see an entry in this part of a section.
fn shows(text: &str) -> bool {
    sections(&format!("## Entries\n\n{text}"), "").iter().any(Section::has_text)
}

/// Where the headings and the `listed` items of a section start. Lines that only
/// look like them, in a code block for example, are neither.
struct Lines {
    headings: Vec<usize>,
    listed: Vec<usize>,
}

impl Lines {
    fn find(body: &str, listed: &[&str]) -> Self {
        let mut lines = Self { headings: Vec::new(), listed: Vec::new() };
        let mut depth = 0_usize;
        for (event, range) in Parser::new_ext(body, Options::empty()).into_offset_iter() {
            // An item with anything more in it has more than this line.
            let is_listed = || listed.contains(&body[range.clone()].trim_end());
            match event {
                Event::Start(Tag::Heading { .. }) if depth == 0 => lines.headings.push(range.start),
                Event::Start(Tag::Item) if depth == 1 && is_listed() => {
                    lines.listed.push(range.start);
                }
                Event::Start(Tag::Paragraph) if depth == 0 && is_listed() => {
                    lines.listed.push(range.start);
                }
                _ => {}
            }
            match event {
                Event::Start(_) => depth += 1,
                Event::End(_) => depth -= 1,
                _ => {}
            }
        }
        lines
    }
}

/// All `entries`, each after a blank line, to stand below `before`. Those without
/// a subheading get one where they would be read as part of another.
fn paragraphs(entries: &[String], before: &str, newline: &str) -> String {
    let blank = newline.repeat(2);
    let mut above = before.to_owned();
    for entries in entries {
        let headings = |text: &str| Lines::find(text, &[]).headings;
        let last = headings(&above).last().map(|&start| above[start..].lines().next());
        let changed = last.map(|last| last.map(|last| last.trim_end_matches(['#', ' ', '\r'])));
        // Comments and link definitions can stand above the first subheading too.
        let first = headings(entries).first().copied().unwrap_or(entries.len());
        let title = changed.is_some_and(|last| last != Some(CHANGED)) && shows(&entries[..first]);
        let separator = if title {
            format!("{CHANGED}{blank}")
        } else if joins_block(&above, entries) {
            format!("<!-- -->{blank}")
        } else {
            String::new()
        };
        above = format!("{above}{blank}{separator}{entries}");
    }
    above.split_off(before.len())
}

/// The edits that remove these sections.
fn without_sections(
    source: &str,
    sections: &[&Section],
    newline: &str,
) -> Vec<(Range<usize>, String)> {
    let mut edits = Vec::new();
    let mut removed = 0;
    for section in sections {
        let start = section.top(source);
        let next = source.len() - source[section.end..].trim_start().len();
        // The space in front of what comes next belongs to that.
        let end = line_start(source, next).max(section.end);
        // What comes next needs a blank line, or it goes on with the text above.
        let above = source[..start].trim_end().len();
        let gap = removed != start && end < source.len() && gap_below(source, above).is_some();
        edits.push((start..end, if gap { newline.to_owned() } else { String::new() }));
        removed = end;
    }
    edits
}

/// Where the text after `end` goes on, if there is no blank line before it.
fn gap_below(source: &str, end: usize) -> Option<usize> {
    let next = source.len() - source[end..].trim_start().len();
    (end > 0 && next < source.len() && source[end..next].matches('\n').count() < 2).then_some(next)
}

/// What a release without entries lists: these notes, or that nothing changed.
fn listed_lines(notes: &str) -> Vec<&str> {
    let lines = MAINTENANCE_ENTRY.lines().chain(notes.lines()).map(str::trim_end);
    lines.filter(|line| !line.is_empty() && !line.starts_with('#')).collect()
}

/// Whether indented `entries` would belong to what stands above them, such as
/// the last item of a list. An example of a heading would turn into one there.
fn joins_block(before: &str, entries: &str) -> bool {
    if !entries.starts_with([' ', '\t']) {
        return false;
    }
    let text = format!("{before}\n\n{entries}");
    let first_line = before.len() + 2..text.len() - entries.len() + first_line_length(entries);
    let mut depth = 0_usize;
    for (event, range) in Parser::new_ext(&text, Options::empty()).into_offset_iter() {
        if depth == 0 && first_line.contains(&range.start) {
            return false;
        }
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
    }
    true
}

fn first_line_length(text: &str) -> usize {
    text.find('\n').unwrap_or(text.len())
}

/// The sections of versions that were never tagged, and the one that gets their
/// entries if there is one.
fn parted<'a>(
    sections: &'a [Section],
    untagged: &Untagged,
    next: &str,
) -> (Vec<&'a Section>, Option<&'a Section>) {
    let (stale, others): (Vec<_>, Vec<_>) =
        sections.iter().partition(|section| untagged.holds_section(section));
    let own = others.iter().find(|section| section.name() == next);
    let receiver = own.or_else(|| others.iter().find(|section| section.is_unreleased()));
    (stale, receiver.copied())
}

/// The source without lines like `Nothing yet.` around entries that move: they say
/// nothing about them.
fn without_nothing(source: &str, untagged: &Untagged, release: &Release) -> String {
    let sections = sections(source, release.tag_prefix);
    let (mut around, receiver) = parted(&sections, untagged, release.version);
    if !around.is_empty() {
        around.extend(receiver);
    }
    // The last one comes first, so that the others stay where they are.
    around.sort_by_key(|section| std::cmp::Reverse(section.heading.start));
    around.iter().fold(source.to_owned(), |text, section| section.without_nothing(&text))
}

/// Take back the sections of versions that were never tagged.
///
/// A merged proposal can turn out to have too low a version. Nobody can get that
/// version, so its entries move to the section of `next`, or to `Unreleased`, and
/// comparisons start at the last real tag. Sections of later versions that someone
/// plans stay as they are.
///
/// Also says whether the section has to list the commits beside these entries:
/// when nobody wrote about the commits that came after them.
pub(super) fn reopen(source: &str, untagged: &Untagged, release: &Release) -> (String, bool) {
    let &Release { version: next, notes, tag_prefix, .. } = release;
    let newline = if source.contains("\r\n") { "\r\n" } else { "\n" };
    let source = &without_nothing(source, untagged, release);
    let sections = sections(source, tag_prefix);
    let (mut stale, receiver) = parted(&sections, untagged, next);
    let described = receiver.is_some_and(Section::has_entries);
    let listed = listed_lines(if described { "" } else { notes });
    let entries = stale.iter().map(|section| written(section.body(source), &listed));
    let entries: Vec<String> = entries.filter(|entries| !entries.is_empty()).collect();
    let starts: Vec<usize> = stale.iter().map(|section| section.top(source)).collect();
    let gap = |end: usize| {
        let next = gap_below(source, end);
        let next = next.filter(|next| !starts.contains(&line_start(source, *next)));
        next.map_or("", |_| newline)
    };
    let mut edits = Vec::new();
    if !entries.is_empty() {
        let before = if described { receiver.map_or("", |own| own.body(source)) } else { notes };
        let moved = paragraphs(&entries, before, newline);
        if let Some(receiver) = receiver {
            // Empty subheadings that are there stay empty.
            let end = if described { receiver.end } else { receiver.heading.end };
            let end = source[..end].trim_end().len();
            edits.push((end..end, moved + gap(end)));
        } else {
            // The first of them becomes the section of `next`.
            let first = stale.remove(0);
            let end = source[..first.end].trim_end().len();
            edits.push((first.top(source)..end, format!("## [{next}]{moved}{}", gap(end))));
        }
    }
    edits.extend(without_sections(source, &stale, newline));
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut text = source.to_owned();
    for (range, new) in &edits {
        text = replace(&text, range, new);
    }
    for section in sections.iter().filter(|section| untagged.holds_section(section)) {
        text = without_compare_link(&text, section.name(), tag_prefix);
    }
    let list_commits = !described && !entries.is_empty() && !notes.trim().is_empty();
    (compare_from_tag(&text, untagged, tag_prefix), list_commits)
}
