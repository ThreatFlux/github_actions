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

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use regex::Regex;

const SECONDS_PER_DAY: u64 = 24 * 60 * 60;

/// What the section says when there is neither an entry nor a listed commit.
const MAINTENANCE_ENTRY: &str = "### Changed\n\n- Maintenance release without functional changes.";

/// One `##` section: its heading line, the name in it and where its text ends.
struct Section {
    heading: Range<usize>,
    /// The heading without its marks: what it says, and where that is.
    text: String,
    content: Range<usize>,
    links: Vec<Range<usize>>,
    name: String,
    end: usize,
    /// Whether anything but empty subheadings and comments is in it.
    has_entries: bool,
}

impl Section {
    fn read_heading(&mut self, event: &Event, range: Range<usize>) {
        match event {
            Event::Start(Tag::Link { .. }) => self.links.push(range.clone()),
            Event::Text(text) | Event::Code(text) => self.text.push_str(text),
            Event::SoftBreak | Event::HardBreak => self.text.push(' '),
            _ => {}
        }
        self.content.start = self.content.start.min(range.start);
        self.content.end = self.content.end.max(range.end);
    }

    /// The link that the version in the heading is, such as `[1.2.3](url)`.
    fn name_link(&self) -> Option<&Range<usize>> {
        self.links.first().filter(|link| link.start == self.content.start)
    }

    /// The heading with a date. Links stay as they are written; other text after
    /// the version, such as `Unreleased`, makes way for the date.
    fn dated_heading(&self, source: &str, version: &str, date: &str) -> String {
        let (name, end) = self.name_link().map_or_else(
            || {
                let content = &source[self.content.clone()];
                let length = if content.starts_with('[') {
                    content.find(']').map(|at| at + 1)
                } else {
                    content.find(char::is_whitespace)
                };
                let length = length.unwrap_or(content.len());
                (format!("[{version}]"), self.content.start + length)
            },
            |link| (source[link.clone()].to_owned(), link.end),
        );
        let rest = if self.links.iter().any(|link| link.start >= end) {
            format!(" {}", source[end..self.content.end].trim())
        } else {
            String::new()
        };
        format!("## {name} - {date}{rest}")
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
    if let Some(section) = sections.iter().find(|section| section.name == version) {
        if date_in(&section.text).is_some() {
            return source.to_owned();
        }
        let linked = section.name_link().is_some();
        let heading = format!("{}{newline}", section.dated_heading(source, version, date));
        let dated = replace(source, &section.heading, &heading);
        return update_compare_links(&dated, version, !linked, newline);
    }

    let heading = format!("## [{version}] - {date}{newline}");
    let unreleased =
        sections.iter().find(|section| section.name.eq_ignore_ascii_case("unreleased"));
    let dated = match unreleased {
        // The heading goes right above the entries, which then belong to it.
        Some(section) if section.has_entries => {
            insert(source, section.heading.end, &format!("{newline}{heading}"))
        }
        _ => {
            let entries = if notes.trim().is_empty() { MAINTENANCE_ENTRY } else { notes.trim() };
            let entries = entries.replace("\r\n", "\n").replace('\n', newline);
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

/// The date in the heading of the section for `version`.
pub fn release_date(source: &str, version: &str) -> Option<String> {
    sections(source)
        .iter()
        .find(|section| section.name == version)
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

/// Read the `##` sections as Markdown, so that headings in code blocks and
/// comments do not count.
fn sections(source: &str) -> Vec<Section> {
    let mut events = Parser::new_ext(source, Options::empty()).into_offset_iter();
    let mut sections: Vec<Section> = Vec::new();
    let mut in_heading = false;
    let mut in_section_heading = false;
    for (event, range) in events.by_ref() {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                in_heading = true;
                if matches!(level, HeadingLevel::H1 | HeadingLevel::H2)
                    && let Some(open) = last_open(&mut sections, source)
                {
                    open.end = range.start;
                }
                in_section_heading = level == HeadingLevel::H2;
                if in_section_heading {
                    sections.push(Section {
                        text: String::new(),
                        content: range.end..range.start,
                        links: Vec::new(),
                        name: String::new(),
                        heading: range,
                        end: source.len(),
                        has_entries: false,
                    });
                }
            }
            Event::End(TagEnd::Heading(_)) => {
                if in_section_heading && let Some(section) = sections.last_mut() {
                    section.name = section_name(&section.text);
                }
                in_heading = false;
                in_section_heading = false;
            }
            event if in_section_heading => {
                if let Some(section) = sections.last_mut() {
                    section.read_heading(&event, range);
                }
            }
            Event::Text(_) | Event::Code(_) if !in_heading => {
                if let Some(open) = last_open(&mut sections, source) {
                    open.has_entries = true;
                }
            }
            _ => {}
        }
    }
    // The link definitions at the end of the file are not part of a section.
    if let Some(last) = last_open(&mut sections, source)
        && let Some(link) = events
            .reference_definitions()
            .iter()
            .map(|(_, link)| link.span.start)
            .filter(|start| *start >= last.heading.end)
            .min()
    {
        last.end = link;
    }
    sections
}

/// The section that the text is still in.
fn last_open<'a>(sections: &'a mut [Section], source: &str) -> Option<&'a mut Section> {
    sections.last_mut().filter(|section| section.end == source.len())
}

/// `1.2.3` for headings that say `[1.2.3] - 2027-01-01`, `v1.2.3` or `1.2.3 (date)`.
fn section_name(text: &str) -> String {
    let title = text.trim();
    let name = title
        .strip_prefix('[')
        .map_or_else(|| title.split_whitespace().next(), |rest| rest.split(']').next())
        .unwrap_or_default();
    match name.strip_prefix('v') {
        Some(rest) if rest.starts_with(|first: char| first.is_ascii_digit()) => rest.to_owned(),
        _ => name.to_owned(),
    }
}

fn date_in(heading: &str) -> Option<String> {
    let date = Regex::new(r"\b\d{4}-\d{2}-\d{2}\b").ok()?;
    date.find(heading).map(|found| found.as_str().to_owned())
}

/// Point `[Unreleased]: …/compare/v1.2.2...HEAD` at the new version, and with `own`
/// add the comparison for that version below it. Any other link is left alone, and so is
/// an example in a code block.
fn update_compare_links(source: &str, version: &str, own: bool, newline: &str) -> String {
    let Ok(pattern) = Regex::new(
        r"^\[(?P<name>[Uu]nreleased)\]:[ \t]*(?P<url>\S+/compare/)(?P<from>\S+?)\.\.\.HEAD[ \t]*$",
    ) else {
        return source.to_owned();
    };
    let parser = Parser::new_ext(source, Options::empty());
    let definitions = parser.reference_definitions();
    let Some(span) = definitions.get("unreleased").map(|definition| definition.span.clone()) else {
        return source.to_owned();
    };
    let whole = span.start..span.start + source[span].trim_end().len();
    let Some(link) = pattern.captures(&source[whole.clone()]) else {
        return source.to_owned();
    };
    let (name, url, from) = (&link["name"], &link["url"], &link["from"]);
    // A prefix can have digits of its own, as in `sdk2-v1.2.2`.
    let prefix = Regex::new(r"\d+\.\d+\.\d+")
        .ok()
        .and_then(|number| number.find(from))
        .map_or("", |number| &from[..number.start()]);
    let to = format!("{prefix}{version}");
    let own = if own && definitions.get(version).is_none() {
        format!("{newline}[{version}]: {url}{from}...{to}")
    } else {
        String::new()
    };
    let links = format!("[{name}]: {url}{to}...HEAD{own}");
    replace(source, &whole, &links)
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
