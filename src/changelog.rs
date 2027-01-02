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

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use regex::Regex;

#[path = "changelog_correction.rs"]
mod correction;
#[path = "changelog_links.rs"]
mod links;
#[path = "changelog_section.rs"]
mod section;

pub use correction::Untagged;
use correction::reopen;
use links::update_compare_links;
use section::{Section, date_in, is_dated, sections};

const SECONDS_PER_DAY: u64 = 24 * 60 * 60;

/// What the section says when there is neither an entry nor a listed commit.
const MAINTENANCE_ENTRY: &str = "### Changed\n\n- Maintenance release without functional changes.";

/// The release that gets a section.
pub struct Release<'a> {
    pub version: &'a str,
    pub date: &'a str,
    /// The commits of the release as Markdown.
    pub notes: &'a str,
    /// What its tag has before the version.
    pub tag_prefix: &'a str,
    /// The tag of the last release.
    pub last_tag: Option<&'a str>,
}

/// Return `source` with a dated section for the version of `release`.
///
/// A section for the version that someone already dated stays as it is, and one
/// without a date gets it. Otherwise the entries under `Unreleased` move into a
/// new section. Without such entries the section lists the commits.
pub fn date_release(source: &str, release: &Release) -> String {
    date_section(source, release, None)
}

/// Like `date_release`, for a version that replaces the `untagged` ones.
pub fn date_corrected_release(source: &str, untagged: &Untagged, release: &Release) -> String {
    let (source, list_commits) = reopen(source, untagged, release);
    date_section(&source, release, Some(list_commits))
}

/// A `correction` also completes a section that has a date. With `Some(true)` the
/// section lists the commits above the entries it has.
fn date_section(source: &str, release: &Release, correction: Option<bool>) -> String {
    let &Release { version, date, notes, tag_prefix, .. } = release;
    let newline = if source.contains("\r\n") { "\r\n" } else { "\n" };
    let sections = sections(source);
    let commits = |section: &Section| {
        let silent = section.has_entries() && correction != Some(true);
        if silent { String::new() } else { section.list_below(source, &listed(notes, newline)) }
    };
    if let Some(section) = sections.iter().find(|section| section.name() == version) {
        let (range, text) = match (is_dated(section.after_name()), correction) {
            (true, None) => return source.to_owned(),
            (true, _) => (section.heading.start..section.heading.start, String::new()),
            (false, _) => section.date_edit(source, date, newline),
        };
        // Brackets without a link of their own can use a comparison to link to.
        let brackets = format!("[{version}]");
        let own = text.contains(&brackets) || section.text.contains(&brackets);
        let dated = insert(source, section.heading.end, &commits(section));
        let dated = replace(&dated, &range, &text);
        return update_compare_links(&dated, release, own, newline);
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
                || first_version(source, tag_prefix).unwrap_or(source.len()),
                |section| section.end,
            );
            let before = source[..at].trim_end();
            let after = source[at..].trim_start();
            let gap = if before.is_empty() { String::new() } else { newline.repeat(2) };
            let rest = if after.is_empty() { String::new() } else { format!("{newline}{after}") };
            format!("{before}{gap}{heading}{newline}{entries}{newline}{rest}")
        }
    };
    update_compare_links(&dated, release, true, newline)
}

/// Where the first heading of a version starts, whatever its level is. What an
/// introduction says under headings of its own stays above the new section.
fn first_version(source: &str, tag_prefix: &str) -> Option<usize> {
    let number = Regex::new(r"^\d+\.\d+").ok()?;
    let mut depth = 0_usize;
    let mut current: Option<Section> = None;
    for (event, range) in Parser::new_ext(source, Options::empty()).into_offset_iter() {
        match event {
            Event::Start(Tag::Heading { .. }) if depth == 0 => current = Some(Section::new(range)),
            Event::End(TagEnd::Heading(_)) if depth == 1 => {
                let heading = current.take()?;
                let name = heading.name();
                if number.is_match(name.strip_prefix(tag_prefix).unwrap_or(name)) {
                    return Some(heading.heading.start);
                }
            }
            _ => {
                if let Some(heading) = &mut current {
                    heading.read_heading(&event, range, depth);
                }
            }
        }
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
    }
    None
}

/// The commits of a release, for a section without entries.
fn listed(notes: &str, newline: &str) -> String {
    let entries = if notes.trim().is_empty() { MAINTENANCE_ENTRY } else { notes.trim() };
    entries.replace("\r\n", "\n").replace('\n', newline)
}

/// The date in the heading of the section for `version`.
pub fn release_date(source: &str, version: &str) -> Option<String> {
    sections(source)
        .iter()
        .find(|section| section.name() == version)
        .and_then(|section| date_in(section.after_name()))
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

fn insert(source: &str, at: usize, text: &str) -> String {
    replace(source, &(at..at), text)
}

fn replace(source: &str, range: &Range<usize>, text: &str) -> String {
    format!("{}{text}{}", &source[..range.start], &source[range.end..])
}

/// The text without the blank lines around it. Indentation stays: it makes code.
fn without_blank_lines(text: &str) -> &str {
    let first = text.len() - text.trim_start().len();
    let line = text[..first].rfind('\n').map_or(0, |end| end + 1);
    text[line..].trim_end()
}

#[cfg(test)]
#[path = "changelog_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "changelog_correction_tests.rs"]
mod correction_tests;
