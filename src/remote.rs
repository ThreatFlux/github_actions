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

/// An update branch that is already there, and the base it is compared with.
#[derive(Clone, Copy)]
struct ExistingBranch<'a> {
    name: &'a str,
    head: &'a str,
    base: &'a str,
    base_sha: &'a str,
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
        // A caller that names its branch runs repeatedly, so an earlier run may
        // have left its pull request open.
        if let Some(branch) = &named_branch
            && let Some(head) = self.github.reference_sha(
                &options.owner,
                &options.repo,
                &format!("heads/{branch}"),
            )?
        {
            return self
                .refresh(
                    file_updates,
                    changes,
                    options,
                    &ExistingBranch {
                        name: branch,
                        head: &head,
                        base: &base_branch,
                        base_sha: &base_commit_sha,
                    },
                )
                .map(Some);
        }

        let branch_name = named_branch.unwrap_or_else(default_branch_name);
        let commit_sha =
            self.commit_updates(file_updates, options, &base_commit_sha, vec![&base_commit_sha])?;
        // Creating the branch last leaves nothing behind when a step above fails.
        self.github.create_branch(&options.owner, &options.repo, &branch_name, &commit_sha)?;

        let digest = update_digest(&options.repo_root, file_updates)?;
        let body = generate_pr_body(changes, &[(&commit_sha, &digest)]);
        let pull_request = self.open_pull_request(options, &body, &branch_name, &base_branch)?;
        Ok(Some(PullRequestResult {
            action: PullRequestAction::Created,
            branch_name,
            number: pull_request.number,
            url: pull_request.url,
        }))
    }

    /// The open pull request of an earlier run on the named branch.
    ///
    /// Call it when a run finds nothing to update: such a pull request then
    /// proposes updates that no longer apply. It is only reported, because it
    /// may hold work that someone added.
    pub fn outdated_pull_request(&self, options: &PullRequestOptions) -> Result<Option<String>> {
        let Some(branch) = options.branch_name.as_deref().filter(|name| !name.trim().is_empty())
        else {
            return Ok(None);
        };
        let (base, _) = self.base(options)?;
        let open =
            self.github.find_open_pull_request(&options.owner, &options.repo, branch, &base)?;
        Ok(open.filter(|open| open.body.contains(COMMITS_MARKER)).map(|open| open.url))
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

    /// Bring the open pull request of an earlier run to the current updates.
    ///
    /// The branch is only touched while its tip is the exact commit an earlier
    /// run recorded in the pull request. The new commit is built from the base,
    /// so an update that is no longer proposed leaves the pull request.
    fn refresh(
        &self,
        file_updates: &[FileUpdate],
        changes: &[UpdateChange],
        options: &PullRequestOptions,
        existing: &ExistingBranch<'_>,
    ) -> Result<PullRequestResult> {
        let ExistingBranch { name: branch, head, base, base_sha } = *existing;
        let (owner, repo) = (&options.owner, &options.repo);
        let Some(open) = self.github.find_open_pull_request(owner, repo, branch, base)? else {
            bail!(
                "branch {branch} already exists without an open pull request against {base}; delete it or choose another branch name"
            );
        };
        let result = |action| PullRequestResult {
            action,
            branch_name: branch.to_owned(),
            number: open.number,
            url: open.url.clone(),
        };

        let Some(written) = recorded_digest(&open.body, head) else {
            bail!(
                "pull request #{} on branch {branch} was changed since the last update; merge or close it, then delete the branch",
                open.number
            );
        };
        let digest = update_digest(&options.repo_root, file_updates)?;
        if written == digest {
            return Ok(result(PullRequestAction::Unchanged));
        }

        // The base is a parent too, so the pull request shows only the updates.
        let commit_sha =
            self.commit_updates(file_updates, options, base_sha, vec![head, base_sha])?;
        // Record the new commit first, and keep the old one, so a run that
        // stops between these two calls does not lock the next one out.
        let body = generate_pr_body(changes, &[(head, written), (&commit_sha, &digest)]);
        self.github.update_pull_request(owner, repo, open.number, &options.title, &body)?;
        self.github.update_branch(owner, repo, branch, &commit_sha)?;
        Ok(result(PullRequestAction::Refreshed))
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
        parents: Vec<&str>,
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
    let path = relative.to_string_lossy().replace('\\', "/");
    if path.is_empty() {
        bail!("repository-relative path is empty");
    }
    Ok(path)
}

const COMMITS_MARKER: &str = "<!-- github-actions-maintainer-commits:";

/// The digest of the updates in `commit`, if an earlier run recorded it.
fn recorded_digest<'a>(body: &'a str, commit: &str) -> Option<&'a str> {
    body.lines()
        .filter_map(|line| line.trim().strip_prefix(COMMITS_MARKER)?.strip_suffix("-->"))
        .flat_map(str::split_whitespace)
        .filter_map(|record| record.split_once('='))
        .find_map(|(recorded, digest)| (recorded == commit).then_some(digest))
}

/// `commits` pairs each written commit with the digest of its updates.
fn generate_pr_body(changes: &[UpdateChange], commits: &[(&str, &str)]) -> String {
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
    body.push_str("Generated automatically by github-actions-maintainer.\n\n");
    let records =
        commits.iter().map(|(commit, digest)| format!("{commit}={digest}")).collect::<Vec<_>>();
    writeln!(body, "{COMMITS_MARKER} {} -->", records.join(" "))
        .expect("writing to a String cannot fail");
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

    /// A repository whose update branch already exists at `branchhead`.
    /// `refreshes` is how often its ref and pull request may be written.
    fn mock_existing_branch(
        server: &mut Server,
        open_pull_requests: &str,
        refreshes: usize,
    ) -> MockedBranch {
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
        let writes = vec![
            // Only the current updates, on the base: an update that an earlier
            // run made to `other.env` does not survive. The mode is kept.
            server
                .mock("POST", "/repos/acme/demo/git/trees")
                .match_body(Matcher::JsonString(
                    r#"{"base_tree":"basetree","tree":[{"path":"tools.env","mode":"100755","type":"blob","sha":"newblob"}]}"#.into(),
                ))
                .with_body(r#"{"sha":"newtree"}"#)
                .expect(refreshes)
                .create(),
            server
                .mock("POST", "/repos/acme/demo/git/commits")
                .match_body(Matcher::PartialJsonString(r#"{"parents":["branchhead","basehead"]}"#.into()))
                .with_body(r#"{"sha":"newhead"}"#)
                .expect(refreshes)
                .create(),
            server
                .mock("PATCH", "/repos/acme/demo/pulls/7")
                .match_body(Matcher::Regex("maintainer-commits: branchhead=[0-9a-f]+ newhead=[0-9a-f]{64} -->".into()))
                .with_body(r#"{"number":7,"html_url":"https://example.test/7"}"#)
                .expect(refreshes)
                .create(),
            // No other ref may change, and no update may be forced.
            server
                .mock("PATCH", Matcher::Regex("^/repos/acme/demo/git/refs/".into()))
                .match_body(Matcher::JsonString(r#"{"sha":"newhead","force":false}"#.into()))
                .with_body(r#"{"object":{"sha":"newhead"}}"#)
                .expect(refreshes)
                .create(),
            server.mock("POST", "/repos/acme/demo/git/refs").expect(0).create(),
            server.mock("POST", "/repos/acme/demo/pulls").expect(0).create(),
        ];
        MockedBranch { _mocks: mocks, writes }
    }

    fn open_pull_request(body: &str) -> String {
        let body = body.replace('\r', "\\r").replace('\n', "\\n").replace('"', "\\\"");
        format!(r#"[{{"number":7,"html_url":"https://example.test/7","body":"{body}"}}]"#)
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
                require_checkout_base: false,
            },
        )
    }

    #[test]
    fn publish_never_touches_an_existing_branch_without_an_open_pull_request() {
        let mut server = Server::new();
        let existing = mock_existing_branch(&mut server, "[]", 0);
        let error = try_publish_to_existing_branch(&mut server, "newblob").expect_err("refusal");

        assert!(error.to_string().contains("without an open pull request"), "{error:#}");
        existing.assert_writes();
    }

    #[test]
    fn publish_never_touches_a_pull_request_whose_tip_it_did_not_write() {
        // The tip `branchhead` stands for an added or amended commit or a merge
        // resolution: whatever its message, its hash is not the recorded one.
        for body in
            ["", "Opened by hand", "<!-- github-actions-maintainer-commits: older=1 oldest=2 -->"]
        {
            let mut server = Server::new();
            let existing = mock_existing_branch(&mut server, &open_pull_request(body), 0);
            let error =
                try_publish_to_existing_branch(&mut server, "newblob").expect_err("refusal");

            assert!(error.to_string().contains("was changed since the last update"), "{error:#}");
            existing.assert_writes();
        }
    }

    #[test]
    fn publish_refuses_the_base_branch_as_the_update_branch() {
        let mut server = Server::new();
        let existing = mock_existing_branch(&mut server, "[]", 0);
        let error = try_publish_to_branch(&mut server, "newblob", "main").expect_err("refusal");

        assert!(error.to_string().contains("must differ from the base branch"), "{error:#}");
        existing.assert_writes();
    }

    /// The body an earlier run wrote for its commit `branchhead`, as GitHub
    /// returns it.
    fn earlier_proposal(files: &[(&str, &str)]) -> String {
        let updates = files
            .iter()
            .map(|(file, content)| FileUpdate {
                file: format!("/work/{file}").into(),
                updated_content: (*content).to_owned(),
            })
            .collect::<Vec<_>>();
        let digest = super::update_digest("/work".as_ref(), &updates).expect("digest");
        let body = super::generate_pr_body(&[], &[("older", "0"), ("branchhead", &digest)]);
        open_pull_request(&body.replace('\n', "\r\n"))
    }

    #[test]
    fn publish_leaves_an_identical_open_pull_request_alone() {
        let mut server = Server::new();
        let proposal = earlier_proposal(&[("tools.env", "DEMO_VERSION=1.1.0\n")]);
        let existing = mock_existing_branch(&mut server, &proposal, 0);
        let result = try_publish_to_existing_branch(&mut server, "newblob")
            .expect("publish")
            .expect("pull request");

        assert_eq!((result.action, result.number), (PullRequestAction::Unchanged, 7));
        existing.assert_writes();
    }

    #[test]
    fn publish_brings_its_pull_request_to_exactly_the_current_updates() {
        let (same, older) = ("DEMO_VERSION=1.1.0\n", "DEMO_VERSION=1.0.9\n");
        let withdrawn = ("other.env", "OTHER_VERSION=2.0.0\n");
        for earlier in [
            vec![("tools.env", older)],
            // `other.env` is withdrawn while `tools.env` changes or stays.
            vec![("tools.env", older), withdrawn],
            vec![("tools.env", same), withdrawn],
        ] {
            let mut server = Server::new();
            let existing = mock_existing_branch(&mut server, &earlier_proposal(&earlier), 1);
            let result = try_publish_to_existing_branch(&mut server, "newblob")
                .expect("publish")
                .expect("pull request");

            assert_eq!((result.action, result.number), (PullRequestAction::Refreshed, 7));
            existing.assert_writes();
        }
    }

    #[test]
    fn publish_stops_when_the_base_moved_away_from_the_checkout() {
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("tools.env");
        fs::write(&file, "DEMO_VERSION=1.0.0\n").expect("checkout");
        for (on_base, moved) in [("DEMO_VERSION=1.0.0\n", false), ("DEMO_VERSION=1.0.5\n", true)] {
            let mut server = Server::new();
            let existing = mock_existing_branch(&mut server, "[]", 0);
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
