use super::{
    Release,
    tests::{DATE, LISTED, NOTES, date_release},
};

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
        let last_tag = format!("{tag_prefix}1.0.0");
        let release = Release {
            version: "1.1.0",
            date: DATE,
            notes: NOTES,
            tag_prefix,
            last_tag: Some(&last_tag),
        };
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
    for (from, start) in [
        ("v0.9.0", "v1.0.0"),
        ("v1.0.0", "v1.0.0"),
        ("main", "main"),
        ("v1.1.0", "v1.0.0"),
        ("v1.0.1", "v1.0.0"),
        ("1.0.0", "v1.0.0"),
    ] {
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

/// A comparison that is there already can have the wrong ends, too.
#[test]
fn the_own_comparison_gets_the_right_ends() {
    let release = Release {
        version: "1.1.0",
        date: DATE,
        notes: NOTES,
        tag_prefix: "v",
        last_tag: Some("v1.0.0"),
    };
    let base = "https://example.com/compare/";
    for (own, fixed) in [
        ("v1.0.1...v1.1.0", "v1.0.0...v1.1.0"),
        ("v1.0.0...HEAD", "v1.0.0...v1.1.0"),
        ("main...v1.1.0", "main...v1.1.0"),
        ("v1.0.0...v1.0.5", "v1.0.0...v1.0.5"),
    ] {
        for (first, label) in
            [("v1.0.1", "1.1.0"), ("v1.1.0", "1.1.0"), ("v1.0.0", "Version 1.1.0")]
        {
            let links = |from: &str, own: &str| {
                let unreleased = format!("[Unreleased]: {base}{from}...HEAD\n");
                [
                    format!("{unreleased}[{label}]: {base}{own}\n"),
                    format!("[{label}]: {base}{own}\n{unreleased}"),
                ]
            };
            for (source, expected) in links(first, own).iter().zip(links("v1.1.0", fixed)) {
                let section = format!("## [{label}] - 2027-01-02\n\n- Entry.\n\n");
                let dated = super::date_release(&format!("{section}{source}"), &release);
                assert_eq!(dated, format!("{section}{expected}"));
            }
        }
    }
}

/// The names of links ignore case, and a link can take two lines.
#[test]
fn the_unreleased_link_is_found_in_any_case() {
    for name in ["[Unreleased]: ", "[unreleased]: ", "[UNRELEASED]: ", "[UnReleased]:\n  "] {
        let source =
            format!("## [Unreleased]\n\n{name}https://example.com/compare/v1.0.0...HEAD\n");
        let links = format!(
            "{name}https://example.com/compare/v1.1.0...HEAD\n[1.1.0]: https://example.com/compare/v1.0.0...v1.1.0\n"
        );
        let dated = date_release(&source, "1.1.0", DATE, NOTES);
        assert!(dated.ends_with(&format!("\n\n{links}")), "{dated}");
    }
}

/// Someone dated the section but left the links.
#[test]
fn a_dated_section_gets_its_comparison() {
    for label in ["1.1.0", "v1.1.0", "V1.1.0", "Version 1.1.0", "release v1.1.0"] {
        let section = format!("## [{label}] - 2026-12-31\n\n- Entry.\n\n");
        let source = format!("{section}[Unreleased]: https://example.com/compare/v1.0.0...HEAD\n");
        let dated = date_release(&source, "1.1.0", DATE, NOTES);
        assert_eq!(
            dated,
            format!(
                "{section}[Unreleased]: https://example.com/compare/v1.1.0...HEAD\n[{label}]: https://example.com/compare/v1.0.0...v1.1.0\n"
            )
        );
        assert_eq!(date_release(&dated, "1.1.0", DATE, NOTES), dated);
    }
}

#[test]
fn compare_links_in_a_quote_stay_in_it() {
    for gap in [" ", "\n>   "] {
        let link =
            |from: &str| format!("> [Unreleased]:{gap}https://example.com/compare/{from}...HEAD\n");
        let own =
            |from: &str| format!("> [1.1.0]:{gap}https://example.com/compare/{from}...v1.1.0\n");
        let source = |links: &str| format!("## [1.1.0] - 2026-12-31\n\n- Entry.\n\n{links}");
        let added = "> [1.1.0]: https://example.com/compare/v1.0.0...v1.1.0\n";
        for (links, updated) in [
            (link("v1.0.0"), link("v1.1.0") + added),
            (link("v1.0.0") + &own("v1.0.1"), link("v1.1.0") + &own("v1.0.0")),
        ] {
            let dated = date_release(&source(&links), "1.1.0", DATE, NOTES);
            assert_eq!(dated, source(&updated));
        }
        // A section that is added goes above the quote, or below one that says more.
        let links = link("v1.1.0") + added;
        for (start, above) in [
            ("## [Unreleased]\n\n", ""),
            ("# Changelog\n\n", "> Links:\n>\n"),
            ("# Changelog\n\n", ""),
        ] {
            let source = format!("{start}{above}{}", link("v1.0.0"));
            let new = format!("## [1.1.0] - 2027-01-02\n\n{LISTED}\n");
            let dated = date_release(&source, "1.1.0", DATE, NOTES);
            let expected = if above.is_empty() {
                format!("{start}{new}\n{links}")
            } else {
                format!("{start}{above}{links}\n{new}")
            };
            assert_eq!(dated, expected);
        }
    }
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

/// An address can be in brackets, and have a title.
#[test]
fn a_comparison_keeps_its_brackets_and_title() {
    let base = "https://example.com/compare/";
    for (open, close) in
        [("<", ">"), ("", " \"Changes\""), ("<", "> 'Since...HEAD'"), ("", "\n  (Changes)")]
    {
        let links = |from: &str, own: &str| {
            format!("[Unreleased]: {open}{base}{from}...HEAD{close}\n[1.1.0]: {own}\n")
        };
        let source = |from: &str, own: &str| {
            format!("## [1.1.0] - 2027-01-02\n\n- Entry.\n\n{}", links(from, own))
        };
        let plain = format!("{base}v1.0.0...v1.1.0");
        let marked = format!("{open}{plain}{close}");
        // One that is missing, and one that starts at a version without a tag.
        let missing = source("v1.0.0", "").replace("\n[1.1.0]: \n", "\n");
        let wrong = source("v1.0.0", &marked.replace("v1.0.0", "v1.0.1"));
        let release = Release {
            version: "1.1.0",
            date: DATE,
            notes: NOTES,
            tag_prefix: "v",
            last_tag: Some("v1.0.0"),
        };
        assert_eq!(super::date_release(&missing, &release), source("v1.1.0", &plain));
        assert_eq!(super::date_release(&wrong, &release), source("v1.1.0", &marked));
    }
}

/// `git-cliff` writes two dots.
#[test]
fn a_comparison_keeps_its_dots() {
    for dots in ["..", "..."] {
        let link = |label: &str, from: &str, to: &str| {
            format!("[{label}]: https://example.com/compare/{from}{dots}{to}\n")
        };
        let source = |links: &str| format!("## [1.1.0] - 2027-01-02\n\n- Entry.\n\n{links}");
        let missing = link("unreleased", "v1.0.0", "HEAD");
        let dated = link("unreleased", "v1.1.0", "HEAD") + &link("1.1.0", "v1.0.0", "v1.1.0");
        let wrong = dated.replace("/v1.0.0", "/v1.0.1");
        for links in [missing, wrong] {
            let links = date_release(&source(&links), "1.1.0", DATE, NOTES);
            assert_eq!(links, source(&dated));
        }
    }
}

/// Without any tag, there is nothing to compare the first release with.
#[test]
fn a_first_release_gets_no_comparison() {
    let release =
        Release { version: "1.1.0", date: DATE, notes: NOTES, tag_prefix: "v", last_tag: None };
    for (from, own) in
        [("v1.0.0", ""), ("main", "[1.1.0]: https://example.com/compare/main...v1.1.0\n")]
    {
        let source = |from: &str, own: &str| {
            format!(
                "## [1.1.0] - 2027-01-02\n\n- Entry.\n\n[Unreleased]: https://example.com/compare/{from}...HEAD\n{own}"
            )
        };
        assert_eq!(super::date_release(&source(from, ""), &release), source("v1.1.0", own));
    }
}
