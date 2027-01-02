//! The dated changelog section of a release.
//!
//! A release pull request should show what it releases. This moves the entries
//! under `## [Unreleased]` into a section for the released version, so the
//! section is reviewed with the version and the release notes can be taken from
//! it. Only text is rewritten here; the caller reads and commits the file.

use std::{
    ops::Range,
    sync::LazyLock,
    time::{SystemTime, UNIX_EPOCH},
};

use regex::Regex;
use semver::Version;

#[path = "changelog_blocks.rs"]
mod blocks;
#[path = "changelog_correction.rs"]
mod correction;
#[path = "changelog_links.rs"]
mod links;
#[path = "changelog_section.rs"]
mod section;

use blocks::{definitions, end_of_text, outer_blocks};
pub use correction::Untagged;
use correction::reopen;
use links::{labels, update_compare_links};
use section::{Section, date_in, headings, is_dated, sections, versions};

const SECONDS_PER_DAY: u64 = 24 * 60 * 60;

/// What the section says when there is neither an entry nor a listed commit.
const MAINTENANCE_ENTRY: &str = "### Changed\n\n- No commit of this release is marked as a feature, a fix or another notable change.";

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
    let (mark, source) = byte_order_mark(source);
    let &Release { version, tag_prefix, .. } = release;
    let is_done = |section: &Section| section.name() == version && is_dated(section.after_name());
    // Only its links can change then.
    let source = if sections(source, tag_prefix).iter().any(is_done) {
        source.to_owned()
    } else {
        unindented(source, tag_prefix)
    };
    format!("{mark}{}", date_section(&source, release, None))
}

/// Like `date_release`, for a version that replaces the `untagged` ones.
pub fn date_corrected_release(source: &str, untagged: &Untagged, release: &Release) -> String {
    let (mark, source) = byte_order_mark(source);
    let (source, list_commits) = reopen(&unindented(source, release.tag_prefix), untagged, release);
    format!("{mark}{}", date_section(&source, release, Some(list_commits)))
}

/// The source with every heading, the anchor above it and every definition outside
/// other blocks at the start of its line. Below a new list, an indented one would
/// become a part of that list, and so would a heading right below it.
fn unindented(source: &str, tag_prefix: &str) -> String {
    let headings = headings(source, tag_prefix);
    let headings = headings.iter().flat_map(|(_, heading)| {
        let start = heading.heading.start;
        [start, above_anchor(source, start)]
    });
    let blocks = outer_blocks(source);
    let is_outside = |at: &usize| !blocks.iter().any(|block| block.contains(at));
    let definitions = definitions(source);
    let definitions = definitions.iter().map(|span| span.start).filter(is_outside);
    let mut starts: Vec<usize> = headings.chain(definitions).collect();
    starts.sort_unstable();
    starts.dedup();
    starts.iter().rev().fold(source.to_owned(), |text, start| {
        let line = line_start(source, *start);
        let indent = source[line..].len() - source[line..].trim_start_matches([' ', '\t']).len();
        replace(&text, &(line..line + indent), "")
    })
}

/// Split off what some Windows editors put first. Before a heading, it hides that one.
fn byte_order_mark(source: &str) -> (&str, &str) {
    source.split_at(if source.starts_with('\u{feff}') { '\u{feff}'.len_utf8() } else { 0 })
}

/// A `correction` also completes a section that has a date. With `Some(true)` the
/// section lists the commits above the entries it has.
fn date_section(source: &str, release: &Release, correction: Option<bool>) -> String {
    let &Release { version, date, notes, tag_prefix, .. } = release;
    let newline = if source.contains("\r\n") { "\r\n" } else { "\n" };
    let sections = sections(source, tag_prefix);
    let commits = |source: &str, section: &Section| {
        let silent = section.has_entries() && correction != Some(true);
        if silent { String::new() } else { section.list_below(source, &listed(notes, newline)) }
    };
    if let Some(section) = sections.iter().find(|section| section.name() == version) {
        // Brackets without a link of their own can use a comparison to link to.
        let labels = labels(version, tag_prefix);
        let is_own = |name: &&str| labels.iter().any(|label| label.eq_ignore_ascii_case(name));
        let label = |text: &str| {
            let names = text.split('[').filter_map(|rest| Some(rest.split_once(']')?.0));
            names.into_iter().find(is_own).map(str::to_owned)
        };
        let own = label(&section.text);
        let (range, text) = match (is_dated(section.after_name()), correction) {
            (true, None) => return update_compare_links(source, release, own.as_deref(), newline),
            (true, _) => (section.heading.start..section.heading.start, String::new()),
            (false, _) => section.date_edit(source, date, newline),
        };
        let own = label(&text).or(own);
        let source = section.without_nothing(source);
        let dated = insert(&source, section.heading.end, &commits(&source, section));
        let dated = replace(&dated, &range, &text);
        return update_compare_links(&dated, release, own.as_deref(), newline);
    }

    let heading = format!("## [{version}] - {date}{newline}");
    let unreleased = sections.iter().find(|section| section.is_unreleased());
    let dated = match unreleased {
        // The heading goes right above the entries, which then belong to it.
        Some(section) if section.has_entries() => {
            let heading = format!("{newline}{heading}{}", commits(source, section));
            insert(source, section.heading.end, &heading)
        }
        _ => {
            let entries = listed(notes, newline);
            let at = unreleased
                .map_or_else(|| place_for(version, source, tag_prefix), |section| section.end);
            let at = above_anchor(source, at);
            let before = source[..at].trim_end();
            let after = source[at..].trim_start();
            let gap = if before.is_empty() { String::new() } else { newline.repeat(2) };
            let rest = if after.is_empty() { String::new() } else { format!("{newline}{after}") };
            format!("{before}{gap}{heading}{newline}{entries}{newline}{rest}")
        }
    };
    update_compare_links(&dated, release, Some(version), newline)
}

/// The start of the line, if there is only space before `at` in it.
fn line_start(source: &str, at: usize) -> usize {
    let before = source[..at].trim_end_matches([' ', '\t']);
    if before.is_empty() || before.ends_with('\n') { before.len() } else { at }
}

/// Anchors at the end of a paragraph, from the start of a line on, with the comments
/// in and behind them. With more space in front, it is an example in a block of code.
/// A line with only `<a name="x"/>` or `<a name="x">` would hide a heading below it.
static ANCHORS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let comment = "<!--(?:[^-]|-[^-]|--[^>])*-->";
    let inner = format!(r"(?:\s|{comment})*</a\s*>");
    let first = format!(r"<a\s[^<>]*>[ \t]*(?:</a\s*>|{comment}{inner})");
    let other = format!(r"(?:<a\s[^<>]*>{inner}|<a\s[^<>]*/>|{comment})");
    Regex::new(&format!(r"(?i)(?:^|\n)( {{0,3}}{first}(?:\s*{other})*)$")).ok()
});

/// Whether one of these tags links to something. What a comment says does not count.
fn has_link(anchors: &str) -> bool {
    static LINK: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"(?is)<!--.*?-->|(<a\s(?:[^<>]*\s)?href\s*=)").ok());
    let mut found = LINK.iter().flat_map(|link| link.captures_iter(anchors));
    found.any(|link| link.get(1).is_some())
}

/// Some tools write `<a name="v1.2.3"></a>` right above a heading, where it has to stay.
fn above_anchor(source: &str, at: usize) -> usize {
    let before = source[..at].trim_end();
    let gap = source[before.len()..].split('#').next().unwrap_or_default();
    if !gap.trim().is_empty() || gap.matches('\n').count() != 1 {
        return at;
    }
    let lines = before.split_inclusive('\n').rev().take_while(|line| !line.trim().is_empty());
    let mut paragraph = &before[before.len() - lines.map(str::len).sum::<usize>()..];
    while let Some(anchors) = ANCHORS.as_ref().and_then(|any| any.captures(paragraph)?.get(1)) {
        if !has_link(anchors.as_str()) {
            return before.len() - anchors.len();
        }
        // A link stays where it is, and an anchor can still follow it.
        paragraph = anchors.as_str().split_once('\n').map_or("", |(_, rest)| rest);
    }
    at
}

/// Where a section for `version` goes without `Unreleased`: above the newest version
/// before it, whatever the level of that heading is. An introduction with headings
/// of its own and the sections of later versions stay above it.
fn place_for(version: &str, source: &str, tag_prefix: &str) -> usize {
    let later = |name: &str| {
        Version::parse(name).ok().zip(Version::parse(version).ok()).is_some_and(|(a, b)| a > b)
    };
    let versions = versions(source, tag_prefix);
    versions.iter().find(|(_, heading)| !later(heading.name())).map_or_else(
        || end_of_text(source, &definitions(source), 0..source.len()),
        |(_, heading)| heading.heading.start,
    )
}

/// The commits of a release, for a section without entries.
fn listed(notes: &str, newline: &str) -> String {
    let entries = if notes.trim().is_empty() { MAINTENANCE_ENTRY } else { notes.trim() };
    entries.replace("\r\n", "\n").replace('\n', newline)
}

/// The date in the heading of the section for `version`.
pub fn release_date(source: &str, version: &str, tag_prefix: &str) -> Option<String> {
    sections(byte_order_mark(source).1, tag_prefix)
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

#[cfg(test)]
#[path = "changelog_links_tests.rs"]
mod links_tests;

#[cfg(test)]
#[path = "changelog_undated_tests.rs"]
mod undated_tests;
