//! Path dependencies and workspaces. The lockfile has to fit the manifests that are written.

use std::{
    fs,
    path::{Path, PathBuf},
};

use mockito::Matcher;
use tempfile::TempDir;

use super::{
    ABSENT, BRANCH, LOCKFILE, MANIFEST, NEW_CHECKSUM, PROPOSE, SETTINGS, base, blob, checkout,
    pull_request, read, server, text, track, update_command,
};

pub const MEMBER: &str = "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";

pub fn package(dir: &TempDir, place: &str, manifest: &str) {
    let directory = dir.path().join(place);
    fs::create_dir_all(directory.join("src")).expect("directory");
    fs::write(directory.join("src/lib.rs"), "").expect("library");
    fs::write(directory.join("Cargo.toml"), manifest).expect("manifest");
}

/// A project in `app/` with the package `app/member`, where `leaf` can go to 1.1.0. Both
/// versions of `leaf` are there, so an old manifest resolves as well.
fn checkout_with_member() -> TempDir {
    let dir = checkout();
    let app = dir.path().join("app");
    fs::create_dir(&app).expect("directory");
    fs::create_dir(dir.path().join("home")).expect("directory");
    for name in ["Cargo.lock", ".cargo", "vendor"] {
        fs::rename(dir.path().join(name), app.join(name)).expect(name);
    }
    fs::remove_file(dir.path().join("Cargo.toml")).expect("remove manifest");
    let old = "[package]\nname = \"leaf\"\nversion = \"1.0.0\"\nedition = \"2024\"\n";
    package(&dir, "app/vendor/leaf-1.0.0", old);
    let checksum = read(&dir, "app/vendor/leaf/.cargo-checksum.json").replace('1', "0");
    fs::write(app.join("vendor/leaf-1.0.0/.cargo-checksum.json"), checksum).expect("checksum");
    package(&dir, "app/member", &format!("{MEMBER}[dependencies]\nleaf = \"=1.0.0\"\n"));
    dir
}

/// Let `app` use its member in one of several ways.
fn depend_on_member(dir: &TempDir, case: &str) {
    let member = toml_path(&dir.path().join("app/member").canonicalize().expect("canonical path"));
    let (mut dependency, mut more) = (String::from("\"0.1.0\""), String::new());
    match case {
        "relative" => dependency = String::from("{ path = \"member\" }"),
        "absolute" => dependency = format!("{{ path = {member} }}"),
        "patch" => more = patch_to(&member),
        "override" => {
            dependency = String::from("{ path = \"member\" }");
            configure(dir, "app/.cargo/config.toml", &format!("paths = [{member}]\n"));
        }
        "above" => configure(dir, ".cargo/config.toml", &patch_to(&member)),
        "home" => {
            let include = "include = [{ path = \"patch.toml\", optional = true }]\n";
            configure(dir, "home/config.toml", include);
            configure(dir, "home/patch.toml", &patch_to(&member));
        }
        "home inside" | "relative home" => {
            configure(dir, "app/cargo-home/config.toml", &patch_to("'member'"));
        }
        #[cfg(unix)]
        "linked home" => {
            configure(dir, "elsewhere/home/config.toml", &patch_to("'member'"));
            std::os::unix::fs::symlink("../elsewhere/home", dir.path().join("app/cargo-home"))
                .expect("link");
        }
        "project home" => configure(dir, "app/.cargo/config.toml", &patch_to("'member'")),
        "included" => {
            configure(dir, "app/.cargo/config.toml", "include = [\"../patch.toml\"]\n");
            // Cargo starts from the directory above the one of this file
            configure(dir, "app/patch.toml", &patch_to("'app/member'"));
        }
        _ => dependency = depend_through_another_package(dir, case),
    }
    let manifest = MANIFEST.replace("leaf = \"1.0.0\"", &format!("member = {dependency}"));
    package(dir, "app", &format!("{manifest}{more}[workspace]\n"));
}

/// A package outside of the checkout uses the member.
fn depend_through_another_package(dir: &TempDir, case: &str) -> String {
    let kind = if case == "outside, for tests" { "dev-dependencies" } else { "dependencies" };
    let back = format!("[{kind}]\nmember = {{ path = \"../../app/member\" }}\n");
    let manifest = MEMBER.replace("member", "outside") + &back;
    #[cfg(unix)]
    if case == "outside, behind a link" {
        package(dir, "elsewhere/real/deep/outside", &manifest);
        std::os::unix::fs::symlink("real/deep/outside", dir.path().join("elsewhere/outside"))
            .expect("link");
    }
    package(dir, "elsewhere/outside", &manifest);
    if case == "outside, in a workspace" {
        // It does not list the package. Cargo resolves that, but not on its own
        configure(dir, "elsewhere/Cargo.toml", "[workspace]\nmembers = []\n");
    }
    let outside = "{ path = \"../elsewhere/outside\", package = \"outside\" }";
    if case == "outside, for tests" {
        return format!("{{ path = \"member\" }}\noutside = {outside}");
    }
    String::from(outside)
}

pub fn patch_to(member: &str) -> String {
    format!("[patch.crates-io]\nmember = {{ path = {member} }}\n")
}

/// Put the settings at the start of a file, before those that it has.
fn configure(dir: &TempDir, file: &str, settings: &str) {
    let file = dir.path().join(file);
    fs::create_dir_all(file.parent().expect("parent")).expect("directory");
    let others = fs::read_to_string(&file).unwrap_or_default();
    fs::write(file, format!("{settings}{others}")).expect("configuration");
}

fn cargo_home(dir: &TempDir, case: &str) -> PathBuf {
    match case {
        "relative home" => PathBuf::from("cargo-home"),
        "home inside" | "linked home" => dir.path().join("app/cargo-home"),
        "project home" => dir.path().join("app/.cargo"),
        _ => dir.path().join("home"),
    }
}

/// Only the copy of the checkout has the new manifest of the member, and these paths do not
/// lead there.
#[test]
fn a_path_back_to_the_checkout_stops_the_update() {
    for (case, is_found) in [
        ("relative", true),
        ("absolute", false),
        ("patch", false),
        ("override", false),
        ("above", false),
        ("included", false),
        ("home", false),
        ("home inside", false),
        ("relative home", false),
        #[cfg(unix)]
        ("linked home", false),
        // The copy has this configuration too, and it comes before the one in Cargo's home
        ("project home", true),
        ("outside", false),
        ("outside, in a workspace", false),
        #[cfg(unix)]
        ("outside, behind a link", false),
        // Cargo uses these dependencies only for the packages of a workspace
        ("outside, for tests", true),
    ] {
        let dir = checkout_with_member();
        depend_on_member(&dir, case);
        let app = dir.path().join("app");
        track(&app, "");
        let home = cargo_home(&dir, case);
        let (mut server, _mocks) = server();
        let body = r#"{"crate":{"id":"member","name":"member","max_version":"0.1.0","max_stable_version":"0.1.0","newest_version":"0.1.0"}}"#;
        let _member = server.mock("GET", "/crates/member").with_body(body).create();
        let run = |args: &[&str]| {
            let output = update_command(&app, &server, None, args)
                .env("CARGO_HOME", &home)
                .output()
                .expect("run");
            (output.status.success(), text(&output))
        };
        let (_, printed) = run(&["--cargo", "--create-pr", "--dry-run"]);
        let is_stale = printed.contains("would not update `Cargo.lock`");
        assert_eq!(is_stale, !is_found, "{case}: {printed}");
        let (succeeded, printed) = run(&["--cargo"]);
        assert_eq!(succeeded, is_found, "{case}: {printed}");
        assert_eq!(printed.contains("and not to its copy"), !is_found, "{case}: {printed}");
        let version = if is_found { "=1.1.0" } else { "=1.0.0" };
        assert!(read(&dir, "app/member/Cargo.toml").contains(version), "{case}");
        assert_eq!(read(&dir, "app/Cargo.lock").contains(NEW_CHECKSUM), is_found, "{case}");
        assert!(is_found || read(&dir, "app/Cargo.lock") == LOCKFILE, "{case}");
    }
}

pub fn toml_path(path: &Path) -> String {
    let path = path.display().to_string();
    format!("'{}'", path.strip_prefix(r"\\?\").unwrap_or(&path))
}

/// The checkout is a member of a workspace above it, which has the lockfile that Cargo reads. A
/// copy elsewhere would be a package of its own, and refresh the one that is left in the checkout.
#[test]
fn a_leftover_lockfile_below_the_workspace_stays() {
    for is_member in [true, false] {
        let dir = checkout_with_member();
        let list = if is_member { "members" } else { "exclude" };
        let workspace = format!("[workspace]\n{list} = [\"app\"]\nresolver = \"3\"\n");
        fs::write(dir.path().join("Cargo.toml"), workspace).expect("workspace");
        let app = dir.path().join("app");
        package(&dir, "app", MANIFEST);
        fs::write(dir.path().join("Cargo.lock"), LOCKFILE).expect("lockfile");
        track(&app, "");
        let (server, _mocks) = server();
        for args in [&["--cargo", "--create-pr", "--dry-run"][..], &["--cargo"]] {
            assert_eq!(read(&dir, "app/Cargo.lock"), LOCKFILE);
            let mut command = update_command(&app, &server, None, args);
            let output = command.env("CARGO_HOME", dir.path().join("home")).output().expect("run");
            let printed = text(&output);
            assert_eq!(output.status.success(), !is_member || args.len() > 1, "{printed}");
            let message = "outside of the checkout";
            assert_eq!(printed.contains(message), is_member, "{printed}");
        }
        assert_eq!(read(&dir, "app/Cargo.toml") != MANIFEST, !is_member);
        assert_eq!(read(&dir, "app/Cargo.lock").contains(NEW_CHECKSUM), !is_member);
        assert_eq!(read(&dir, "Cargo.lock"), LOCKFILE);
    }
}

/// Cargo reads only the lockfile next to the manifest of the workspace.
#[test]
fn a_leftover_lockfile_of_a_member_stays() {
    for has_lockfile in [true, false] {
        let dir = checkout();
        package(&dir, "member", MEMBER);
        fs::write(dir.path().join("member/Cargo.lock"), LOCKFILE).expect("lockfile");
        let workspace = format!("{MANIFEST}[workspace]\nmembers = [\"member\"]\n");
        fs::write(dir.path().join("Cargo.toml"), workspace).expect("workspace");
        if !has_lockfile {
            fs::remove_file(dir.path().join("Cargo.lock")).expect("remove lockfile");
        }
        let (server, _mocks) = server();
        let run = |args: &[&str]| {
            let output = update_command(dir.path(), &server, None, args).output().expect("run");
            assert!(output.status.success(), "{}", text(&output));
            text(&output)
        };
        let names =
            if has_lockfile { "`Cargo.lock`, `member/Cargo.lock`" } else { "`member/Cargo.lock`" };
        let preview = run(&["--cargo", "--dry-run"]);
        let message = format!("refreshes each of these that Cargo uses: {names}");
        assert!(preview.contains(&message), "{preview}");
        run(&["--cargo"]);
        assert_eq!(read(&dir, "member/Cargo.lock"), LOCKFILE);
        assert!(read(&dir, "Cargo.toml").contains("1.1.0"));
        assert_eq!(dir.path().join("Cargo.lock").exists(), has_lockfile);
        assert!(!has_lockfile || read(&dir, "Cargo.lock").contains(NEW_CHECKSUM));
    }
}

pub struct Proposal {
    pub printed: String,
    pub succeeded: bool,
    pub has_branch: bool,
    pub has_lockfile: bool,
}

/// Open a pull request from a checkout where the base branch has these files.
pub fn propose(dir: &TempDir, on_base: &[(&str, &str)]) -> Proposal {
    propose_with_home(dir, on_base, None)
}

/// The same with another home directory of Cargo.
pub fn propose_with_home(dir: &TempDir, on_base: &[(&str, &str)], home: Option<&Path>) -> Proposal {
    let (mut server, mocks) = server();
    let _base = base(&mut server, on_base);
    let _manifest = blob(&mut server, r"leaf = ..=?1\.1\.0", 1);
    let lockfile = blob(&mut server, NEW_CHECKSUM, 1);
    let _pull = pull_request(&mut server, Matcher::Any);
    let args = [&PROPOSE[..], &["--cargo"]].concat();
    let mut command = update_command(dir.path(), &server, None, &args);
    let output = command.envs(home.map(|home| ("CARGO_HOME", home))).output().expect("run");
    Proposal {
        printed: text(&output),
        succeeded: output.status.success(),
        has_branch: mocks[BRANCH].matched(),
        has_lockfile: lockfile.matched(),
    }
}

/// The lockfile fits only the files that `message` does not name.
fn assert_proposal(case: &str, proposal: &Proposal, message: &str) {
    let Proposal { printed, .. } = proposal;
    let is_different = message.contains("differs");
    assert!(printed.contains(message), "{case}: {printed}");
    assert_eq!(proposal.succeeded, !is_different, "{case}: {printed}");
    assert_eq!(proposal.has_branch, !is_different, "{case}: {printed}");
    assert_eq!(proposal.has_lockfile, message.is_empty(), "{case}: {printed}");
}

/// The update does not change these files, but the lockfile has to fit them on the base branch.
#[test]
fn a_pull_request_needs_the_other_files_that_cargo_read() {
    let workspace = format!("{MANIFEST}[workspace]\nmembers = [\"member*\"]\n");
    let member = format!("{MEMBER}[features]\nnew = []\n");
    let settings = SETTINGS.to_owned() + &patch_to("'member'");
    for (case, ignored, member_on_base, settings_on_base, message) in [
        ("same", "", &*member, &*settings, ""),
        ("another member", "", MEMBER, &settings, "'member/Cargo.toml' on the base branch differs"),
        ("other patches", "", &member, "", "'.cargo/config.toml' on the base branch differs"),
        ("new package", "member2", &member, &settings, "'member2/Cargo.toml', which Git does not"),
        ("own patches", ".cargo", &member, &settings, "'.cargo/config.toml', which Git does not"),
        ("deleted", "", &member, &settings, "'member3/Cargo.toml', which Git tracks"),
        (
            "package on base",
            "",
            &member,
            &settings,
            "the package 'member4 0.1.0' of this repository",
        ),
    ] {
        let dir = checkout();
        fs::write(dir.path().join("Cargo.toml"), &workspace).expect("workspace");
        fs::write(dir.path().join(".cargo/config.toml"), &settings).expect("settings");
        package(&dir, "member", &member);
        let mut lockfile = LOCKFILE.to_owned();
        if case == "package on base" {
            lockfile += "\n[[package]]\nname = \"member4\"\nversion = \"0.1.0\"\n";
            fs::write(dir.path().join("Cargo.lock"), &lockfile).expect("lockfile");
        }
        for (name, place) in [("new package", "member2"), ("deleted", "member3")] {
            if case == name {
                package(&dir, place, &MEMBER.replace("member", place));
            }
        }
        track(dir.path(), ignored);
        if case == "deleted" {
            fs::remove_dir_all(dir.path().join("member3")).expect("remove package");
        }
        let files = [
            ("Cargo.toml", &*workspace),
            ("Cargo.lock", &lockfile),
            ("member/Cargo.toml", member_on_base),
            (".cargo/config.toml", settings_on_base),
        ];
        assert_proposal(case, &propose(&dir, &files), message);
    }
}

/// The file with the patches is the same, and the one that includes it decides whether Cargo
/// reads it. One that names a package source cannot be private either.
#[test]
fn a_pull_request_needs_the_settings_that_include_patches() {
    let including = |name: &str| format!("include = [\"{name}\"]\n{SETTINGS}");
    let differs = "'.cargo/config.toml' on the base branch differs";
    for (case, ignored, included, on_base, message) in [
        ("same", "", "patch.toml", Some("patch.toml"), ""),
        ("another include", "", "patch.toml", Some("other.toml"), differs),
        ("no more patches", "", "plain.toml", Some("patch.toml"), differs),
        ("private include", "config.toml", "patch.toml", None, "'.cargo/config.toml', which Git"),
        ("private patches", "patch.toml", "patch.toml", Some("patch.toml"), "'.cargo/patch.toml'"),
        ("private source", "config.toml", "plain.toml", None, "'.cargo/config.toml', which Git"),
    ] {
        let dir = checkout();
        package(&dir, "member", MEMBER);
        package(&dir, "other", MEMBER);
        let files = [
            ("Cargo.toml", MANIFEST.to_owned() + "[workspace]\n"),
            (".cargo/config.toml", including(included)),
            (".cargo/patch.toml", patch_to("'member'")),
            (".cargo/other.toml", patch_to("'other'")),
            (".cargo/plain.toml", String::from("[build]\njobs = 2\n")),
            ("member/Cargo.toml", MEMBER.to_owned()),
            ("Cargo.lock", LOCKFILE.to_owned()),
        ];
        for (file, content) in &files {
            fs::write(dir.path().join(file), content).expect(file);
        }
        track(dir.path(), ignored);
        let settings_on_base = on_base.map(including);
        let on_base = files
            .iter()
            .map(|(file, content)| match *file {
                ".cargo/config.toml" => (*file, settings_on_base.as_deref().unwrap_or(ABSENT)),
                file => (file, &**content),
            })
            .collect::<Vec<_>>();
        assert_proposal(case, &propose(&dir, &on_base), message);
    }
}

/// Cargo takes the version of a path dependency from the workspace that it names, and still
/// refuses the package on its own if that workspace does not list it.
#[test]
fn a_pull_request_needs_the_workspace_that_a_package_names() {
    let workspace =
        |version: &str| format!("[workspace]\n[workspace.package]\nversion = \"{version}\"\n");
    let manifest = format!("{MANIFEST}member = {{ path = \"member\" }}\n");
    for (details, place) in
        [("workspace = \"../policy\"\n", "policy/Cargo.toml"), ("", "packages/Cargo.toml")]
    {
        for (version, message) in [("0.1.0", ""), ("0.2.0", "on the base branch differs")] {
            let dir = checkout();
            let place_of_member = if details.is_empty() { "packages/member" } else { "member" };
            let manifest = manifest.replace("\"member\"", &format!("\"{place_of_member}\""));
            let member =
                format!("[package]\nname = \"member\"\n{details}version.workspace = true\n");
            package(&dir, place_of_member, &member);
            fs::create_dir_all(dir.path().join(place).parent().expect("parent"))
                .expect("directory");
            fs::write(dir.path().join(place), workspace("0.1.0")).expect("workspace");
            fs::write(dir.path().join("Cargo.toml"), &manifest).expect("manifest");
            track(dir.path(), "");
            let files = [
                ("Cargo.toml", &*manifest),
                ("Cargo.lock", LOCKFILE),
                (&format!("{place_of_member}/Cargo.toml"), &member),
                (place, &workspace(version)),
            ];
            assert_proposal(place, &propose(&dir, &files), message);
        }
    }
}

/// A package above can name that workspace instead, and Cargo follows that.
#[test]
fn a_pull_request_needs_the_workspace_that_a_package_above_names() {
    let workspace =
        |version: &str| format!("[workspace]\n[workspace.package]\nversion = \"{version}\"\n");
    let manifest = format!("{MANIFEST}member = {{ path = \"lib/member\" }}\n");
    let above = |workspace: &str| {
        format!(
            "[package]\nname = \"above\"\nversion = \"0.1.0\"\nworkspace = \"../{workspace}\"\n"
        )
    };
    let member = "[package]\nname = \"member\"\nversion.workspace = true\n";
    let differs = "on the base branch differs";
    for (version, above_on_base, message) in
        [("0.1.0", "policy", ""), ("0.2.0", "policy", differs), ("0.1.0", "other", differs)]
    {
        let dir = checkout();
        package(&dir, "lib", &above("policy"));
        package(&dir, "lib/member", member);
        fs::create_dir(dir.path().join("policy")).expect("directory");
        fs::write(dir.path().join("policy/Cargo.toml"), workspace("0.1.0")).expect("workspace");
        fs::write(dir.path().join("Cargo.toml"), &manifest).expect("manifest");
        track(dir.path(), "");
        let files = [
            ("Cargo.toml", &*manifest),
            ("Cargo.lock", LOCKFILE),
            ("lib/Cargo.toml", &above(above_on_base)),
            ("lib/member/Cargo.toml", member),
            ("policy/Cargo.toml", &workspace(version)),
        ];
        assert_proposal(version, &propose(&dir, &files), message);
    }
}
