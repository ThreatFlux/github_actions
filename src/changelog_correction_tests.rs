use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag};
use semver::Version;

use super::{Release, Untagged, date_corrected_release, date_release, sections};

const DATE: &str = "2027-01-02";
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
            "## [Unreleased]\n\n- Breaking.\n\n## [0.2.3] - 2026-12-30\n\n### Changed\n\n- No commit of this release is marked as a feature, a fix or another notable change.\n\n",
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
        "### Changed\n\n- No commit of this release is marked as a feature, a fix or another notable change.\n",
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
        assert!(sections(&source, "v").iter().all(|section| section.name() != "2.0.0"), "{source}");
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
        // A comment is no entry.
        (
            "### Fixed\n\n- New.",
            "<!-- generated -->\n### Security\n\n- Old.",
            "### Fixed\n\n- New.\n\n<!-- generated -->\n### Security\n\n- Old.",
        ),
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
            let names: Vec<_> =
                sections(&source, "v").iter().map(|own| own.name().to_owned()).collect();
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

/// The definitions stand where the entries of the last version would.
#[test]
fn a_correction_without_unreleased_keeps_the_links_below_the_entries() {
    let source = format!(
        "## [0.3.0]\n{}\n## [0.2.3]\n\n- A fix.\n\n## [0.2.2]\n",
        LINKS_FROM_0_2_3.replace("0.2.3", "0.3.0")
    );
    assert_eq!(
        corrected(&source, CORRECTED),
        format!(
            "## [1.0.0] - 2027-01-02\n\n{CORRECTED}\n\n### Changed\n\n- A fix.\n\n{LINKS_FROM_1_0_0}\n## [0.2.2]\n"
        )
    );
}

#[test]
fn a_correction_keeps_links_that_only_an_empty_section_defines() {
    let source = "## [Unreleased]\n\n- See [#7].\n\n## [0.2.3]\n\n### Changed\n\n[#7]: https://example.com/7\n\n- No commit of this release is marked as a feature, a fix or another notable change.\n";
    assert_eq!(
        corrected(source, CORRECTED).trim_end(),
        "## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\n- See [#7].\n\n[#7]: https://example.com/7"
    );
    // A quote around the definition goes, also in front of its second line.
    let source =
        "## [Unreleased]\n\n- See [#7].\n\n## [0.2.3]\n\n>\n> [#7]:\n>   https://example.com/7\n";
    assert_eq!(
        corrected(source, CORRECTED).trim_end(),
        "## [Unreleased]\n\n## [1.0.0] - 2027-01-02\n\n- See [#7].\n\n[#7]:\nhttps://example.com/7"
    );
}

/// The headings and the links name the version as its tag does.
#[test]
fn a_correction_knows_versions_with_the_tag_prefix() {
    for (prefix, label) in [("v", "v"), ("cli-v", "cli-v"), ("cli-v", "v")] {
        let link = |name: &str, from: &str, to: &str| {
            format!("[{name}]: https://example.com/compare/{prefix}{from}...{to}\n")
        };
        let (old, new) = (format!("{prefix}0.2.3"), format!("{prefix}1.0.0"));
        let source = format!(
            "## [Unreleased]\n\n## [{label}1.0.0] The one - TBD\n\n- New.\n\n## [{label}0.2.3] - 2026-12-30\n\n- Old.\n\n{}{}{}",
            link("Unreleased", "0.2.3", "HEAD"),
            link(&format!("{label}1.0.0"), "0.2.3", &new),
            link(&format!("{label}0.2.3"), "0.2.2", &old),
        );
        let expected = format!(
            "## [Unreleased]\n\n## [{label}1.0.0] The one - 2027-01-02\n\n- New.\n\n- Old.\n\n{}{}",
            link("Unreleased", "1.0.0", "HEAD"),
            link(&format!("{label}1.0.0"), "0.2.2", &new),
        );
        assert_eq!(corrected_with(prefix, &source, CORRECTED), expected);
    }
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
        let release = Release {
            version: "1.0.0",
            date: DATE,
            notes: CORRECTED,
            tag_prefix: "v",
            last_tag: Some("v0.2.2"),
        };
        assert_eq!(corrected(&source, CORRECTED), date_release(&source, &release));
    }
}

/// A prerelease can look like a version with a date.
#[test]
fn a_correction_keeps_a_released_prerelease() {
    let tag = "1.1.0-2026-12-31";
    let (released, merged) = (Version::parse(tag).expect("version"), Version::new(1, 1, 1));
    let tag = format!("v{tag}");
    let untagged = Untagged { released: &released, tag: &tag, merged: &merged };
    let release = Release {
        version: "1.2.0",
        date: DATE,
        notes: CORRECTED,
        tag_prefix: "v",
        last_tag: Some(&tag),
    };
    for heading in [
        "[1.1.0-2026-12-31](https://example.com/tag/v1.1.0-2026-12-31) - 2026-12-31",
        "[1.1.0-2026-12-31] - 2026-12-31",
        "1.1.0-2026-12-31 (2026-12-31)",
        "v1.1.0-2026-12-31",
        "**1.1.0-2026-12-31**",
    ] {
        let shipped = format!("## {heading}\n\n- Shipped preview.\n");
        let source = format!("## [Unreleased]\n\n- New.\n\n## [1.1.1]\n\n- Fix.\n\n{shipped}");
        assert_eq!(
            date_corrected_release(&source, &untagged, &release),
            format!("## [Unreleased]\n\n## [1.2.0] - 2027-01-02\n\n- New.\n\n- Fix.\n\n{shipped}")
        );
    }
}

/// The released version is only the one with exactly its name.
#[test]
fn a_correction_moves_versions_that_mention_the_released_one() {
    let released = Version::parse("1.1.0-rc.1").expect("version");
    for (merged, heading) in [
        ("1.1.0-rc.10", "[1.1.0-rc.10]"),
        ("1.1.1", "[1.1.1] - Changes since v1.1.0-rc.1"),
        ("1.1.0", "1.1.0-2026-12-31"),
    ] {
        let merged = Version::parse(merged).expect("version");
        let untagged = Untagged { released: &released, tag: "v1.1.0-rc.1", merged: &merged };
        let release = Release {
            version: "1.2.0",
            date: DATE,
            notes: CORRECTED,
            tag_prefix: "v",
            last_tag: Some(untagged.tag),
        };
        let shipped = "## [1.1.0-rc.1]\n\n- Shipped.\n";
        let source = format!("## [Unreleased]\n\n- New.\n\n## {heading}\n\n- Fix.\n\n{shipped}");
        assert_eq!(
            date_corrected_release(&source, &untagged, &release),
            format!("## [Unreleased]\n\n## [1.2.0] - 2027-01-02\n\n- New.\n\n- Fix.\n\n{shipped}")
        );
    }
}

/// `No changes` is no longer true once the entries are there.
#[test]
fn a_correction_replaces_a_line_that_says_there_is_nothing() {
    let untagged = "## [0.2.3] - 2026-12-30\n\n- A fix.\n";
    let filled = format!("## [1.0.0] - 2027-01-02\n\n{CORRECTED}\n\n### Changed\n\n- A fix.\n");
    for (start, kept) in [
        ("## [1.0.0] - TBD\n\n- No changes.\n\n", ""),
        ("## [1.0.0] - TBD\n\n> Nothing yet.\n\n", ""),
        ("## [Unreleased]\n\n- None\n\n", "## [Unreleased]\n\n"),
    ] {
        let source = corrected(&format!("{start}{untagged}"), CORRECTED);
        assert_eq!(source.trim_end(), format!("{kept}{filled}").trim_end());
    }
    assert_eq!(
        corrected("## [1.0.0]\n\n- A fix.\n\n## [0.2.3]\n\n- No changes.\n", CORRECTED).trim_end(),
        "## [1.0.0] - 2027-01-02\n\n- A fix."
    );
    // Without the list, this definition would be code.
    let source = "## [1.0.0] - TBD\n\n- None\n\n    [#7]: https://example.com/7\n\n- Nothing yet.\n\n## [0.2.3]\n\n- Fix [#7].\n";
    assert_eq!(
        corrected(source, CORRECTED).trim_end(),
        format!(
            "## [1.0.0] - 2027-01-02\n\n{CORRECTED}\n\n### Changed\n\n- Fix [#7].\n\n[#7]: https://example.com/7"
        )
    );
}

/// The anchor of a version goes with its section, and the others stay.
#[test]
fn a_correction_keeps_anchors_above_their_headings() {
    let anchor = |name: &str| format!("<a name=\"{name}\"></a>\n");
    let old = format!("{}## [0.2.2] - 2026-01-01\n\n- First.\n", anchor("v0.2.2"));
    let start = format!("{}## [Unreleased]\n\n", anchor("unreleased"));
    for (entries, moved) in [
        (
            "- A fix.",
            "### Breaking Changes\n- feat!: new API (def5678)\n\n### Bug Fixes\n- fix: a bug (abc1234)\n\n### Changed\n\n- A fix.",
        ),
        ("### Bug Fixes\n\n- fix: a bug (abc1234)", CORRECTED),
        ("### Bug Fixes\n\n- fix: a bug (abc1234)\n\n### Fixed\n\n-", CORRECTED),
    ] {
        let source =
            format!("{start}{}## [0.2.3] - 2026-12-30\n\n{entries}\n\n{old}", anchor("v0.2.3"));
        assert_eq!(
            corrected(&source, CORRECTED),
            format!("{start}## [1.0.0] - 2027-01-02\n\n{moved}\n\n{old}")
        );
    }
    let source = format!("{}## [0.2.3] - 2026-12-30\n\n- A fix.\n\n{old}", anchor("v0.2.3"));
    let source = corrected(&source, CORRECTED);
    assert!(source.starts_with("## [1.0.0] - 2027-01-02\n"), "{source}");
    assert!(source.ends_with(&format!("\n\n- A fix.\n\n{old}")), "{source}");
    // The space in front of a line belongs to it.
    let untagged =
        "## [0.3.0]\n\nSecond fix.\n\n  <a name=\"v0.2.3\"></a>\n  ## [0.2.3]\n\n- First fix.\n\n";
    for old in ["", &old] {
        let source = corrected(&format!("## [Unreleased]\n\n{untagged}{old}"), CORRECTED);
        assert!(source.ends_with(old) && !source.contains("v0.2.3"), "{source}");
        assert!(source.contains("\n\nSecond fix.\n\n- First fix.\n"), "{source}");
    }
}

/// Two spaces in front would make the heading a part of the list above it.
#[test]
fn a_correction_of_a_dated_section_keeps_the_older_headings() {
    let source = "## [1.0.0] - 2026-12-31\n\n## [0.2.3]\n\n  ## [0.2.2]\n\n- First.\n";
    assert_eq!(
        corrected(source, CORRECTED),
        format!("## [1.0.0] - 2026-12-31\n\n{CORRECTED}\n\n## [0.2.2]\n\n- First.\n")
    );
    // The example is an entry, and not the anchor of 0.2.2.
    let example = "For users:\n\n    <a name=\"demo\"></a>";
    let source = format!("## [1.0.0]\n\n## [0.2.3]\n\n{example}\n## [0.2.2]\n\n- First.\n");
    let source = corrected(&source, CORRECTED);
    assert!(source.ends_with(&format!("\n\n{example}\n\n## [0.2.2]\n\n- First.\n")), "{source}");
}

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
