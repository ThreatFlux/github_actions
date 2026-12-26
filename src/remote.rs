use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result, anyhow, bail};
use sha2::{Digest as _, Sha256};

use crate::{
    github::{GitHubClient, PullRequestInfo, TreeEntry},
    model::{FileUpdate, UpdateChange},
};

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PullRequestOptions {
    pub repo_root: PathBuf,
    pub owner: String,
    pub repo: String,
    pub base_branch: Option<String>,
    pub branch_name: Option<String>,
    pub labels: Vec<String>,
    pub title: String,
    pub commit_message: String,
    /// Refuse to publish when the base branch holds other versions of the
    /// updated files than the checkout the updates were computed from.
    pub require_checkout_base: bool,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PullRequestResult {
    pub branch_name: String,
    pub number: u64,
    pub url: String,
}

#[derive(Debug, Clone)]
pub struct RemoteUpdatePublisher {
    github: GitHubClient,
}

impl RemoteUpdatePublisher {
    #[must_use]
    pub const fn new(github: GitHubClient) -> Self {
        Self { github }
    }

    pub fn publish(
        &self,
        file_updates: &[FileUpdate],
        changes: &[UpdateChange],
        options: &PullRequestOptions,
    ) -> Result<Option<PullRequestResult>> {
        if file_updates.is_empty() {
            return Ok(None);
        }

        self.github.validate_token_scopes()?;

        let (base_branch, base_commit_sha) = self.base(options)?;
        if options.require_checkout_base {
            self.ensure_checkout_base(file_updates, options, &base_commit_sha)?;
        }
        let named_branch = options.branch_name.clone().filter(|name| !name.trim().is_empty());
        if named_branch.as_deref() == Some(base_branch.as_str()) {
            bail!("the update branch must differ from the base branch {base_branch}");
        }
        if let Some(branch) = &named_branch {
            self.ensure_unused_branch(options, branch, &base_branch)?;
        }

        let branch_name = named_branch.unwrap_or_else(default_branch_name);
        let commit_sha = self.commit_updates(file_updates, options, &base_commit_sha)?;
        // Creating the branch last leaves nothing behind when a step above fails.
        self.github.create_branch(&options.owner, &options.repo, &branch_name, &commit_sha)?;

        let body = generate_pr_body(changes);
        let pull_request = self.open_pull_request(options, &body, &branch_name, &base_branch)?;
        Ok(Some(PullRequestResult {
            branch_name,
            number: pull_request.number,
            url: pull_request.url,
        }))
    }

    /// The open pull request on the named branch, if there is one.
    ///
    /// Call it when a run finds nothing to update: a pull request that an
    /// earlier run left open then proposes updates that no longer apply.
    pub fn open_proposal(&self, options: &PullRequestOptions) -> Result<Option<String>> {
        let Some(branch) = options.branch_name.as_deref().filter(|name| !name.trim().is_empty())
        else {
            return Ok(None);
        };
        let (base, _) = self.base(options)?;
        let open =
            self.github.find_open_pull_request(&options.owner, &options.repo, branch, &base)?;
        Ok(open.map(|open| open.url))
    }

    /// An existing branch is never written to, whoever made it: someone may
    /// have added commits, or be reviewing it.
    fn ensure_unused_branch(
        &self,
        options: &PullRequestOptions,
        branch: &str,
        base: &str,
    ) -> Result<()> {
        let (owner, repo) = (&options.owner, &options.repo);
        if self.github.reference_sha(owner, repo, &format!("heads/{branch}"))?.is_none() {
            return Ok(());
        }
        match self.github.find_open_pull_request(owner, repo, branch, base)? {
            Some(open) => bail!(
                "nothing was published: {} is still open on branch {branch}; merge or close it, delete the branch, then run again",
                open.url
            ),
            None => bail!(
                "nothing was published: branch {branch} already exists without an open pull request against {base}; delete it or choose another branch name"
            ),
        }
    }

    /// The base branch and its current commit.
    fn base(&self, options: &PullRequestOptions) -> Result<(String, String)> {
        let (owner, repo) = (&options.owner, &options.repo);
        let branch = match options.base_branch.clone() {
            Some(branch) if !branch.trim().is_empty() => branch,
            _ => self.github.default_branch(owner, repo)?,
        };
        let commit = self.github.branch_head_sha(owner, repo, &branch)?;
        Ok((branch, commit))
    }

    /// Updates replace whole files, so a file that changed on the base after the
    /// checkout would lose that change.
    fn ensure_checkout_base(
        &self,
        file_updates: &[FileUpdate],
        options: &PullRequestOptions,
        base: &str,
    ) -> Result<()> {
        let (owner, repo) = (&options.owner, &options.repo);
        let tracked = self.github.tracked_files_at_commit(owner, repo, base)?;
        for update in file_updates {
            let path = relative_repository_path(&options.repo_root, &update.file)?;
            let file = tracked
                .get(&path)
                .ok_or_else(|| anyhow!("'{path}' is not a regular file in commit {base}"))?;
            let on_base = self.github.release_source_blob(owner, repo, &path, &file.sha)?;
            let checkout = std::fs::read(&update.file)
                .with_context(|| format!("failed to read {}", update.file.display()))?;
            if on_base.as_ref() != checkout {
                bail!("'{path}' changed on the base branch since this checkout; run again");
            }
        }
        Ok(())
    }

    /// Commit the updates on top of the tree of `base`.
    fn commit_updates(
        &self,
        file_updates: &[FileUpdate],
        options: &PullRequestOptions,
        base: &str,
    ) -> Result<String> {
        let (owner, repo) = (&options.owner, &options.repo);
        let tracked = self.github.tracked_files_at_commit(owner, repo, base)?;
        let entries = self.create_blobs(file_updates, options)?;
        let mut executables = BTreeSet::new();
        for entry in &entries {
            let file = tracked.get(&entry.path).ok_or_else(|| {
                anyhow!("'{}' is not a regular file in commit {base}", entry.path)
            })?;
            if file.executable {
                executables.insert(entry.path.clone());
            }
        }
        let base_tree_sha = self.github.commit_tree_sha(owner, repo, base)?;
        let tree_sha = self.github.create_tree_with_executables(
            owner,
            repo,
            &base_tree_sha,
            &entries,
            &executables,
        )?;
        self.github.create_commit_with_parents(
            owner,
            repo,
            &options.commit_message,
            &tree_sha,
            vec![base],
        )
    }

    fn open_pull_request(
        &self,
        options: &PullRequestOptions,
        body: &str,
        branch: &str,
        base: &str,
    ) -> Result<PullRequestInfo> {
        let (owner, repo) = (&options.owner, &options.repo);
        let pull_request =
            self.github.create_pull_request(owner, repo, &options.title, body, branch, base)?;
        if !options.labels.is_empty() {
            self.github.add_labels(owner, repo, pull_request.number, &options.labels)?;
        }
        Ok(pull_request)
    }

    fn create_blobs(
        &self,
        file_updates: &[FileUpdate],
        options: &PullRequestOptions,
    ) -> Result<Vec<TreeEntry>> {
        let grouped_updates = file_updates
            .iter()
            .map(|update| (update.file.as_path(), update))
            .collect::<BTreeMap<_, _>>();
        grouped_updates
            .into_iter()
            .map(|(file, update)| {
                let path = relative_repository_path(&options.repo_root, file)?;
                let sha = self.github.create_blob(
                    &options.owner,
                    &options.repo,
                    &update.updated_content,
                )?;
                Ok(TreeEntry { path, sha })
            })
            .collect()
    }
}

/// SHA-256 over the paths and new contents of `updates`. No updates have a
/// digest too, so a workflow can verify an empty result.
pub fn update_digest(repo_root: &Path, updates: &[FileUpdate]) -> Result<String> {
    let files = updates
        .iter()
        .map(|update| {
            Ok((relative_repository_path(repo_root, &update.file)?, &update.updated_content))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    let mut hasher = Sha256::new();
    for (path, content) in files {
        for part in [path.as_bytes(), content.as_bytes()] {
            // The length keeps a path from running into its content.
            hasher.update((part.len() as u64).to_be_bytes());
            hasher.update(part);
        }
    }
    let mut digest = String::with_capacity(64);
    for byte in hasher.finalize() {
        write!(digest, "{byte:02x}").expect("writing to a String cannot fail");
    }
    Ok(digest)
}

fn default_branch_name() -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default();
    format!("dependency-updates-{timestamp}")
}

pub(crate) fn relative_repository_path(repo_root: &Path, file: &Path) -> Result<String> {
    let relative = file
        .strip_prefix(repo_root)
        .map_err(|error| anyhow!("failed to derive repository-relative path: {error}"))?;
    // Join the components instead of replacing backslashes: on Unix a backslash
    // is part of a name, and replacing it would name a different file.
    let parts = relative
        .components()
        .map(|part| {
            part.as_os_str().to_str().ok_or_else(|| anyhow!("{} is not UTF-8", file.display()))
        })
        .collect::<Result<Vec<_>>>()?;
    if parts.is_empty() {
        bail!("repository-relative path is empty");
    }
    Ok(parts.join("/"))
}

fn generate_pr_body(changes: &[UpdateChange]) -> String {
    let mut body = String::from("This PR updates repository dependencies:\n\n");

    for change in changes {
        writeln!(
            body,
            "* {} `{}` in `{}`: {} -> {}",
            change.kind.label(),
            change.subject,
            change.file.display(),
            change.from_version,
            change.to_version
        )
        .expect("writing to a String cannot fail");
    }

    body.push_str("\n---\n");
    body.push_str("Generated automatically by github-actions-maintainer.\n");
    body
}

#[cfg(test)]
#[allow(clippy::significant_drop_tightening, clippy::too_many_lines)]
mod tests {
    use std::fs;

    use mockito::{Matcher, Server};
    use tempfile::tempdir;

    use super::{PullRequestOptions, RemoteUpdatePublisher, relative_repository_path};
    use crate::{
        github::GitHubClient,
        model::{FileUpdate, UpdateChange, UpdateChangeKind},
    };

    #[test]
    fn publish_creates_branch_commit_and_pull_request() {
        let temp_dir = tempdir().expect("tempdir");
        let repo_root = temp_dir.path().to_path_buf();
        let workflow_dir = repo_root.join(".github").join("workflows");
        fs::create_dir_all(&workflow_dir).expect("create workflow directory");
        let workflow = workflow_dir.join("ci.yml");
        fs::write(&workflow, "steps:\n  - uses: actions/checkout@v4\n").expect("write workflow");

        let mut server = Server::new();
        let _user = server
            .mock("GET", "/user")
            .match_header("authorization", Matcher::Regex("^Bearer\\s+ghp_testtoken$".into()))
            .with_status(200)
            .with_header("x-oauth-scopes", "repo, workflow")
            .with_body(r#"{"login":"octocat"}"#)
            .create();
        let _repo = server
            .mock("GET", "/repos/acme/demo")
            .with_status(200)
            .with_body(r#"{"default_branch":"main"}"#)
            .create();
        let _ref = server
            .mock("GET", "/repos/acme/demo/git/ref/heads/main")
            .with_status(200)
            .with_body(r#"{"object":{"sha":"basecommitsha"}} "#)
            .create();
        let _commit = server
            .mock("GET", "/repos/acme/demo/git/commits/basecommitsha")
            .with_status(200)
            .with_body(r#"{"tree":{"sha":"basetreesha"}}"#)
            .create();
        let _branch = server
            .mock("GET", "/repos/acme/demo/git/ref/heads/github-actions-updates-test")
            .with_status(404)
            .with_body(r#"{"message":"Not Found"}"#)
            .create();
        let _create_branch = server
            .mock("POST", "/repos/acme/demo/git/refs")
            .with_status(201)
            .with_body(r#"{"ref":"refs/heads/github-actions-updates-test"}"#)
            .create();
        let _blob = server
            .mock("POST", "/repos/acme/demo/git/blobs")
            .match_body(Matcher::Regex("de0fac2e4500dabe0009e67214ff5f5447ce83dd".into()))
            .with_status(201)
            .with_body(r#"{"sha":"blobsha"}"#)
            .create();
        let _base_files = server
            .mock("GET", "/repos/acme/demo/git/trees/basecommitsha?recursive=1")
            .with_body(r#"{"truncated":false,"tree":[{"path":".github/workflows/ci.yml","mode":"100644","type":"blob","sha":"old"}]}"#)
            .create();
        let _tree = server
            .mock("POST", "/repos/acme/demo/git/trees")
            .with_status(201)
            .with_body(r#"{"sha":"treesha"}"#)
            .create();
        let _create_commit = server
            .mock("POST", "/repos/acme/demo/git/commits")
            .with_status(201)
            .with_body(r#"{"sha":"commitsha"}"#)
            .create();
        let _update_ref = server
            .mock("PATCH", "/repos/acme/demo/git/refs/heads/github-actions-updates-test")
            .with_status(200)
            .with_body(r#"{"object":{"sha":"commitsha"}}"#)
            .create();
        let _pull = server
            .mock("POST", "/repos/acme/demo/pulls")
            .with_status(201)
            .with_body(r#"{"number":42,"html_url":"https://example.test/pr/42"}"#)
            .create();
        let _labels = server
            .mock("POST", "/repos/acme/demo/issues/42/labels")
            .with_status(200)
            .with_body(r"{}")
            .create();

        let github = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let publisher = RemoteUpdatePublisher::new(github);
        let result = publisher
            .publish(
                &[FileUpdate {
                    file: workflow_dir.join("ci.yml"),
                    updated_content: String::from(
                        "steps:\n  - uses: actions/checkout@de0fac2e4500dabe0009e67214ff5f5447ce83dd  # v4\n",
                    ),
                }],
                &[UpdateChange {
                    kind: UpdateChangeKind::GitHubAction,
                    file: workflow,
                    line_number: Some(2),
                    subject: String::from("actions/checkout"),
                    from_version: String::from("v4"),
                    to_version: String::from("de0fac2e4500dabe0009e67214ff5f5447ce83dd"),
                }],
                &PullRequestOptions {
                    repo_root,
                    owner: String::from("acme"),
                    repo: String::from("demo"),
                    base_branch: None,
                    branch_name: Some(String::from("github-actions-updates-test")),
                    labels: vec![String::from("dependencies"), String::from("security")],
                    title: String::from("Update GitHub Actions dependencies"),
                    commit_message: String::from("Update GitHub Actions dependencies"),
                    require_checkout_base: false,
                },
            )
            .expect("publish remote update")
            .expect("pull request result");

        assert_eq!(result.number, 42);
        assert_eq!(result.url, "https://example.test/pr/42");
    }

    #[test]
    fn publish_supports_cargo_manifest_updates() {
        let temp_dir = tempdir().expect("tempdir");
        let repo_root = temp_dir.path().to_path_buf();
        let manifest = repo_root.join("Cargo.toml");
        fs::write(
            &manifest,
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[dependencies]\nreqwest = \"0.12.13\"\n",
        )
        .expect("write manifest");

        let mut server = Server::new();
        let _user = server
            .mock("GET", "/user")
            .match_header("authorization", Matcher::Regex("^Bearer\\s+ghp_testtoken$".into()))
            .with_status(200)
            .with_header("x-oauth-scopes", "repo, workflow")
            .with_body(r#"{"login":"octocat"}"#)
            .create();
        let _repo = server
            .mock("GET", "/repos/acme/demo")
            .with_status(200)
            .with_body(r#"{"default_branch":"main"}"#)
            .create();
        let _ref = server
            .mock("GET", "/repos/acme/demo/git/ref/heads/main")
            .with_status(200)
            .with_body(r#"{"object":{"sha":"basecommitsha"}} "#)
            .create();
        let _commit = server
            .mock("GET", "/repos/acme/demo/git/commits/basecommitsha")
            .with_status(200)
            .with_body(r#"{"tree":{"sha":"basetreesha"}}"#)
            .create();
        let _branch = server
            .mock("GET", "/repos/acme/demo/git/ref/heads/github-actions-updates-test")
            .with_status(404)
            .with_body(r#"{"message":"Not Found"}"#)
            .create();
        let _create_branch = server
            .mock("POST", "/repos/acme/demo/git/refs")
            .with_status(201)
            .with_body(r#"{"ref":"refs/heads/github-actions-updates-test"}"#)
            .create();
        let _blob = server
            .mock("POST", "/repos/acme/demo/git/blobs")
            .match_body(Matcher::Regex("0\\.12\\.15".into()))
            .with_status(201)
            .with_body(r#"{"sha":"blobsha"}"#)
            .create();
        let _base_files = server
            .mock("GET", "/repos/acme/demo/git/trees/basecommitsha?recursive=1")
            .with_body(r#"{"truncated":false,"tree":[{"path":"Cargo.toml","mode":"100644","type":"blob","sha":"old"}]}"#)
            .create();
        let _tree = server
            .mock("POST", "/repos/acme/demo/git/trees")
            .with_status(201)
            .with_body(r#"{"sha":"treesha"}"#)
            .create();
        let _create_commit = server
            .mock("POST", "/repos/acme/demo/git/commits")
            .with_status(201)
            .with_body(r#"{"sha":"commitsha"}"#)
            .create();
        let _update_ref = server
            .mock("PATCH", "/repos/acme/demo/git/refs/heads/github-actions-updates-test")
            .with_status(200)
            .with_body(r#"{"object":{"sha":"commitsha"}}"#)
            .create();
        let _pull = server
            .mock("POST", "/repos/acme/demo/pulls")
            .with_status(201)
            .with_body(r#"{"number":43,"html_url":"https://example.test/pr/43"}"#)
            .create();

        let github = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let publisher = RemoteUpdatePublisher::new(github);
        let result = publisher
            .publish(
                &[FileUpdate {
                    file: manifest.clone(),
                    updated_content: String::from(
                        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[dependencies]\nreqwest = \"0.12.15\"\n",
                    ),
                }],
                &[UpdateChange {
                    kind: UpdateChangeKind::CargoDependency,
                    file: manifest,
                    line_number: None,
                    subject: String::from("reqwest"),
                    from_version: String::from("0.12.13"),
                    to_version: String::from("0.12.15"),
                }],
                &PullRequestOptions {
                    repo_root,
                    owner: String::from("acme"),
                    repo: String::from("demo"),
                    base_branch: None,
                    branch_name: Some(String::from("github-actions-updates-test")),
                    labels: Vec::new(),
                    title: String::from("Update dependencies"),
                    commit_message: String::from("Update dependencies"),
                    require_checkout_base: false,
                },
            )
            .expect("publish remote update")
            .expect("pull request result");

        assert_eq!(result.number, 43);
        assert_eq!(result.url, "https://example.test/pr/43");
    }

    struct MockedBranch {
        _mocks: Vec<mockito::Mock>,
        writes: Vec<mockito::Mock>,
    }

    impl MockedBranch {
        fn assert_writes(&self) {
            for write in &self.writes {
                write.assert();
            }
        }
    }

    const EXISTING_BRANCH_RESPONSES: [(&str, &str, &str); 5] = [
        ("GET", "/repos/acme/demo", r#"{"default_branch":"main"}"#),
        ("GET", "/repos/acme/demo/git/ref/heads/main", r#"{"object":{"sha":"basehead"}}"#),
        ("GET", "/repos/acme/demo/git/ref/heads/updates", r#"{"object":{"sha":"branchhead"}}"#),
        ("GET", "/repos/acme/demo/git/commits/basehead", r#"{"tree":{"sha":"basetree"}}"#),
        (
            "GET",
            "/repos/acme/demo/git/trees/basehead?recursive=1",
            r#"{"truncated":false,"tree":[{"path":"tools.env","mode":"100755","type":"blob","sha":"oldblob"},{"path":"other.env","mode":"100644","type":"blob","sha":"otherblob"}]}"#,
        ),
    ];

    /// A repository whose update branch already exists. Nothing may be written.
    fn mock_existing_branch(server: &mut Server, open_pull_requests: &str) -> MockedBranch {
        let mut mocks = Vec::from(
            EXISTING_BRANCH_RESPONSES
                .map(|(method, path, body)| server.mock(method, path).with_body(body).create()),
        );
        mocks.push(
            server
                .mock("GET", "/repos/acme/demo/pulls")
                .match_query(Matcher::Any)
                .with_body(open_pull_requests)
                .create(),
        );
        let writes = ["POST", "PATCH", "PUT", "DELETE"]
            .map(|method| server.mock(method, Matcher::Any).expect(0).create())
            .into();
        MockedBranch { _mocks: mocks, writes }
    }

    fn try_publish_to_branch(
        server: &Server,
        branch: &str,
    ) -> anyhow::Result<Option<super::PullRequestResult>> {
        let github = GitHubClient::new(server.url(), Some(String::from("ghs_testtoken")))
            .expect("github client");
        RemoteUpdatePublisher::new(github).publish(
            &[FileUpdate {
                file: "/work/tools.env".into(),
                updated_content: String::from("DEMO_VERSION=1.1.0\n"),
            }],
            &[],
            &PullRequestOptions {
                repo_root: "/work".into(),
                owner: String::from("acme"),
                repo: String::from("demo"),
                base_branch: None,
                branch_name: Some(String::from(branch)),
                labels: Vec::new(),
                title: String::from("Update"),
                commit_message: String::from("Update"),
                require_checkout_base: false,
            },
        )
    }

    #[test]
    fn publish_never_touches_an_existing_branch() {
        let open = r#"[{"number":7,"html_url":"https://example.test/7"}]"#;
        for (pull_requests, expected) in
            [("[]", "without an open pull request"), (open, "https://example.test/7 is still open")]
        {
            let mut server = Server::new();
            let existing = mock_existing_branch(&mut server, pull_requests);
            let error = try_publish_to_branch(&server, "updates").expect_err("refusal");

            assert!(error.to_string().contains(expected), "{error:#}");
            existing.assert_writes();
        }
    }

    #[test]
    fn publish_refuses_the_base_branch_as_the_update_branch() {
        let mut server = Server::new();
        let existing = mock_existing_branch(&mut server, "[]");
        let error = try_publish_to_branch(&server, "main").expect_err("refusal");

        assert!(error.to_string().contains("must differ from the base branch"), "{error:#}");
        existing.assert_writes();
    }

    #[cfg(unix)]
    #[test]
    fn a_backslash_in_a_file_name_is_not_a_separator() {
        let path = |file: &str| relative_repository_path("/work".as_ref(), file.as_ref());
        assert_eq!(path("/work/tools/pins.env").expect("path"), "tools/pins.env");
        assert_eq!(path("/work/tools\\pins.env").expect("path"), "tools\\pins.env");
        path("/work").expect_err("the root is not a file");
    }

    #[test]
    fn publish_stops_when_the_base_moved_away_from_the_checkout() {
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("tools.env");
        fs::write(&file, "DEMO_VERSION=1.0.0\n").expect("checkout");
        for (on_base, moved) in [("DEMO_VERSION=1.0.0\n", false), ("DEMO_VERSION=1.0.5\n", true)] {
            let mut server = Server::new();
            let existing = mock_existing_branch(&mut server, "[]");
            let _blob = server
                .mock("GET", "/repos/acme/demo/git/blobs/oldblob")
                .with_body(on_base)
                .create();
            let github = GitHubClient::new(server.url(), Some(String::from("ghs_testtoken")))
                .expect("github client");
            let error = RemoteUpdatePublisher::new(github)
                .publish(
                    &[FileUpdate {
                        file: file.clone(),
                        updated_content: String::from("DEMO_VERSION=1.1.0\n"),
                    }],
                    &[],
                    &PullRequestOptions {
                        repo_root: dir.path().into(),
                        owner: String::from("acme"),
                        repo: String::from("demo"),
                        base_branch: None,
                        branch_name: Some(String::from("updates")),
                        labels: Vec::new(),
                        title: String::from("Update"),
                        commit_message: String::from("Update"),
                        require_checkout_base: true,
                    },
                )
                .expect_err("neither case may publish");

            // An unchanged base gets past this check to the existing branch.
            assert_eq!(
                error.to_string().contains("changed on the base branch"),
                moved,
                "{error:#}"
            );
            existing.assert_writes();
        }
    }

    #[test]
    fn update_digest_covers_every_path_and_content_in_any_order() {
        let update = |file: &str, content: &str| FileUpdate {
            file: format!("/work/{file}").into(),
            updated_content: content.into(),
        };
        let digest = |updates: &[FileUpdate]| {
            super::update_digest("/work".as_ref(), updates).expect("digest")
        };
        let reference = digest(&[update("a", "1"), update("b", "2")]);

        assert_eq!(reference.len(), 64);
        assert_eq!(digest(&[update("b", "2"), update("a", "1")]), reference);
        for other in [
            vec![update("a", "1")],
            vec![update("a", "1"), update("b", "3")],
            vec![update("a", "1"), update("c", "2")],
        ] {
            assert_ne!(digest(&other), reference);
        }
        assert_eq!(digest(&[]).len(), 64);
        assert_ne!(digest(&[]), reference);
    }

    const TWO_FILE_RESPONSES: [(&str, &str, &str); 8] = [
        ("GET", "/repos/acme/demo", r#"{"default_branch":"main"}"#),
        ("GET", "/repos/acme/demo/git/ref/heads/main", r#"{"object":{"sha":"basehead"}}"#),
        ("GET", "/repos/acme/demo/git/commits/basehead", r#"{"tree":{"sha":"basetree"}}"#),
        (
            "GET",
            "/repos/acme/demo/git/trees/basehead?recursive=1",
            r#"{"truncated":false,"tree":[{"path":"install.sh","mode":"100755","type":"blob","sha":"a"},{"path":"tools.env","mode":"100644","type":"blob","sha":"b"}]}"#,
        ),
        ("POST", "/repos/acme/demo/git/blobs", r#"{"sha":"newblob"}"#),
        ("POST", "/repos/acme/demo/git/commits", r#"{"sha":"newhead"}"#),
        ("POST", "/repos/acme/demo/git/refs", "{}"),
        ("POST", "/repos/acme/demo/pulls", r#"{"number":8,"html_url":"https://example.test/8"}"#),
    ];

    #[test]
    fn publish_keeps_the_mode_of_every_file() {
        let mut server = Server::new();
        let mocks = TWO_FILE_RESPONSES
            .map(|(method, path, body)| server.mock(method, path).with_body(body).create());
        let tree = server
            .mock("POST", "/repos/acme/demo/git/trees")
            .match_body(Matcher::PartialJsonString(
                r#"{"tree":[{"path":"install.sh","mode":"100755"},{"path":"tools.env","mode":"100644"}]}"#.into(),
            ))
            .with_body(r#"{"sha":"newtree"}"#)
            .create();
        let github = GitHubClient::new(server.url(), Some(String::from("ghs_testtoken")))
            .expect("github client");
        let updates = ["install.sh", "tools.env"].map(|file| FileUpdate {
            file: format!("/work/{file}").into(),
            updated_content: String::from("DEMO_VERSION=1.1.0\n"),
        });
        RemoteUpdatePublisher::new(github)
            .publish(
                &updates,
                &[],
                &PullRequestOptions {
                    repo_root: "/work".into(),
                    owner: String::from("acme"),
                    repo: String::from("demo"),
                    base_branch: None,
                    branch_name: None,
                    labels: Vec::new(),
                    title: String::from("Update"),
                    commit_message: String::from("Update"),
                    require_checkout_base: false,
                },
            )
            .expect("publish")
            .expect("pull request");

        tree.assert();
        drop(mocks);
    }
}
