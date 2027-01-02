//! One `##` section of a changelog, as the Markdown parser reads it.

use std::{ops::Range, sync::LazyLock};

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use regex::Regex;
use semver::Version;

use super::{above_anchor, line_start, replace, without_blank_lines};

/// What a heading can end with instead of a date, and what stands before that.
const MONTH: &str = concat!(
    r"(?:jan(?:uary)?|feb(?:ruary)?|mar(?:ch)?|apr(?:il)?|may|june?|july?|aug(?:ust)?",
    r"|sept?(?:ember)?|oct(?:ober)?|nov(?:ember)?|dec(?:ember)?)",
);
const SEPARATOR: &str = r"[\s(:,/|\\\u{2013}\u{2014}-]+";

/// A date that misses a part, such as `YYYY-MM-DD`, `2027-01-xx` or `January ??, 2027`.
fn unknown_date() -> String {
    let (known, unknown) = (r"\d\d?", r"(?:[x?_]\d?|[\dx?_][x?_]|mm|dd|tb[da])");
    let (year, unknown_year) = (r"\d{4}", r"(?:[\dyx?_]{2,3}[yx?_])");
    let any = format!("(?:{unknown}|{known})");
    [
        format!("{unknown_year}[-/]{any}[-/]{any}"),
        format!("{year}[-/]{unknown}[-/]{any}"),
        format!("{year}[-/]{known}[-/]{unknown}"),
        format!("{year}[-/]{unknown}"),
        format!("{any}[-/.]{any}[-/.](?:{unknown_year}|yy|xx)"),
        format!(r"{year}[\s-]{MONTH}[\s-]{unknown}"),
        format!("{unknown}[-/.]{any}[-/.]{year}"),
        format!("{known}[-/.]{unknown}[-/.]{year}"),
        format!(r"{MONTH}\.?,?[\s-]+{unknown},?[\s-]+{year}"),
        format!(r"{unknown}[\s.-]+{MONTH}\.?,?[\s-]+{year}"),
    ]
    .join("|")
}

/// What stands for the date of a version that is not released: alone, and at the
/// end of a heading, where brackets without an address are text.
static STATUS: LazyLock<Option<(Regex, Regex)>> = LazyLock::new(|| {
    let words = "(?:un|not (?:yet )?)released(?: yet)?|tb[da]|pending|planned|upcoming|wip|(?:work )?in (?:progress|development)";
    let status = format!("(?:{words}|{})", unknown_date());
    let at_end = format!(r"(?i){SEPARATOR}(?:\\?\[{status}\\?\](?:\[[^\]]*\])?|{status})\)?\]?$");
    Regex::new(&format!("(?i)^{status}$")).ok().zip(Regex::new(&at_end).ok())
});

/// What someone writes where no entry is yet.
static NOTHING: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let nothing = r"(?i)^(?:nothing(?: here)?|none|n/a|tb[da]|no (?:unreleased |new )?changes)(?: (?:so far|yet))?[.!]?$";
    Regex::new(nothing).ok()
});

/// A date, and one that misses a part.
static DATES: LazyLock<Option<(Regex, Regex)>> = LazyLock::new(|| {
    let day = r"\d\d?(?:st|nd|rd|th)?,?\s+";
    let written = [
        r"\d{4}[-/.]\d\d?[-/.]\d\d?".to_owned(),
        r"\d\d?[-/.]\d\d?[-/.]\d{4}".to_owned(),
        r"\d{4}-\d\d".to_owned(),
        r"\d\d?/\d\d?/\d\d".to_owned(),
        format!(r"\d{{4}}[\s-]{MONTH}[\s-]\d\d?"),
        format!(r"{MONTH}\.?,?[\s-]+(?:{day})?\d{{4}}"),
    ];
    let written = Regex::new(&format!(r"(?i)\b(?:{})\b", written.join("|")));
    written.ok().zip(Regex::new(&format!("(?i){}", unknown_date())).ok())
});

/// A link, or emphasis, in a heading and what readers see of it.
struct Mark {
    range: Range<usize>,
    label: String,
    is_link: bool,
}

/// One `##` section: its heading, what that says and where its text ends.
pub(super) struct Section {
    pub(super) heading: Range<usize>,
    /// The heading as readers see it, and where its source is without the marks.
    pub(super) text: String,
    pub(super) content: Range<usize>,
    marks: Vec<Mark>,
    /// Where marks and code start and end in `text`.
    borders: Vec<usize>,
    /// Where code is in `text`.
    code: Vec<Range<usize>>,
    /// Where the last text without a mark in it is, if nothing else follows.
    last_text: Option<Range<usize>>,
    /// Whether the next text belongs to it.
    in_text: bool,
    /// The end of the last block, without link definitions below it.
    pub(super) end: usize,
    /// What readers see below the heading, a line for each item or paragraph.
    words: String,
    /// Where these words are.
    places: Vec<Range<usize>>,
    /// The blocks outside any other, and the comments and anchors in all of them.
    blocks: Vec<Range<usize>>,
    hidden: Vec<Range<usize>>,
    /// Where the last `<a …>` starts, as long as nothing but space follows it.
    anchor: Option<usize>,
    pub(super) html: String,
    pub(super) closed: bool,
    /// What a tag has before the version. A heading can have it too.
    tag_prefix: String,
}

impl Section {
    fn new(heading: Range<usize>, tag_prefix: &str) -> Self {
        Self {
            text: String::new(),
            content: heading.end..heading.start,
            marks: Vec::new(),
            borders: Vec::new(),
            code: Vec::new(),
            last_text: None,
            in_text: false,
            end: heading.end,
            heading,
            words: String::new(),
            places: Vec::new(),
            blocks: Vec::new(),
            hidden: Vec::new(),
            anchor: None,
            html: String::new(),
            closed: false,
            tag_prefix: tag_prefix.to_owned(),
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
            _ if depth == 0 => {
                self.end = range.end;
                if heading.is_none() {
                    self.blocks.push(range.clone());
                    self.read_entry(event, range);
                }
            }
            Some(HeadingLevel::H2) => self.read_heading(event, range),
            Some(_) => {}
            None => self.read_entry(event, range),
        }
    }

    fn read_entry(&mut self, event: &Event, range: Range<usize>) {
        let is_space = matches!(event, Event::Text(text) if text.trim().is_empty());
        if !is_space && !matches!(event, Event::InlineHtml(_) | Event::SoftBreak) {
            self.anchor = None;
        }
        match event {
            Event::Text(text) => {
                self.words.push_str(text);
                self.places.extend((!is_space).then_some(range));
            }
            Event::Start(Tag::Image { .. }) => self.words.push_str("[image] "),
            // `None` in code is an example.
            Event::Code(_) | Event::Start(Tag::CodeBlock(_)) => self.words.push_str("[code] "),
            Event::SoftBreak | Event::HardBreak => self.words.push(' '),
            Event::End(TagEnd::Item | TagEnd::Paragraph) => self.words.push('\n'),
            Event::Start(Tag::HtmlBlock) => self.hidden.push(range),
            Event::Html(part) => self.html.push_str(part),
            Event::InlineHtml(part) => {
                self.html.push_str(part);
                if part.starts_with("<!--") {
                    self.hidden.push(range);
                } else if is_tag(part, "<a") {
                    self.anchor = Some(range.start);
                } else if let Some(start) = self.anchor.take().filter(|_| is_tag(part, "</a")) {
                    // Without anything between its parts, a link is only an anchor.
                    self.hidden.push(start..range.end);
                }
            }
            _ => {}
        }
    }

    pub(super) fn read_heading(&mut self, event: &Event, range: Range<usize>) {
        match (event, &mut self.last_text) {
            (Event::Text(_), Some(text)) if self.in_text => text.end = range.end,
            (Event::Text(_), text) => *text = Some(range.clone()),
            (Event::End(TagEnd::Strong | TagEnd::Emphasis | TagEnd::Link), _) => {}
            (_, text) => *text = None,
        }
        self.in_text = matches!(event, Event::Text(_));
        if !matches!(event, Event::Text(_) | Event::Start(Tag::Heading { .. })) {
            self.borders.push(self.text.len());
        }
        match event {
            Event::Start(Tag::Heading { .. }) => return,
            Event::Start(tag @ (Tag::Link { .. } | Tag::Emphasis | Tag::Strong)) => {
                let is_link = matches!(tag, Tag::Link { .. });
                self.marks.push(Mark { range: range.clone(), label: String::new(), is_link });
            }
            Event::Text(text) | Event::Code(text) => {
                self.text.push_str(text);
                for mark in self.marks.iter_mut().filter(|mark| mark.holds(&range)) {
                    mark.label.push_str(text);
                }
            }
            Event::SoftBreak | Event::HardBreak => self.text.push(' '),
            _ => {}
        }
        if let Event::Code(code) = event {
            self.borders.push(self.text.len());
            self.code.push(self.text.len() - code.len()..self.text.len());
        }
        self.content.start = self.content.start.min(range.start);
        self.content.end = self.content.end.max(range.end);
    }

    /// `1.2.3` for headings that say `[1.2.3] - 2027-01-01`, `v1.2.3: Pending`,
    /// `1.2.3 (date)` or `Version 1.2.3`.
    pub(super) fn name(&self) -> &str {
        let token = self.token();
        let start = self.text.find(token).unwrap_or_default();
        let is_code = self.code.iter().any(|code| code.contains(&start));
        let is_marked = is_code || self.marks.iter().any(|mark| mark.label.contains(token));
        let is_plain = !is_marked && !self.text[..start].contains('[');
        let is_date = is_plain && !is_dated(&self.text[start + token.len()..]);
        self.number(if is_date { without_date(token) } else { token })
    }

    /// Whether the heading names exactly this version, also one like `1.1.0-2026-12-31`.
    pub(super) fn is_exactly(&self, version: &Version) -> bool {
        self.number(self.token()) == version.to_string()
    }

    /// The word of the heading that holds the version, as it is written.
    fn token(&self) -> &str {
        let title = without_word(self.text.trim());
        let ends = |at: char| at.is_whitespace() || ":,;()\u{2013}\u{2014}".contains(at);
        let bracketed = title.strip_prefix('[').and_then(|rest| rest.split(']').next());
        let token = bracketed.map_or_else(
            || title.split(ends).next().unwrap_or_default(),
            |name| without_word(name.trim()).split(ends).next().unwrap_or_default(),
        );
        // In `[1.2.3]-2027-01-01`, the link says where the version ends.
        let start = self.text.find(token).filter(|start| self.borders.contains(start));
        let end = start.and_then(|start| {
            self.borders.iter().filter(|end| **end > start).map(|end| end - start).min()
        });
        end.and_then(|end| token.get(..end)).unwrap_or(token)
    }

    /// What follows the prefix of a tag, or a `v`.
    fn number<'a>(&self, token: &'a str) -> &'a str {
        let number = |prefix: &str| {
            let rest = token.strip_prefix(prefix)?;
            rest.starts_with(|first: char| first.is_ascii_digit()).then_some(rest)
        };
        let prefixes = [self.tag_prefix.as_str(), "v", "V"];
        prefixes.into_iter().find_map(number).unwrap_or(token)
    }

    /// Whether the heading names a version, and not `1.0 compatibility`.
    fn is_version(&self) -> bool {
        let number = |part: &str| !part.is_empty() && part.bytes().all(|at| at.is_ascii_digit());
        let parts: Vec<&str> = self.name().splitn(3, '.').collect();
        let (full, short) = match parts[..] {
            [major, minor, patch] => {
                let patch = patch.starts_with(|first: char| first.is_ascii_digit());
                (number(major) && number(minor) && patch, false)
            }
            [major, minor] => (false, number(major) && number(minor)),
            _ => (false, false),
        };
        let rest = self.after_name();
        full || short && (rest.trim_matches([']', ' ']).is_empty() || is_dated(rest))
    }

    /// The heading without the version, which can look like a date: `2027.1.0`.
    pub(super) fn after_name(&self) -> &str {
        let name = self.name();
        self.text.split_once(name).map_or(self.text.as_str(), |(_, rest)| rest)
    }

    pub(super) fn is_unreleased(&self) -> bool {
        self.name().eq_ignore_ascii_case("unreleased")
    }

    /// Whether anything but empty subheadings, comments and a line like
    /// `Nothing yet.` is in it.
    pub(super) fn has_entries(&self) -> bool {
        let nothing = |line: &str| NOTHING.as_ref().is_some_and(|nothing| nothing.is_match(line));
        let lines = self.words.lines().map(str::trim).filter(|line| !line.is_empty());
        shows_something(&self.html) || lines.into_iter().any(|line| !nothing(line))
    }

    /// Remove the blocks that say there is nothing yet from a section without entries.
    /// Comments, anchors and link definitions in them stay, as blocks of their own.
    pub(super) fn without_nothing(&self, source: &str) -> String {
        if self.places.is_empty() || self.has_entries() {
            return source.to_owned();
        }
        let newline = if source.contains("\r\n") { "\r\n" } else { "\n" };
        let within = |block: &Range<usize>, part: &Range<usize>| {
            block.start <= part.start && part.end <= block.end
        };
        let mut parts: Vec<_> = self.hidden.iter().cloned().chain(definitions(source)).collect();
        parts.sort_by_key(|part| (part.start, std::cmp::Reverse(part.end)));
        let mut kept: Vec<Range<usize>> = Vec::new();
        for part in parts {
            // A comment within an anchor stays with that.
            if !kept.last().is_some_and(|last| within(last, &part)) {
                kept.push(part);
            }
        }
        // A list can go on with definitions, which are kept, and with the anchor of the
        // next heading, which is not in this section.
        let has_definition = source[self.end..].trim_start().starts_with('[');
        let limit = if has_definition { source.len() } else { self.end };
        let blocks = self.blocks.iter().map(|block| block.start..block.end.min(limit));
        let blocks: Vec<_> =
            blocks.filter(|block| self.places.iter().any(|place| within(block, place))).collect();
        blocks.iter().rev().fold(source.to_owned(), |text, block| {
            let before = source[..block.start].trim_end_matches([' ', '\t']);
            let parts: String = kept
                .iter()
                .filter(|part| within(block, part))
                .flat_map(|part| [detached(&source[part.clone()]), newline.repeat(2)])
                .collect();
            // A list can include the space in front of the next block.
            let after = &source[block.start + source[block.clone()].trim_end().len()..];
            let end = source.len() - after.trim_start_matches(['\r', '\n']).len();
            // What was above the block must not go on with what comes after it.
            let is_apart = before.trim_end_matches(newline).len() + newline.len() < before.len();
            let is_last = parts.is_empty() && end == source.len();
            let gap =
                if is_apart || is_last || before.len() == self.heading.end { "" } else { newline };
            replace(&text, &(before.len()..end), &format!("{gap}{parts}"))
        })
    }

    /// The start of its first line, which can be the anchor above the heading.
    pub(super) fn top(&self, source: &str) -> usize {
        above_anchor(source, line_start(source, self.heading.start))
    }

    /// Whether readers see anything in it.
    pub(super) fn has_text(&self) -> bool {
        !self.words.trim().is_empty() || shows_something(&self.html)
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

    /// A status at the end of the heading that is a link or emphasized as a whole,
    /// such as `[Unreleased]` with an address, and what separates it.
    fn marked_status(&self, source: &str) -> Option<Range<usize>> {
        let (alone, _) = STATUS.as_ref()?;
        let separator = Regex::new(&format!(r"{SEPARATOR}\[?$")).ok()?;
        self.marks.iter().find_map(|mark| {
            let label = mark.label.trim_matches([' ', '(', ')', '-', ':', '\u{2013}', '\u{2014}']);
            let end = mark.whole(source);
            let after = source.get(end..self.content.end).unwrap_or_default();
            let found = separator.find(&source[self.content.start..mark.range.start])?;
            let is_in = |outer: &Mark| outer.range != mark.range && outer.holds(&mark.range);
            let link = self.marks.iter().find(|outer| outer.is_link && is_in(outer));
            // `[1.1.0 - _TBD_]` keeps its bracket, and `1.1.0 - [_TBD_]` does not.
            let has_own = found.as_str().ends_with('[') && after.starts_with(']');
            let closing = [' ', ')', '*', '_'];
            let ends_link = after.trim_start_matches(closing).starts_with(']');
            // Nothing that readers see may follow it, also behind the link around it.
            let behind = link.map_or(end, |link| link.whole(source));
            let behind = source.get(behind..self.content.end).unwrap_or_default();
            let is_last = (link.is_none() || ends_link)
                && behind.chars().all(|at| at == ']' || closing.contains(&at));
            let end = end + usize::from(after.starts_with(')') || has_own);
            (is_last && alone.is_match(label)).then_some(self.content.start + found.start()..end)
        })
    }

    /// A status at the end of the last text, whatever that is in.
    fn plain_status(&self, source: &str) -> Option<Range<usize>> {
        let text = self.last_text.clone()?;
        let (_, at_end) = STATUS.as_ref()?;
        let found = at_end.find(&source[text.clone()])?;
        // The bracket of `[1.1.0 The quick one - TBD]` stays.
        let is_around = found.as_str().ends_with(']') && !found.as_str().contains('[');
        Some(text.start + found.start()..text.end - usize::from(is_around))
    }

    /// The status at the end of the heading, and what has to follow the date there.
    /// Only a link around the version gets the date, and others stay as written.
    fn status(&self, source: &str) -> Option<(Range<usize>, String)> {
        let status = self.marked_status(source).or_else(|| self.plain_status(source))?;
        let Some(link) = self.marks.iter().find(|mark| mark.is_link && mark.holds(&status)) else {
            return Some((status, String::new()));
        };
        let closing = &source[status.end..link.range.end];
        // The words of `[1.1.0 - TBD]` can also be what its address goes by.
        let is_short = closing.trim_start_matches(['*', '_']) == "]";
        let words = source.get(link.range.start + 1..link.range.end - 1)?;
        let rest = if is_short { format!("{closing}[{words}]") } else { String::new() };
        let end = if is_short { link.whole(source) } else { status.end };
        link.label.contains(self.name()).then_some((status.start..end, rest))
    }

    /// What to replace to give the heading a date. Only a word like `Unreleased`
    /// or `YYYY-MM-DD` at its end makes way; links, emphasis and a title are not touched.
    pub(super) fn date_edit(
        &self,
        source: &str,
        date: &str,
        newline: &str,
    ) -> (Range<usize>, String) {
        let (status, rest) = self.status(source).unwrap_or_else(|| {
            let ends = self.marks.iter().map(|mark| mark.whole(source));
            let end = ends.fold(self.content.end, usize::max);
            (end..end, String::new())
        });
        let has_link =
            self.marks.iter().any(|mark| mark.is_link && mark.range.start < status.start);
        let content = &source[self.content.start..status.start];
        let version = content.trim_start_matches('[').trim_end_matches(']').trim_start_matches('v');
        if !has_link && version == self.name() {
            return (self.heading.clone(), format!("## [{version}] - {date}{newline}"));
        }
        (status, format!(" - {date}{rest}"))
    }
}

impl Mark {
    const fn holds(&self, part: &Range<usize>) -> bool {
        self.range.start <= part.start && part.end <= self.range.end
    }

    /// Its end. The parser leaves the empty brackets of `[1.1.0][]` out.
    fn whole(&self, source: &str) -> usize {
        let brackets = self.is_link && source[self.range.end..].starts_with("[]");
        self.range.end + if brackets { 2 } else { 0 }
    }
}

/// What follows `Version` or `Release` in a heading.
fn without_word(title: &str) -> &str {
    title
        .split_once(' ')
        .filter(|(word, _)| matches!(word.to_lowercase().as_str(), "version" | "release"))
        .map_or(title, |(_, rest)| rest.trim_start())
}

/// The version of `1.2.3-2027-01-01` or `1.2.3-TBD`, which look like prereleases.
fn without_date(name: &str) -> &str {
    let status = || STATUS.as_ref()?.1.find(name).map(|found| found.start());
    let date = || {
        let at = name.len().checked_sub("-2027-01-01".len())?;
        name.get(at..)?.strip_prefix('-').and_then(date_in).map(|_| at)
    };
    status().or_else(date).map_or(name, |end| &name[..end])
}

/// Whether this is the tag that starts with `start`, such as `<a`, in any case.
fn is_tag(html: &str, start: &str) -> bool {
    let name = html.get(..start.len()).filter(|name| name.eq_ignore_ascii_case(start));
    name.is_some() && html[start.len()..].starts_with([' ', '\t', '\r', '\n', '>'])
}

/// A comment or a link definition without what the list or quote around it puts in
/// front of its other lines.
pub(super) fn detached(part: &str) -> String {
    let mut lines = part.trim_end().split_inclusive('\n');
    let first = lines.next().unwrap_or_default().to_owned();
    lines.fold(first, |text, line| text + line.trim_start_matches([' ', '\t', '>']))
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

/// The headings of the document itself, each with its level.
pub(super) fn headings(source: &str, tag_prefix: &str) -> Vec<(HeadingLevel, Section)> {
    let mut headings: Vec<(HeadingLevel, Section)> = Vec::new();
    let mut depth = 0_usize;
    let mut inside = false;
    for (event, range) in Parser::new_ext(source, Options::empty()).into_offset_iter() {
        if depth == 0 {
            let level = top_level_heading(&event);
            inside = level.is_some();
            headings.extend(level.map(|level| (level, Section::new(range.clone(), tag_prefix))));
        }
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
        if let Some((_, heading)) = headings.last_mut().filter(|_| inside && depth > 0) {
            heading.read_heading(&event, range);
        }
    }
    headings
}

/// The headings that name a version, whatever their level is.
pub(super) fn versions(source: &str, tag_prefix: &str) -> Vec<(HeadingLevel, Section)> {
    let mut headings = headings(source, tag_prefix);
    headings.retain(|(_, heading)| heading.is_version());
    headings
}

/// Read the `##` sections as Markdown, so that headings in code blocks, comments,
/// quotes and lists do not count. Another version under a smaller heading, as some
/// tools write patch releases, is no part of the section above it.
pub(super) fn sections(source: &str, tag_prefix: &str) -> Vec<Section> {
    let versions = versions(source, tag_prefix);
    let versions: Vec<usize> = versions.iter().map(|(_, heading)| heading.heading.start).collect();
    let mut sections: Vec<Section> = Vec::new();
    // How many blocks and inline marks the events are in, and the level of the
    // outermost one if it is a heading.
    let mut depth = 0_usize;
    let mut heading = None;
    for (event, range) in Parser::new_ext(source, Options::empty()).into_offset_iter() {
        if depth == 0 {
            heading = top_level_heading(&event);
            if heading == Some(HeadingLevel::H2) {
                sections.push(Section::new(range.clone(), tag_prefix));
            } else if heading.is_some()
                && versions.contains(&range.start)
                && let Some(section) = sections.last_mut()
            {
                section.closed = true;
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
    // A list can include the definitions below it.
    let definitions = definitions(source);
    for section in &mut sections {
        let end = end_of_text(source, &definitions, section.heading.end..section.end);
        // An anchor belongs to the heading below it.
        section.end = above_anchor(source, end).max(section.heading.end);
    }
    sections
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

/// Whether the heading has a date, also one like `January 1, 2027`, `31.12.2026` or
/// only `May 2026`, but not one that misses a part.
pub(super) fn is_dated(heading: &str) -> bool {
    DATES
        .as_ref()
        .is_some_and(|(written, unknown)| written.is_match(&unknown.replace_all(heading, "")))
}
