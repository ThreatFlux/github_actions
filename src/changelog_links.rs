//! The links of a changelog that compare two versions.

use std::ops::Range;

use pulldown_cmark::{Options, Parser};
use regex::Regex;
use semver::Version;

use super::{Release, Untagged, replace, section::definitions};

/// How a link definition can name this version: `1.2.3`, `v1.2.3` or like its tag.
pub(super) fn labels(version: &str, tag_prefix: &str) -> [String; 3] {
    [version.to_owned(), format!("v{version}"), format!("{tag_prefix}{version}")]
}

/// Let the comparisons of this project start at the last tag, if they start at an
/// untagged version.
pub(super) fn compare_from_tag(source: &str, untagged: &Untagged, tag_prefix: &str) -> String {
    let Some(link) = UnreleasedLink::find(source) else { return source.to_owned() };
    // The last one comes first, so that the others stay where they are.
    definitions(source).iter().fold(source.to_owned(), |text, span| {
        let Some((from, _)) = link.compared(&source[span.clone()]) else { return text };
        let range = span.start + from.start..span.start + from.end;
        let version = source[range.clone()].strip_prefix(tag_prefix);
        let is_untagged = version.is_some_and(|version| untagged.holds(version));
        if is_untagged { replace(&text, &range, untagged.tag) } else { text }
    })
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

    /// Where a definition says at which tag its comparison starts, and where it ends,
    /// if it is one of this project. Another project can have the same versions.
    fn compared<'b>(&self, link: &'b str) -> Option<(Range<usize>, &'b str)> {
        let address = link.find(self.url)?;
        let start = address + self.url.len();
        let (from, to) = link[start..].trim_end().split_once("...")?;
        link[..address].trim_end().ends_with("]:").then_some((start..start + from.len(), to))
    }
}

/// Point the `[Unreleased]` link at the new version, and add the
/// comparison for that version below it if its heading has this `label` in brackets.
/// Any other link is left alone.
pub(super) fn update_compare_links(
    source: &str,
    release: &Release,
    label: Option<&str>,
    newline: &str,
) -> String {
    let &Release { version, tag_prefix, last_tag, .. } = release;
    let Some(link) = UnreleasedLink::find(source) else { return source.to_owned() };
    let UnreleasedLink { range, name, url, from } = &link;
    let to = format!("{tag_prefix}{version}");
    // A link that nobody moved since an older release would compare too much.
    let number = |tag: &str| Version::parse(tag.strip_prefix(tag_prefix)?).ok();
    let older =
        |last: &&str| number(from).zip(number(last)).is_some_and(|(from, last)| from < last);
    // One that is there already says nothing about the version before.
    let from = last_tag.filter(older).or_else(|| (*from != to).then_some(from)).or(last_tag);
    let parser = Parser::new_ext(source, Options::empty());
    let missing = label.filter(|label| parser.reference_definitions().get(label).is_none());
    let from = from.filter(|from| **from != to);
    let own = missing.zip(from).map_or_else(String::new, |(label, from)| {
        // What stands before the link, such as the mark of a quote, goes on.
        let before = source[..range.start].rsplit('\n').next().unwrap_or_default();
        format!("{newline}{before}[{label}]: {url}{from}...{to}")
    });
    replace(source, range, &format!("[{name}]: {url}{to}...HEAD{own}"))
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
        if !own_line || compared.is_none_or(|(_, end)| end != to) {
            return source;
        }
        let end = source[span.start..].find('\n');
        let end = end.map_or(source.len(), |length| span.start + length + 1).max(span.end);
        replace(&source, &(span.start..end), "")
    })
}
