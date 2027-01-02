//! Sections that have no date or no entries yet.

use super::tests::{DATE, LISTED, NOTES, date_release, release_date, sections};

/// Changelogs of `git-chglog` and others have an anchor above each heading.
#[test]
fn an_anchor_stays_right_above_its_heading() {
    let new = format!("## [1.1.0] - 2027-01-02\n\n{LISTED}\n\n");
    for anchor in [
        "<a name=\"v1.0.0\"></a>",
        "<a name=\"v1.0.0\"\tid=\"v1.0.0\"></a>",
        "<a\tname=\"v1.0.0\"></a>",
        "<A NAME=\"v1.0.0\"></A>",
        "<a name=\"v1.0.0\"></a><a name=\"first\"></a>",
        "<a name=\"v1.0.0\"></a>\n<a name=\"first\"></a>",
        "<a name=\"v1.0.0\"><!-- reserved --></a>",
        "<a name=\"v1.0.0\"></a>\n",
        "<a id='100---2026-01-01'></a>\n\n",
        "<a id=v1.0.0>\n</a>\n",
    ] {
        let old = format!("{anchor}\n## [v1.0.0] - 2026-01-01\n\n- First.\n");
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
}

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

/// With four spaces in front, an anchor is an example.
#[test]
fn an_anchor_in_a_block_of_code_stays_where_it_is() {
    for code in ["    <a name=\"demo\"></a>", "\t<a name=\"demo\"></a>"] {
        let example = format!("Example for users:\n\n{code}\n");
        let old = "## [1.0.0]\n\n- First.\n";
        let source = format!("## [Unreleased]\n\n{example}{old}");
        assert_eq!(
            date_release(&source, "1.1.0", DATE, NOTES),
            format!("## [Unreleased]\n\n## [1.1.0] - 2027-01-02\n\n{example}{old}")
        );
        let source = format!("# Changelog\n\n{example}{old}");
        assert_eq!(
            date_release(&source, "1.1.0", DATE, NOTES),
            format!("# Changelog\n\n{example}\n## [1.1.0] - 2027-01-02\n\n{LISTED}\n\n{old}")
        );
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

#[test]
fn an_anchor_beside_a_placeholder_stays() {
    for anchor in [
        "<a name=\"draft\"></a>",
        "<a name=\"draft\"> </a>",
        "<A\tid=\"draft\"></A>",
        "<a name=\"draft\"> <!-- reserved --> </a>",
        "<a name=\"draft\"/>",
    ] {
        let dated = date_release(
            &format!("## [1.1.0]\n\n- None {anchor}\n\n## [1.0.0]\n"),
            "1.1.0",
            DATE,
            NOTES,
        );
        assert_eq!(
            dated,
            format!("## [1.1.0] - 2027-01-02\n\n{LISTED}\n\n{anchor}\n\n## [1.0.0]\n")
        );
    }
}

/// Behind a blank line, an anchor belongs to the heading whose version it names.
#[test]
fn an_anchor_names_the_whole_version() {
    let new = format!("## [1.1.0] - 2027-01-02\n\n{LISTED}\n\n");
    for (anchor, heading, is_own) in [
        ("v1.0.0-beta-preview", "[1.0.0-beta-preview]", true),
        ("v1.0.0-beta", "[1.0.0-beta-preview]", false),
        ("v1.0.0-rc.1", "1.0.0", false),
        ("1.0.0", "1.0.0-rc.1", false),
        ("100-rc1", "[1.0.0-RC.1]", true),
        ("100-rc1---2026-01-01", "[1.0.0-RC.1] - 2026-01-01", true),
        ("sdk2-v1.0.0", "1.0.0-2026-01-01", true),
        ("v1.0.0+b.5", "1.0.0+b.5", true),
        ("v1.0.00", "1.0.0", false),
        ("v11.0.0", "1.0.0", false),
    ] {
        let (anchor, old) = (format!("<a id=\"{anchor}\"></a>\n\n"), format!("## {heading}\n"));
        let source = format!("# Log\n\n{anchor}{old}");
        let expected = if is_own {
            format!("# Log\n\n{new}{anchor}{old}")
        } else {
            format!("# Log\n\n{anchor}{new}{old}")
        };
        assert_eq!(date_release(&source, "1.1.0", DATE, NOTES), expected);
    }
}
