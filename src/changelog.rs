//! The dated changelog section of a release.
//!
//! A release pull request should show what it releases. This moves the entries
//! under `## [Unreleased]` into a section for the released version, so the
//! section is reviewed with the version and the release notes can be taken from
//! it. Only text is rewritten here; the caller reads and commits the file.

use std::{
    ops::Range,
    time::{SystemTime, UNIX_EPOCH},
};

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag};
use regex::Regex;
use semver::Version;

const SECONDS_PER_DAY: u64 = 24 * 60 * 60;

/// What the section says when there is neither an entry nor a listed commit.
const MAINTENANCE_ENTRY: &str = "### Changed\n\n- Maintenance release without functional changes.";

/// What stands before the two tags in a link to a comparison.
const COMPARE: &str = "/compare/";

/// One `##` section: its heading, what that says and where its text ends.
struct Section {
    heading: Range<usize>,
    /// The heading as readers see it, and where its source is without the marks.
    text: String,
    content: Range<usize>,
    has_link: bool,
    /// Where the plain text at the end of the heading starts, outside any mark.
    last_text: Option<usize>,
    /// The end of the last block, without link definitions below it.
    end: usize,
    has_text: bool,
    html: String,
    closed: bool,
}

impl Section {
    const fn new(heading: Range<usize>) -> Self {
        Self {
            text: String::new(),
            content: heading.end..heading.start,
            has_link: false,
            last_text: None,
            end: heading.end,
            heading,
            has_text: false,
            html: String::new(),
            closed: false,
        }
    }

    /// Take in an event, `depth` blocks deep, of this section or its heading.
    fn read(
        &mut self,
        event: &Event,
        range: Range<usize>,
        depth: usize,
        heading: Option<HeadingLevel>,
    ) {
        match heading {
            // A title ends the section, so what follows is in none.
            Some(HeadingLevel::H1) => self.closed = true,
            _ if self.closed => {}
            _ if depth == 0 => self.end = range.end,
            Some(HeadingLevel::H2) => self.read_heading(event, range, depth),
            Some(_) => {}
            None => self.read_entry(event),
        }
    }

    fn read_entry(&mut self, event: &Event) {
        match event {
            Event::Text(_) | Event::Code(_) | Event::Start(Tag::Image { .. }) => {
                self.has_text = true;
            }
            Event::Html(part) | Event::InlineHtml(part) => self.html.push_str(part),
            _ => {}
        }
    }

    fn read_heading(&mut self, event: &Event, range: Range<usize>, depth: usize) {
        // The heading itself is one deep.
        if depth > 1 || !matches!(event, Event::Text(_)) {
            self.last_text = None;
        } else if self.last_text.is_none() {
            self.last_text = Some(range.start);
        }
        match event {
            Event::Start(Tag::Heading { .. }) => return,
            Event::Start(Tag::Link { .. }) => self.has_link = true,
            Event::Text(text) | Event::Code(text) => self.text.push_str(text),
            Event::SoftBreak | Event::HardBreak => self.text.push(' '),
            _ => {}
        }
        self.content.start = self.content.start.min(range.start);
        self.content.end = self.content.end.max(range.end);
    }

    /// `1.2.3` for headings that say `[1.2.3] - 2027-01-01`, `v1.2.3: Pending`,
    /// `1.2.3 (date)` or `Version 1.2.3`.
    fn name(&self) -> &str {
        let title = self.text.trim();
        let title = match title.split_once(' ') {
            Some(("Version" | "Release", rest)) => rest.trim_start(),
            _ => title,
        };
        let ends = |at: char| at.is_whitespace() || ":,;()\u{2013}\u{2014}".contains(at);
        let name = title
            .strip_prefix('[')
            .map_or_else(|| title.split(ends).next(), |rest| rest.split(']').next())
            .unwrap_or_default();
        match name.strip_prefix('v') {
            Some(rest) if rest.starts_with(|first: char| first.is_ascii_digit()) => rest,
            _ => name,
        }
    }

    fn is_unreleased(&self) -> bool {
        self.name().eq_ignore_ascii_case("unreleased")
    }

    /// Whether anything but empty subheadings and comments is in it.
    fn has_entries(&self) -> bool {
        self.has_text || shows_something(&self.html)
    }

    /// The source of the section without its heading.
    fn body<'a>(&self, source: &'a str) -> &'a str {
        without_blank_lines(&source[self.heading.end..self.end])
    }

    /// `list` as a block to put right below the heading.
    fn list_below(&self, source: &str, list: &str) -> String {
        let newline = if source.contains("\r\n") { "\r\n" } else { "\n" };
        // Text that is there now, such as a link definition, needs a blank line.
        let below = &source[self.heading.end..];
        let gap = if below.is_empty() || below.starts_with(newline) { "" } else { newline };
        format!("{newline}{list}{newline}{gap}")
    }

    /// What to replace to give the heading a date. Only a word like `Unreleased`
    /// at its end makes way; links, emphasis and a title are not touched.
    fn date_edit(&self, source: &str, date: &str, newline: &str) -> (Range<usize>, String) {
        let status =
            Regex::new(r"(?i)[\s(:\\\u{2013}\u{2014}-]+(?:unreleased|tbd|tba|pending|planned)\)?$");
        let end = self
            .last_text
            .zip(status.ok())
            .and_then(|(at, status)| Some(at + status.find(&source[at..self.content.end])?.start()))
            .unwrap_or(self.content.end);
        let content = &source[self.content.start..end];
        let version = content.trim_start_matches('[').trim_end_matches(']').trim_start_matches('v');
        if !self.has_link && version == self.name() {
            return (self.heading.clone(), format!("## [{version}] - {date}{newline}"));
        }
        (end..self.content.end, format!(" - {date}"))
    }
}

/// Return `source` with a section for `version` dated `date`.
///
/// A section for the version that someone already dated stays as it is, and one
/// without a date gets it. Otherwise the entries under `Unreleased` move into a
/// new section. Without such entries the section lists `notes`, the commits of
/// the release as Markdown.
pub fn date_release(source: &str, version: &str, date: &str, notes: &str) -> String {
    date_section(source, version, date, notes, None)
}

/// Like `date_release`, for a version that replaces the `untagged` ones.
pub fn date_corrected_release(
    source: &str,
    untagged: &Untagged,
    version: &str,
    date: &str,
    notes: &str,
) -> String {
    let (source, list_commits) = reopen(source, untagged, version, notes);
    date_section(&source, version, date, notes, Some(list_commits))
}

/// A `correction` also completes a section that has a date. With `Some(true)` the
/// section lists the commits above the entries it has.
fn date_section(
    source: &str,
    version: &str,
    date: &str,
    notes: &str,
    correction: Option<bool>,
) -> String {
    let newline = if source.contains("\r\n") { "\r\n" } else { "\n" };
    let sections = sections(source);
    let commits = |section: &Section| {
        let silent = section.has_entries() && correction != Some(true);
        if silent { String::new() } else { section.list_below(source, &listed(notes, newline)) }
    };
    if let Some(section) = sections.iter().find(|section| section.name() == version) {
        let (range, text) = match (date_in(&section.text), correction) {
            (Some(_), None) => return source.to_owned(),
            (Some(_), _) => (section.heading.start..section.heading.start, String::new()),
            (None, _) => section.date_edit(source, date, newline),
        };
        // Brackets without a link of their own can use a comparison to link to.
        let brackets = format!("[{version}]");
        let own = text.contains(&brackets) || section.text.contains(&brackets);
        let dated = insert(source, section.heading.end, &commits(section));
        let dated = replace(&dated, &range, &text);
        return update_compare_links(&dated, version, own, newline);
    }

    let heading = format!("## [{version}] - {date}{newline}");
    let unreleased = sections.iter().find(|section| section.is_unreleased());
    let dated = match unreleased {
        // The heading goes right above the entries, which then belong to it.
        Some(section) if section.has_entries() => {
            let heading = format!("{newline}{heading}{}", commits(section));
            insert(source, section.heading.end, &heading)
        }
        _ => {
            let entries = listed(notes, newline);
            let at = unreleased.map_or_else(
                || sections.first().map_or(source.len(), |section| section.heading.start),
                |section| section.end,
            );
            let before = source[..at].trim_end();
            let after = source[at..].trim_start();
            let gap = if before.is_empty() { String::new() } else { newline.repeat(2) };
            let rest = if after.is_empty() { String::new() } else { format!("{newline}{after}") };
            format!("{before}{gap}{heading}{newline}{entries}{newline}{rest}")
        }
    };
    update_compare_links(&dated, version, true, newline)
}

/// The versions that were merged after the last tag and never got one.
pub struct Untagged<'a> {
    /// The last version that was released, and its tag.
    pub released: &'a Version,
    pub tag: &'a str,
    /// The version that is merged now.
    pub merged: &'a Version,
}

impl Untagged<'_> {
    fn holds(&self, version: &str) -> bool {
        Version::parse(version).is_ok_and(|own| own > *self.released && own <= *self.merged)
    }
}

/// What someone wrote in the `body` of a section, without the lines in `listed`.
///
/// A release that had no entries lists its commits. Each of those lines names a
/// commit, so the same line in the notes of the next version says the same. Any
/// other line stays, whatever it looks like. Empty if readers see nothing of it.
fn written(body: &str, listed: &[&str]) -> String {
    let lines: Vec<&str> = body.lines().collect();
    let mut kept: Vec<&str> = Vec::new();
    // Where the last heading is, as long as nothing else is kept below it.
    let mut heading = Some(0);
    let mut emptied = false;
    for (at, line) in lines.iter().enumerate() {
        if line.starts_with('#') {
            kept.truncate(heading.filter(|_| emptied).unwrap_or(kept.len()));
            heading = Some(kept.len());
            emptied = false;
        } else if listed.contains(&line.trim_end()) && !is_continued(&lines[at + 1..]) {
            emptied = true;
            continue;
        } else if !line.trim().is_empty() {
            heading = None;
        }
        kept.push(line);
    }
    kept.truncate(heading.filter(|_| emptied).unwrap_or(kept.len()));
    let newline = if body.contains("\r\n") { "\r\n" } else { "\n" };
    let text = without_blank_lines(&kept.join(newline)).to_owned();
    let shown = sections(&format!("## Entries\n\n{text}")).iter().any(Section::has_entries);
    if shown { text } else { String::new() }
}

/// The text without the blank lines around it. Indentation stays: it makes code.
fn without_blank_lines(text: &str) -> &str {
    let first = text.len() - text.trim_start().len();
    let line = text[..first].rfind('\n').map_or(0, |end| end + 1);
    text[line..].trim_end()
}

/// Whether the lines after a list item add to it.
fn is_continued(after: &[&str]) -> bool {
    let lazy = after.first().is_some_and(|next| !next.is_empty() && !next.starts_with(['-', '#']));
    let next = after.iter().find(|line| !line.trim().is_empty());
    lazy || next.is_some_and(|next| next.starts_with([' ', '\t']))
}

/// All `entries`, each after a blank line, to stand below `before`.
fn paragraphs<'a>(entries: &'a [String], mut before: &'a str, newline: &str) -> String {
    let blank = newline.repeat(2);
    let mut text = String::new();
    for entries in entries {
        text.push_str(&blank);
        if joins_block(before, entries) {
            text.push_str("<!-- -->");
            text.push_str(&blank);
        }
        text.push_str(entries);
        before = entries;
    }
    text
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

/// Take back the sections of versions that were never tagged.
///
/// A merged proposal can turn out to have too low a version. Nobody can get that
/// version, so its entries move to the section of `next`, or to `Unreleased`, and
/// comparisons start at the last real tag. Sections of later versions that someone
/// plans stay as they are.
///
/// Also says whether the section has to list the commits beside these entries:
/// when nobody wrote about the commits that came after them.
fn reopen(source: &str, untagged: &Untagged, next: &str, notes: &str) -> (String, bool) {
    let newline = if source.contains("\r\n") { "\r\n" } else { "\n" };
    let sections = sections(source);
    let (mut stale, others): (Vec<_>, Vec<_>) =
        sections.iter().partition(|section| untagged.holds(section.name()));
    let receiver = others
        .iter()
        .find(|section| section.name() == next)
        .or_else(|| others.iter().find(|section| section.is_unreleased()))
        .copied();
    let described = receiver.is_some_and(Section::has_entries);
    let listed: Vec<&str> = MAINTENANCE_ENTRY
        .lines()
        .chain(notes.lines().filter(|_| !described))
        .map(str::trim_end)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    let entries = stale.iter().map(|section| written(section.body(source), &listed));
    let entries: Vec<String> = entries.filter(|entries| !entries.is_empty()).collect();
    let mut edits = Vec::new();
    if !entries.is_empty() {
        let before = if described { receiver.map_or("", |own| own.body(source)) } else { notes };
        let moved = paragraphs(&entries, before, newline);
        if let Some(receiver) = receiver {
            // Empty subheadings that are there stay empty.
            let end = if described { receiver.end } else { receiver.heading.end };
            let end = source[..end].trim_end().len();
            edits.push((end..end, moved));
        } else {
            // The first of them becomes the section of `next`.
            let first = stale.remove(0);
            let end = source[..first.end].trim_end().len();
            edits.push((first.heading.start..end, format!("## [{next}]{moved}")));
        }
    }
    for section in &stale {
        let blank = source[section.end..].len() - source[section.end..].trim_start().len();
        edits.push((section.heading.start..section.end + blank, String::new()));
    }
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut text = source.to_owned();
    for (range, new) in &edits {
        text = replace(&text, range, new);
    }
    for section in sections.iter().filter(|section| untagged.holds(section.name())) {
        text = without_compare_link(&text, section.name());
    }
    let list_commits = !described && !entries.is_empty() && !notes.trim().is_empty();
    (compare_from_tag(&text, untagged, next), list_commits)
}

/// Let the comparisons of `Unreleased` and `next` start at the last tag, if they
/// start at an untagged version. Those of other projects are not this release's.
fn compare_from_tag(source: &str, untagged: &Untagged, next: &str) -> String {
    let parser = Parser::new_ext(source, Options::empty());
    let mut edits: Vec<Range<usize>> = ["unreleased", next]
        .iter()
        .filter_map(|name| {
            let span = &parser.reference_definitions().get(name)?.span;
            let (from, to) = compared(&source[span.clone()])?;
            let own = if *name == next { split_tag(to).1 == next } else { to == "HEAD" };
            let start = span.start + source[span.clone()].rfind(COMPARE)? + COMPARE.len();
            (own && untagged.holds(split_tag(from).1)).then_some(start..start + from.len())
        })
        .collect();
    edits.sort_by_key(|range| std::cmp::Reverse(range.start));
    edits.iter().fold(source.to_owned(), |text, range| replace(&text, range, untagged.tag))
}

/// What a link to a comparison compares: `v1.0.0` and `v1.1.0`.
fn compared(link: &str) -> Option<(&str, &str)> {
    let (_, tags) = link.trim_end().rsplit_once(COMPARE)?;
    tags.split_once("...")
}

/// `v` and `1.2.2` of `v1.2.2`. A prefix can have digits of its own, as in `sdk2-v1.2.2`.
fn split_tag(tag: &str) -> (&str, &str) {
    let number = Regex::new(r"\d+\.\d+\.\d+").ok().and_then(|number| number.find(tag));
    number.map_or((tag, ""), |number| tag.split_at(number.start()))
}

/// The commits of a release, for a section without entries.
fn listed(notes: &str, newline: &str) -> String {
    let entries = if notes.trim().is_empty() { MAINTENANCE_ENTRY } else { notes.trim() };
    entries.replace("\r\n", "\n").replace('\n', newline)
}

/// Whether readers see anything of this HTML: text, or a picture.
fn shows_something(html: &str) -> bool {
    let (Ok(comment), Ok(tag)) = (Regex::new(r"(?s)<!--.*?(?:-->|$)"), Regex::new(r"(?s)<[^>]*>"))
    else {
        return true;
    };
    let html = comment.replace_all(html, "");
    ["<img", "<picture", "<svg", "<video"].iter().any(|part| html.to_lowercase().contains(part))
        || !tag.replace_all(&html, "").trim().is_empty()
}

/// The date in the heading of the section for `version`.
pub fn release_date(source: &str, version: &str) -> Option<String> {
    sections(source)
        .iter()
        .find(|section| section.name() == version)
        .and_then(|section| date_in(&section.text))
}

/// Today in UTC as `YYYY-MM-DD`.
pub fn today() -> String {
    let seconds =
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_secs());
    civil_date(seconds / SECONDS_PER_DAY)
}

/// The Gregorian date that many days after 1970-01-01.
fn civil_date(days: u64) -> String {
    // Counts from 0000-03-01, so that a leap day is the last day of its year.
    let days = days + 719_468;
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Read the `##` sections as Markdown, so that headings in code blocks, comments,
/// quotes and lists do not count.
fn sections(source: &str) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    // How many blocks and inline marks the events are in, and the level of the
    // outermost one if it is a heading.
    let mut depth = 0_usize;
    let mut heading = None;
    for (event, range) in Parser::new_ext(source, Options::empty()).into_offset_iter() {
        if depth == 0 {
            heading = top_level_heading(&event);
            if heading == Some(HeadingLevel::H2) {
                sections.push(Section::new(range.clone()));
            }
        }
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
        if let Some(section) = sections.last_mut() {
            section.read(&event, range, depth, heading);
        }
    }
    // A list can include the definitions below it. The last one goes first.
    let parser = Parser::new_ext(source, Options::empty());
    let mut definitions: Vec<_> =
        parser.reference_definitions().iter().map(|(_, link)| link.span.clone()).collect();
    definitions.sort_by_key(|span| std::cmp::Reverse(span.start));
    for section in &mut sections {
        for span in definitions.iter().filter(|span| span.start >= section.heading.end) {
            if span.end <= section.end && source[span.end..section.end].trim().is_empty() {
                section.end = span.start;
            }
        }
    }
    sections
}

const fn top_level_heading(event: &Event) -> Option<HeadingLevel> {
    match event {
        Event::Start(Tag::Heading { level, .. }) => Some(*level),
        _ => None,
    }
}

fn date_in(heading: &str) -> Option<String> {
    let date = Regex::new(r"\b\d{4}-\d{2}-\d{2}\b").ok()?;
    date.find(heading).map(|found| found.as_str().to_owned())
}

/// The definition `[Unreleased]: …/compare/v1.2.2...HEAD`, not one in a code block.
struct UnreleasedLink<'a> {
    range: Range<usize>,
    name: &'a str,
    url: &'a str,
    from: &'a str,
}

impl<'a> UnreleasedLink<'a> {
    fn find(source: &'a str) -> Option<Self> {
        let parser = Parser::new_ext(source, Options::empty());
        let span = parser.reference_definitions().get("unreleased")?.span.clone();
        let range = span.start..span.start + source[span].trim_end().len();
        let pattern = Regex::new(
            r"^\[(?P<name>[Uu]nreleased)\]:[ \t]*(?P<url>\S+/compare/)(?P<from>\S+?)\.\.\.HEAD[ \t]*$",
        )
        .ok()?;
        let link = pattern.captures(&source[range.clone()])?;
        let part = |name| link.name(name).map(|part| part.as_str());
        Some(Self { name: part("name")?, url: part("url")?, from: part("from")?, range })
    }

    /// What the tags have before the version.
    fn prefix(&self) -> &'a str {
        match split_tag(self.from) {
            (prefix, version) if !version.is_empty() => prefix,
            _ => "",
        }
    }
}

/// Point the `[Unreleased]` link at the new version, and with `own` add the
/// comparison for that version below it. Any other link is left alone.
fn update_compare_links(source: &str, version: &str, own: bool, newline: &str) -> String {
    let Some(link) = UnreleasedLink::find(source) else { return source.to_owned() };
    let UnreleasedLink { range, name, url, from } = &link;
    let to = format!("{}{version}", link.prefix());
    if *from == to {
        return source.to_owned();
    }
    let parser = Parser::new_ext(source, Options::empty());
    let own = if own && parser.reference_definitions().get(version).is_none() {
        // What stands before the link, such as the mark of a quote, goes on.
        let before = source[..range.start].rsplit('\n').next().unwrap_or_default();
        format!("{newline}{before}[{version}]: {url}{from}...{to}")
    } else {
        String::new()
    };
    replace(source, range, &format!("[{name}]: {url}{to}...HEAD{own}"))
}

/// Remove the comparison for a version that does not exist, if it has a line of its own.
fn without_compare_link(source: &str, version: &str) -> String {
    let parser = Parser::new_ext(source, Options::empty());
    let Some(link) = parser.reference_definitions().get(version) else { return source.to_owned() };
    let start = link.span.start;
    let compared = compared(&source[link.span.clone()]);
    let own_comparison = compared.is_some_and(|(_, to)| split_tag(to).1 == version);
    let own_line = source[..start].is_empty() || source[..start].ends_with('\n');
    if !own_line || !own_comparison {
        return source.to_owned();
    }
    let end = source[start..].find('\n').map_or(source.len(), |length| start + length + 1);
    replace(source, &(start..end.max(link.span.end)), "")
}

fn insert(source: &str, at: usize, text: &str) -> String {
    replace(source, &(at..at), text)
}

fn replace(source: &str, range: &Range<usize>, text: &str) -> String {
    format!("{}{text}{}", &source[..range.start], &source[range.end..])
}

#[cfg(test)]
#[path = "changelog_tests.rs"]
mod tests;
