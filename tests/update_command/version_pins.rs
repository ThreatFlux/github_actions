//! A digest names the exact contents of the version pin updates that a pull request may have.

use std::fs;

use mockito::Matcher;

use super::{
    BRANCH, PROPOSE, base,
    line_ends::{upload, with_long_line_ends},
    pull_request, server, text, track, update,
};

const PINS: &str = r#"schema = 1
[[pin]]
name = "example"
file = "tools/versions.env"
key = "EXAMPLE_VERSION"
source = { type = "github-releases", repository = "example/cli" }
"#;
const VERSIONS: &str = "EXAMPLE_VERSION=1.0.0\n";

#[test]
fn a_pull_request_has_the_contents_that_the_digest_names() {
    let long = with_long_line_ends(VERSIONS);
    let differs = "on the base branch differs";
    for (case, attributes, in_checkout, on_base, message) in [
        ("short", "* -text\n", VERSIONS, VERSIONS, ""),
        ("long", "* -text\n", &*long, &*long, ""),
        (
            "converted",
            "* text eol=crlf\n",
            &long,
            VERSIONS,
            "has other line ends on the base branch",
        ),
        ("edited", "* -text\n", VERSIONS, "EXAMPLE_VERSION=1.0.0\n# edited\n", differs),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::create_dir(dir.path().join("tools")).expect("directory");
        for (file, content) in [
            ("pins.toml", PINS),
            ("tools/versions.env", in_checkout),
            (".gitattributes", attributes),
        ] {
            fs::write(dir.path().join(file), content).expect(file);
        }
        track(dir.path(), "");
        let (mut server, mocks) = server();
        let _releases = server
            .mock("GET", "/repos/example/cli/releases")
            .match_query(Matcher::Any)
            .with_body(r#"[{"tag_name":"v1.1.0","draft":false,"prerelease":false}]"#)
            .create();
        let _branch =
            server.mock("GET", "/repos/acme/demo/git/ref/heads/updates").with_status(404).create();
        let _base = base(&mut server, &[("tools/versions.env", on_base)]);
        let uploaded = upload(&mut server, &in_checkout.replace("1.0.0", "1.1.0"));
        let _pull = pull_request(&mut server, Matcher::Any);

        let pins = ["--version-pins", "--version-pins-file=pins.toml"];
        let checked =
            text(&update(dir.path(), &server, None, &[&pins[..], &["--dry-run"]].concat()));
        let digest = checked.lines().find_map(|line| line.strip_prefix("Update digest: "));
        let expected = format!("--expected-update-digest={}", digest.expect(&checked));
        let args = [&PROPOSE[..], &pins, &[&expected]].concat();
        let output = update(dir.path(), &server, None, &args);
        let printed = text(&output);
        assert_eq!(output.status.success(), message.is_empty(), "{case}: {printed}");
        assert!(printed.contains(message), "{case}: {printed}");
        // The upload matches only if it has every byte that the digest was made from
        assert_eq!(uploaded.matched(), message.is_empty(), "{case}: {printed}");
        assert_eq!(mocks[BRANCH].matched(), message.is_empty(), "{case}: {printed}");
    }
}
