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
        source[self.heading.end..self.end].trim()
    }

    /// Whether the section holds just what it got when it had no entries: the
    /// release notes, which list commits under fixed titles.
    fn lists_commits(&self, source: &str) -> bool {
        let Ok(line) = Regex::new(
            r"^(?:### (?:Breaking Changes|Features|Bug Fixes|Maintenance)|- .+ \([0-9a-f]{7}\)|_Note: the commit list was truncated.*|)$",
        ) else {
            return false;
        };
        let body = self.body(source);
        let listed =
            body.starts_with("### ") && body.lines().all(|text| line.is_match(text.trim()));
        body.is_empty() || listed || body.replace("\r\n", "\n") == MAINTENANCE_ENTRY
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
    let newline = if source.contains("\r\n") { "\r\n" } else { "\n" };
    let sections = sections(source);
    if let Some(section) = sections.iter().find(|section| section.name() == version) {
        if date_in(&section.text).is_some() {
            return source.to_owned();
        }
        let (range, text) = section.date_edit(source, date, newline);
        // Brackets without a link of their own can use a comparison to link to.
        let brackets = format!("[{version}]");
        let own = text.contains(&brackets) || section.text.contains(&brackets);
        // Like `Unreleased` below, a section without entries lists the commits.
        let commits = if section.has_entries() {
            String::new()
        } else {
            // Text right below the heading, such as a link definition, needs a blank line.
            let below = &source[section.heading.end..];
            let blank = below.is_empty() || below.starts_with(newline);
            let gap = if blank { "" } else { newline };
            format!("{newline}{}{newline}{gap}", listed(notes, newline))
        };
        let dated = replace(&insert(source, section.heading.end, &commits), &range, &text);
        return update_compare_links(&dated, version, own, newline);
    }

    let heading = format!("## [{version}] - {date}{newline}");
    let unreleased = sections.iter().find(|section| section.is_unreleased());
    let dated = match unreleased {
        // The heading goes right above the entries, which then belong to it.
        Some(section) if section.has_entries() => {
            insert(source, section.heading.end, &format!("{newline}{heading}"))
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

/// Take back the sections of versions that were never tagged.
///
/// A merged proposal can turn out to have too low a version. Nobody can get that
/// version, so its entries move to the section of `next`, or to `Unreleased`, and
/// the `[Unreleased]` link starts at the last real tag. Sections of later versions
/// that someone plans stay as they are.
pub fn reopen(source: &str, untagged: &Untagged, next: &str) -> String {
    let newline = if source.contains("\r\n") { "\r\n" } else { "\n" };
    let sections = sections(source);
    let (mut stale, others): (Vec<_>, Vec<_>) =
        sections.iter().partition(|section| untagged.holds(section.name()));
    let receiver = others
        .iter()
        .find(|section| section.name() == next)
        .or_else(|| others.iter().find(|section| section.is_unreleased()))
        .copied();
    // The list of commits is made again, now with those that came later.
    let only_commits = receiver.is_none_or(|section| !section.has_entries())
        && stale.iter().all(|section| section.lists_commits(source));
    let mut edits = Vec::new();
    if !only_commits {
        // Without another place, the first of them becomes the section of `next`.
        let target = receiver.unwrap_or_else(|| stale.remove(0));
        if receiver.is_none() {
            edits.push((target.heading.clone(), format!("## [{next}]{newline}")));
        }
        let bodies =
            stale.iter().map(|section| section.body(source)).filter(|body| !body.is_empty());
        let moved: String = bodies.flat_map(|body| [newline, newline, body]).collect();
        let end = source[..target.end].trim_end().len();
        edits.push((end..end, moved));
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
    match UnreleasedLink::find(&text) {
        Some(link) if untagged.holds(&link.from[link.prefix().len()..]) => {
            let from = format!("[{}]: {}{}...HEAD", link.name, link.url, untagged.tag);
            replace(&text, &link.range, &from)
        }
        _ => text,
    }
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

    /// `v` of `v1.2.2`. A prefix can have digits of its own, as in `sdk2-v1.2.2`.
    fn prefix(&self) -> &'a str {
        Regex::new(r"\d+\.\d+\.\d+")
            .ok()
            .and_then(|number| number.find(self.from))
            .map_or("", |number| &self.from[..number.start()])
    }
}

/// Point the `[Unreleased]` link at the new version, and with `own` add the
/// comparison for that version below it. Any other link is left alone.
fn update_compare_links(source: &str, version: &str, own: bool, newline: &str) -> String {
    let Some(link) = UnreleasedLink::find(source) else { return source.to_owned() };
    let UnreleasedLink { range, name, url, from } = &link;
    let to = format!("{}{version}", link.prefix());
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
    let own_line = source[..start].is_empty() || source[..start].ends_with('\n');
    if !own_line || !source[link.span.clone()].contains("/compare/") {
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
