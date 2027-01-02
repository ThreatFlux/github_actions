use super::{Release, Section, civil_date, today};

const DATE: &str = "2027-01-02";
const NOTES: &str = "\n### Features\n\n- feat: add thing (abc1234)\n";
const LISTED: &str = "### Features\n\n- feat: add thing (abc1234)";

fn sections(source: &str) -> Vec<Section> {
    super::sections(source, "v")
}

fn release_date(source: &str, version: &str) -> Option<String> {
    super::release_date(source, version, "v")
}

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
    for written in [
        "(January 1, 2027)",
        "- 1 Jan 2027",
        "- December 8th, 2026",
        "- May 2026",
        "- 2026/12/08",
        "- 31 December, 2026",
        "- 31-Dec-2026",
        "- 31.12.2026",
        "(12/31/2026)",
        "- 2026-1-5",
        "- 2026-12",
    ] {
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

#[test]
fn a_version_that_looks_like_a_date_is_none() {
    let source =
        "## [2027.1.0] - TBD\n\n[Unreleased]: https://example.com/compare/v2026.12.1...HEAD\n";
    assert_eq!(release_date(source, "2027.1.0"), None);
    assert_eq!(
        date_release(source, "2027.1.0", DATE, NOTES),
        format!(
            "## [2027.1.0] - 2027-01-02\n\n{LISTED}\n\n[Unreleased]: https://example.com/compare/v2027.1.0...HEAD\n[2027.1.0]: https://example.com/compare/v2026.12.1...v2027.1.0\n"
        )
    );
}

/// Someone chose what 1.1.0 holds, so the rest waits for a later version.
#[test]
fn a_section_for_the_version_goes_before_unreleased() {
    for entries in [LISTED, "- Mine."] {
        let own = if entries == LISTED { "" } else { "- Mine.\n" };
        let source = format!("## [Unreleased]\n\n- Later.\n\n## [1.1.0] - TBD\n\n{own}");
        assert_eq!(
            date_release(&source, "1.1.0", DATE, NOTES).trim_end(),
            format!("## [Unreleased]\n\n- Later.\n\n## [1.1.0] - 2027-01-02\n\n{entries}")
        );
    }
}

#[test]
fn a_status_that_is_a_link_makes_way_for_the_date() {
    let link = "[Unreleased]: https://example.com/compare/v1.0.0...HEAD\n";
    for (heading, dated) in [
        ("[1.1.0] - [Unreleased]", "[1.1.0]"),
        ("[1.1.0] ([Unreleased])", "[1.1.0]"),
        ("[1.1.0](https://example.com/tag) - [Unreleased][]", "[1.1.0](https://example.com/tag)"),
        (
            "[1.1.0](https://example.com/tag) - [TBD](https://example.com/plan)",
            "[1.1.0](https://example.com/tag)",
        ),
        ("1.1.0 **Fast** - [unreleased]", "1.1.0 **Fast**"),
        ("[1.1.0] - [TBD](https://example.com/plan_(draft)/details)", "[1.1.0]"),
        ("v1.1.0 - [Unreleased]", "[1.1.0]"),
        // Here it is not what stands for the date.
        ("[1.1.0][unreleased]", "[1.1.0][unreleased]"),
    ] {
        let source = format!("## {heading}\n\n- Entry.\n\n{link}");
        let source = date_release(&source, "1.1.0", DATE, NOTES);
        assert!(source.starts_with(&format!("## {dated} - 2027-01-02\n\n- Entry.\n")), "{source}");
        assert!(source.contains("\n[Unreleased]: https://example.com/compare/v1.1.0...HEAD\n"));
        if dated == "[1.1.0]" {
            let own = "\n[1.1.0]: https://example.com/compare/v1.0.0...v1.1.0\n";
            assert!(source.ends_with(own), "{source}");
        }
    }
}

/// Nobody moved the link when 1.0.0 was released.
#[test]
fn a_comparison_starts_at_the_last_tag() {
    for (from, start) in
        [("v0.9.0", "v1.0.0"), ("v1.0.0", "v1.0.0"), ("main", "main"), ("v1.1.0", "v1.0.0")]
    {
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

/// A heading can name the version as its tag does.
#[test]
fn a_heading_with_the_tag_prefix_names_the_version() {
    let release = Release {
        version: "1.1.0",
        date: DATE,
        notes: NOTES,
        tag_prefix: "cli-v",
        last_tag: Some("cli-v1.0.0"),
    };
    let link = |from: &str| format!("[Unreleased]: https://example.com/compare/{from}...HEAD\n");
    for (heading, label) in
        [("cli-v1.1.0", ""), ("[cli-v1.1.0]", "cli-v1.1.0"), ("[v1.1.0] New", "v1.1.0")]
    {
        let source = format!("## {heading} - TBD\n\n- Entry.\n\n{}", link("cli-v1.0.0"));
        let own = format!("[{label}]: https://example.com/compare/cli-v1.0.0...cli-v1.1.0\n");
        let own = if label.is_empty() { "" } else { &own };
        let dated = super::date_release(&source, &release);
        let links = link("cli-v1.1.0");
        assert_eq!(dated, format!("## {heading} - 2027-01-02\n\n- Entry.\n\n{links}{own}"));
        assert_eq!(super::release_date(&dated, "1.1.0", "cli-v").as_deref(), Some(DATE));
    }
}

/// Some tools write a patch release under a smaller heading.
#[test]
fn a_version_under_a_smaller_heading_is_no_entry() {
    let old = "### [1.0.1](https://example.com/c) (2026-12-08)\n\n- Old fix.\n\n## 1.0.0 (2026-01-01)\n\n- First.\n";
    let dated = format!("## [1.1.0] - 2027-01-02\n\n{LISTED}\n\n{old}");
    assert_eq!(
        date_release(&format!("## [Unreleased]\n\n{old}"), "1.1.0", DATE, NOTES),
        format!("## [Unreleased]\n\n{dated}")
    );
    assert_eq!(date_release(&format!("## [1.1.0] - TBD\n\n{old}"), "1.1.0", DATE, NOTES), dated);
    let entries = "### 2.0 compatibility\n\n- Entry.\n";
    assert_eq!(
        date_release(&format!("## [Unreleased]\n\n{entries}"), "1.1.0", DATE, NOTES),
        format!("## [Unreleased]\n\n## [1.1.0] - 2027-01-02\n\n{entries}")
    );
}

/// Someone dated the section but left the links.
#[test]
fn a_dated_section_gets_its_comparison() {
    let source = "## [1.1.0] - 2026-12-31\n\n- Entry.\n\n[Unreleased]: https://example.com/compare/v1.0.0...HEAD\n";
    let dated = date_release(source, "1.1.0", DATE, NOTES);
    assert_eq!(
        dated,
        "## [1.1.0] - 2026-12-31\n\n- Entry.\n\n[Unreleased]: https://example.com/compare/v1.1.0...HEAD\n[1.1.0]: https://example.com/compare/v1.0.0...v1.1.0\n"
    );
    assert_eq!(date_release(&dated, "1.1.0", DATE, NOTES), dated);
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
        ("## 1.0 compatibility\n\nText.\n\n", "## 1.0.0\n"),
        ("## [2.0.0] - Planned\n\n- Future API.\n\n", "## 1.0.0\n"),
        ("## [2.0.0] - Planned\n\n- Future API.\n\n", "[x]: https://example.com\n"),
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
    (
        "[1.1.0](https://example.com/notes-[Pending])",
        "[1.1.0](https://example.com/notes-[Pending]) - 2027-01-02",
    ),
    ("[1.1.0] - YYYY-MM-DD", "[1.1.0] - 2027-01-02"),
    ("[1.1.0] - 2026-xx-xx", "[1.1.0] - 2027-01-02"),
    (
        "[1.1.0](https://example.com/tag) (????-??-??)",
        "[1.1.0](https://example.com/tag) - 2027-01-02",
    ),
    ("[1.1.0] - In progress", "[1.1.0] - 2027-01-02"),
    ("[1.1.0] - [Unreleased]", "[1.1.0] - 2027-01-02"),
    ("[1.1.0] - Maybe", "[1.1.0] - Maybe - 2027-01-02"),
    ("[1.1.0] - Maybe 2027", "[1.1.0] - Maybe 2027 - 2027-01-02"),
    ("[1.1.0] The Marathon 2027", "[1.1.0] The Marathon 2027 - 2027-01-02"),
    ("1.1.0 / TBD", "[1.1.0] - 2027-01-02"),
    ("1.1.0, TBD", "[1.1.0] - 2027-01-02"),
    ("[1.1.0] - _Unreleased_", "[1.1.0] - 2027-01-02"),
    ("[1.1.0](https://example.com/tag) (**TBD**)", "[1.1.0](https://example.com/tag) - 2027-01-02"),
    (r"[1.1.0] - \[Unreleased\]", "[1.1.0] - 2027-01-02"),
    ("[v1.1.0]", "[1.1.0] - 2027-01-02"),
    ("**[1.1.0][tag]** [tag][]", "**[1.1.0][tag]** [tag][] - 2027-01-02"),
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
