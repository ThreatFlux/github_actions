//! The links of a changelog that compare two versions.

use std::ops::Range;

use pulldown_cmark::{Options, Parser};
use regex::Regex;
use semver::Version;

use super::{Release, Untagged, insert, replace, section::definitions};

/// How a link definition can name this version: `1.2.3`, `v1.2.3`, like its tag, or any
/// of them after `Version`. The names of links ignore case.
pub(super) fn labels(version: &str, tag_prefix: &str) -> Vec<String> {
    let names = ["", "v", tag_prefix].map(|prefix| format!("{prefix}{version}"));
    let words = ["", "Version ", "Release "];
    words.iter().flat_map(|word| names.iter().map(move |name| format!("{word}{name}"))).collect()
}

/// Let the comparisons of this project start at the last tag, if they start at an
/// untagged version.
pub(super) fn compare_from_tag(source: &str, untagged: &Untagged, tag_prefix: &str) -> String {
    let Some(link) = UnreleasedLink::find(source) else { return source.to_owned() };
    // The last one comes first, so that the others stay where they are.
    definitions(source).iter().fold(source.to_owned(), |text, span| {
        let Some((from, ..)) = link.compared(&source[span.clone()]) else { return text };
        let range = span.start + from.start..span.start + from.end;
        let version = source[range.clone()].strip_prefix(tag_prefix);
        let is_untagged = version.is_some_and(|version| untagged.holds(version));
        if is_untagged { replace(&text, &range, untagged.tag) } else { text }
    })
}

/// The definition `[Unreleased]: …/compare/v1.2.2...HEAD`, not one in a code block.
struct UnreleasedLink<'a> {
    range: Range<usize>,
    /// Where it says at which tag the comparison starts.
    start: Range<usize>,
    url: &'a str,
}

impl<'a> UnreleasedLink<'a> {
    fn find(source: &'a str) -> Option<Self> {
        let parser = Parser::new_ext(source, Options::empty());
        let span = parser.reference_definitions().get("unreleased")?.span.clone();
        let range = span.start..span.start + source[span].trim_end().len();
        // An address can be in `<>` or on a line of its own, also in a quote, and a
        // title can follow it.
        let pattern = Regex::new(
            r"^\[\s*(?i:unreleased)\s*\]:[\s>]*<?(?P<url>[^\s<>]+/compare/)(?P<from>[^\s<>]+?)\.{2,3}HEAD(?:[\s>]|$)",
        )
        .ok()?;
        let link = pattern.captures(&source[range.clone()])?;
        let (url, from) = (link.name("url")?.as_str(), link.name("from")?);
        Some(Self { url, start: range.start + from.start()..range.start + from.end(), range })
    }

    /// Where a definition says at which tag its comparison starts, the dots after it and
    /// where it ends, if it is one of this project. Another project can have the same versions.
    fn compared<'b>(&self, link: &'b str) -> Option<(Range<usize>, &'b str, &'b str)> {
        let address = link.find(self.url)?;
        let start = address + self.url.len();
        let ends = |at: char| at.is_whitespace() || at == '>';
        let compared = link[start..].split(ends).next()?;
        let dots = if compared.contains("...") { "..." } else { ".." };
        let (from, to) = compared.split_once(dots)?;
        let marks = |at: char| at.is_whitespace() || at == '<' || at == '>';
        let before = link[..address].trim_end_matches(marks);
        before.ends_with("]:").then_some((start..start + from.len(), dots, to))
    }
}

/// Point the `[Unreleased]` link at the new version, and add the
/// comparison for that version below it if its heading has this `label` in brackets.
/// One that is there gets the right ends. Any other link is left alone.
pub(super) fn update_compare_links(
    source: &str,
    release: &Release,
    label: Option<&str>,
    newline: &str,
) -> String {
    let to = format!("{}{}", release.tag_prefix, release.version);
    let source = correct_own_link(source, release, &to);
    let Some(link) = UnreleasedLink::find(&source) else { return source };
    let UnreleasedLink { range, start, url } = &link;
    let parser = Parser::new_ext(&source, Options::empty());
    let missing = label.filter(|label| parser.reference_definitions().get(label).is_none());
    let own = missing.zip(first_tag(&source[start.clone()], release, &to)).map(|(label, from)| {
        // What stands before the link, such as the mark of a quote, goes on.
        let before = source[..range.start].rsplit('\n').next().unwrap_or_default();
        let dots = if source[start.end..].starts_with("...") { "..." } else { ".." };
        format!("{newline}{before}[{label}]: {url}{from}{dots}{to}")
    });
    let own = own.unwrap_or_default();
    replace(&insert(&source, range.end, &own), start, &to)
}

/// Let a comparison that the version already has go from the last tag to its own.
fn correct_own_link(source: &str, release: &Release, to: &str) -> String {
    let labels = labels(release.version, release.tag_prefix);
    labels.iter().fold(source.to_owned(), |text, label| {
        let parser = Parser::new_ext(&text, Options::empty());
        let span = parser.reference_definitions().get(label).map(|own| own.span.clone());
        let corrected = UnreleasedLink::find(&text).zip(span).and_then(|(link, span)| {
            let own = &text[span.clone()];
            let (from, dots, end) = link.compared(own)?;
            let first = first_tag(&own[from.clone()], release, to)?;
            let length = from.len() + dots.len() + end.len();
            let range = span.start + from.start..span.start + from.start + length;
            let is_own = end == to || end == "HEAD";
            is_own.then(|| replace(&text, &range, &format!("{first}{dots}{to}")))
        });
        corrected.unwrap_or(text)
    })
}

/// Where the comparison up to the new tag `to` starts. What the changelog says can be
/// a version that nobody released, or an older one that nobody moved. The last
/// tag goes before any version there, but not before something like `main`.
fn first_tag<'a>(written: &'a str, release: &Release<'a>, to: &str) -> Option<&'a str> {
    let number = written.strip_prefix(release.tag_prefix).unwrap_or(written);
    let is_version = Version::parse(number.strip_prefix('v').unwrap_or(number)).is_ok();
    let from = if is_version { release.last_tag? } else { written };
    (from != to).then_some(from)
}

/// Remove the comparison for a version that does not exist, if it has a line of its own.
pub(super) fn without_compare_link(source: &str, version: &str, tag_prefix: &str) -> String {
    let to = format!("{tag_prefix}{version}");
    labels(version, tag_prefix).iter().fold(source.to_owned(), |source, label| {
        let parser = Parser::new_ext(&source, Options::empty());
        let span = parser.reference_definitions().get(label).map(|link| link.span.clone());
        let Some((unreleased, span)) = UnreleasedLink::find(&source).zip(span) else {
            return source;
        };
        let own_line = span.start == 0 || source[..span.start].ends_with('\n');
        let compared = unreleased.compared(&source[span.clone()]);
        if !own_line || compared.is_none_or(|(.., end)| end != to) {
            return source;
        }
        let end = source[span.start..].find('\n');
        let end = end.map_or(source.len(), |length| span.start + length + 1).max(span.end);
        replace(&source, &(span.start..end), "")
    })
}
