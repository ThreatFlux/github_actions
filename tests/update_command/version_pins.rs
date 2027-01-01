//! A digest names the exact contents of the version pin updates that a pull request may have.

use std::fs;

use mockito::Matcher;

use super::{
    BRANCH, PROPOSE,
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

/// Check the pins, and propose the updates with the digest of that. Returns whether exactly
/// those were published, and what the command printed.
fn propose(in_checkout: &str, attributes: &str, on_base: &[u8]) -> (bool, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir(dir.path().join("tools")).expect("directory");
    for (file, content) in
        [("pins.toml", PINS), ("tools/versions.env", in_checkout), (".gitattributes", attributes)]
    {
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
    let _trees = [
        ("basetree", r#"{"path":"tools","mode":"040000","type":"tree","sha":"tools"}"#),
        ("tools", r#"{"path":"versions.env","mode":"100644","type":"blob","sha":"versions"}"#),
    ]
    .map(|(tree, entry)| {
        let body = format!(r#"{{"tree":[{entry}],"truncated":false}}"#);
        server
            .mock("GET", format!("/repos/acme/demo/git/trees/{tree}").as_str())
            .with_body(body)
            .create()
    });
    let _file =
        server.mock("GET", "/repos/acme/demo/git/blobs/versions").with_body(on_base).create();
    let uploaded = upload(&mut server, &in_checkout.replace("1.0.0", "1.1.0"));
    let _pull = pull_request(&mut server, Matcher::Any);

    let pins = ["--version-pins", "--version-pins-file=pins.toml"];
    let checked = text(&update(dir.path(), &server, None, &[&pins[..], &["--dry-run"]].concat()));
    let digest = checked.lines().find_map(|line| line.strip_prefix("Update digest: "));
    let expected = format!("--expected-update-digest={}", digest.expect(&checked));
    let args = [&PROPOSE[..], &pins, &[&expected]].concat();
    let output = update(dir.path(), &server, None, &args);
    // The upload matches only if it has every byte that the digest was made from
    let written = [uploaded.matched(), mocks[BRANCH].matched(), output.status.success()];
    assert!(written == [true; 3] || written == [false; 3], "{written:?} {}", text(&output));
    (written[0], text(&output))
}

#[test]
fn a_pull_request_has_the_contents_that_the_digest_names() {
    let long = with_long_line_ends(VERSIONS);
    let replaced = format!("{VERSIONS}# caf{}\n", char::REPLACEMENT_CHARACTER);
    let invalid = [VERSIONS.as_bytes(), b"# caf\xe9\n"].concat();
    let edited = format!("{VERSIONS}# edited\n");
    let (exact, converted) = ("* -text\n", "* text eol=crlf\n");
    let differs = "on the base branch differs";
    for (case, attributes, in_checkout, on_base, message) in [
        ("short", exact, VERSIONS, VERSIONS.as_bytes(), ""),
        ("long", exact, &*long, long.as_bytes(), ""),
        ("converted", converted, &long, VERSIONS.as_bytes(), "has other line ends on the base"),
        ("edited", exact, VERSIONS, edited.as_bytes(), differs),
        ("replaced character", exact, &replaced, replaced.as_bytes(), ""),
        ("invalid character", exact, &replaced, &invalid, differs),
    ] {
        let (is_published, printed) = propose(in_checkout, attributes, on_base);
        assert_eq!(is_published, message.is_empty(), "{case}: {printed}");
        assert!(printed.contains(message), "{case}: {printed}");
    }
}
