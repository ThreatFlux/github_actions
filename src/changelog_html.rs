//! HTML in a changelog: what readers see of it, and the anchors above a heading, such
//! as `<a name="v1.2.3"></a>`.

use std::sync::LazyLock;

use regex::Regex;

/// Whether this is the tag that starts with `start`, such as `<a`, in any case.
pub(super) fn is_tag(html: &str, start: &str) -> bool {
    let name = html.get(..start.len()).filter(|name| name.eq_ignore_ascii_case(start));
    name.is_some() && html[start.len()..].starts_with([' ', '\t', '\r', '\n', '>'])
}

/// Whether readers see anything of this HTML: text, or a picture.
pub(super) fn shows_something(html: &str) -> bool {
    let (Ok(comment), Ok(tag)) = (
        Regex::new(r"(?s)<!--.*?(?:-->|$)"),
        Regex::new(r"(?s)<(?:\x22[^\x22]*\x22|\x27[^\x27]*\x27|[^>\x22\x27])*>"),
    ) else {
        return true;
    };
    let html = comment.replace_all(html, "");
    ["<img", "<picture", "<svg", "<video"].iter().any(|part| html.to_lowercase().contains(part))
        || !tag.replace_all(&html, "").trim().is_empty()
}

/// Anchors at the end of a paragraph, from the start of a line on, with the comments
/// in and behind them. With more space in front, it is an example in a block of code.
/// The second one leaves out those that hide a heading right below them, because
/// `<a name="x"/>` or `<a name="x">` is alone on the first line.
static ANCHORS: LazyLock<Option<(Regex, Regex)>> = LazyLock::new(|| {
    let comment = "<!--(?:[^-]|-[^-]|--[^>])*-->";
    let attributes = r"\s(?:\x22[^\x22]*\x22|\x27[^\x27]*\x27|[^<>\x22\x27])*";
    let inner = format!(r"(?:\s|{comment})*</a\s*>");
    let first = format!(r"<a{attributes}>[ \t]*(?:</a\s*>|{comment}{inner})");
    let any = format!(r"(?:<a{attributes}>{inner}|<a{attributes}/>)");
    let anchors = |first: &str| {
        Regex::new(&format!(r"(?i)(?:^|\n)( {{0,3}}{first}(?:\s*(?:{any}|{comment}))*)$")).ok()
    };
    anchors(&any).zip(anchors(&first))
});

/// The values that `attributes` have in these tags, not in comments or other values.
fn values<'a>(tags: &'a str, attributes: &[&str]) -> Vec<&'a str> {
    static VALUES: LazyLock<Option<Regex>> = LazyLock::new(|| {
        let value = r"(?:\x22([^\x22]*)\x22|\x27([^\x27]*)\x27|([^\s\x22\x27<>]+))";
        let other = r"<!--.*?-->|\x22[^\x22]*\x22|\x27[^\x27]*\x27";
        Regex::new(&format!(r"(?is){other}|\s([a-z]+)\s*=\s*{value}")).ok()
    });
    let found = VALUES.iter().flat_map(|values| values.captures_iter(tags));
    let wanted = found.filter(|one| {
        one.get(1).is_some_and(|name| {
            attributes.iter().any(|attribute| attribute.eq_ignore_ascii_case(name.as_str()))
        })
    });
    wanted.filter_map(|one| Some(one.iter().skip(2).flatten().next()?.as_str())).collect()
}

/// Whether the text starts with a heading that has a version, which one of these
/// anchors names: `1.2.3`, `v1.2.3`, `1-2-3` or `123`, with or without a date, or
/// its tag.
fn name_heading(anchors: &str, text: &str, tag_prefix: &str) -> bool {
    static VERSION: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"\d+(?:\.\d+)+(?:[-+][0-9a-zA-Z.+-]+)?").ok());
    static DATE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"-+\d{4}-\d\d-\d\d$").ok());
    let undated = |name: &str| {
        let date = DATE.as_ref().and_then(|date| date.find(name));
        name[..date.map_or(name.len(), |date| date.start())].to_owned()
    };
    let mut lines = text.lines();
    let heading = lines.next().unwrap_or_default();
    let is_underline = |line: &str| {
        let line = line.trim();
        !line.is_empty() && ["-", "="].iter().any(|mark| line.replace(mark, "").is_empty())
    };
    let is_heading = heading.starts_with('#') || lines.next().is_some_and(is_underline);
    // A prefix can have a number of its own.
    let tagged = heading.split_once(tag_prefix).map(|(_, rest)| rest);
    let tagged = tagged.filter(|rest| rest.starts_with(|at: char| at.is_ascii_digit()));
    let Some(version) = VERSION.as_ref().and_then(|any| any.find(tagged.unwrap_or(heading))) else {
        return false;
    };
    // In an address, GitHub leaves out the dots, and other tools replace them.
    let spelled = |name: &str| {
        let name = name.to_lowercase();
        [name.replace(['.', '+'], "-"), name.replace(['.', '+'], ""), name]
    };
    let (names, tag_prefixes) = (spelled(&undated(version.as_str())), spelled(tag_prefix));
    // `v10.2.2` ends like 0.2.2 and is another version.
    let is_prefix = |text: &str| {
        let word = text.trim_end_matches(['.', '-']);
        tag_prefixes.iter().any(|prefix| prefix == text)
            || !word.ends_with(|at: char| at.is_ascii_digit())
    };
    let is_name = |value: &&str| {
        let value = undated(value).to_lowercase();
        names.iter().any(|name| value.strip_suffix(name.as_str()).is_some_and(is_prefix))
    };
    is_heading && values(anchors, &["id", "name"]).iter().any(is_name)
}

/// The anchors in the paragraph above the heading at or below `at`.
fn anchors_above<'a>(source: &'a str, at: usize, anchors: &Regex) -> Option<&'a str> {
    let before = source[..at].trim_end();
    let lines = before.split_inclusive('\n').rev().take_while(|line| !line.trim().is_empty());
    let mut paragraph = &before[before.len() - lines.map(str::len).sum::<usize>()..];
    loop {
        let found = anchors.captures(paragraph)?.get(1)?.as_str();
        if values(found, &["href"]).is_empty() {
            return Some(found);
        }
        // A link stays where it is, and an anchor can still follow it.
        paragraph = found.split_once('\n')?.1;
    }
}

/// Where the anchors of the heading at or below `at` start, or `at`. Behind a blank
/// line, they have to name its version.
pub(super) fn above_anchor(source: &str, at: usize, tag_prefix: &str) -> usize {
    let Some((any, harmless)) = ANCHORS.as_ref() else { return at };
    let end = source[..at].trim_end().len();
    let heading = source[end..].trim_start();
    let is_near = heading.is_empty() || heading.starts_with('#');
    let anchors = if is_near && lines_between(source, end, heading) == 1 {
        anchors_above(source, at, harmless)
    } else {
        anchors_above(source, at, any).filter(|anchors| name_heading(anchors, heading, tag_prefix))
    };
    anchors.map_or(at, |anchors| end - anchors.len())
}

/// Whether the heading at `at` needs a blank line, because its anchors hide it when
/// what stands above them goes.
pub(super) fn needs_blank_line(source: &str, at: usize) -> bool {
    let Some((any, harmless)) = ANCHORS.as_ref() else { return false };
    let end = source[..at].trim_end().len();
    lines_between(source, end, source[end..].trim_start()) == 1
        && anchors_above(source, at, harmless).is_none()
        && anchors_above(source, at, any).is_some()
}

/// How many line ends there are from `end` to where `rest` of the source starts.
fn lines_between(source: &str, end: usize, rest: &str) -> usize {
    source[end..source.len() - rest.len()].matches('\n').count()
}
