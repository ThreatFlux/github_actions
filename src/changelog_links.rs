//! The links of a changelog that compare two versions.

use std::ops::Range;

use pulldown_cmark::{Options, Parser};
use regex::Regex;
use semver::Version;

use super::{Release, Untagged, replace};

/// Let the comparisons of `Unreleased` and the new version start at the last tag,
/// if they start at an untagged version.
pub(super) fn compare_from_tag(source: &str, untagged: &Untagged, release: &Release) -> String {
    let Some(link) = UnreleasedLink::find(source) else { return source.to_owned() };
    let parser = Parser::new_ext(source, Options::empty());
    let to = format!("{}{}", release.tag_prefix, release.version);
    let mut edits: Vec<Range<usize>> = [("unreleased", "HEAD"), (release.version, to.as_str())]
        .iter()
        .filter_map(|(name, to)| {
            let span = &parser.reference_definitions().get(name)?.span;
            let from = link.start_of_own(&source[span.clone()], to)?;
            let version = source[span.clone()][from.clone()].strip_prefix(release.tag_prefix)?;
            let range = span.start + from.start..span.start + from.end;
            untagged.holds(version).then_some(range)
        })
        .collect();
    edits.sort_by_key(|range| std::cmp::Reverse(range.start));
    edits.iter().fold(source.to_owned(), |text, range| replace(&text, range, untagged.tag))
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

    /// Where a link says at which tag its comparison starts, if it is one of this
    /// project that ends at `to`. One of another project can have the same versions.
    fn start_of_own(&self, link: &str, to: &str) -> Option<Range<usize>> {
        let start = link.find(self.url)? + self.url.len();
        let length = link[start..].trim_end().strip_suffix(to)?.strip_suffix("...")?.len();
        link[..start - self.url.len()].trim_end().ends_with("]:").then_some(start..start + length)
    }
}

/// Point the `[Unreleased]` link at the new version, and with `own` add the
/// comparison for that version below it. Any other link is left alone.
pub(super) fn update_compare_links(
    source: &str,
    release: &Release,
    own: bool,
    newline: &str,
) -> String {
    let &Release { version, tag_prefix, last_tag, .. } = release;
    let Some(link) = UnreleasedLink::find(source) else { return source.to_owned() };
    let UnreleasedLink { range, name, url, from } = &link;
    let to = format!("{tag_prefix}{version}");
    if *from == to {
        return source.to_owned();
    }
    // A link that nobody moved since an older release would compare too much.
    let number = |tag: &str| Version::parse(tag.strip_prefix(tag_prefix)?).ok();
    let older =
        |last: &&str| number(from).zip(number(last)).is_some_and(|(from, last)| from < last);
    let from = last_tag.filter(older).unwrap_or(from);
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
pub(super) fn without_compare_link(source: &str, version: &str, tag_prefix: &str) -> String {
    let parser = Parser::new_ext(source, Options::empty());
    let definition = parser.reference_definitions().get(version);
    let Some((unreleased, link)) = UnreleasedLink::find(source).zip(definition) else {
        return source.to_owned();
    };
    let start = link.span.start;
    let own_line = source[..start].is_empty() || source[..start].ends_with('\n');
    let to = format!("{tag_prefix}{version}");
    if !own_line || unreleased.start_of_own(&source[link.span.clone()], &to).is_none() {
        return source.to_owned();
    }
    let end = source[start..].find('\n').map_or(source.len(), |length| start + length + 1);
    replace(source, &(start..end.max(link.span.end)), "")
}
