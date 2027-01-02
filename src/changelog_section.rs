//! One `##` section of a changelog, as the Markdown parser reads it.

use std::ops::Range;

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag};
use regex::Regex;

use super::without_blank_lines;

/// What a heading can end with instead of a date.
const STATUS: &str = concat!(
    r"(?i)[\s(:\\\u{2013}\u{2014}-]+(?:unreleased|tbd|tba|pending|planned|in progress",
    r"|(?:\d{4}|[yx?]{4})-(?:\d\d|mm|xx|\?\?)-(?:dd|xx|\?\?))\)?$",
);

/// The same in brackets, which can be a link: `[Unreleased]` or `[Unreleased](address)`.
const LINKED_STATUS: &str = concat!(
    r"(?i)[\s(:\\\u{2013}\u{2014}-]+\[(?:unreleased|tbd|tba|pending|planned|in progress",
    r"|(?:\d{4}|[yx?]{4})-(?:\d\d|mm|xx|\?\?)-(?:dd|xx|\?\?))\](?:\[[^\]]*\]|\([^)]*\))?\)?$",
);

/// One `##` section: its heading, what that says and where its text ends.
pub(super) struct Section {
    pub(super) heading: Range<usize>,
    /// The heading as readers see it, and where its source is without the marks.
    pub(super) text: String,
    pub(super) content: Range<usize>,
    pub(super) has_link: bool,
    /// Where the plain text at the end of the heading starts, outside any mark.
    pub(super) last_text: Option<usize>,
    /// The end of the last block, without link definitions below it.
    pub(super) end: usize,
    pub(super) has_text: bool,
    pub(super) html: String,
    pub(super) closed: bool,
}

impl Section {
    pub(super) const fn new(heading: Range<usize>) -> Self {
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
    pub(super) fn read(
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

    pub(super) fn read_entry(&mut self, event: &Event) {
        match event {
            Event::Text(_) | Event::Code(_) | Event::Start(Tag::Image { .. }) => {
                self.has_text = true;
            }
            Event::Html(part) | Event::InlineHtml(part) => self.html.push_str(part),
            _ => {}
        }
    }

    pub(super) fn read_heading(&mut self, event: &Event, range: Range<usize>, depth: usize) {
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
    pub(super) fn name(&self) -> &str {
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

    /// The heading without the version, which can look like a date: `2027.1.0`.
    pub(super) fn after_name(&self) -> &str {
        let name = self.name();
        self.text.split_once(name).map_or(self.text.as_str(), |(_, rest)| rest)
    }

    pub(super) fn is_unreleased(&self) -> bool {
        self.name().eq_ignore_ascii_case("unreleased")
    }

    /// Whether anything but empty subheadings and comments is in it.
    pub(super) fn has_entries(&self) -> bool {
        self.has_text || shows_something(&self.html)
    }

    /// The source of the section without its heading.
    pub(super) fn body<'a>(&self, source: &'a str) -> &'a str {
        without_blank_lines(&source[self.heading.end..self.end])
    }

    /// `list` as a block to put right below the heading.
    pub(super) fn list_below(&self, source: &str, list: &str) -> String {
        let newline = if source.contains("\r\n") { "\r\n" } else { "\n" };
        // Text that is there now, such as a link definition, needs a blank line.
        let below = &source[self.heading.end..];
        let gap = if below.is_empty() || below.starts_with(newline) { "" } else { newline };
        format!("{newline}{list}{newline}{gap}")
    }

    /// What to replace to give the heading a date. Only a word like `Unreleased`
    /// or `YYYY-MM-DD` at its end makes way; links, emphasis and a title are not touched.
    pub(super) fn date_edit(
        &self,
        source: &str,
        date: &str,
        newline: &str,
    ) -> (Range<usize>, String) {
        // The parser leaves the empty brackets of `[1.1.0][]` out.
        let empty = if source[self.content.end..].starts_with("[]") { 2 } else { 0 };
        let all = self.content.start..self.content.end + empty;
        let heading = &source[all.clone()];
        let status = |pattern: &str, from: usize| {
            let found = Regex::new(pattern).ok()?.find(heading.get(from..)?)?;
            Some(self.content.start + from + found.start())
        };
        // With a link of its own, `[Unreleased]` is no plain text any more.
        let end = self
            .last_text
            .and_then(|at| status(STATUS, at - self.content.start))
            .or_else(|| status(LINKED_STATUS, 0))
            .unwrap_or(all.end);
        let content = &source[self.content.start..end];
        let version = content.trim_start_matches('[').trim_end_matches(']').trim_start_matches('v');
        if !self.has_link && version == self.name() {
            return (self.heading.clone(), format!("## [{version}] - {date}{newline}"));
        }
        (end..all.end, format!(" - {date}"))
    }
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

/// Read the `##` sections as Markdown, so that headings in code blocks, comments,
/// quotes and lists do not count.
pub(super) fn sections(source: &str) -> Vec<Section> {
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

pub(super) fn date_in(heading: &str) -> Option<String> {
    let date = Regex::new(r"\b\d{4}-\d{2}-\d{2}\b").ok()?;
    date.find(heading).map(|found| found.as_str().to_owned())
}

/// Whether the heading has a date, also one like `January 1, 2027` or `2027/01/01`.
pub(super) fn is_dated(heading: &str) -> bool {
    let written = Regex::new(concat!(
        r"(?i)\b\d{4}[/.]\d\d?[/.]\d\d?\b",
        r"|\b(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?\s+",
        r"(?:\d\d?(?:st|nd|rd|th)?,?\s+)?\d{4}\b",
    ));
    date_in(heading).is_some() || written.is_ok_and(|written| written.is_match(heading))
}
