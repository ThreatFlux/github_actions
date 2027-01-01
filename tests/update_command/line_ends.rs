//! Git can give the files of a checkout other line ends than they have in the repository.

use std::fs;

use mockito::{Matcher, Mock, ServerGuard};

use super::{
    BRANCH, LOCKFILE, MANIFEST, PROPOSE, SETTINGS, base, checkout, pull_request,
    refreshed_lockfile, server, sources::PACKAGED, text, track, update,
};

pub fn with_long_line_ends(text: &str) -> String {
    text.replace('\n', "\r\n")
}

/// An upload of a file with exactly this content.
pub fn upload(server: &mut ServerGuard, content: &str) -> Mock {
    server
        .mock("POST", "/repos/acme/demo/git/blobs")
        .match_body(Matcher::Json(serde_json::json!({ "content": content, "encoding": "utf-8" })))
        .with_body(r#"{"sha":"blob"}"#)
        .create()
}

#[test]
fn a_pull_request_keeps_the_line_ends_of_the_base_branch() {
    let (manifest, lockfile) = (MANIFEST.replace("1.0.0", "1.1.0"), refreshed_lockfile());
    let edited = format!("{MANIFEST}# edited\n");
    for (case, attributes, manifest_on_base, is_same) in [
        ("converted", "* text eol=crlf\n", MANIFEST.to_owned(), true),
        ("the same", "* -text\n", with_long_line_ends(MANIFEST), true),
        ("converted and edited", "* text eol=crlf\n", edited.clone(), false),
        ("edited", "* -text\n", with_long_line_ends(&edited), false),
    ] {
        let dir = checkout();
        let is_converted = attributes.contains("eol");
        let on_base =
            |text: &str| if is_converted { text.to_owned() } else { with_long_line_ends(text) };
        for (file, content) in [
            ("Cargo.toml", MANIFEST),
            ("Cargo.lock", LOCKFILE),
            (".cargo/config.toml", SETTINGS),
            ("vendor/leaf/Cargo.toml", PACKAGED),
        ] {
            fs::write(dir.path().join(file), with_long_line_ends(content)).expect(file);
        }
        fs::write(dir.path().join(".gitattributes"), attributes).expect("attributes");
        track(dir.path(), "");
        let (mut server, mocks) = server();
        let _base = base(
            &mut server,
            &[
                ("Cargo.toml", &manifest_on_base),
                ("Cargo.lock", &on_base(LOCKFILE)),
                (".cargo/config.toml", &on_base(SETTINGS)),
                ("vendor/leaf/Cargo.toml", &on_base(PACKAGED)),
            ],
        );
        let uploads = [&manifest, &lockfile].map(|text| upload(&mut server, &on_base(text)));
        let _pull = pull_request(&mut server, Matcher::Any);
        let output = update(dir.path(), &server, None, &[&PROPOSE[..], &["--cargo"]].concat());
        let printed = text(&output);
        assert_eq!(output.status.success(), is_same, "{case}: {printed}");
        assert_eq!(mocks[BRANCH].matched(), is_same, "{case}: {printed}");
        assert_eq!(uploads.map(|upload| upload.matched()), [is_same; 2], "{case}: {printed}");
        assert_eq!(printed.contains("'Cargo.toml' on the base branch"), !is_same, "{printed}");
    }
}
