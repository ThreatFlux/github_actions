use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag};
use semver::Version;

use super::{
    Release, Section, Untagged, civil_date, date_corrected_release, release_date, sections, today,
};

const DATE: &str = "2027-01-02";
const NOTES: &str = "\n### Features\n\n- feat: add thing (abc1234)\n";
const LISTED: &str = "### Features\n\n- feat: add thing (abc1234)";

fn date_release(source: &str, version: &str, date: &str, notes: &str) -> String {
    super::date_release(source, &Release { version, date, notes, tag_prefix: "v", last_tag: None })
}

#[test]
fn entries_under_unreleased_move_into_the_dated_section() {
    let source = "# Changelog\n\n## [Unreleased]\n\n### Fixed\n\n- A bug.\n\n## [1.0.0] - 2026-01-01\n\n- First.\n";
    assert_eq!(
        date_release(source, "1.0.1", DATE, NOTES),
        "# Changelog\n\n## [Unreleased]\n\n## [1.0.1] - 2027-01-02\n\n### Fixed\n\n- A bug.\n\n## [1.0.0] - 2026-01-01\n\n- First.\n"
    );
}

#[test]
fn an_empty_unreleased_section_gets_the_listed_commits() {
    let source = "# Changelog\n\n## [Unreleased]\n\n### Added\n\n<!-- entries go here -->\n\n## [1.0.0] - 2026-01-01\n";
    assert_eq!(
        date_release(source, "1.1.0", DATE, NOTES),
        "# Changelog\n\n## [Unreleased]\n\n### Added\n\n<!-- entries go here -->\n\n## [1.1.0] - 2027-01-02\n\n### Features\n\n- feat: add thing (abc1234)\n\n## [1.0.0] - 2026-01-01\n"
    );
}

#[test]
fn a_release_without_entries_or_commits_still_says_what_it_is() {
    let dated = date_release("# Changelog\n\n## [Unreleased]\n", "1.0.1", DATE, "\n");
    assert_eq!(
        dated,
        "# Changelog\n\n## [Unreleased]\n\n## [1.0.1] - 2027-01-02\n\n### Changed\n\n- Maintenance release without functional changes.\n"
    );
}

#[test]
fn a_changelog_without_unreleased_gets_the_section_on_top() {
    let source = "# Changelog\n\n## 1.0.0 (2026-01-01)\n\n- First.\n";
    let dated = date_release(source, "1.1.0", DATE, NOTES);
    assert!(
        dated.starts_with("# Changelog\n\n## [1.1.0] - 2027-01-02\n\n### Features\n"),
        "{dated}"
    );
    assert!(dated.ends_with("(abc1234)\n\n## 1.0.0 (2026-01-01)\n\n- First.\n"), "{dated}");
    assert_eq!(
        date_release("", "1.1.0", DATE, NOTES),
        "## [1.1.0] - 2027-01-02\n\n### Features\n\n- feat: add thing (abc1234)\n"
    );
}

#[test]
fn a_dated_section_is_left_alone_and_an_undated_one_gets_the_date() {
    for heading in
        ["## [1.0.1] - 2026-12-31", "## v1.0.1 (2026-12-31)", "## [1.0.1](u) (2026-12-31)"]
    {
        let source = format!("## [Unreleased]\n\n- Later.\n\n{heading}\n\n- Fixed.\n");
        assert_eq!(date_release(&source, "1.0.1", DATE, NOTES), source);
        assert_eq!(release_date(&source, "1.0.1").as_deref(), Some("2026-12-31"));
    }
    for written in
        ["(January 1, 2027)", "- 1 Jan 2027", "- December 8th, 2026", "- May 2026", "- 2026/12/08"]
    {
        let source = format!("## [Unreleased]\n\n- Later.\n\n## 1.0.1 {written}\n\n- Fixed.\n");
        assert_eq!(date_release(&source, "1.0.1", DATE, NOTES), source);
    }
    let undated = "## [Unreleased]\n\n## [1.0.1]\n\n- Fixed.\n";
    assert_eq!(release_date(undated, "1.0.1"), None);
    assert_eq!(
        date_release(undated, "1.0.1", DATE, NOTES),
        "## [Unreleased]\n\n## [1.0.1] - 2027-01-02\n\n- Fixed.\n"
    );
}

#[test]
fn headings_in_code_blocks_and_comments_are_not_sections() {
    let source = "<!--\n## [Unreleased]\n-->\n\n```text\n## [1.0.1] - 2020-01-01\n```\n\n## [Unreleased]\n\n- Entry.\n";
    let sections = sections(source);
    let names: Vec<&str> = sections.iter().map(Section::name).collect();
    assert_eq!(names, ["Unreleased"]);
    assert!(
        date_release(source, "1.0.1", DATE, NOTES)
            .ends_with("## [Unreleased]\n\n## [1.0.1] - 2027-01-02\n\n- Entry.\n")
    );
}

#[test]
fn compare_links_follow_the_release() {
    let source = "## [Unreleased]\n\n## [1.0.0] - 2026-01-01\n\n[Unreleased]: https://example.com/compare/v1.0.0...HEAD\n[1.0.0]: https://example.com/releases/tag/v1.0.0\n";
    let dated = date_release(source, "1.1.0", DATE, NOTES);
    assert!(
        dated.ends_with(
            "\n\n[Unreleased]: https://example.com/compare/v1.1.0...HEAD\n[1.1.0]: https://example.com/compare/v1.0.0...v1.1.0\n[1.0.0]: https://example.com/releases/tag/v1.0.0\n"
        ),
        "{dated}"
    );
}

#[test]
fn compare_links_follow_a_section_that_only_gets_its_date() {
    let source =
        "## [1.1.0]\n\n- Entry.\n\n[unreleased]: https://example.com/compare/v1.0.0...HEAD\n";
    assert_eq!(
        date_release(source, "1.1.0", DATE, NOTES),
        "## [1.1.0] - 2027-01-02\n\n- Entry.\n\n[unreleased]: https://example.com/compare/v1.1.0...HEAD\n[1.1.0]: https://example.com/compare/v1.0.0...v1.1.0\n"
    );
}

#[test]
fn a_section_that_only_gets_its_date_keeps_the_link_in_its_heading() {
    let source = "## [1.1.0](https://example.com/tag/v1.1.0)\n\n- Entry.\n\n[Unreleased]: https://example.com/compare/v1.0.0...HEAD\n";
    assert_eq!(
        date_release(source, "1.1.0", DATE, NOTES),
        "## [1.1.0](https://example.com/tag/v1.1.0) - 2027-01-02\n\n- Entry.\n\n[Unreleased]: https://example.com/compare/v1.1.0...HEAD\n"
    );
}

#[test]
fn compare_links_get_the_configured_tag_prefix() {
    // `sdk2` and `1.1.0` cannot be told apart in `sdk21.1.0`.
    for tag_prefix in ["sdk2-v", "sdk2", ""] {
        let release =
            Release { version: "1.1.0", date: DATE, notes: NOTES, tag_prefix, last_tag: None };
        let source = format!(
            "## [Unreleased]\n\n[Unreleased]: https://example.com/compare/{tag_prefix}1.0.0...HEAD\n"
        );
        let dated = super::date_release(&source, &release);
        assert!(
            dated.ends_with(&format!(
                "\n[Unreleased]: https://example.com/compare/{tag_prefix}1.1.0...HEAD\n[1.1.0]: https://example.com/compare/{tag_prefix}1.0.0...{tag_prefix}1.1.0\n"
            )),
            "{dated}"
        );
    }
}

/// Nobody moved the link when 1.0.0 was released.
#[test]
fn a_comparison_starts_at_the_last_tag() {
    for (from, start) in [("v0.9.0", "v1.0.0"), ("v1.0.0", "v1.0.0"), ("main", "main")] {
        let source =
            format!("## [Unreleased]\n\n[Unreleased]: https://example.com/compare/{from}...HEAD\n");
        let release = Release {
            version: "1.1.0",
            date: DATE,
            notes: NOTES,
            tag_prefix: "v",
            last_tag: Some("v1.0.0"),
        };
        let dated = super::date_release(&source, &release);
        assert!(
            dated.ends_with(&format!("[1.1.0]: https://example.com/compare/{start}...v1.1.0\n")),
            "{dated}"
        );
    }
}

/// Without `Unreleased`, the section goes above the newest version.
#[test]
fn a_new_section_goes_above_the_versions_at_any_level() {
    for (above, versions) in [
        ("# Changelog\n\n## About this file\n\nText.\n\n", "## [1.0.0] - 2026-01-01\n\n- First.\n"),
        ("", "# 1.0.1 (2026-12-08)\n\nText.\n\n## Fixed\n\n- Old fix.\n"),
        (
            "# Changelog\n\n",
            "### [1.0.1](https://example.com) (2026-12-08)\n\n* Fix.\n\n## 1.0.0\n",
        ),
        ("---\ntitle: Changelog\n---\n\n", "## 1.0.0 (2026-01-01)\n\n- First.\n"),
        ("", "1.0.1 / 2026-12-08\n==================\n\n* Fix.\n"),
        ("# [Unreleased]\n\n## Added\n\n", "# [0.9] - 2026-12-08\n"),
    ] {
        assert_eq!(
            date_release(&format!("{above}{versions}"), "1.1.0", DATE, NOTES),
            format!("{above}## [1.1.0] - 2027-01-02\n\n{LISTED}\n\n{versions}")
        );
    }
}

/// Headings without a date, and how they look with one.
const HEADINGS: &[(&str, &str)] = &[
    (
        r#"[1.1.0](https://example.com/v1.1.0 "Release notes")"#,
        r#"[1.1.0](https://example.com/v1.1.0 "Release notes") - 2027-01-02"#,
    ),
    // A date in an address is not one that a reader sees.
    (
        "[1.1.0](https://example.com/releases/2026-12-15/v1.1.0)",
        "[1.1.0](https://example.com/releases/2026-12-15/v1.1.0) - 2027-01-02",
    ),
    ("[v1.1.0](<https://example.com/a b>)", "[v1.1.0](<https://example.com/a b>) - 2027-01-02"),
    (
        "[1.1.0](https://example.com/notes-pending)",
        "[1.1.0](https://example.com/notes-pending) - 2027-01-02",
    ),
    (
        "[1.1.0](https://example.com/notes-pending) - Pending",
        "[1.1.0](https://example.com/notes-pending) - 2027-01-02",
    ),
    (
        "[1.1.0](<https://example.com/notes  1.1.0>)",
        "[1.1.0](<https://example.com/notes  1.1.0>) - 2027-01-02",
    ),
    ("1.1.0 `cache: planned`", "1.1.0 `cache: planned` - 2027-01-02"),
    ("1.1.0 **The  quick one** (TBA)", "1.1.0 **The  quick one** - 2027-01-02"),
    ("[1.1.0] The one ##", "[1.1.0] The one - 2027-01-02 ##"),
    ("[1.1.0](https://example.com/tag): Pending", "[1.1.0](https://example.com/tag) - 2027-01-02"),
    ("v1.1.0: TBD", "[1.1.0] - 2027-01-02"),
    ("1.1.0\u{2014}planned", "[1.1.0] - 2027-01-02"),
    ("Version 1.1.0", "Version 1.1.0 - 2027-01-02"),
    ("[1.1.0][tag] - Unreleased", "[1.1.0][tag] - 2027-01-02"),
    ("**[1.1.0](https://example.com/tag)**", "**[1.1.0](https://example.com/tag)** - 2027-01-02"),
    ("[**v1.1.0**][tag] (TBD)", "[**v1.1.0**][tag] - 2027-01-02"),
    (
        "1.1.0 ([diff](https://example.com/2026-12-15))",
        "1.1.0 ([diff](https://example.com/2026-12-15)) - 2027-01-02",
    ),
    ("[1.1.0] The quick one", "[1.1.0] The quick one - 2027-01-02"),
    ("<a id=\"new\"></a>1.1.0", "<a id=\"new\"></a>1.1.0 - 2027-01-02"),
    ("v1.1.0 - TBD ##", "[1.1.0] - 2027-01-02"),
    ("[1.1.0] - YYYY-MM-DD", "[1.1.0] - 2027-01-02"),
    ("[1.1.0] - 2026-xx-xx", "[1.1.0] - 2027-01-02"),
    (
        "[1.1.0](https://example.com/tag) (????-??-??)",
        "[1.1.0](https://example.com/tag) - 2027-01-02",
    ),
    ("[1.1.0] - In progress", "[1.1.0] - 2027-01-02"),
    ("[1.1.0] - [Unreleased]", "[1.1.0] - 2027-01-02"),
    ("[1.1.0] - Maybe", "[1.1.0] - Maybe - 2027-01-02"),
    ("[v1.1.0]", "[1.1.0] - 2027-01-02"),
];

#[test]
fn a_heading_that_gets_its_date_keeps_every_link_as_written() {
    for (heading, dated) in HEADINGS {
        let rest = "\n\n- Entry.\n\n[tag]: https://example.com/tag\n";
        let source = format!("## {heading}{rest}");
        assert_eq!(
            date_release(&source, "1.1.0", DATE, NOTES),
            format!("## {dated}{rest}"),
            "{heading}"
        );
        assert_eq!(release_date(&source, "1.1.0"), None, "{heading}");
        assert_eq!(release_date(&format!("## {dated}{rest}"), "1.1.0").as_deref(), Some(DATE));
    }
}

#[test]
fn entries_written_in_html_are_entries() {
    for entries in [
        "<ul><li>Fixed the UI.</li></ul>",
        "<img src=\"new.png\">",
        "![](new.png)",
        "Text <!-- with a note -->",
    ] {
        let source = format!("## [Unreleased]\n\n{entries}\n\n## [1.0.0] - 2026-01-01\n");
        let dated = format!(
            "## [Unreleased]\n\n## [1.1.0] - 2027-01-02\n\n{entries}\n\n## [1.0.0] - 2026-01-01\n"
        );
        assert_eq!(date_release(&source, "1.1.0", DATE, NOTES), dated);
    }
    for placeholder in [
        "<!-- Add entries here. -->",
        "<!--\n- Entry.\n\n<b>Like this</b>\n-->",
        "<a id=\"unreleased\"></a>",
        "### Fixed\n\n<!-- nothing yet -->",
    ] {
        let source = format!("## [Unreleased]\n\n{placeholder}\n\n## [1.0.0] - 2026-01-01\n");
        let dated = format!(
            "## [Unreleased]\n\n{placeholder}\n\n## [1.1.0] - 2027-01-02\n\n{LISTED}\n\n## [1.0.0] - 2026-01-01\n"
        );
        assert_eq!(date_release(&source, "1.1.0", DATE, NOTES), dated);
    }
}

#[test]
fn a_section_without_entries_that_gets_its_date_lists_the_commits() {
    assert_eq!(
        date_release("## [1.1.0] - TBD\n\n## [1.0.0] - 2026-01-01\n", "1.1.0", DATE, NOTES),
        format!("## [1.1.0] - 2027-01-02\n\n{LISTED}\n\n## [1.0.0] - 2026-01-01\n")
    );
    assert_eq!(
        date_release("## [1.1.0][t]\n[t]: https://example.com\n", "1.1.0", DATE, NOTES),
        format!("## [1.1.0][t] - 2027-01-02\n\n{LISTED}\n\n[t]: https://example.com\n")
    );
}

const OLD: &str = "## [0.2.2] - 2026-01-01\n\n- First.\n\n";
const LINKS_FROM_0_2_3: &str = "[Unreleased]: https://example.com/compare/v0.2.3...HEAD\n[0.2.3]: https://example.com/compare/v0.2.2...v0.2.3\n";
const LINKS_FROM_1_0_0: &str = "[Unreleased]: https://example.com/compare/v1.0.0...HEAD\n[1.0.0]: https://example.com/compare/v0.2.2...v1.0.0\n";
const LINK_FROM_0_2_2: &str = "[Unreleased]: https://example.com/compare/v0.2.2...HEAD\n";

/// 0.2.3 was merged and never tagged. 1.0.0 takes its place.
fn corrected(source: &str, notes: &str) -> String {
    corrected_with("v", source, notes)
}

fn corrected_with(tag_prefix: &str, source: &str, notes: &str) -> String {
    let (released, merged) = (Version::new(0, 2, 2), Version::new(0, 3, 0));
    let tag = format!("{tag_prefix}0.2.2");
    let untagged = Untagged { released: &released, tag: &tag, merged: &merged };
    let release = Release { version: "1.0.0", date: DATE, notes, tag_prefix, last_tag: Some(&tag) };
    date_corrected_release(source, &untagged, &release)
}

const CORRECTED: &str =
    "### Breaking Changes\n- feat!: new API (def5678)\n\n### Bug Fixes\n- fix: a bug (abc1234)";

/// Each source and what becomes of it, above an older section and its links.
/// `LIST` stands for the commits of 1.0.0.
fn assert_corrected(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        let source = format!("{source}{OLD}{LINKS_FROM_0_2_3}");
        let expected = expected.replace("LIST", CORRECTED);
        let expected = format!("{expected}{OLD}{LINKS_FROM_1_0_0}");
        assert_eq!(corrected(&source, CORRECTED), expected);
        let [source, expected] = [source, expected].map(|text| text.replace('\n', "\r\n"));
        assert_eq!(corrected(&source, CORRECTED), expected);
    }
}

#[test]
fn a_version_that_was_never_tagged_gives_its_entries_to_the_next_one() {
    assert_corrected(&[
        (
            "## [Unreleased]\n\n- Breaking.\n\n## [0.2.3] - 2026-12-30\n\n- **A** fix.\n\n",
            "## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\n- Breaking.\n\n- **A** fix.\n\n",
        ),
        (
            "## [1.0.0] - TBD\n\n- Breaking.\n\n## [0.2.3] - 2026-12-30\n\n- A fix.\n\n",
            "## [1.0.0] - 2027-01-02\n\n- Breaking.\n\n- A fix.\n\n",
        ),
        // A later version that someone plans keeps its section.
        (
            "## [Unreleased]\n\n- Breaking.\n\n## [2.0.0] - Planned\n\n- Future API.\n\n## [0.2.3] - 2026-12-30\n\n- A fix.\n\n",
            "## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\n- Breaking.\n\n- A fix.\n\n## [2.0.0] - Planned\n\n- Future API.\n\n",
        ),
        // The list of commits stands beside what is written about later ones.
        (
            "## [Unreleased]\n\n- Breaking.\n\n## [0.2.3] - 2026-12-30\n\n### Bug Fixes\n- fix: a bug (abc1234)\n\n",
            "## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\n- Breaking.\n\n### Bug Fixes\n- fix: a bug (abc1234)\n\n",
        ),
        // It is no maintenance release any more.
        (
            "## [Unreleased]\n\n- Breaking.\n\n## [0.2.3] - 2026-12-30\n\n### Changed\n\n- Maintenance release without functional changes.\n\n",
            "## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\n- Breaking.\n\n",
        ),
    ]);
}

/// Nobody wrote about the commits after 0.2.3, so 1.0.0 lists its commits.
#[test]
fn a_correction_lists_the_commits_above_what_someone_wrote() {
    assert_corrected(&[
        (
            "## [Unreleased]\n\n## [0.3.0] - 2026-12-31\n\n- More.\n\n## [0.2.3]\n\n- A fix.\n\n",
            "## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\nLIST\n\n### Changed\n\n- More.\n\n- A fix.\n\n",
        ),
        // Without `Unreleased` the version takes over the first heading.
        (
            "# Changelog\n\n## [0.2.3] - 2026-12-30\n\n- A fix.\n\n",
            "# Changelog\n\n## [1.0.0] - 2027-01-02\n\nLIST\n\n### Changed\n\n- A fix.\n\n",
        ),
        (
            "## [2.0.0] - Planned\n\n- Future API.\n\n## [0.3.0]\n\n- More.\n\n## [0.2.3] - 2026-12-30\n\n- A fix.\n\n",
            "## [2.0.0] - Planned\n\n- Future API.\n\n## [1.0.0] - 2027-01-02\n\nLIST\n\n### Changed\n\n- More.\n\n- A fix.\n\n",
        ),
        // Empty subheadings do not take in what had none.
        (
            "## [Unreleased]\n### Added\n\n### Fixed\n\n## [0.2.3]\n\n- A fix.\n\n",
            "## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\nLIST\n\n### Changed\n\n- A fix.\n\n### Added\n\n### Fixed\n\n",
        ),
        // Entries that name a commit are still someone's words, under any title.
        (
            "## [Unreleased]\n\n## [0.2.3] - 2026-12-30\n\n### Bug Fixes\n\n- A fix (abc1234)\n\n",
            "## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\nLIST\n\n### Bug Fixes\n\n- A fix (abc1234)\n\n",
        ),
        // The same commits are listed once, whatever is written around them.
        (
            "## [Unreleased]\n\n## [0.2.3] - 2026-12-30\n\n### Bug Fixes\n- fix: a bug (abc1234)\n- It is faster too.\n\n### Security\n\n- A rule.\n\n",
            "## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\nLIST\n\n### Bug Fixes\n- It is faster too.\n\n### Security\n\n- A rule.\n\n",
        ),
        (
            "## [Unreleased]\n\n## [0.2.3] - 2026-12-30\n\n### Bug Fixes\n- fix: a bug (abc1234)\n\n  It also needs a new key.\n\n",
            "## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\nLIST\n\n### Bug Fixes\n- fix: a bug (abc1234)\n\n  It also needs a new key.\n\n",
        ),
    ]);
}

#[test]
fn a_correction_lists_only_the_commits_when_nobody_wrote_an_entry() {
    let list = "### Bug Fixes\n- fix: a bug (abc1234)";
    for entries in [
        "",
        "### Fixed\n\n<!-- entries go here -->\n",
        "### Changed\n\n- Maintenance release without functional changes.\n",
        &format!("{list}\n"),
        // The list was put above an empty template.
        &format!("{list}\n\n### Fixed\n\n<!-- entries go here -->\n"),
    ] {
        assert_corrected(&[(
            &format!("## [Unreleased]\n\n## [0.2.3] - 2026-12-30\n\n{entries}\n"),
            "## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\nLIST\n\n",
        )]);
    }
}

/// Someone dated the section of 1.0.0 by hand, so it keeps that date.
#[test]
fn a_correction_completes_a_section_that_has_a_date() {
    let list = "### Bug Fixes\n- fix: a bug (abc1234)";
    for (entries, rest) in
        [(list, ""), ("- A fix.", "\n\n### Changed\n\n- A fix."), ("### Fixed", "")]
    {
        assert_corrected(&[
            (
                &format!(
                    "## [Unreleased]\n\n## [1.0.0] - 2026-12-31\n\n## [0.2.3] - 2026-12-30\n\n{entries}\n\n"
                ),
                &format!("## [Unreleased]\n\n## [1.0.0] - 2026-12-31\n\nLIST{rest}\n\n"),
            ),
            (
                "## [1.0.0] - 2026-12-31\n\n- Breaking.\n\n## [0.2.3] - 2026-12-30\n\n- Old.\n\n",
                "## [1.0.0] - 2026-12-31\n\n- Breaking.\n\n- Old.\n\n",
            ),
        ]);
    }
    // Its comparison can be there as well, from the version that has no tag.
    let source = format!(
        "## [1.0.0] - 2026-12-31\n\n- Breaking.\n\n{OLD}{}",
        LINKS_FROM_1_0_0.replace("v0.2.2", "v0.2.3")
    );
    assert_eq!(corrected(&source, CORRECTED), source.replace("v0.2.3", "v0.2.2"));
}

/// An example of a heading has to stay code, or it starts a section.
#[test]
fn a_correction_keeps_indented_code_as_it_is() {
    let example = "    ## [2.0.0] - Planned\n\n- Fix for code blocks.";
    for (own, moved) in [
        ("\nBreaking change.\n", format!("Breaking change.\n\n{example}")),
        ("\n- Breaking.\n", format!("- Breaking.\n\n<!-- -->\n\n{example}")),
        // The second line belongs to the item, although it is not indented.
        ("\n- Breaking.\nNew API.\n", format!("- Breaking.\nNew API.\n\n<!-- -->\n\n{example}")),
        ("\n- Breaking.\n\nNew API.\n", format!("- Breaking.\n\nNew API.\n\n{example}")),
        ("", format!("LIST\n\n### Changed\n\n{example}")),
    ] {
        let source = format!("## [Unreleased]\n{own}\n## [0.2.3] - 2026-12-30\n\n{example}\n\n");
        let expected = format!("## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\n{moved}\n\n");
        assert_corrected(&[(&source, &expected)]);
        let source = corrected(&format!("{source}{OLD}"), CORRECTED);
        assert!(sections(&source).iter().all(|section| section.name() != "2.0.0"), "{source}");
        // A heading in a list item is no section, but readers would see it.
        let mut blocks = Parser::new_ext(&source, Options::empty())
            .filter(|event| matches!(event, Event::Start(_) | Event::Text(_)));
        let mut block = None;
        let found = blocks.find(|event| match event {
            Event::Text(text) => text.contains("2.0.0"),
            other => {
                block = Some(other.clone());
                false
            }
        });
        assert!(found.is_some(), "{source}");
        assert_eq!(block, Some(Event::Start(Tag::CodeBlock(CodeBlockKind::Indented))), "{source}");
    }
}

/// Another project can have the same versions, and the same labels for them.
#[test]
fn a_correction_leaves_the_links_of_other_projects_alone() {
    let upstream = "[upstream]: https://example.com/lib/compare/v0.2.3...v0.2.4\n[0.3.0]: https://example.com/lib/compare/v0.2.3...v0.3.0\n";
    let source = format!(
        "## [Unreleased]\n\n- New.\n\n## [0.2.3]\n\n- See [upstream] and [0.3.0].\n\n## [0.3.0]\n\n- More.\n\n{OLD}{LINKS_FROM_0_2_3}{upstream}"
    );
    assert_eq!(
        corrected(&source, CORRECTED),
        format!(
            "## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\n- New.\n\n- See [upstream] and [0.3.0].\n\n- More.\n\n{OLD}{LINKS_FROM_1_0_0}{upstream}"
        )
    );
    let own = LINKS_FROM_1_0_0.replace("compare/v0.2.2", "compare/v0.2.3");
    for label in ["1.0.0", "Unreleased"] {
        let foreign = own.replace(
            &format!("[{label}]: https://example.com"),
            &format!("[{label}]: https://example.com/lib"),
        );
        let source = format!("## [1.0.0] - 2026-12-31\n\n- New.\n\n{OLD}{foreign}");
        assert_eq!(corrected(&source, CORRECTED), source);
    }
}

#[test]
fn a_correction_uses_the_configured_tag_prefix() {
    for prefix in ["sdk2-v", "sdk2"] {
        let links = |text: &str| {
            text.replace("compare/v", &format!("compare/{prefix}"))
                .replace("...v", &format!("...{prefix}"))
        };
        let links_before = links(LINKS_FROM_0_2_3);
        let source = format!("## [Unreleased]\n\n## [0.2.3]\n\n- A fix.\n\n{OLD}{links_before}");
        let source = corrected_with(prefix, &source, CORRECTED);
        assert!(source.ends_with(&format!("{OLD}{}", links(LINKS_FROM_1_0_0))), "{source}");
    }
}

/// Only an item of the list names a commit. In an example it is text.
#[test]
fn a_correction_keeps_examples_that_hold_a_listed_line() {
    for example in [
        "```md\n- fix: a bug (abc1234)\n\n```",
        "```md\n### Bug Fixes\n- fix: a bug (abc1234)\n```\n\nDone.",
        "~~~\n\n- fix: a bug (abc1234)\n~~~",
        "> - fix: a bug (abc1234)",
        "- Like this:\n\n  - fix: a bug (abc1234)",
        "<pre>\n- fix: a bug (abc1234)\n</pre>",
    ] {
        assert_corrected(&[(
            &format!("## [Unreleased]\n\n## [0.2.3]\n\n{example}\n\n"),
            &format!(
                "## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\nLIST\n\n### Changed\n\n{example}\n\n"
            ),
        )]);
    }
}

/// Entries without a subheading would be read as part of the last one above.
#[test]
fn a_correction_gives_entries_a_subheading_where_others_have_one() {
    for (own, old, moved) in [
        (
            "### Security\n\n- Hole.",
            "- A fix.",
            "### Security\n\n- Hole.\n\n### Changed\n\n- A fix.",
        ),
        (
            "### Security\n\n- Hole.",
            "### Fixed\n\n- A fix.",
            "### Security\n\n- Hole.\n\n### Fixed\n\n- A fix.",
        ),
        ("### Changed\n\n- New.", "- A fix.", "### Changed\n\n- New.\n\n- A fix."),
        ("- New.", "- A fix.", "- New.\n\n- A fix."),
    ] {
        assert_corrected(&[(
            &format!("## [Unreleased]\n\n{own}\n\n## [0.2.3]\n\n{old}\n\n"),
            &format!("## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\n{moved}\n\n"),
        )]);
    }
}

/// Headings need no blank line above them, but what follows a list does.
#[test]
fn a_correction_keeps_what_follows_apart_without_blank_lines() {
    for own in ["- New.\n", ""] {
        for old in
            ["- A fix [#7].\n\n[#7]: https://example.com/7\n", "<details>\nA fix.\n</details>\n\n"]
        {
            let source = format!(
                "## [Unreleased]\n{own}## [0.2.3]\n{old}## [0.2.2]\n- First.\n\n{LINKS_FROM_0_2_3}"
            );
            let source = corrected(&source, CORRECTED);
            let names: Vec<_> = sections(&source).iter().map(|own| own.name().to_owned()).collect();
            assert_eq!(names, ["Unreleased", "1.0.0", "0.2.2"], "{source}");
            assert!(source.ends_with(&format!("- First.\n\n{LINKS_FROM_1_0_0}")), "{source}");
            let links = Parser::new_ext(&source, Options::empty());
            assert_eq!(
                links.reference_definitions().get("#7").is_some(),
                old.contains("#7"),
                "{source}"
            );
        }
    }
    let source = format!("## [Unreleased]\n- New.\n## [0.2.3]\n- A fix.\n\n{LINKS_FROM_0_2_3}");
    let source = corrected(&source, CORRECTED);
    assert!(source.ends_with(&format!("- New.\n\n- A fix.\n\n{LINKS_FROM_1_0_0}")), "{source}");
}

#[test]
fn a_correction_keeps_links_that_only_an_empty_section_defines() {
    let source = "## [Unreleased]\n\n- See [#7].\n\n## [0.2.3]\n\n### Changed\n\n[#7]: https://example.com/7\n\n- Maintenance release without functional changes.\n";
    let source = corrected(source, CORRECTED);
    assert!(source.contains("\n[#7]: https://example.com/7\n"), "{source}");
    assert!(!source.contains("Maintenance"), "{source}");
}

#[test]
fn a_correction_without_listed_commits_keeps_the_entries_as_they_are() {
    let source = format!("## [Unreleased]\n\n## [0.2.3]\n\n- A fix.\n\n{OLD}");
    assert_eq!(
        corrected(&source, ""),
        format!("## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\n- A fix.\n\n{OLD}")
    );
}

#[test]
fn a_correction_leaves_a_changelog_without_untagged_versions_to_the_usual_rules() {
    for source in [
        format!("## [Unreleased]\n\n- Entry.\n\n{OLD}{LINK_FROM_0_2_2}"),
        format!("## [Unreleased]\n\n## [1.0.0] - 2026-12-31\n\n- Entry.\n\n{OLD}"),
        String::new(),
    ] {
        assert_eq!(corrected(&source, CORRECTED), date_release(&source, "1.0.0", DATE, CORRECTED));
    }
}

#[test]
fn only_headings_of_the_document_are_sections() {
    for example in [
        "> ## [1.1.0] - 2026-12-15\n>\n> - Example\n\n",
        "- ## [1.1.0] - 2026-12-15\n\n  Example\n\n",
        "> # Title\n>\n> ## [Unreleased]\n\n",
    ] {
        let source = format!("# Changelog\n\n{example}## [Unreleased]\n\n- Actual fix.\n");
        assert_eq!(release_date(&source, "1.1.0"), None, "{example}");
        assert_eq!(
            date_release(&source, "1.1.0", DATE, NOTES),
            format!(
                "# Changelog\n\n{example}## [Unreleased]\n\n## [1.1.0] - 2027-01-02\n\n- Actual fix.\n"
            )
        );
        // Inside the section it is part of an entry and does not end it.
        let source =
            format!("## [Unreleased]\n\n{example}- Actual fix.\n\n## [1.0.0] - 2026-01-01\n");
        assert_eq!(
            date_release(&source, "1.1.0", DATE, NOTES),
            format!(
                "## [Unreleased]\n\n## [1.1.0] - 2027-01-02\n\n{example}- Actual fix.\n\n## [1.0.0] - 2026-01-01\n"
            )
        );
    }
}

#[test]
fn a_title_ends_a_section_but_not_the_search() {
    let source = "## [Unreleased]\n\n# History\n\nOld entries.\n\n## [1.1.0] - 2026-01-01\n";
    assert_eq!(date_release(source, "1.1.0", DATE, NOTES), source);
    assert!(
        date_release(source, "1.2.0", DATE, NOTES)
            .starts_with("## [Unreleased]\n\n## [1.2.0] - 2027-01-02\n\n### Features\n"),
    );
}

#[test]
fn compare_links_in_a_quote_stay_in_it() {
    let source = "## [Unreleased]\n\n- Entry.\n\n> [Unreleased]: https://example.com/compare/v1.0.0...HEAD\n";
    assert!(date_release(source, "1.1.0", DATE, NOTES).ends_with(
        "\n> [Unreleased]: https://example.com/compare/v1.1.0...HEAD\n> [1.1.0]: https://example.com/compare/v1.0.0...v1.1.0\n"
    ));
}

#[test]
fn a_date_in_the_address_of_a_heading_does_not_keep_the_compare_link_back() {
    let source = "## [1.1.0](https://example.com/2026-12-15)\n\n- Entry.\n\n[Unreleased]: https://example.com/compare/v1.0.0...HEAD\n";
    let dated = date_release(source, "1.1.0", DATE, NOTES);
    assert!(
        dated.ends_with("\n[Unreleased]: https://example.com/compare/v1.1.0...HEAD\n"),
        "{dated}"
    );
}

#[test]
fn compare_links_in_a_code_block_are_an_example() {
    let example = "```text\n[Unreleased]: https://example.com/compare/v0.1.0...HEAD\n[1.1.0]: https://example.com/x\n```\n";
    let source = format!(
        "## [Unreleased]\n\n- Entry.\n\n{example}\n[Unreleased]: https://example.com/compare/v1.0.0...HEAD\n"
    );
    let dated = date_release(&source, "1.1.0", DATE, NOTES);
    assert!(dated.contains(example), "{dated}");
    assert!(
        dated.ends_with(
            "\n[Unreleased]: https://example.com/compare/v1.1.0...HEAD\n[1.1.0]: https://example.com/compare/v1.0.0...v1.1.0\n"
        ),
        "{dated}"
    );
    let only_example = format!("## [Unreleased]\n\n- Entry.\n\n{example}");
    assert!(date_release(&only_example, "1.1.0", DATE, NOTES).ends_with(example));
}

#[test]
fn a_first_section_goes_above_the_links_at_the_end() {
    let source = "## [Unreleased]\n\n[Unreleased]: https://example.com/compare/v1.0.0...HEAD\n";
    assert_eq!(
        date_release(source, "1.1.0", DATE, NOTES),
        "## [Unreleased]\n\n## [1.1.0] - 2027-01-02\n\n### Features\n\n- feat: add thing (abc1234)\n\n[Unreleased]: https://example.com/compare/v1.1.0...HEAD\n[1.1.0]: https://example.com/compare/v1.0.0...v1.1.0\n"
    );
}

#[test]
fn windows_line_endings_stay() {
    let source = "## [Unreleased]\r\n\r\n## [1.0.0] - 2026-01-01\r\n\r\n[Unreleased]: https://example.com/compare/v1.0.0...HEAD\r\n";
    let dated = date_release(source, "1.1.0", DATE, NOTES);
    assert_eq!(dated.matches('\n').count(), dated.matches("\r\n").count(), "{dated:?}");
}

#[test]
fn days_become_calendar_dates() {
    for (days, date) in [
        (0, "1970-01-01"),
        (11_016, "2000-02-29"),
        (11_017, "2000-03-01"),
        (20_818, "2026-12-31"),
        (20_819, "2027-01-01"),
        (47_540, "2100-02-28"),
        (47_541, "2100-03-01"),
    ] {
        assert_eq!(civil_date(days), date);
    }
    assert_eq!(today().len(), DATE.len());
}
