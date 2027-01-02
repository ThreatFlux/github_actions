use super::{Release, Section, civil_date, today};

pub(super) const DATE: &str = "2027-01-02";
pub(super) const NOTES: &str = "\n### Features\n\n- feat: add thing (abc1234)\n";
const LISTED: &str = "### Features\n\n- feat: add thing (abc1234)";

fn sections(source: &str) -> Vec<Section> {
    super::sections(source, "v")
}

fn release_date(source: &str, version: &str) -> Option<String> {
    super::release_date(source, version, "v")
}

pub(super) fn date_release(source: &str, version: &str, date: &str, notes: &str) -> String {
    let last_tag = Some("v1.0.0");
    super::date_release(source, &Release { version, date, notes, tag_prefix: "v", last_tag })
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
        "# Changelog\n\n## [Unreleased]\n\n## [1.0.1] - 2027-01-02\n\n### Changed\n\n- No commit of this release is marked as a feature, a fix or another notable change.\n"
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
        "- 2026-Dec-31",
        "- 2026 December 31",
        "- 12/31/26",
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
fn a_version_that_looks_like_a_date_is_none() {
    let source = "## [2027.1.0] - TBD\n\n[Unreleased]: https://example.com/compare/v1.0.0...HEAD\n";
    assert_eq!(release_date(source, "2027.1.0"), None);
    assert_eq!(
        date_release(source, "2027.1.0", DATE, NOTES),
        format!(
            "## [2027.1.0] - 2027-01-02\n\n{LISTED}\n\n[Unreleased]: https://example.com/compare/v2027.1.0...HEAD\n[2027.1.0]: https://example.com/compare/v1.0.0...v2027.1.0\n"
        )
    );
}

/// Someone chose what 1.1.0 holds, so the rest waits for a later version.
#[test]
fn a_section_for_the_version_goes_before_unreleased() {
    for name in ["[1.1.0]", "[Version 1.1.0]", "Release [1.1.0]", "[version v1.1.0](#x)"] {
        for entries in [LISTED, "- Mine."] {
            let own = if entries == LISTED { "" } else { "- Mine.\n" };
            let source = format!("## [Unreleased]\n\n- Later.\n\n## {name} - TBD\n\n{own}");
            assert_eq!(
                date_release(&source, "1.1.0", DATE, NOTES).trim_end(),
                format!("## [Unreleased]\n\n- Later.\n\n## {name} - 2027-01-02\n\n{entries}")
            );
        }
    }
}

/// Changelogs of `git-chglog` and others have an anchor above each heading.
#[test]
fn an_anchor_stays_right_above_its_heading() {
    let old = "<a name=\"v1.0.0\"></a>\n## [v1.0.0] - 2026-01-01\n\n- First.\n";
    let new = format!("## [1.1.0] - 2027-01-02\n\n{LISTED}\n\n");
    for start in ["", "# Changelog\n\n", "<a name=\"unreleased\"></a>\n## [Unreleased]\n\n"] {
        assert_eq!(
            date_release(&format!("{start}{old}"), "1.1.0", DATE, NOTES),
            format!("{start}{new}{old}")
        );
    }
    let source = format!("## [Unreleased]\n\n- Entry.\n\n{old}");
    assert_eq!(
        date_release(&source, "1.1.0", DATE, NOTES),
        format!("## [Unreleased]\n\n## [1.1.0] - 2027-01-02\n\n- Entry.\n\n{old}")
    );
}

/// `Nothing yet.` is what someone writes where the entries go later.
#[test]
fn a_line_that_says_there_is_nothing_is_no_entry() {
    for nothing in [
        "Nothing yet.",
        "- Nothing yet",
        "_No unreleased changes._",
        "No changes so far.",
        "- N/A",
        "### Added\n\n- None\n\n### Fixed\n\n- None",
    ] {
        let source = format!("## [Unreleased]\n\n{nothing}\n");
        let dated = format!("{source}\n## [1.1.0] - 2027-01-02\n\n{LISTED}\n");
        assert_eq!(date_release(&source, "1.1.0", DATE, NOTES), dated);
    }
    for entry in [
        "- None of the old names work.",
        "- Nothing yet\n- A fix.",
        "![None](a.png)",
        "- `None`",
        "```rust\nNone\n```",
        "    None",
        "- No API changes.",
        "- No breaking changes.",
        "- No notable changes.",
    ] {
        let source = format!("## [Unreleased]\n\n{entry}\n");
        let dated = format!("## [Unreleased]\n\n## [1.1.0] - 2027-01-02\n\n{entry}\n");
        assert_eq!(date_release(&source, "1.1.0", DATE, NOTES), dated);
    }
}

/// The commits replace it in the section that they fill.
#[test]
fn a_filled_section_no_longer_says_there_is_nothing() {
    let comment = "<!-- next -->\n\n";
    for (nothing, rest) in [
        ("- No changes.\n", ""),
        ("Nothing yet.\n\n- None\n", ""),
        ("_TBD_\n\n", comment),
        ("- None\n\n", "[#7]: https://example.com/7\n"),
        ("- None\n\n", "## 1.0.0\n\n- None\n"),
        ("> No changes.\n>\n> None\n\n", "## 1.0.0\n\n> None\n"),
        ("", "<a name=\"v1.0.0\"></a>\n## 1.0.0\n\n- First.\n"),
    ] {
        let source = format!("## [1.1.0] - TBD\n\n{nothing}{rest}");
        let dated = date_release(&source, "1.1.0", DATE, NOTES);
        let expected = format!("## [1.1.0] - 2027-01-02\n\n{LISTED}\n\n{rest}");
        assert_eq!(dated.trim_end(), expected.trim_end());
    }
    let between = "- None\n\n  [#7]: https://example.com/7\n\n- Nothing yet. <!-- here -->\n\n";
    let old = "## [1.0.0]\n\n- See [#7].\n";
    assert_eq!(
        date_release(&format!("## [1.1.0] - TBD\n\n{between}{old}"), "1.1.0", DATE, NOTES),
        format!(
            "## [1.1.0] - 2027-01-02\n\n{LISTED}\n\n[#7]: https://example.com/7\n\n<!-- here -->\n\n{old}"
        )
    );
    // What was hidden stays hidden.
    for (nothing, kept) in [
        ("- None <!--\n  a note\n  -->\n\n", "<!--\n  a note\n  -->\n\n"),
        ("- None\n\n  <!--\n  a note\n  -->\n\n", "<!--\n  a note\n  -->\n\n"),
        ("> None <a name=\"x\"></a>\n\n", "<a name=\"x\"></a>\n\n"),
        ("<b>None</b>\n\n", ""),
    ] {
        let source = format!("## [1.1.0] - TBD\n\n{nothing}{old}");
        let expected = format!("## [1.1.0] - 2027-01-02\n\n{LISTED}\n\n{kept}{old}");
        assert_eq!(date_release(&source, "1.1.0", DATE, NOTES), expected);
    }
    for kept in ["- No changes.\n- A fix.\n", "- No changes.\n\nSee the guide.\n"] {
        let source = format!("## [1.1.0] - TBD\n\n{kept}");
        assert_eq!(
            date_release(&source, "1.1.0", DATE, NOTES),
            format!("## [1.1.0] - 2027-01-02\n\n{kept}")
        );
    }
}

/// The date in a code span belongs to the version, one after it does not.
#[test]
fn a_prerelease_in_code_is_another_version() {
    let old = "## `1.1.0-2026-12-31`\n\n- Preview.\n";
    let source = format!("## [Unreleased]\n\n- Stable fix.\n\n{old}");
    assert_eq!(
        date_release(&source, "1.1.0", DATE, NOTES),
        format!("## [Unreleased]\n\n## [1.1.0] - 2027-01-02\n\n- Stable fix.\n\n{old}")
    );
}

/// Some editors on Windows put an invisible mark first.
#[test]
fn a_heading_after_a_byte_order_mark_is_one() {
    let source = "\u{feff}## [1.1.0] - TBD\r\n\r\n- Entry.\r\n";
    let dated = source.replace("TBD", DATE);
    assert_eq!(date_release(source, "1.1.0", DATE, NOTES), dated);
    assert_eq!(release_date(&dated, "1.1.0").as_deref(), Some(DATE));
}

/// Without a space, a date looks like a prerelease: `1.1.0-2026-12-31`.
#[test]
fn a_date_right_after_the_version_is_a_date() {
    for version in ["1.1.0", "1.1.0-rc.1", "1.1.0-alpha-2"] {
        let link =
            format!("[{version}]: https://example.com/compare/v1.0.0...v{version}\n[x]: <#x>\n");
        for name in [
            format!("[{version}]"),
            format!("[{version}](https://example.com/tag)"),
            format!("**{version}**"),
            format!("**[{version}]**"),
            format!("`{version}`"),
            format!("Version [{version}]"),
            version.to_owned(),
            format!("v{version}"),
        ] {
            for links in ["", &link] {
                let source = |status: &str| format!("## {name}{status}\n\n- Fix.\n\n{links}");
                let dated = source("-2026-12-31");
                assert_eq!(date_release(&dated, version, DATE, NOTES), dated);
                assert_eq!(release_date(&dated, version).as_deref(), Some("2026-12-31"));
                for status in ["-TBD", "-2027-01-xx"] {
                    let dated = date_release(&source(status), version, DATE, NOTES);
                    assert_eq!(release_date(&dated, version).as_deref(), Some(DATE), "{dated}");
                    assert_eq!(sections(&dated).len(), 1, "{dated}");
                    assert!(!dated.contains(status), "{dated}");
                }
            }
        }
        // A prerelease is another version.
        let other = format!("## [{version}-x]-2026-12-31\n\n- Fix.\n");
        assert_eq!(sections(&date_release(&other, version, DATE, NOTES)).len(), 2);
    }
}

/// A date that misses a part is none yet.
#[test]
fn a_partial_date_makes_way() {
    for date in [
        "2027-01-xx",
        "2027-01-XX",
        "2027-01-DD",
        "2027-01-??",
        "2027-01-?",
        "2027-01-0x",
        "2027-01-TBD",
        "2027-xx",
        "2027-??-??",
        "2027-MM-DD",
        "202x-01-01",
        "20XX-XX-XX",
        "YYYY-MM-DD",
        "2027/01/xx",
        "xx.01.2027",
        "DD/MM/YYYY",
        "01/??/2027",
        "January ??, 2027",
        "xx Jan 2027",
    ] {
        for (heading, dated) in [
            (format!("[1.1.0] - {date}"), "[1.1.0]"),
            (format!("1.1.0 ({date})"), "[1.1.0]"),
            (format!("[1.1.0] [{date}]"), "[1.1.0]"),
            (format!("[1.1.0] The one - **{date}**"), "[1.1.0] The one"),
        ] {
            let expected = format!("## {dated} - 2027-01-02\n\n{LISTED}\n");
            assert_eq!(date_release(&format!("## {heading}\n"), "1.1.0", DATE, NOTES), expected);
        }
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
    ("V1.1.0 - Not yet released", "V1.1.0 - 2027-01-02"),
    ("1.1.0 (in development)", "[1.1.0] - 2027-01-02"),
    ("[1.1.0] - WIP", "[1.1.0] - 2027-01-02"),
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
