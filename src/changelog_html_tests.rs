//! Anchors above headings and beside placeholders.

use super::{
    correction_tests::{CORRECTED, corrected, corrected_with},
    tests::{DATE, LISTED, NOTES, date_release},
};

/// What is left of a placeholder is none, and the anchor of 0.2.2 is not in 0.2.3.
#[test]
fn a_correction_removes_a_placeholder_beside_an_anchor_once() {
    for (placeholder, kept) in [
        ("- None <a id=\"draft\"> <!-- reserved --> </a>\n\n", ""),
        ("", "<a name=\"v0.2.2\"> </a>\n"),
        ("", "<a name=\"v0.2.2\"> <!-- reserved --> </a>\n"),
        ("", "<a name=\"v0.2.2\"> <!-- keep old href, <a href=\"x\"> --> </a>\n"),
        ("None\n", "<a name=\"v0.2.2\"><!-- kept\nfor links --></a> <!-- do not move -->\n"),
        ("", "<a name=\"v0.2.2\" title=\"old > href=here\"></a>\n"),
        ("", "<a name=\"v0.2.2\"></a>\n\n"),
        // It names no version, so it belongs to the section it is in.
        ("<a name=\"draft\"></a>\n\n", ""),
        ("", "<a name=\"v0.2.2\">\n</a>\n\n"),
        ("<a name=\"v0.2.20\"></a>\n\n", ""),
        ("<a name=\"v10.2.2\"></a>\n\n", ""),
        ("<a name=\"v0.2.2-rc.1\"></a>\n\n", ""),
        ("<a name=\"draft\" title=\"since 0.2.2\"></a>\n\n", ""),
        ("<a name=\"draft\"><!-- since 0.2.2 --></a>\n\n", ""),
        // On a line of its own, the first one would hide the heading.
        ("None <a name=\"x\"/>\n<a name=\"y\"/>\n", "<a name=\"v0.2.2\"></a>\n"),
        ("- None\n", "<a name=\"v0.2.2\"></a>\n"),
        ("None\n", "<a name=\"v0.2.2\"></a>\n"),
    ] {
        let old = format!("{kept}## [0.2.2]\n");
        let source = format!("## [Unreleased]\n\n## [0.2.3]\n\n{placeholder}{old}");
        assert_eq!(
            corrected(&source, CORRECTED),
            format!("## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\n{CORRECTED}\n\n{old}"),
            "{placeholder}"
        );
    }
    // Without the placeholder above them, these anchors would hide the heading.
    for anchor in ["<a name=\"v0.2.2\">\n</a>", "<a name=\"v0.2.2\"/>"] {
        let source = format!("## [Unreleased]\n\n## [0.2.3]\n\nNone\n{anchor}\n## [0.2.2]\n");
        assert_eq!(
            corrected(&source, CORRECTED),
            format!(
                "## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\n{CORRECTED}\n\n{anchor}\n\n## [0.2.2]\n"
            )
        );
    }
}

#[test]
fn a_correction_keeps_an_anchor_that_is_named_like_the_tag() {
    for (tag_prefix, name, heading) in [
        ("sdk2-", "sdk2-0.2.2", "sdk2-0.2.2"),
        ("sdk2-", "SDK2-022", "0.2.2"),
        ("sdk2-", "sdk2-v0.2.2", "0.2.2"),
        ("api2.0-", "api2.0-0.2.2", "api2.0-0.2.2"),
    ] {
        let old = format!("<a name=\"{name}\"></a>\n\n## [{heading}]\n");
        let source = format!("## [Unreleased]\n\n## [0.2.3]\n\n{old}");
        assert!(corrected_with(tag_prefix, &source, CORRECTED).ends_with(&old), "{name}");
    }
}

/// The address of a link in the heading can lead to another version.
#[test]
fn a_correction_keeps_an_anchor_above_a_linked_heading() {
    for heading in [
        "## [0.2.2](https://example.com/compare/v0.2.1...v0.2.2)",
        "## **[v0.2.2](https://example.com/compare/v0.2.1...v0.2.2)** (2026-01-01)",
        "[0.2.2](https://example.com/compare/v0.2.1...v0.2.2)\n---",
        "## v[0.2.2]\n\n[0.2.2]: https://example.com/v0.2.2",
        "## v[0.2.2][tag] - _2026-01-01_\n\n- First.\n\n[tag]: https://example.com/v0.2.1",
    ] {
        let old = format!("<a name=\"v0.2.2\"></a>\n\n{heading}\n");
        let source = format!("## [Unreleased]\n\n## [0.2.3]\n\n{old}");
        assert!(corrected(&source, CORRECTED).ends_with(&old), "{heading}");
    }
}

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
