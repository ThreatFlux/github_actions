//! Anchors such as `<a name="v1.2.3"></a>`, which some tools write above a heading.

use std::sync::LazyLock;

use regex::Regex;

/// Anchors at the end of a paragraph, from the start of a line on, with the comments
/// in and behind them. With more space in front, it is an example in a block of code.
/// A line with only `<a name="x"/>` or `<a name="x">` would hide a heading below it.
static ANCHORS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let comment = "<!--(?:[^-]|-[^-]|--[^>])*-->";
    let attributes = r#"\s(?:"[^"]*"|'[^']*'|[^<>"'])*"#;
    let inner = format!(r"(?:\s|{comment})*</a\s*>");
    let first = format!(r"<a{attributes}>[ \t]*(?:</a\s*>|{comment}{inner})");
    let other = format!(r"(?:<a{attributes}>{inner}|<a{attributes}/>|{comment})");
    Regex::new(&format!(r"(?i)(?:^|\n)( {{0,3}}{first}(?:\s*{other})*)$")).ok()
});

/// Whether one of these tags links to something. What a comment or the value of an
/// attribute says does not count.
fn has_link(anchors: &str) -> bool {
    static LINK: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r#"(?is)<!--.*?-->|"[^"]*"|'[^']*'|(\shref\s*=)"#).ok());
    let mut found = LINK.iter().flat_map(|link| link.captures_iter(anchors));
    found.any(|link| link.get(1).is_some())
}

/// Whether the text starts with a heading that has a version, which one of these
/// anchors names: `1.2.3`, `v1.2.3`, `1-2-3` or `123`, with or without a date.
fn name_heading(anchors: &str, text: &str) -> bool {
    static VERSION: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"^(?:#+[^\n]*?|[^\n#]*?)(\d+(?:\.\d+)+)[^\n]*(?:\n {0,3}(?:-+|=+)\s*(?:\n|$))?")
            .ok()
    });
    let Some(found) = VERSION.as_ref().and_then(|version| version.captures(text)) else {
        return false;
    };
    let is_heading = text.starts_with('#') || found[0].trim_end().ends_with(['-', '=']);
    let names = [".", "-", ""].map(|dot| found[1].replace('.', dot));
    let is_name = |word: &str| {
        let number = word.trim_start_matches(|at: char| !at.is_ascii_digit());
        names.iter().any(|name| {
            number.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
        })
    };
    is_heading && anchors.split(['"', '\'', '=', ' ', '\t', '\n', '<', '>']).any(is_name)
}

/// Where the anchors of the heading at or below `at` start, or `at`. Behind a blank
/// line, they have to name its version.
pub(super) fn above_anchor(source: &str, at: usize) -> usize {
    let before = source[..at].trim_end();
    let heading = source[before.len()..].trim_start();
    let gap = &source[before.len()..source.len() - heading.len()];
    let is_right_above =
        gap.matches('\n').count() == 1 && (heading.is_empty() || heading.starts_with('#'));
    let lines = before.split_inclusive('\n').rev().take_while(|line| !line.trim().is_empty());
    let mut paragraph = &before[before.len() - lines.map(str::len).sum::<usize>()..];
    while let Some(anchors) = ANCHORS.as_ref().and_then(|any| any.captures(paragraph)?.get(1)) {
        let anchors = anchors.as_str();
        if !has_link(anchors) {
            let is_own = is_right_above || name_heading(anchors, heading);
            return if is_own { before.len() - anchors.len() } else { at };
        }
        // A link stays where it is, and an anchor can still follow it.
        paragraph = anchors.split_once('\n').map_or("", |(_, rest)| rest);
    }
    at
}
