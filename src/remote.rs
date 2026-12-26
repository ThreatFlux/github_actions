use std::{
    collections::BTreeMap,
    fmt::Write as _,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, anyhow, bail};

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
}

/// What publishing did with the update branch and its pull request.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PullRequestAction {
    Created,
    /// The named branch had an open pull request with older updates.
    Refreshed,
    /// The open pull request already carries exactly these updates.
    Unchanged,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PullRequestResult {
    pub action: PullRequestAction,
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

        let base_branch = match options.base_branch.clone() {
            Some(branch) if !branch.trim().is_empty() => branch,
            _ => self.github.default_branch(&options.owner, &options.repo)?,
        };

        let base_commit_sha =
            self.github.branch_head_sha(&options.owner, &options.repo, &base_branch)?;
        let named_branch = options.branch_name.clone().filter(|name| !name.trim().is_empty());
        if named_branch.as_deref() == Some(base_branch.as_str()) {
            bail!("the update branch must differ from the base branch {base_branch}");
        }
        // A caller that names its branch runs repeatedly, so an earlier run may
        // have left the branch and its pull request open.
        let existing_head = match &named_branch {
            Some(branch) => self.github.reference_sha(
                &options.owner,
                &options.repo,
                &format!("heads/{branch}"),
            )?,
            None => None,
        };
        let branch_name = named_branch.unwrap_or_else(default_branch_name);
        let open_pull_request = if existing_head.is_some() {
            self.github.find_open_pull_request(
                &options.owner,
                &options.repo,
                &branch_name,
                &base_branch,
            )?
        } else {
            None
        };

        if existing_head.is_none() {
            self.github.create_branch(
                &options.owner,
                &options.repo,
                &branch_name,
                &base_commit_sha,
            )?;
        }

        let tree_entries = self.create_blobs(file_updates, options)?;

        let action = if let (Some(head), Some(pull_request)) = (&existing_head, &open_pull_request)
        {
            let tracked =
                self.github.regular_files_at_commit(&options.owner, &options.repo, head)?;
            if tree_entries.iter().all(|entry| tracked.get(&entry.path) == Some(&entry.sha)) {
                return Ok(Some(PullRequestResult {
                    action: PullRequestAction::Unchanged,
                    branch_name,
                    number: pull_request.number,
                    url: pull_request.url.clone(),
                }));
            }
            PullRequestAction::Refreshed
        } else {
            PullRequestAction::Created
        };

        if let Some(head) = existing_head.as_ref().filter(|head| **head != base_commit_sha) {
            self.ensure_only_own_commits(options, &base_commit_sha, head, &branch_name)?;
        }

        // Build on the open pull request, and otherwise on the base. Every
        // branch update is a fast-forward.
        let (tree_source, parents) = match &existing_head {
            Some(head) if open_pull_request.is_some() => (head, vec![head.as_str()]),
            Some(head) if *head != base_commit_sha => {
                (&base_commit_sha, vec![head.as_str(), base_commit_sha.as_str()])
            }
            _ => (&base_commit_sha, vec![base_commit_sha.as_str()]),
        };
        let commit_sha = self.create_update_commit(options, tree_source, &tree_entries, parents)?;
        self.github.update_branch(&options.owner, &options.repo, &branch_name, &commit_sha)?;

        let body = generate_pr_body(changes);
        let pull_request = match open_pull_request {
            Some(open) => self.github.update_pull_request(
                &options.owner,
                &options.repo,
                open.number,
                &options.title,
                &body,
            )?,
            None => self.open_pull_request(options, &body, &branch_name, &base_branch)?,
        };
        Ok(Some(PullRequestResult {
            action,
            branch_name,
            number: pull_request.number,
            url: pull_request.url,
        }))
    }

    fn create_update_commit(
        &self,
        options: &PullRequestOptions,
        tree_source: &str,
        entries: &[TreeEntry],
        parents: Vec<&str>,
    ) -> Result<String> {
        let (owner, repo) = (&options.owner, &options.repo);
        let base_tree_sha = self.github.commit_tree_sha(owner, repo, tree_source)?;
        let tree_sha = self.github.create_tree(owner, repo, &base_tree_sha, entries)?;
        self.github.create_commit_with_parents(
            owner,
            repo,
            &options.commit_message,
            &tree_sha,
            parents,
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

    /// Refuse to replace files on a branch that someone else has edited.
    ///
    /// Updates are whole files computed from the checkout, so they would drop
    /// edits made to the same files in the open pull request. Without an open
    /// pull request the branch restarts from the base, which would drop
    /// everything an unrelated branch of the same name holds.
    fn ensure_only_own_commits(
        &self,
        options: &PullRequestOptions,
        base: &str,
        head: &str,
        branch: &str,
    ) -> Result<()> {
        const MAX_PAGES: u32 = 3;
        let range =
            self.github.compare_commits(&options.owner, &options.repo, base, head, MAX_PAGES)?;
        let only_own = range
            .commits
            .iter()
            .all(|commit| commit.is_merge || commit.message == options.commit_message);
        if range.truncated || !only_own {
            bail!(
                "branch {branch} has commits that are not updates; merge or rename it, or choose another branch name"
            );
        }
        Ok(())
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
    let path = relative.to_string_lossy().replace('\\', "/");
    if path.is_empty() {
        bail!("repository-relative path is empty");
    }
    Ok(path)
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

    use super::{PullRequestAction, PullRequestOptions, RemoteUpdatePublisher};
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
                },
            )
            .expect("publish remote update")
            .expect("pull request result");

        assert_eq!(result.action, PullRequestAction::Created);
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
                },
            )
            .expect("publish remote update")
            .expect("pull request result");

        assert_eq!(result.number, 43);
        assert_eq!(result.url, "https://example.test/pr/43");
    }

    struct ExistingBranch {
        _mocks: Vec<mockito::Mock>,
        commit: mockito::Mock,
    }

    const EXISTING_BRANCH_RESPONSES: [(&str, &str, &str); 10] = [
        ("GET", "/repos/acme/demo", r#"{"default_branch":"main"}"#),
        ("GET", "/repos/acme/demo/git/ref/heads/main", r#"{"object":{"sha":"basehead"}}"#),
        ("GET", "/repos/acme/demo/git/ref/heads/updates", r#"{"object":{"sha":"branchhead"}}"#),
        ("GET", "/repos/acme/demo/git/commits/basehead", r#"{"tree":{"sha":"basetree"}}"#),
        ("GET", "/repos/acme/demo/git/commits/branchhead", r#"{"tree":{"sha":"branchtree"}}"#),
        (
            "GET",
            "/repos/acme/demo/git/trees/branchhead?recursive=1",
            r#"{"truncated":false,"tree":[{"path":"tools.env","mode":"100644","type":"blob","sha":"oldblob"}]}"#,
        ),
        ("POST", "/repos/acme/demo/git/trees", r#"{"sha":"newtree"}"#),
        ("PATCH", "/repos/acme/demo/git/refs/heads/updates", r#"{"object":{"sha":"newhead"}}"#),
        (
            "PATCH",
            "/repos/acme/demo/pulls/7",
            r#"{"number":7,"html_url":"https://example.test/7"}"#,
        ),
        ("POST", "/repos/acme/demo/pulls", r#"{"number":8,"html_url":"https://example.test/8"}"#),
    ];

    /// A repository whose update branch already exists at `branchhead`.
    fn mock_existing_branch(
        server: &mut Server,
        open_pull_requests: &str,
        branch_commit: &str,
        parents: &str,
        commits: usize,
    ) -> ExistingBranch {
        let mut mocks = Vec::new();
        for (method, path, body) in EXISTING_BRANCH_RESPONSES {
            mocks.push(server.mock(method, path).with_body(body).create());
        }
        mocks.push(
            server
                .mock("GET", "/repos/acme/demo/pulls")
                .match_query(Matcher::Any)
                .with_body(open_pull_requests)
                .create(),
        );
        mocks.push(
            server
                .mock("GET", "/repos/acme/demo/compare/basehead...branchhead")
                .match_query(Matcher::Any)
                .with_body(format!(
                    r#"{{"total_commits":1,"commits":[{{"sha":"branchhead","commit":{{"message":"{branch_commit}"}},"parents":[{{}}]}}]}}"#
                ))
                .create(),
        );
        // Creating a branch that exists would fail on GitHub.
        mocks.push(server.mock("POST", "/repos/acme/demo/git/refs").expect(0).create());
        let commit = server
            .mock("POST", "/repos/acme/demo/git/commits")
            .match_body(Matcher::PartialJsonString(format!(r#"{{"parents":{parents}}}"#)))
            .with_body(r#"{"sha":"newhead"}"#)
            .expect(commits)
            .create();
        ExistingBranch { _mocks: mocks, commit }
    }

    fn try_publish_to_existing_branch(
        server: &mut Server,
        blob: &str,
    ) -> anyhow::Result<Option<super::PullRequestResult>> {
        try_publish_to_branch(server, blob, "updates")
    }

    fn try_publish_to_branch(
        server: &mut Server,
        blob: &str,
        branch: &str,
    ) -> anyhow::Result<Option<super::PullRequestResult>> {
        let _blob = server
            .mock("POST", "/repos/acme/demo/git/blobs")
            .with_body(format!(r#"{{"sha":"{blob}"}}"#))
            .create();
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
            },
        )
    }

    fn publish_to_existing_branch(server: &mut Server, blob: &str) -> super::PullRequestResult {
        try_publish_to_existing_branch(server, blob).expect("publish").expect("pull request")
    }

    #[test]
    fn publish_refuses_a_branch_with_other_commits() {
        for open_pull_requests in [OPEN_PULL_REQUEST, "[]"] {
            let mut server = Server::new();
            let existing =
                mock_existing_branch(&mut server, open_pull_requests, "fix: by hand", "[]", 0);
            let error =
                try_publish_to_existing_branch(&mut server, "newblob").expect_err("refusal");

            assert!(error.to_string().contains("commits that are not updates"), "{error:#}");
            existing.commit.assert();
        }
    }

    #[test]
    fn publish_refuses_the_base_branch_as_the_update_branch() {
        let mut server = Server::new();
        let existing = mock_existing_branch(&mut server, "[]", "Update", "[]", 0);
        let error = try_publish_to_branch(&mut server, "newblob", "main").expect_err("refusal");

        assert!(error.to_string().contains("must differ from the base branch"), "{error:#}");
        existing.commit.assert();
    }

    const OPEN_PULL_REQUEST: &str = r#"[{"number":7,"html_url":"https://example.test/7"}]"#;

    #[test]
    fn publish_leaves_an_identical_open_pull_request_alone() {
        let mut server = Server::new();
        let existing = mock_existing_branch(&mut server, OPEN_PULL_REQUEST, "Update", "[]", 0);
        let result = publish_to_existing_branch(&mut server, "oldblob");

        assert_eq!((result.action, result.number), (PullRequestAction::Unchanged, 7));
        existing.commit.assert();
    }

    #[test]
    fn publish_adds_newer_updates_to_the_open_pull_request() {
        let mut server = Server::new();
        let existing =
            mock_existing_branch(&mut server, OPEN_PULL_REQUEST, "Update", r#"["branchhead"]"#, 1);
        let result = publish_to_existing_branch(&mut server, "newblob");

        assert_eq!((result.action, result.number), (PullRequestAction::Refreshed, 7));
        existing.commit.assert();
    }

    #[test]
    fn publish_reuses_a_branch_whose_pull_request_was_closed() {
        let mut server = Server::new();
        let existing =
            mock_existing_branch(&mut server, "[]", "Update", r#"["branchhead","basehead"]"#, 1);
        let result = publish_to_existing_branch(&mut server, "newblob");

        assert_eq!((result.action, result.number), (PullRequestAction::Created, 8));
        existing.commit.assert();
    }
}
