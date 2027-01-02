//! Dates in the headings of a changelog, and what stands there instead of one.

use std::sync::LazyLock;

use regex::Regex;

/// What a heading can end with instead of a date, and what stands before that.
const MONTH: &str = concat!(
    r"(?:jan(?:uary)?|feb(?:ruary)?|mar(?:ch)?|apr(?:il)?|may|june?|july?|aug(?:ust)?",
    r"|sept?(?:ember)?|oct(?:ober)?|nov(?:ember)?|dec(?:ember)?)",
);
pub(super) const SEPARATOR: &str = r"[\s(:,/|\\\u{2013}\u{2014}-]+";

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
pub(super) static STATUS: LazyLock<Option<(Regex, Regex)>> = LazyLock::new(|| {
    let words = "(?:un|not (?:yet )?)released(?: yet)?|tb[da]|pending|planned|upcoming|wip|(?:work )?in (?:progress|development)";
    let status = format!("(?:{words}|{})", unknown_date());
    let at_end = format!(r"(?i){SEPARATOR}(?:\\?\[{status}\\?\](?:\[[^\]]*\])?|{status})\)?\]?$");
    Regex::new(&format!("(?i)^{status}$")).ok().zip(Regex::new(&at_end).ok())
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

/// The version of `1.2.3-TBD`, which looks like a prerelease.
pub(super) fn without_status(name: &str) -> &str {
    let status = STATUS.as_ref().and_then(|(_, at_end)| at_end.find(name));
    status.map_or(name, |found| &name[..found.start()])
}

/// The version of `1.2.3-2027-01-01` too.
pub(super) fn without_date(name: &str) -> &str {
    let date = || {
        let at = name.len().checked_sub("-2027-01-01".len())?;
        name.get(at..)?.strip_prefix('-').and_then(date_in).map(|_| at)
    };
    let end = without_status(name).len();
    if end < name.len() { &name[..end] } else { date().map_or(name, |end| &name[..end]) }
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
