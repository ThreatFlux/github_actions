//! Sections that have no date or no entries yet.

use super::tests::{DATE, LISTED, NOTES, date_release, release_date, sections};

/// Two spaces in front would make the heading a part of the list above it.
#[test]
fn an_older_heading_stays_out_of_the_new_list() {
    for (indented, old) in [
        ("  ## [1.0.0]\n\n- First.\n", "## [1.0.0]\n\n- First.\n"),
        ("  <a name=\"v1\"></a>\n  ## 1.0.0\n", "<a name=\"v1\"></a>\n## 1.0.0\n"),
        ("  [x]: https://e.com\n1.0.0\n---\n", "[x]: https://e.com\n1.0.0\n---\n"),
    ] {
        for start in ["## [Unreleased]\n\n", "## [Unreleased]\n\n- None\n\n<!-- -->\n\n"] {
            let new = format!("## [1.1.0] - 2027-01-02\n\n{LISTED}\n\n");
            assert_eq!(
                date_release(&format!("{start}{indented}"), "1.1.0", DATE, NOTES),
                format!("{start}{new}{old}")
            );
        }
        let dated = format!("## [1.1.0] - 2026-12-31\n\nDone.\n\n{indented}");
        assert_eq!(date_release(&dated, "1.1.0", DATE, NOTES), dated);
    }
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
    for kept in ["- No changes.\n- A fix.\n", "- No changes.\n\nSee the guide.\n"] {
        let source = format!("## [1.1.0] - TBD\n\n{kept}");
        assert_eq!(
            date_release(&source, "1.1.0", DATE, NOTES),
            format!("## [1.1.0] - 2027-01-02\n\n{kept}")
        );
    }
}

/// Comments, anchors and link definitions in it or around it stay, and the older
/// sections stay as they were.
#[test]
fn what_a_line_about_nothing_hides_stays_hidden() {
    let between = "- None\n\n  [#7]: https://example.com/7\n\n- Nothing yet. <!-- here -->\n\n";
    let old = "## [1.0.0]\n\n- See [#7].\n";
    assert_eq!(
        date_release(&format!("## [1.1.0] - TBD\n\n{between}{old}"), "1.1.0", DATE, NOTES),
        format!(
            "## [1.1.0] - 2027-01-02\n\n{LISTED}\n\n[#7]: https://example.com/7\n\n<!-- here -->\n\n{old}"
        )
    );
    for (nothing, kept) in [
        ("- None <!--\n  a note\n  -->\n\n", "<!--\na note\n-->\n\n"),
        ("- None\n\n  <!--\n  a note\n  -->\n\n", "<!--\na note\n-->\n\n"),
        ("  Nothing yet.\n\n", ""),
        ("1. N/A\n\n  Nothing yet.\n\n", ""),
        ("No unreleased changes\nyet.\n\n", ""),
        ("- <a href=\"/draft\">TBD</a>\n\n", ""),
        (
            "> None\n>\n> [#7]:\n>   https://example.com/7\n>\n> None\n\n",
            "[#7]:\nhttps://example.com/7\n\n",
        ),
        ("> None <a name=\"x\"></a>\n\n", "<a name=\"x\"></a>\n\n"),
        ("<b>None</b>\n\n", ""),
    ] {
        let source = format!("## [1.1.0] - TBD\n\n{nothing}{old}");
        let expected = format!("## [1.1.0] - 2027-01-02\n\n{LISTED}\n\n{kept}{old}");
        assert_eq!(date_release(&source, "1.1.0", DATE, NOTES), expected);
    }
    let anchor = "<a name=\"x\"></a>\n";
    let source =
        format!("## [1.1.0] - TBD\n\n{anchor}- None\n\n  [#7]: https://example.com/7\n\n{old}");
    assert_eq!(
        date_release(&source, "1.1.0", DATE, NOTES),
        format!(
            "## [1.1.0] - 2027-01-02\n\n{LISTED}\n\n{anchor}\n[#7]: https://example.com/7\n\n{old}"
        )
    );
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
        "MM/DD/YY",
        "2027-Jan-xx",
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

/// Emphasis, code or a link around a part of the version does not end it.
#[test]
fn a_partly_formatted_prerelease_is_not_the_release() {
    for preview in [
        "[**1.1.0**-rc.1](https://example.com/rc)",
        "[**1.1.0**-2026-12-31](https://example.com/rc)",
        "[`1.1.0`-rc.1][rc]",
        "v[**1.1.0**-rc.1][rc]",
        "**[_1.1.0_-rc.1][rc]**",
        "**1.1.0**-rc.1",
        "_v1.1.0_-rc.1",
        "`1.1.0`-rc.1",
        "[1.1.0][rc]-rc.1",
        "[1.1.0]-rc.1",
        "[1.1.0]-RC1",
        "[**1.1.0**-RC](https://example.com/rc)",
        "[**1.1.0**-Beta][rc]",
        "[_v1.1.0_-Codename][rc]",
        "[**1.1.0**-RC The first look][rc]",
        "**1.1.0**-RC",
        "[1.1.0][rc]-Beta",
        "[1.1.0]-SNAPSHOT",
        "[1.1.0][missing]-RC",
        "**1.1.0-r**c.1",
        "[`1.1.`0-rc.1][rc]",
        "1.1.0**-rc.1**",
        "**1.1**.0-rc.1",
        "Version **1.1.0**-rc.1",
    ] {
        let rest = "\n\n- Preview.\n\n[rc]: https://example.com/rc\n";
        for date in [" - 2026-12-31", " (2026-12-31)", "-2026-12-31", ""] {
            let old = format!("## {preview}{date}{rest}");
            assert_eq!(
                date_release(&format!("## [Unreleased]\n\n- Fix.\n\n{old}"), "1.1.0", DATE, NOTES),
                format!("## [Unreleased]\n\n## [1.1.0] - 2027-01-02\n\n- Fix.\n\n{old}"),
                "{preview}{date}"
            );
        }
    }
}

/// Formatting can stand between two digits of a number.
#[test]
fn a_partly_formatted_number_is_read_whole() {
    for version in ["1.1.1**0**", "**1.1.1**0", "1.**1**0.0", "**1**0.1.0", "1.1.0-rc.1**0**"] {
        let name = version.replace('*', "");
        for heading in [format!("[{version}](https://example.com/tag)"), version.to_owned()] {
            let source =
                format!("## [Unreleased]\n\n- Fix.\n\n## {heading} - 2026-12-31\n\n- Existing.\n");
            assert_eq!(date_release(&source, &name, DATE, NOTES), source, "{heading}");
        }
    }
}
