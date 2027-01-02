use std::{collections::BTreeMap, thread, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use reqwest::{
    StatusCode,
    blocking::{Client, RequestBuilder, Response},
    header::{AUTHORIZATION, HeaderMap, HeaderValue, RETRY_AFTER, USER_AGENT},
};
use semver::Version;
use serde::{Deserialize, Serialize};

#[path = "github_source.rs"]
pub(crate) mod source;

#[derive(Debug, Clone)]
pub struct GitHubClient {
    base_url: String,
    token: Option<String>,
    client: Client,
    max_retries: u32,
    retry_delay: Duration,
    max_retry_delay: Duration,
}

#[derive(Debug, Deserialize)]
struct CommitResponse {
    sha: String,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct LatestReference {
    pub version: String,
    pub sha: String,
}

#[derive(Debug, Deserialize)]
struct LatestReleaseResponse {
    tag_name: String,
}

#[derive(Debug, Deserialize)]
struct ListedReleaseResponse {
    tag_name: String,
    draft: bool,
    prerelease: bool,
}

#[derive(Debug, Deserialize)]
struct TagResponse {
    name: String,
    commit: Option<CommitResponse>,
}

#[derive(Debug, Clone)]
pub struct GitHubClientOptions {
    pub base_url: String,
    pub token: Option<String>,
    pub timeout: Duration,
    pub max_retries: u32,
    pub retry_delay: Duration,
    pub max_retry_delay: Duration,
}

impl Default for GitHubClientOptions {
    fn default() -> Self {
        Self {
            base_url: String::from("https://api.github.com"),
            token: None,
            timeout: Duration::from_secs(30),
            max_retries: 3,
            retry_delay: Duration::from_secs(1),
            max_retry_delay: Duration::from_mins(1),
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct TreeEntry {
    pub path: String,
    pub sha: String,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PullRequestInfo {
    pub number: u64,
    pub url: String,
    /// The base commit GitHub recorded for the pull request, when the response
    /// carries one.
    pub base_sha: Option<String>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct TagInfo {
    pub name: String,
    pub sha: Option<String>,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct CommitInfo {
    pub sha: String,
    pub message: String,
    pub is_merge: bool,
}

#[derive(Debug)]
pub(crate) struct CommitFacts {
    pub(crate) tree: String,
    /// A root commit has none.
    pub(crate) first_parent: Option<String>,
    pub(crate) message: String,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct CommitRange {
    pub commits: Vec<CommitInfo>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ReleaseInfo {
    pub url: String,
}

#[derive(Debug, Deserialize)]
struct RepositoryResponse {
    default_branch: String,
}

#[derive(Debug, Deserialize)]
struct ReferenceResponse {
    object: ReferenceObject,
}

#[derive(Debug, Deserialize)]
struct ReferenceObject {
    sha: String,
}

#[derive(Debug, Deserialize)]
struct CommitTreeResponse {
    #[serde(default)]
    message: String,
    tree: CommitTreeObject,
    #[serde(default)]
    parents: Vec<CommitTreeObject>,
}

#[derive(Debug, Deserialize)]
struct CommitTreeObject {
    sha: String,
}

#[derive(Debug, Deserialize)]
struct BlobResponse {
    sha: String,
}

#[derive(Debug, Deserialize)]
struct TreeResponse {
    sha: String,
}

#[derive(Debug, Deserialize)]
struct CreatedCommitResponse {
    sha: String,
}

#[derive(Debug, Deserialize)]
struct PullRequestResponse {
    number: u64,
    html_url: String,
    #[serde(default)]
    base: Option<PullRequestBaseResponse>,
}

/// How many closed release pull requests the recovery lookup compares.
const CLOSED_PULL_REQUEST_PAGE: u32 = 20;
/// The most pages of closed release pull requests read before giving up
/// rather than guessing which closure came last.
const MAX_CLOSED_PULL_REQUEST_PAGES: u32 = 10;

#[derive(Debug, Deserialize)]
struct ClosedPullRequestResponse {
    number: u64,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    merged_at: Option<String>,
    #[serde(default)]
    closed_at: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct IssueClosedByResponse {
    #[serde(default)]
    user: Option<IssueActorResponse>,
    #[serde(default)]
    closed_by: Option<IssueActorResponse>,
    #[serde(default)]
    closed_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct IssueActorResponse {
    login: String,
}

#[derive(Debug, Deserialize)]
struct ClosedAtResponse {
    #[serde(default)]
    closed_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct IssueEventResponse {
    event: String,
}

/// Who opened a pull request and who closed it last.
#[derive(Debug, Clone, Default, Eq, PartialEq)]
pub struct PullRequestActors {
    pub author: Option<String>,
    pub closer: Option<String>,
    pub closed_at: Option<String>,
}

/// The most recently closed pull request for a head and base.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ClosedPullRequestInfo {
    pub number: u64,
    pub body: String,
    pub merged: bool,
}

impl From<ClosedPullRequestResponse> for ClosedPullRequestInfo {
    fn from(pull_request: ClosedPullRequestResponse) -> Self {
        Self {
            number: pull_request.number,
            body: pull_request.body.unwrap_or_default(),
            merged: pull_request.merged_at.is_some(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct PullRequestBaseResponse {
    sha: String,
}

impl From<PullRequestResponse> for PullRequestInfo {
    fn from(pull_request: PullRequestResponse) -> Self {
        Self {
            number: pull_request.number,
            url: pull_request.html_url,
            base_sha: pull_request.base.map(|base| base.sha),
        }
    }
}

#[derive(Debug, Deserialize)]
struct MergedPullRequestResponse {
    merged: bool,
    merge_commit_sha: Option<String>,
    title: String,
}

#[derive(Debug, Deserialize)]
struct UserResponse {
    login: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CompareStatusResponse {
    status: String,
}

#[derive(Debug, Deserialize)]
struct CompareResponse {
    total_commits: u64,
    commits: Vec<HistoryCommit>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct HistoryCommit {
    sha: String,
    commit: RepoCommitDetail,
    parents: Vec<CommitParent>,
}

impl HistoryCommit {
    #[cfg(test)]
    pub(crate) fn fixture(message: &str, parent_count: usize) -> Self {
        Self {
            sha: "0123456789abcdef".to_owned(),
            commit: RepoCommitDetail { message: message.to_owned() },
            parents: (0..parent_count).map(|_| CommitParent { sha: String::new() }).collect(),
        }
    }

    pub(crate) fn sha(&self) -> &str {
        &self.sha
    }

    pub(crate) fn message(&self) -> &str {
        &self.commit.message
    }

    pub(crate) const fn parent_count(&self) -> usize {
        self.parents.len()
    }
}

pub(crate) struct CommitHistory {
    pub(crate) commits: Vec<HistoryCommit>,
    pub(crate) truncated: bool,
}

impl CommitHistory {
    /// The commits a branch pointed at after `base` up to `head`, newest first:
    /// from `head` along the first parents. Commits that a merge brought in
    /// from another branch are not on it. `None` when it does not reach `base`.
    pub(crate) fn first_parent_path(&self, base: &str, head: &str) -> Option<Vec<&str>> {
        let commits: BTreeMap<&str, &HistoryCommit> =
            self.commits.iter().map(|commit| (commit.sha(), commit)).collect();
        let mut path = Vec::new();
        let mut current = head;
        while current != base {
            let (sha, commit) = commits.get_key_value(current)?;
            if path.len() == commits.len() {
                return None;
            }
            path.push(*sha);
            current = &commit.parents.first()?.sha;
        }
        Some(path)
    }
}

impl From<CommitHistory> for CommitRange {
    fn from(history: CommitHistory) -> Self {
        Self {
            commits: history.commits.into_iter().map(commit_info_from_response).collect(),
            truncated: history.truncated,
        }
    }
}

#[derive(Debug, Deserialize)]
struct RepoCommitDetail {
    message: String,
}

#[derive(Debug, Deserialize)]
struct CommitParent {
    #[serde(default)]
    sha: String,
}

#[derive(Debug, Deserialize)]
struct CreatedReleaseResponse {
    html_url: String,
    draft: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct PublishedReleaseResponse {
    html_url: String,
    body: Option<String>,
}

#[derive(Debug, Serialize)]
struct CreateReferenceRequest<'a> {
    #[serde(rename = "ref")]
    reference: &'a str,
    sha: &'a str,
}

#[derive(Debug, Serialize)]
struct CreateBlobRequest<'a> {
    content: &'a str,
    encoding: &'a str,
}

#[derive(Debug, Serialize)]
struct CreateTreeRequest<'a> {
    base_tree: &'a str,
    tree: Vec<CreateTreeEntry<'a>>,
}

#[derive(Debug, Serialize)]
struct CreateTreeEntry<'a> {
    path: &'a str,
    mode: &'a str,
    #[serde(rename = "type")]
    object_type: &'a str,
    sha: &'a str,
}

#[derive(Debug, Serialize)]
struct CreateCommitRequest<'a> {
    message: &'a str,
    tree: &'a str,
    parents: Vec<&'a str>,
}

#[derive(Debug, Serialize)]
struct UpdateReferenceRequest<'a> {
    sha: &'a str,
    force: bool,
}

#[derive(Debug, Serialize)]
struct CreatePullRequestRequest<'a> {
    title: &'a str,
    body: &'a str,
    head: &'a str,
    base: &'a str,
}

#[derive(Debug, Serialize)]
struct UpdatePullRequestRequest<'a> {
    title: &'a str,
    body: &'a str,
}

#[derive(Debug, Serialize)]
struct PullRequestStateWithBodyRequest<'a> {
    state: &'a str,
    body: &'a str,
}

/// Changes only a pull request's body and leaves its state as it is.
#[derive(Debug, Serialize)]
struct PullRequestBodyRequest<'a> {
    body: &'a str,
}

#[derive(Debug, Serialize)]
struct AddLabelsRequest<'a> {
    labels: &'a [String],
}

#[derive(Debug, Serialize)]
struct CreateReleaseRequest<'a> {
    tag_name: &'a str,
    target_commitish: &'a str,
    name: &'a str,
    body: &'a str,
    draft: bool,
    /// GitHub marks a new release as the latest one when this is not sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    make_latest: Option<&'a str>,
}

#[derive(Debug, Serialize)]
struct CreateTagObjectRequest<'a> {
    tag: &'a str,
    message: &'a str,
    object: &'a str,
    #[serde(rename = "type")]
    object_type: &'a str,
}

#[derive(Debug, Deserialize)]
struct CreatedTagObjectResponse {
    sha: String,
}

impl GitHubClient {
    pub fn new(base_url: impl Into<String>, token: Option<String>) -> Result<Self> {
        Self::with_options(GitHubClientOptions {
            base_url: base_url.into(),
            token,
            ..GitHubClientOptions::default()
        })
    }

    pub fn with_options(options: GitHubClientOptions) -> Result<Self> {
        let GitHubClientOptions {
            base_url,
            token,
            timeout,
            max_retries,
            retry_delay,
            max_retry_delay,
        } = options;
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static("github-actions-maintainer"));

        let client = Client::builder()
            .default_headers(headers)
            .timeout(timeout)
            .build()
            .context("failed to build GitHub HTTP client")?;

        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            token: token.as_deref().and_then(normalize_token),
            client,
            max_retries,
            retry_delay,
            max_retry_delay,
        })
    }

    pub fn latest_reference(&self, owner: &str, repository: &str) -> Result<LatestReference> {
        if let Some(version) = self.latest_release_tag(owner, repository)? {
            if !is_version_tag(&version)
                && let Some(reference) = self.latest_version_tag(owner, repository)?
            {
                return Ok(reference);
            }

            let sha = self.resolve_reference(owner, repository, &version)?;
            return Ok(LatestReference { version, sha });
        }

        let tags = self
            .get_with_retry(&format!("/repos/{owner}/{repository}/tags?per_page=1"), || {
                format!("fetch tags for {owner}/{repository}")
            })?;
        let mut tags = tags
            .json::<Vec<TagResponse>>()
            .with_context(|| format!("failed to decode tags response for {owner}/{repository}"))?;

        let tag = tags.pop().ok_or_else(|| {
            anyhow::anyhow!("GitHub did not return any tags for {owner}/{repository}")
        })?;
        let sha = if let Some(commit) = tag.commit {
            commit.sha
        } else {
            self.resolve_reference(owner, repository, &tag.name)?
        };

        Ok(LatestReference { version: tag.name, sha })
    }

    pub fn resolve_reference(
        &self,
        owner: &str,
        repository: &str,
        reference: &str,
    ) -> Result<String> {
        let encoded_reference = urlencoding::encode(reference);
        let response = self.get_with_retry(
            &format!("/repos/{owner}/{repository}/commits/{encoded_reference}"),
            || format!("resolve {owner}/{repository}@{reference}"),
        )?;
        let commit = response.json::<CommitResponse>().with_context(|| {
            format!("failed to decode commit response for {owner}/{repository}@{reference}")
        })?;

        Ok(commit.sha)
    }

    /// Newest tag that looks like a version, used when the latest release tag
    /// is not a version at all.
    ///
    /// Some actions publish releases under names that carry no version ordering
    /// relative to the refs consumers actually use. `github/codeql-action`, for
    /// example, tags every release `codeql-bundle-v<bundle version>` while
    /// workflows track `v<major>.<minor>.<patch>`, so trusting the release tag
    /// would repin `v4.37.4` to a `codeql-bundle-v2.26.2` commit and silently
    /// drop the `v4` series.
    fn latest_version_tag(&self, owner: &str, repository: &str) -> Result<Option<LatestReference>> {
        const MAX_TAG_PAGES: u32 = 1;
        let tags = self.list_tags(owner, repository, MAX_TAG_PAGES)?;
        let Some(best) = tags
            .into_iter()
            .filter_map(|tag| parse_version_tag(&tag.name).map(|version| (version, tag)))
            .max_by(|(left, _), (right, _)| left.cmp(right))
            .map(|(_, tag)| tag)
        else {
            return Ok(None);
        };

        let sha = match best.sha {
            Some(sha) => sha,
            None => self.resolve_reference(owner, repository, &best.name)?,
        };

        Ok(Some(LatestReference { version: best.name, sha }))
    }

    fn latest_release_tag(&self, owner: &str, repository: &str) -> Result<Option<String>> {
        let response = self.get_with_retry_allowing_not_found(
            &format!("/repos/{owner}/{repository}/releases/latest"),
            || format!("fetch latest release for {owner}/{repository}"),
        )?;
        let Some(response) = response else {
            return Ok(None);
        };
        let release = response.json::<LatestReleaseResponse>().with_context(|| {
            format!("failed to decode release response for {owner}/{repository}")
        })?;

        Ok(Some(release.tag_name))
    }

    /// Whether `/user` can report this token's scopes.
    ///
    /// Only classic personal access tokens carry the `x-oauth-scopes` header.
    /// Installation tokens (`ghs_…`, which is what `GITHUB_TOKEN` and
    /// `create-github-app-token` hand to a workflow) and fine-grained tokens
    /// (`github_pat_…`) never do, so probing `/user` for them is a wasted
    /// request. Prefix sniffing is a convention rather than a contract, so it
    /// is only an optimisation: `validate_token_scopes` also tolerates the
    /// rejection an unrecognised non-classic token gets from `/user`.
    fn token_can_report_scopes(token: &str) -> bool {
        !token.starts_with("ghs_") && !token.starts_with("github_pat_")
    }

    pub fn validate_token_scopes(&self) -> Result<()> {
        let token = self
            .token
            .as_deref()
            .ok_or_else(|| anyhow!("a GitHub token is required for remote PR creation"))?;

        if !Self::token_can_report_scopes(token) {
            return Ok(());
        }

        let describe = || String::from("validate GitHub token scopes");
        let response = self.send_raw_with_retry(
            || self.get("/user").header(AUTHORIZATION, format!("Bearer {token}")),
            &describe,
        )?;

        // `/user` rejects installation tokens with 401 Bad credentials, and
        // some app tokens with 403, even when the token can happily push
        // branches and open pull requests. Such a token simply has no
        // inspectable scopes: treat validation as satisfied and let the write
        // operations raise their own actionable errors if it truly lacks
        // permission. Every other failure still stops the run.
        if matches!(response.status(), StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            return Ok(());
        }
        if !response.status().is_success() {
            return self.error_from_response(response, &describe()).map(|_| ());
        }

        let headers = response.headers().clone();
        let user =
            response.json::<UserResponse>().context("failed to decode GitHub user response")?;

        if user.login.is_none() {
            bail!("failed to validate GitHub token: authenticated user is missing");
        }

        let Some(scopes) = headers.get("x-oauth-scopes").and_then(|value| value.to_str().ok())
        else {
            return Ok(());
        };

        let has_repo_scope = scopes.contains("repo") || scopes.contains("public_repo");
        if !has_repo_scope {
            bail!("GitHub token is missing the repo or public_repo scope");
        }
        if !scopes.contains("workflow") {
            bail!("GitHub token is missing the workflow scope");
        }

        Ok(())
    }

    pub fn default_branch(&self, owner: &str, repository: &str) -> Result<String> {
        let response = self.get_with_retry(&format!("/repos/{owner}/{repository}"), || {
            format!("fetch repository metadata for {owner}/{repository}")
        })?;
        let repository = response.json::<RepositoryResponse>().with_context(|| {
            format!("failed to decode repository response for {owner}/{repository}")
        })?;
        Ok(repository.default_branch)
    }

    pub(crate) fn merged_pull_request_matches(
        &self,
        owner: &str,
        repository: &str,
        number: u64,
        merge_sha: &str,
        title: &str,
    ) -> Result<bool> {
        let response = self.get_with_retry_allowing_not_found(
            &format!("/repos/{owner}/{repository}/pulls/{number}"),
            || format!("fetch merged pull request {number} for {owner}/{repository}"),
        )?;
        let Some(response) = response else {
            return Ok(false);
        };
        let pull = response.json::<MergedPullRequestResponse>().with_context(|| {
            format!("failed to decode pull request {number} for {owner}/{repository}")
        })?;
        Ok(pull.merged
            && pull.merge_commit_sha.as_deref() == Some(merge_sha)
            && pull.title == title)
    }

    pub fn branch_head_sha(&self, owner: &str, repository: &str, branch: &str) -> Result<String> {
        let response = self.get_with_retry(
            &format!("/repos/{owner}/{repository}/git/ref/heads/{}", encode_ref_path(branch)),
            || format!("fetch branch ref for {owner}/{repository}:{branch}"),
        )?;
        let reference = response.json::<ReferenceResponse>().with_context(|| {
            format!("failed to decode branch ref for {owner}/{repository}:{branch}")
        })?;
        Ok(reference.object.sha)
    }

    pub fn commit_tree_sha(
        &self,
        owner: &str,
        repository: &str,
        commit_sha: &str,
    ) -> Result<String> {
        Ok(self.commit_facts(owner, repository, commit_sha)?.tree)
    }

    /// The tree, first parent and message of a commit.
    pub(crate) fn commit_facts(
        &self,
        owner: &str,
        repository: &str,
        commit_sha: &str,
    ) -> Result<CommitFacts> {
        let response = self.get_with_retry(
            &format!("/repos/{owner}/{repository}/git/commits/{commit_sha}"),
            || format!("fetch commit tree for {owner}/{repository}@{commit_sha}"),
        )?;
        let commit = response.json::<CommitTreeResponse>().with_context(|| {
            format!("failed to decode commit tree for {owner}/{repository}@{commit_sha}")
        })?;
        Ok(CommitFacts {
            tree: commit.tree.sha,
            first_parent: commit.parents.into_iter().next().map(|parent| parent.sha),
            message: commit.message,
        })
    }

    pub fn create_branch(
        &self,
        owner: &str,
        repository: &str,
        branch: &str,
        base_sha: &str,
    ) -> Result<()> {
        self.create_ref(owner, repository, &format!("heads/{branch}"), base_sha)
    }

    pub fn create_ref(
        &self,
        owner: &str,
        repository: &str,
        ref_path: &str,
        sha: &str,
    ) -> Result<()> {
        let reference = format!("refs/{ref_path}");
        let payload = CreateReferenceRequest { reference: &reference, sha };
        self.post_json(&format!("/repos/{owner}/{repository}/git/refs"), &payload, || {
            format!("create ref {ref_path} for {owner}/{repository}")
        })?;
        Ok(())
    }

    /// Create an annotated tag object pointing at `commit_sha` and return the
    /// tag object's SHA. The tagger identity derives from the token. A ref
    /// must still be created separately to make the tag reachable.
    pub fn create_annotated_tag(
        &self,
        owner: &str,
        repository: &str,
        tag: &str,
        message: &str,
        commit_sha: &str,
    ) -> Result<String> {
        let payload =
            CreateTagObjectRequest { tag, message, object: commit_sha, object_type: "commit" };
        let response =
            self.post_json(&format!("/repos/{owner}/{repository}/git/tags"), &payload, || {
                format!("create annotated tag {tag} for {owner}/{repository}")
            })?;
        let created = response.json::<CreatedTagObjectResponse>().with_context(|| {
            format!("failed to decode tag object response for {owner}/{repository}")
        })?;
        Ok(created.sha)
    }

    pub fn reference_sha(
        &self,
        owner: &str,
        repository: &str,
        ref_path: &str,
    ) -> Result<Option<String>> {
        let response = self.get_with_retry_allowing_not_found(
            &format!("/repos/{owner}/{repository}/git/ref/{}", encode_ref_path(ref_path)),
            || format!("fetch ref {ref_path} for {owner}/{repository}"),
        )?;
        let Some(response) = response else {
            return Ok(None);
        };
        let reference = response
            .json::<ReferenceResponse>()
            .with_context(|| format!("failed to decode ref {ref_path} for {owner}/{repository}"))?;
        Ok(Some(reference.object.sha))
    }

    pub fn create_blob(&self, owner: &str, repository: &str, content: &str) -> Result<String> {
        let payload = CreateBlobRequest { content, encoding: "utf-8" };
        let response =
            self.post_json(&format!("/repos/{owner}/{repository}/git/blobs"), &payload, || {
                format!("create blob for {owner}/{repository}")
            })?;
        let blob = response
            .json::<BlobResponse>()
            .with_context(|| format!("failed to decode blob response for {owner}/{repository}"))?;
        Ok(blob.sha)
    }

    pub fn create_tree(
        &self,
        owner: &str,
        repository: &str,
        base_tree_sha: &str,
        entries: &[TreeEntry],
    ) -> Result<String> {
        let payload = CreateTreeRequest {
            base_tree: base_tree_sha,
            tree: entries
                .iter()
                .map(|entry| CreateTreeEntry {
                    path: &entry.path,
                    mode: "100644",
                    object_type: "blob",
                    sha: &entry.sha,
                })
                .collect(),
        };
        let response =
            self.post_json(&format!("/repos/{owner}/{repository}/git/trees"), &payload, || {
                format!("create tree for {owner}/{repository}")
            })?;
        let tree = response
            .json::<TreeResponse>()
            .with_context(|| format!("failed to decode tree response for {owner}/{repository}"))?;
        Ok(tree.sha)
    }

    pub fn create_commit(
        &self,
        owner: &str,
        repository: &str,
        message: &str,
        tree_sha: &str,
        parent_sha: &str,
    ) -> Result<String> {
        self.create_commit_with_parents(owner, repository, message, tree_sha, vec![parent_sha])
    }

    pub(crate) fn create_commit_with_parents(
        &self,
        owner: &str,
        repository: &str,
        message: &str,
        tree_sha: &str,
        parents: Vec<&str>,
    ) -> Result<String> {
        let payload = CreateCommitRequest { message, tree: tree_sha, parents };
        let response =
            self.post_json(&format!("/repos/{owner}/{repository}/git/commits"), &payload, || {
                format!("create commit for {owner}/{repository}")
            })?;
        let commit = response.json::<CreatedCommitResponse>().with_context(|| {
            format!("failed to decode commit response for {owner}/{repository}")
        })?;
        Ok(commit.sha)
    }

    pub fn update_branch(
        &self,
        owner: &str,
        repository: &str,
        branch: &str,
        commit_sha: &str,
    ) -> Result<()> {
        self.update_ref(owner, repository, &format!("heads/{branch}"), commit_sha, false)
    }

    pub fn update_ref(
        &self,
        owner: &str,
        repository: &str,
        ref_path: &str,
        sha: &str,
        force: bool,
    ) -> Result<()> {
        let payload = UpdateReferenceRequest { sha, force };
        self.patch_json(
            &format!("/repos/{owner}/{repository}/git/refs/{}", encode_ref_path(ref_path)),
            &payload,
            || format!("update ref {ref_path} for {owner}/{repository}"),
        )?;
        Ok(())
    }

    /// Fast-forward `ref_path` to `sha`; returns `Ok(false)` when GitHub rejects
    /// the update because it is not a fast forward (HTTP 422).
    pub fn update_ref_fast_forward(
        &self,
        owner: &str,
        repository: &str,
        ref_path: &str,
        sha: &str,
    ) -> Result<bool> {
        let payload = UpdateReferenceRequest { sha, force: false };
        let response = self.send_with_retry_allowing_non_fast_forward(
            || {
                self.client
                    .patch(format!(
                        "{}/repos/{owner}/{repository}/git/refs/{}",
                        self.base_url,
                        encode_ref_path(ref_path)
                    ))
                    .with_auth(self)
                    .json(&payload)
            },
            || format!("fast-forward ref {ref_path} for {owner}/{repository}"),
        )?;
        Ok(response.is_some())
    }

    pub fn list_tags(&self, owner: &str, repository: &str, max_pages: u32) -> Result<Vec<TagInfo>> {
        self.list_tag_pages(owner, repository, max_pages).map(|(tags, _)| tags)
    }

    /// Up to `max_pages` pages of tags, and whether they are all there are.
    fn list_tag_pages(
        &self,
        owner: &str,
        repository: &str,
        max_pages: u32,
    ) -> Result<(Vec<TagInfo>, bool)> {
        let mut tags = Vec::new();
        for page in 1..=max_pages {
            let response = self.get_with_retry(
                &format!("/repos/{owner}/{repository}/tags?per_page=100&page={page}"),
                || format!("list tags for {owner}/{repository}"),
            )?;
            let page_tags = response.json::<Vec<TagResponse>>().with_context(|| {
                format!("failed to decode tags response for {owner}/{repository}")
            })?;
            let page_len = page_tags.len();
            tags.extend(
                page_tags.into_iter().map(|tag| TagInfo {
                    name: tag.name,
                    sha: tag.commit.map(|commit| commit.sha),
                }),
            );
            if page_len < 100 {
                return Ok((tags, true));
            }
        }
        Ok((tags, false))
    }

    /// Tags of published releases, newest first, without drafts and prereleases.
    ///
    /// The whole list is read, because publication order is not version order: a
    /// patch for an old line can come after a newer minor version. Running into
    /// `max_pages` is an error, because a cut-off list could hide a release.
    pub fn published_release_tags(
        &self,
        owner: &str,
        repository: &str,
        max_pages: u32,
    ) -> Result<Vec<String>> {
        let mut tags = Vec::new();
        for page in 1..=max_pages {
            let releases = self
                .get_with_retry(
                    &format!("/repos/{owner}/{repository}/releases?per_page=100&page={page}"),
                    || format!("list releases for {owner}/{repository}"),
                )?
                .json::<Vec<ListedReleaseResponse>>()
                .with_context(|| {
                    format!("failed to decode releases response for {owner}/{repository}")
                })?;
            let complete = releases.len() < 100;
            tags.extend(
                releases
                    .into_iter()
                    .filter(|release| !release.draft && !release.prerelease)
                    .map(|release| release.tag_name),
            );
            if complete {
                return Ok(tags);
            }
        }
        bail!("{owner}/{repository} has more releases than the {max_pages} pages read")
    }

    /// Latest tag whose name is `prefix` followed by a semver version.
    ///
    /// The whole list is read, because GitHub does not sort tags by version and
    /// a missed release tag would hide the range a new version has to cover.
    /// 10,000 tags or more is an error for the same reason.
    pub fn latest_semver_tag(
        &self,
        owner: &str,
        repository: &str,
        prefix: &str,
    ) -> Result<Option<TagInfo>> {
        const MAX_TAG_PAGES: u32 = 100;
        let (tags, complete) = self.list_tag_pages(owner, repository, MAX_TAG_PAGES)?;
        anyhow::ensure!(
            complete,
            "{owner}/{repository} has more tags than the {MAX_TAG_PAGES} pages read, so its latest \
             release tag is unknown"
        );
        Ok(tags
            .into_iter()
            .filter_map(|tag| {
                let version = tag.name.strip_prefix(prefix)?;
                let parsed = semver::Version::parse(version).ok()?;
                Some((parsed, tag))
            })
            .max_by(|(left, _), (right, _)| left.cmp(right))
            .map(|(_, tag)| tag))
    }

    pub fn compare_commits(
        &self,
        owner: &str,
        repository: &str,
        base: &str,
        head: &str,
        max_pages: u32,
    ) -> Result<CommitRange> {
        self.compare_commit_history(owner, repository, base, head, max_pages).map(Into::into)
    }

    pub(crate) fn compare_commit_history(
        &self,
        owner: &str,
        repository: &str,
        base: &str,
        head: &str,
        max_pages: u32,
    ) -> Result<CommitHistory> {
        let encoded_base = urlencoding::encode(base);
        let encoded_head = urlencoding::encode(head);
        let mut commits = Vec::new();
        let mut total_commits = 0usize;
        for page in 1..=max_pages {
            let response = self.get_with_retry(
                &format!(
                    "/repos/{owner}/{repository}/compare/{encoded_base}...{encoded_head}?per_page=100&page={page}"
                ),
                || format!("compare {base}...{head} for {owner}/{repository}"),
            )?;
            let compare = response.json::<CompareResponse>().with_context(|| {
                format!("failed to decode compare response for {owner}/{repository}")
            })?;
            total_commits = usize::try_from(compare.total_commits).unwrap_or(usize::MAX);
            // The compare endpoint caps the commit list; once pages come back
            // empty, further requests cannot make progress.
            if compare.commits.is_empty() {
                break;
            }
            commits.extend(compare.commits);
            if commits.len() >= total_commits {
                break;
            }
        }
        let truncated = commits.len() < total_commits;
        Ok(CommitHistory { commits, truncated })
    }

    /// Whether `ancestor` is `descendant` or one of its ancestors.
    pub fn is_ancestor(
        &self,
        owner: &str,
        repository: &str,
        ancestor: &str,
        descendant: &str,
    ) -> Result<bool> {
        let encoded_ancestor = urlencoding::encode(ancestor);
        let encoded_descendant = urlencoding::encode(descendant);
        let describe = || format!("compare {ancestor}...{descendant} for {owner}/{repository}");
        let response = self.send_read_with_retry(
            &format!(
                "/repos/{owner}/{repository}/compare/{encoded_ancestor}...{encoded_descendant}?per_page=1"
            ),
            &describe,
        )?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            // GitHub answers this way for histories that share no commit, and
            // for a missing commit, which stays an error.
            let body = response.text().unwrap_or_default();
            anyhow::ensure!(
                body.contains("No common ancestor"),
                "{}: resource not found ({body})",
                describe()
            );
            return Ok(false);
        }
        let response = if status.is_success() {
            response
        } else {
            self.error_from_response(response, &describe())?
        };
        let compare = response
            .json::<CompareStatusResponse>()
            .with_context(|| format!("failed to decode compare status for {owner}/{repository}"))?;
        Ok(matches!(compare.status.as_str(), "ahead" | "identical"))
    }

    pub fn list_commits(
        &self,
        owner: &str,
        repository: &str,
        head_sha: &str,
        max_pages: u32,
    ) -> Result<CommitRange> {
        self.list_commit_history(owner, repository, head_sha, max_pages).map(Into::into)
    }

    pub(crate) fn list_commit_history(
        &self,
        owner: &str,
        repository: &str,
        head_sha: &str,
        max_pages: u32,
    ) -> Result<CommitHistory> {
        let encoded_head = urlencoding::encode(head_sha);
        let mut commits = Vec::new();
        let mut last_page_full = false;
        for page in 1..=max_pages {
            let response = self.get_with_retry(
                &format!(
                    "/repos/{owner}/{repository}/commits?sha={encoded_head}&per_page=100&page={page}"
                ),
                || format!("list commits for {owner}/{repository}"),
            )?;
            let page_commits = response.json::<Vec<HistoryCommit>>().with_context(|| {
                format!("failed to decode commits response for {owner}/{repository}")
            })?;
            last_page_full = page_commits.len() == 100;
            commits.extend(page_commits);
            if !last_page_full {
                break;
            }
        }
        Ok(CommitHistory { commits, truncated: last_page_full })
    }

    pub fn create_release(
        &self,
        owner: &str,
        repository: &str,
        tag_name: &str,
        name: &str,
        body: &str,
        target_commitish: &str,
    ) -> Result<ReleaseInfo> {
        let payload = CreateReleaseRequest {
            tag_name,
            target_commitish,
            name,
            body,
            draft: false,
            make_latest: None,
        };
        self.post_release(owner, repository, &payload)
    }

    /// Create a release that becomes the latest one only if GitHub orders it
    /// above the others by date and version, not because it was created last.
    pub(crate) fn create_release_in_version_order(
        &self,
        owner: &str,
        repository: &str,
        tag_name: &str,
        name: &str,
        body: &str,
        target_commitish: &str,
    ) -> Result<ReleaseInfo> {
        let payload = CreateReleaseRequest {
            tag_name,
            target_commitish,
            name,
            body,
            draft: false,
            make_latest: Some("legacy"),
        };
        self.post_release(owner, repository, &payload)
    }

    /// Create an unpublished release object; attaching assets and publishing
    /// the complete release remain the caller's explicit responsibility.
    pub fn create_draft_release(
        &self,
        owner: &str,
        repository: &str,
        tag_name: &str,
        name: &str,
        body: &str,
        target_commitish: &str,
    ) -> Result<ReleaseInfo> {
        let payload = CreateReleaseRequest {
            tag_name,
            target_commitish,
            name,
            body,
            draft: true,
            make_latest: None,
        };
        self.post_release(owner, repository, &payload)
    }

    /// The published release of `tag_name` and its body. GitHub does not report
    /// a draft here.
    pub(crate) fn published_release(
        &self,
        owner: &str,
        repository: &str,
        tag_name: &str,
    ) -> Result<Option<(ReleaseInfo, String)>> {
        let response = self.get_with_retry_allowing_not_found(
            &format!("/repos/{owner}/{repository}/releases/tags/{}", encode_ref_path(tag_name)),
            || format!("fetch release {tag_name} for {owner}/{repository}"),
        )?;
        let Some(response) = response else {
            return Ok(None);
        };
        let release = response.json::<PublishedReleaseResponse>().with_context(|| {
            format!("failed to decode release {tag_name} for {owner}/{repository}")
        })?;
        Ok(Some((ReleaseInfo { url: release.html_url }, release.body.unwrap_or_default())))
    }

    fn post_release(
        &self,
        owner: &str,
        repository: &str,
        payload: &CreateReleaseRequest<'_>,
    ) -> Result<ReleaseInfo> {
        let tag_name = payload.tag_name;
        let path = format!("/repos/{owner}/{repository}/releases");
        let describe = || format!("create release {tag_name} for {owner}/{repository}");
        let response = if payload.draft {
            self.post_draft(&path, payload, &describe)?
        } else {
            self.post_json(&path, payload, describe)?
        };
        let decoded = response
            .json::<CreatedReleaseResponse>()
            .with_context(|| format!("failed to decode release response for {owner}/{repository}"));
        let release = if payload.draft {
            decoded.with_context(|| draft_may_exist(tag_name))?
        } else {
            decoded?
        };
        anyhow::ensure!(
            release.draft.unwrap_or(false) == payload.draft,
            "created release {tag_name} did not report the requested draft state"
        );
        Ok(ReleaseInfo { url: release.html_url })
    }

    /// GitHub refuses a second published release for a tag, but not a second
    /// draft. So a request that may have created the draft is not sent again.
    fn post_draft(
        &self,
        path: &str,
        payload: &CreateReleaseRequest<'_>,
        describe: &impl Fn() -> String,
    ) -> Result<Response> {
        let unclear = || draft_may_exist(payload.tag_name);
        let request =
            || self.client.post(format!("{}{path}", self.base_url)).with_auth(self).json(payload);
        let response = self.send_raw(request, describe, false).with_context(unclear)?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let failure = self.error_from_response(response, &describe());
        if status.is_server_error() { failure.with_context(unclear) } else { failure }
    }

    pub fn ensure_token(&self) -> Result<()> {
        if self.token.is_none() {
            bail!("a GitHub token is required to create releases; provide --token or GITHUB_TOKEN");
        }
        Ok(())
    }

    pub fn create_pull_request(
        &self,
        owner: &str,
        repository: &str,
        title: &str,
        body: &str,
        head: &str,
        base: &str,
    ) -> Result<PullRequestInfo> {
        let payload = CreatePullRequestRequest { title, body, head, base };
        let response =
            self.post_json(&format!("/repos/{owner}/{repository}/pulls"), &payload, || {
                format!("create pull request for {owner}/{repository}")
            })?;
        let pull_request = response.json::<PullRequestResponse>().with_context(|| {
            format!("failed to decode pull request response for {owner}/{repository}")
        })?;
        Ok(pull_request.into())
    }

    pub fn find_open_pull_request(
        &self,
        owner: &str,
        repository: &str,
        head: &str,
        base: &str,
    ) -> Result<Option<PullRequestInfo>> {
        let encoded_head = urlencoding::encode(&format!("{owner}:{head}")).into_owned();
        let encoded_base = urlencoding::encode(base).into_owned();
        let response = self.send_with_retry(
            || self.get(&format!(
                "/repos/{owner}/{repository}/pulls?state=open&head={encoded_head}&base={encoded_base}&per_page=100"
            )),
            || format!("find open release pull request for {owner}/{repository}"),
        )?;
        let pull_requests = response.json::<Vec<PullRequestResponse>>().with_context(|| {
            format!("failed to decode pull request list for {owner}/{repository}")
        })?;
        Ok(pull_requests.into_iter().next().map(PullRequestInfo::from))
    }

    pub fn update_pull_request(
        &self,
        owner: &str,
        repository: &str,
        number: u64,
        title: &str,
        body: &str,
    ) -> Result<PullRequestInfo> {
        let payload = UpdatePullRequestRequest { title, body };
        let response = self.patch_json(
            &format!("/repos/{owner}/{repository}/pulls/{number}"),
            &payload,
            || format!("update pull request {number} for {owner}/{repository}"),
        )?;
        let pull_request = response.json::<PullRequestResponse>().with_context(|| {
            format!("failed to decode updated pull request response for {owner}/{repository}")
        })?;
        Ok(pull_request.into())
    }

    /// Closes a pull request and replaces its body in the same request, so a
    /// closed pull request never lacks the body that explains its closing.
    ///
    /// Returns the closing time GitHub reports for this close, if any.
    pub fn close_pull_request_with_body(
        &self,
        owner: &str,
        repository: &str,
        number: u64,
        body: &str,
    ) -> Result<Option<String>> {
        let response = self.patch_json(
            &format!("/repos/{owner}/{repository}/pulls/{number}"),
            &PullRequestStateWithBodyRequest { state: "closed", body },
            || format!("close pull request {number} for {owner}/{repository}"),
        )?;
        // The close has already happened, so a response that does not decode
        // only means the closing time is unknown.
        Ok(response.json::<ClosedAtResponse>().ok().and_then(|closed| closed.closed_at))
    }

    /// The most recently closed of the closed pull requests from `head` into
    /// `base`. The closing time, unlike the update time, moves only on a
    /// closure, so a later edit to an older proposal cannot outrank a newer
    /// closure.
    ///
    /// GitHub lists closed pull requests by update time, newest first. A
    /// closure also updates its pull request, so a pull request updated
    /// before the newest closure seen so far cannot have closed after it.
    /// Pages are read until that holds for the rest of the list, so edits to
    /// many older proposals cannot push the newest closure out of view. A
    /// list longer than this reads is reported as an error rather than
    /// guessed at.
    pub fn find_latest_closed_pull_request(
        &self,
        owner: &str,
        repository: &str,
        head: &str,
        base: &str,
    ) -> Result<Option<ClosedPullRequestInfo>> {
        let encoded_head = urlencoding::encode(&format!("{owner}:{head}")).into_owned();
        let encoded_base = urlencoding::encode(base).into_owned();
        let mut latest: Option<ClosedPullRequestResponse> = None;
        for page in 1..=MAX_CLOSED_PULL_REQUEST_PAGES {
            let response = self.send_with_retry(
                || self.get(&format!(
                    "/repos/{owner}/{repository}/pulls?state=closed&head={encoded_head}&base={encoded_base}&sort=updated&direction=desc&per_page={CLOSED_PULL_REQUEST_PAGE}&page={page}"
                )),
                || format!("find closed release pull request for {owner}/{repository}"),
            )?;
            let pull_requests =
                response.json::<Vec<ClosedPullRequestResponse>>().with_context(|| {
                    format!("failed to decode closed pull request list for {owner}/{repository}")
                })?;
            let full_page = pull_requests.len() >= CLOSED_PULL_REQUEST_PAGE as usize;
            let oldest_update = pull_requests.last().and_then(|pull| pull.updated_at.clone());
            for pull_request in pull_requests {
                // RFC 3339 timestamps in UTC order correctly as strings.
                if latest.as_ref().is_none_or(|current| pull_request.closed_at > current.closed_at)
                {
                    latest = Some(pull_request);
                }
            }
            if !full_page {
                return Ok(latest.map(ClosedPullRequestInfo::from));
            }
            let newest_closure = latest.as_ref().and_then(|current| current.closed_at.as_deref());
            if let (Some(oldest_update), Some(newest_closure)) =
                (oldest_update.as_deref(), newest_closure)
                && oldest_update < newest_closure
            {
                return Ok(latest.map(ClosedPullRequestInfo::from));
            }
        }
        bail!(
            "{owner}/{repository} has more than {} closed release pull requests updated since the newest closure; refusing to guess which closure came last",
            MAX_CLOSED_PULL_REQUEST_PAGES * CLOSED_PULL_REQUEST_PAGE
        )
    }

    /// The accounts that opened a pull request and that made its latest
    /// closure, and when that closure happened, when GitHub reports them.
    pub fn pull_request_actors(
        &self,
        owner: &str,
        repository: &str,
        number: u64,
    ) -> Result<PullRequestActors> {
        let response = self.send_with_retry(
            || self.get(&format!("/repos/{owner}/{repository}/issues/{number}")),
            || format!("read who opened and closed pull request {number} for {owner}/{repository}"),
        )?;
        let issue = response.json::<IssueClosedByResponse>().with_context(|| {
            format!("failed to decode pull request {number} for {owner}/{repository}")
        })?;
        Ok(PullRequestActors {
            author: issue.user.map(|actor| actor.login),
            closer: issue.closed_by.map(|actor| actor.login),
            closed_at: issue.closed_at,
        })
    }

    /// Replaces a pull request's body without touching its state, so a pull
    /// request someone reopened meanwhile stays open.
    pub fn update_pull_request_body(
        &self,
        owner: &str,
        repository: &str,
        number: u64,
        body: &str,
    ) -> Result<()> {
        self.patch_json(
            &format!("/repos/{owner}/{repository}/pulls/{number}"),
            &PullRequestBodyRequest { body },
            || format!("update the body of pull request {number} for {owner}/{repository}"),
        )?;
        Ok(())
    }

    /// Whether pull request `number` was ever reopened, from its issue
    /// events. A pull request with more events than this reads is reported as
    /// an error rather than guessed at.
    pub fn pull_request_was_reopened(
        &self,
        owner: &str,
        repository: &str,
        number: u64,
    ) -> Result<bool> {
        const MAX_EVENT_PAGES: u32 = 10;
        for page in 1..=MAX_EVENT_PAGES {
            let response = self.get_with_retry(
                &format!(
                    "/repos/{owner}/{repository}/issues/{number}/events?per_page=100&page={page}"
                ),
                || format!("read the events of pull request {number} for {owner}/{repository}"),
            )?;
            let events = response.json::<Vec<IssueEventResponse>>().with_context(|| {
                format!(
                    "failed to decode the events of pull request {number} for {owner}/{repository}"
                )
            })?;
            if events.iter().any(|event| event.event == "reopened") {
                return Ok(true);
            }
            if events.len() < 100 {
                return Ok(false);
            }
        }
        anyhow::bail!(
            "pull request {number} for {owner}/{repository} has more than {} events; cannot tell whether it was reopened",
            MAX_EVENT_PAGES * 100
        )
    }

    /// Reopens a pull request and replaces its body in the same request.
    pub fn reopen_pull_request_with_body(
        &self,
        owner: &str,
        repository: &str,
        number: u64,
        body: &str,
    ) -> Result<()> {
        self.patch_json(
            &format!("/repos/{owner}/{repository}/pulls/{number}"),
            &PullRequestStateWithBodyRequest { state: "open", body },
            || format!("reopen pull request {number} for {owner}/{repository}"),
        )?;
        Ok(())
    }

    pub fn add_labels(
        &self,
        owner: &str,
        repository: &str,
        issue_number: u64,
        labels: &[String],
    ) -> Result<()> {
        let payload = AddLabelsRequest { labels };
        self.post_json(
            &format!("/repos/{owner}/{repository}/issues/{issue_number}/labels"),
            &payload,
            || format!("add labels to issue {issue_number} for {owner}/{repository}"),
        )?;
        Ok(())
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.get_anonymous(path).with_auth(self)
    }

    fn get_anonymous(&self, path: &str) -> RequestBuilder {
        self.client.get(format!("{}{}", self.base_url, path))
    }

    fn post_json<T: Serialize, F>(&self, path: &str, payload: &T, describe: F) -> Result<Response>
    where
        F: Fn() -> String,
    {
        self.send_with_retry(
            || self.client.post(format!("{}{}", self.base_url, path)).with_auth(self).json(payload),
            describe,
        )
    }

    fn patch_json<T: Serialize, F>(&self, path: &str, payload: &T, describe: F) -> Result<Response>
    where
        F: Fn() -> String,
    {
        self.send_with_retry(
            || {
                self.client
                    .patch(format!("{}{}", self.base_url, path))
                    .with_auth(self)
                    .json(payload)
            },
            describe,
        )
    }

    /// Send with retry/backoff and return the first non-retryable response,
    /// whatever its status. Status-specific handling lives in the wrappers.
    fn send_raw_with_retry<F, D>(&self, build_request: F, describe: &D) -> Result<Response>
    where
        F: FnMut() -> RequestBuilder,
        D: Fn() -> String,
    {
        self.send_raw(build_request, describe, true)
    }

    /// `resend_unclear` also resends after a server error or a timeout, when
    /// GitHub may have carried out the request already.
    fn send_raw<F, D>(
        &self,
        mut build_request: F,
        describe: &D,
        resend_unclear: bool,
    ) -> Result<Response>
    where
        F: FnMut() -> RequestBuilder,
        D: Fn() -> String,
    {
        let mut attempt = 0u32;

        loop {
            match build_request().send() {
                Ok(response) => {
                    let may_resend = resend_unclear || !response.status().is_server_error();
                    if may_resend
                        && Self::should_retry_response(&response)
                        && attempt < self.max_retries
                    {
                        self.sleep_for_retry(response.headers(), attempt);
                        attempt += 1;
                        continue;
                    }
                    return Ok(response);
                }
                Err(error) => {
                    let may_resend = error.is_connect() || (resend_unclear && error.is_timeout());
                    if may_resend && attempt < self.max_retries {
                        thread::sleep(self.calculate_backoff(attempt));
                        attempt += 1;
                        continue;
                    }
                    return Err(error).with_context(describe);
                }
            }
        }
    }

    fn send_with_retry<F, D>(&self, build_request: F, describe: D) -> Result<Response>
    where
        F: FnMut() -> RequestBuilder,
        D: Fn() -> String,
    {
        let response = self.send_raw_with_retry(build_request, &describe)?;
        if response.status().is_success() {
            return Ok(response);
        }
        self.error_from_response(response, &describe())
    }

    /// GET public metadata, returning the response whatever its status.
    ///
    /// GitHub rejects *authenticated* requests with 403 when the owning
    /// organization enables an IP allow list that does not cover the caller,
    /// even though the same data is readable without a token. Retry such a
    /// request once with no `Authorization` header and use the anonymous
    /// response when it succeeds; otherwise report the original 403.
    ///
    /// Only 403 falls back: 401 means the token itself is bad and must stay
    /// loud, and 404 is left to the caller. Rate-limit 403s keep the existing
    /// backoff-then-report path instead of burning an anonymous request that
    /// would face a lower limit.
    fn send_read_with_retry<D>(&self, path: &str, describe: &D) -> Result<Response>
    where
        D: Fn() -> String,
    {
        let response = self.send_raw_with_retry(|| self.get(path), describe)?;
        if self.token.is_none()
            || response.status() != StatusCode::FORBIDDEN
            || Self::should_retry_response(&response)
        {
            return Ok(response);
        }

        let body = response.text().unwrap_or_else(|_| String::from("<response body unavailable>"));
        if body.to_ascii_lowercase().contains("rate limit") {
            bail!("{}: GitHub API returned {} ({body})", describe(), StatusCode::FORBIDDEN);
        }

        let anonymous_outcome =
            match self.send_raw_with_retry(|| self.get_anonymous(path), describe) {
                Ok(anonymous) if anonymous.status().is_success() => return Ok(anonymous),
                Ok(anonymous) => format!("returned {}", anonymous.status()),
                Err(error) => format!("failed: {error}"),
            };
        bail!(
            "{}: GitHub API returned {} ({body}); the anonymous retry without the token also {anonymous_outcome}",
            describe(),
            StatusCode::FORBIDDEN,
        )
    }

    fn get_with_retry<D>(&self, path: &str, describe: D) -> Result<Response>
    where
        D: Fn() -> String,
    {
        let response = self.send_read_with_retry(path, &describe)?;
        if response.status().is_success() {
            return Ok(response);
        }
        self.error_from_response(response, &describe())
    }

    fn get_with_retry_allowing_not_found<D>(
        &self,
        path: &str,
        describe: D,
    ) -> Result<Option<Response>>
    where
        D: Fn() -> String,
    {
        let response = self.send_read_with_retry(path, &describe)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if response.status().is_success() {
            return Ok(Some(response));
        }
        self.error_from_response(response, &describe()).map(Some)
    }

    /// Like `send_with_retry`, but a 422 whose body reports a non-fast-forward
    /// ref update returns `Ok(None)`. Any other 422 is still an error so
    /// validation failures (bad SHA, invalid ref name) surface loudly.
    fn send_with_retry_allowing_non_fast_forward<D>(
        &self,
        build_request: impl FnMut() -> RequestBuilder,
        describe: D,
    ) -> Result<Option<Response>>
    where
        D: Fn() -> String,
    {
        let response = self.send_raw_with_retry(build_request, &describe)?;
        if response.status() == StatusCode::UNPROCESSABLE_ENTITY {
            let body =
                response.text().unwrap_or_else(|_| String::from("<response body unavailable>"));
            if body.to_ascii_lowercase().contains("fast forward") {
                return Ok(None);
            }
            bail!("{}: GitHub API returned 422 Unprocessable Entity ({body})", describe());
        }
        if response.status().is_success() {
            return Ok(Some(response));
        }
        self.error_from_response(response, &describe()).map(Some)
    }

    fn should_retry_response(response: &Response) -> bool {
        if response.status() == StatusCode::TOO_MANY_REQUESTS || response.status().is_server_error()
        {
            return true;
        }

        response.status() == StatusCode::FORBIDDEN
            && (response
                .headers()
                .get("x-ratelimit-remaining")
                .and_then(|value| value.to_str().ok())
                == Some("0")
                || response.headers().contains_key(RETRY_AFTER))
    }

    fn sleep_for_retry(&self, headers: &HeaderMap, attempt: u32) {
        let delay = retry_delay_from_headers(headers)
            .filter(|delay| *delay > Duration::ZERO && *delay <= self.max_retry_delay * 10)
            .unwrap_or_else(|| self.calculate_backoff(attempt));
        thread::sleep(delay);
    }

    fn calculate_backoff(&self, attempt: u32) -> Duration {
        let shift = attempt.min(10);
        let candidate = self.retry_delay.saturating_mul(1u32 << shift);
        candidate.min(self.max_retry_delay)
    }

    fn error_from_response(&self, response: Response, context: &str) -> Result<Response> {
        let status = response.status();
        let body = response.text().unwrap_or_else(|_| String::from("<response body unavailable>"));

        if status == StatusCode::FORBIDDEN
            && body.to_ascii_lowercase().contains("rate limit")
            && self.token.is_none()
        {
            bail!(
                "{context}: GitHub API rate limit exceeded. Provide --token or GITHUB_TOKEN for higher limits."
            )
        }
        if status == StatusCode::NOT_FOUND {
            bail!("{context}: resource not found ({body})");
        }

        bail!("{context}: GitHub API returned {status} ({body})")
    }
}

fn commit_info_from_response(commit: HistoryCommit) -> CommitInfo {
    CommitInfo {
        sha: commit.sha,
        message: commit.commit.message,
        is_merge: commit.parents.len() > 1,
    }
}

fn is_version_tag(tag: &str) -> bool {
    parse_version_tag(tag).is_some()
}

/// Parse a tag such as `v4`, `v4.37` or `4.37.6` into a comparable version.
///
/// Stable releases only: prereleases are skipped so an unfinished `v5.0.0-rc.1`
/// never wins over a shipped `v4.37.6`.
pub(crate) fn parse_version_tag(tag: &str) -> Option<Version> {
    let trimmed = tag.trim().trim_start_matches('v');
    if !trimmed.starts_with(|character: char| character.is_ascii_digit()) {
        return None;
    }

    let normalized = match trimmed.matches('.').count() {
        0 => format!("{trimmed}.0.0"),
        1 => format!("{trimmed}.0"),
        _ => trimmed.to_owned(),
    };
    let version = Version::parse(&normalized).ok()?;

    version.pre.is_empty().then_some(version)
}

fn normalize_token(token: &str) -> Option<String> {
    let trimmed = token.trim();
    if trimmed.is_empty() { None } else { Some(trimmed.to_owned()) }
}

fn draft_may_exist(tag_name: &str) -> String {
    format!(
        "the draft release for {tag_name} may exist already; look for it before you create one manually"
    )
}

/// A ref or tag name as part of a request path. Its slashes separate segments,
/// and a name can hold characters that would end the path, such as `#`.
fn encode_ref_path(name: &str) -> String {
    name.split('/').map(urlencoding::encode).collect::<Vec<_>>().join("/")
}

fn retry_delay_from_headers(headers: &HeaderMap) -> Option<Duration> {
    if let Some(retry_after) = headers.get(RETRY_AFTER).and_then(|value| value.to_str().ok())
        && let Ok(seconds) = retry_after.parse::<u64>()
    {
        return Some(Duration::from_secs(seconds));
    }

    let remaining = headers
        .get("x-ratelimit-remaining")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    let reset = headers
        .get("x-ratelimit-reset")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());

    if remaining == Some(0)
        && let Some(reset) = reset
    {
        let now =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
        if reset > now {
            return Some(Duration::from_secs(reset - now) + Duration::from_millis(100));
        }
    }

    None
}

trait RequestBuilderAuthExt {
    fn with_auth(self, client: &GitHubClient) -> Self;
}

impl RequestBuilderAuthExt for RequestBuilder {
    fn with_auth(self, client: &GitHubClient) -> Self {
        if let Some(token) = client.token.as_deref() {
            self.header(AUTHORIZATION, format!("Bearer {token}"))
        } else {
            self
        }
    }
}

#[cfg(test)]
#[allow(clippy::significant_drop_tightening)]
mod tests {
    use mockito::{Matcher, Server};
    use std::time::Duration;

    use super::{GitHubClient, GitHubClientOptions};

    #[test]
    fn resolve_reference_returns_commit_sha() {
        let mut server = Server::new();
        let _mock = server
            .mock("GET", "/repos/actions/checkout/commits/v4")
            .match_header("user-agent", "github-actions-maintainer")
            .with_status(200)
            .with_body(r#"{"sha":"de0fac2e4500dabe0009e67214ff5f5447ce83dd"}"#)
            .create();

        let client = GitHubClient::new(server.url(), None).expect("github client");
        let sha = client.resolve_reference("actions", "checkout", "v4").expect("resolve reference");

        assert_eq!(sha, "de0fac2e4500dabe0009e67214ff5f5447ce83dd");
    }

    #[test]
    fn resolve_reference_sends_authorization_when_token_is_present() {
        let mut server = Server::new();
        let _mock = server
            .mock("GET", "/repos/actions/cache/commits/v4")
            .match_header("authorization", Matcher::Regex(r"^Bearer\s+ghp_testtoken$".into()))
            .with_status(200)
            .with_body(r#"{"sha":"668228422ae6a00e4ad889ee87cd7109ec5666a7"}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let sha = client.resolve_reference("actions", "cache", "v4").expect("resolve reference");

        assert_eq!(sha, "668228422ae6a00e4ad889ee87cd7109ec5666a7");
    }

    #[test]
    fn resolve_reference_retries_after_rate_limit() {
        let mut server = Server::new();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_secs();

        let _rate_limited = server
            .mock("GET", "/repos/actions/checkout/commits/v4")
            .expect(1)
            .with_status(403)
            .with_header("x-ratelimit-remaining", "0")
            .with_header("x-ratelimit-reset", &now.to_string())
            .with_body(r#"{"message":"API rate limit exceeded"}"#)
            .create();
        let _success = server
            .mock("GET", "/repos/actions/checkout/commits/v4")
            .expect(1)
            .with_status(200)
            .with_body(r#"{"sha":"de0fac2e4500dabe0009e67214ff5f5447ce83dd"}"#)
            .create();

        let client = GitHubClient::with_options(GitHubClientOptions {
            base_url: server.url(),
            token: None,
            timeout: Duration::from_secs(5),
            max_retries: 1,
            retry_delay: Duration::from_millis(1),
            max_retry_delay: Duration::from_millis(5),
        })
        .expect("github client");

        let sha = client.resolve_reference("actions", "checkout", "v4").expect("resolve reference");

        assert_eq!(sha, "de0fac2e4500dabe0009e67214ff5f5447ce83dd");
    }

    #[test]
    fn resolve_reference_retries_when_retry_after_is_present() {
        let mut server = Server::new();

        let _rate_limited = server
            .mock("GET", "/repos/actions/cache/commits/v4")
            .expect(1)
            .with_status(403)
            .with_header("retry-after", "0")
            .with_body(r#"{"message":"You have exceeded a secondary rate limit"}"#)
            .create();
        let _success = server
            .mock("GET", "/repos/actions/cache/commits/v4")
            .expect(1)
            .with_status(200)
            .with_body(r#"{"sha":"668228422ae6a00e4ad889ee87cd7109ec5666a7"}"#)
            .create();

        let client = GitHubClient::with_options(GitHubClientOptions {
            base_url: server.url(),
            token: Some(String::from("ghp_testtoken")),
            timeout: Duration::from_secs(5),
            max_retries: 1,
            retry_delay: Duration::from_millis(1),
            max_retry_delay: Duration::from_millis(5),
        })
        .expect("github client");

        let sha = client.resolve_reference("actions", "cache", "v4").expect("resolve reference");

        assert_eq!(sha, "668228422ae6a00e4ad889ee87cd7109ec5666a7");
    }

    const IP_ALLOW_LIST_BODY: &str = r#"{"message":"Although you appear to have the correct authorization credentials, the `aquasecurity` organization has an IP allow list enabled, and your IP address is not permitted to access this resource."}"#;

    #[test]
    fn resolve_reference_falls_back_to_an_anonymous_request_on_403() {
        let mut server = Server::new();
        let forbidden = server
            .mock("GET", "/repos/aquasecurity/trivy-action/commits/0.33.1")
            .match_header("authorization", Matcher::Regex(r"^Bearer\s+ghp_testtoken$".into()))
            .expect(1)
            .with_status(403)
            .with_body(IP_ALLOW_LIST_BODY)
            .create();
        let anonymous = server
            .mock("GET", "/repos/aquasecurity/trivy-action/commits/0.33.1")
            .match_header("authorization", Matcher::Missing)
            .expect(1)
            .with_status(200)
            .with_body(r#"{"sha":"6c175e9c4083a92bbca2f9724c8a5e33bc2d97a5"}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let sha = client
            .resolve_reference("aquasecurity", "trivy-action", "0.33.1")
            .expect("resolve reference");

        assert_eq!(sha, "6c175e9c4083a92bbca2f9724c8a5e33bc2d97a5");
        forbidden.assert();
        anonymous.assert();
    }

    #[test]
    fn latest_reference_falls_back_to_an_anonymous_request_on_403() {
        let mut server = Server::new();
        let forbidden = server
            .mock("GET", "/repos/aquasecurity/trivy-action/releases/latest")
            .match_header("authorization", Matcher::Regex(r"^Bearer\s+ghp_testtoken$".into()))
            .expect(1)
            .with_status(403)
            .with_body(IP_ALLOW_LIST_BODY)
            .create();
        let anonymous = server
            .mock("GET", "/repos/aquasecurity/trivy-action/releases/latest")
            .match_header("authorization", Matcher::Missing)
            .expect(1)
            .with_status(200)
            .with_body(r#"{"tag_name":"0.33.1"}"#)
            .create();
        let _commit = server
            .mock("GET", "/repos/aquasecurity/trivy-action/commits/0.33.1")
            .with_status(200)
            .with_body(r#"{"sha":"6c175e9c4083a92bbca2f9724c8a5e33bc2d97a5"}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let latest =
            client.latest_reference("aquasecurity", "trivy-action").expect("latest reference");

        assert_eq!(latest.version, "0.33.1");
        assert_eq!(latest.sha, "6c175e9c4083a92bbca2f9724c8a5e33bc2d97a5");
        forbidden.assert();
        anonymous.assert();
    }

    #[test]
    fn latest_reference_prefers_a_version_tag_over_a_non_version_release_tag() {
        let mut server = Server::new();
        let _release = server
            .mock("GET", "/repos/github/codeql-action/releases/latest")
            .with_status(200)
            .with_body(r#"{"tag_name":"codeql-bundle-v2.26.2"}"#)
            .create();
        let tags = server
            .mock("GET", "/repos/github/codeql-action/tags")
            .match_query(Matcher::AllOf(vec![
                Matcher::UrlEncoded("per_page".into(), "100".into()),
                Matcher::UrlEncoded("page".into(), "1".into()),
            ]))
            .expect(1)
            .with_status(200)
            .with_body(
                r#"[
                    {"name":"codeql-bundle-v2.26.2","commit":{"sha":"18420e3271f74589575af831a523c833acda327f"}},
                    {"name":"v4.37.6","commit":{"sha":"5595ccaf912efad79be6eef63a5619ff05969be3"}},
                    {"name":"v4.37.4","commit":{"sha":"f205ea1c3313d32999d8d6a48b4f6530d4437b38"}},
                    {"name":"v5.0.0-beta.1","commit":{"sha":"1111111111111111111111111111111111111111"}}
                ]"#,
            )
            .create();

        let client = GitHubClient::new(server.url(), None).expect("github client");
        let latest = client.latest_reference("github", "codeql-action").expect("latest reference");

        assert_eq!(latest.version, "v4.37.6");
        assert_eq!(latest.sha, "5595ccaf912efad79be6eef63a5619ff05969be3");
        tags.assert();
    }

    #[test]
    fn latest_reference_uses_a_version_release_tag_directly() {
        let mut server = Server::new();
        let _release = server
            .mock("GET", "/repos/taiki-e/install-action/releases/latest")
            .with_status(200)
            .with_body(r#"{"tag_name":"v2.85.11"}"#)
            .create();
        let _commit = server
            .mock("GET", "/repos/taiki-e/install-action/commits/v2.85.11")
            .with_status(200)
            .with_body(r#"{"sha":"7f4eb899022d8fe70b20c4f3de697aa85c309026"}"#)
            .create();

        let client = GitHubClient::new(server.url(), None).expect("github client");
        let latest =
            client.latest_reference("taiki-e", "install-action").expect("latest reference");

        assert_eq!(latest.version, "v2.85.11");
        assert_eq!(latest.sha, "7f4eb899022d8fe70b20c4f3de697aa85c309026");
    }

    #[test]
    fn resolve_reference_reports_the_original_403_when_the_anonymous_retry_fails() {
        let mut server = Server::new();
        let _forbidden = server
            .mock("GET", "/repos/aquasecurity/trivy-action/commits/0.33.1")
            .match_header("authorization", Matcher::Regex(r"^Bearer\s+ghp_testtoken$".into()))
            .expect(1)
            .with_status(403)
            .with_body(IP_ALLOW_LIST_BODY)
            .create();
        let anonymous = server
            .mock("GET", "/repos/aquasecurity/trivy-action/commits/0.33.1")
            .match_header("authorization", Matcher::Missing)
            .expect(1)
            .with_status(404)
            .with_body(r#"{"message":"Not Found"}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let error = client
            .resolve_reference("aquasecurity", "trivy-action", "0.33.1")
            .expect_err("forbidden");
        let message = error.to_string();

        assert!(message.contains("403 Forbidden"), "{message}");
        assert!(message.contains("IP allow list"), "{message}");
        assert!(message.contains("anonymous retry"), "{message}");
        assert!(message.contains("404"), "{message}");
        anonymous.assert();
    }

    #[test]
    fn resolve_reference_does_not_fall_back_to_anonymous_on_401() {
        let mut server = Server::new();
        let unauthorized = server
            .mock("GET", "/repos/actions/checkout/commits/v4")
            .expect(1)
            .with_status(401)
            .with_body(r#"{"message":"Bad credentials"}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let error =
            client.resolve_reference("actions", "checkout", "v4").expect_err("bad credentials");
        let message = error.to_string();

        assert!(message.contains("401 Unauthorized"), "{message}");
        assert!(!message.contains("anonymous retry"), "{message}");
        unauthorized.assert();
    }

    #[test]
    fn resolve_reference_without_a_token_sends_a_single_request_on_403() {
        let mut server = Server::new();
        let forbidden = server
            .mock("GET", "/repos/actions/checkout/commits/v4")
            .match_header("authorization", Matcher::Missing)
            .expect(1)
            .with_status(403)
            .with_body(r#"{"message":"Resource not accessible"}"#)
            .create();

        let client = GitHubClient::new(server.url(), None).expect("github client");
        let error = client.resolve_reference("actions", "checkout", "v4").expect_err("forbidden");
        let message = error.to_string();

        assert!(message.contains("403 Forbidden"), "{message}");
        assert!(!message.contains("anonymous retry"), "{message}");
        forbidden.assert();
    }

    #[test]
    fn create_ref_does_not_fall_back_to_anonymous_on_403() {
        let mut server = Server::new();
        let forbidden = server
            .mock("POST", "/repos/acme/demo/git/refs")
            .expect(1)
            .with_status(403)
            .with_body(r#"{"message":"Resource not accessible by integration"}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let error =
            client.create_ref("acme", "demo", "tags/v1.2.3", "commitsha").expect_err("forbidden");

        assert!(error.to_string().contains("403 Forbidden"), "{error}");
        forbidden.assert();
    }

    #[test]
    fn reference_sha_returns_none_when_ref_is_missing() {
        let mut server = Server::new();
        let _mock = server
            .mock("GET", "/repos/acme/demo/git/ref/tags/v1.2.3")
            .with_status(404)
            .with_body(r#"{"message":"Not Found"}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let sha = client.reference_sha("acme", "demo", "tags/v1.2.3").expect("reference sha");

        assert_eq!(sha, None);
    }

    #[test]
    fn reference_sha_returns_object_sha() {
        let mut server = Server::new();
        let _mock = server
            .mock("GET", "/repos/acme/demo/git/ref/tags/v1.2.3")
            .with_status(200)
            .with_body(r#"{"ref":"refs/tags/v1.2.3","object":{"sha":"tagsha"}}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let sha = client.reference_sha("acme", "demo", "tags/v1.2.3").expect("reference sha");

        assert_eq!(sha.as_deref(), Some("tagsha"));
    }

    #[test]
    fn create_ref_posts_fully_qualified_tag_reference() {
        let mut server = Server::new();
        let _mock = server
            .mock("POST", "/repos/acme/demo/git/refs")
            .match_body(Matcher::Regex(r#""ref":"refs/tags/v1\.2\.3""#.into()))
            .with_status(201)
            .with_body(r#"{"ref":"refs/tags/v1.2.3"}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        client.create_ref("acme", "demo", "tags/v1.2.3", "commitsha").expect("create ref");
    }

    #[test]
    fn update_ref_serializes_force_flag() {
        let mut server = Server::new();
        let _mock = server
            .mock("PATCH", "/repos/acme/demo/git/refs/tags/v1")
            .match_body(Matcher::Regex(r#""force":true"#.into()))
            .with_status(200)
            .with_body(r#"{"ref":"refs/tags/v1"}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        client.update_ref("acme", "demo", "tags/v1", "commitsha", true).expect("update ref");
    }

    #[test]
    fn update_ref_fast_forward_reports_non_fast_forward_updates() {
        let mut server = Server::new();
        let _mock = server
            .mock("PATCH", "/repos/acme/demo/git/refs/heads/main")
            .match_body(Matcher::Regex(r#""force":false"#.into()))
            .with_status(422)
            .with_body(r#"{"message":"Update is not a fast forward"}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let advanced = client
            .update_ref_fast_forward("acme", "demo", "heads/main", "commitsha")
            .expect("fast-forward ref");

        assert!(!advanced);
    }

    #[test]
    fn update_ref_fast_forward_errors_on_unrelated_validation_failures() {
        let mut server = Server::new();
        let _mock = server
            .mock("PATCH", "/repos/acme/demo/git/refs/heads/main")
            .with_status(422)
            .with_body(r#"{"message":"Object does not exist"}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let error = client
            .update_ref_fast_forward("acme", "demo", "heads/main", "commitsha")
            .expect_err("validation failure");

        assert!(error.to_string().contains("Object does not exist"), "{error}");
    }

    #[test]
    fn update_ref_fast_forward_succeeds_when_ref_is_current() {
        let mut server = Server::new();
        let _mock = server
            .mock("PATCH", "/repos/acme/demo/git/refs/heads/main")
            .with_status(200)
            .with_body(r#"{"ref":"refs/heads/main"}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let advanced = client
            .update_ref_fast_forward("acme", "demo", "heads/main", "commitsha")
            .expect("fast-forward ref");

        assert!(advanced);
    }

    const CLOSED_RELEASE_PULLS: &str = "/repos/acme/demo/pulls?state=closed&head=acme%3Aautomation%2Frelease&base=main&sort=updated&direction=desc&per_page=20";

    fn closed_pull_json(number: u64, closed_at: &str, updated_at: &str) -> String {
        format!(
            r#"{{"number":{number},"body":"pull {number}","merged_at":null,"closed_at":"{closed_at}","updated_at":"{updated_at}"}}"#
        )
    }

    #[test]
    fn a_newer_closure_on_the_second_page_is_found() {
        let mut server = Server::new();
        // Twenty older proposals edited after the newest closure fill the
        // first page and push that closure onto the second.
        let edited: Vec<String> = (100..120)
            .map(|number| closed_pull_json(number, "2026-01-01T08:00:00Z", "2026-01-01T11:00:00Z"))
            .collect();
        let _first = server
            .mock("GET", format!("{CLOSED_RELEASE_PULLS}&page=1").as_str())
            .expect(1)
            .with_status(200)
            .with_body(format!("[{}]", edited.join(",")))
            .create();
        let _second = server
            .mock("GET", format!("{CLOSED_RELEASE_PULLS}&page=2").as_str())
            .expect(1)
            .with_status(200)
            .with_body(format!(
                "[{},{}]",
                closed_pull_json(7, "2026-01-01T10:00:00Z", "2026-01-01T10:00:00Z"),
                closed_pull_json(6, "2026-01-01T09:00:00Z", "2026-01-01T09:30:00Z")
            ))
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let latest = client
            .find_latest_closed_pull_request("acme", "demo", "automation/release", "main")
            .expect("find closed pull request")
            .expect("a closed pull request");

        assert_eq!(latest.number, 7);
        assert_eq!(latest.body, "pull 7");
    }

    #[test]
    fn paging_stops_once_older_updates_cannot_hold_a_newer_closure() {
        let mut server = Server::new();
        let mut page: Vec<String> =
            vec![closed_pull_json(42, "2026-01-01T12:00:00Z", "2026-01-01T12:00:00Z")];
        page.extend((100..119).map(|number| {
            closed_pull_json(number, "2026-01-01T08:00:00Z", "2026-01-01T09:00:00Z")
        }));
        let _first = server
            .mock("GET", format!("{CLOSED_RELEASE_PULLS}&page=1").as_str())
            .expect(1)
            .with_status(200)
            .with_body(format!("[{}]", page.join(",")))
            .create();
        let second = server
            .mock("GET", format!("{CLOSED_RELEASE_PULLS}&page=2").as_str())
            .expect(0)
            .with_status(200)
            .with_body("[]")
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let latest = client
            .find_latest_closed_pull_request("acme", "demo", "automation/release", "main")
            .expect("find closed pull request")
            .expect("a closed pull request");

        assert_eq!(latest.number, 42);
        second.assert();
    }

    #[test]
    fn too_many_pages_of_edited_proposals_is_an_error() {
        let mut server = Server::new();
        let edited: Vec<String> = (100..120)
            .map(|number| closed_pull_json(number, "2026-01-01T08:00:00Z", "2026-01-01T11:00:00Z"))
            .collect();
        let _pages = server
            .mock("GET", Matcher::Regex(r"^/repos/acme/demo/pulls\?state=closed".into()))
            .expect(10)
            .with_status(200)
            .with_body(format!("[{}]", edited.join(",")))
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let error = client
            .find_latest_closed_pull_request("acme", "demo", "automation/release", "main")
            .expect_err("too many pages");

        assert!(error.to_string().contains("refusing to guess"), "{error}");
    }

    #[test]
    fn list_tags_paginates_until_a_short_page() {
        let mut server = Server::new();
        let full_page: Vec<String> = (0..100)
            .map(|index| format!(r#"{{"name":"v0.0.{index}","commit":{{"sha":"{index:040}"}}}}"#))
            .collect();
        let _first = server
            .mock("GET", "/repos/acme/demo/tags?per_page=100&page=1")
            .expect(1)
            .with_status(200)
            .with_body(format!("[{}]", full_page.join(",")))
            .create();
        let _second = server
            .mock("GET", "/repos/acme/demo/tags?per_page=100&page=2")
            .expect(1)
            .with_status(200)
            .with_body(r#"[{"name":"v1.0.0","commit":{"sha":"lasttagsha"}}]"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let tags = client.list_tags("acme", "demo", 5).expect("list tags");

        assert_eq!(tags.len(), 101);
        assert_eq!(tags[100].name, "v1.0.0");
        assert_eq!(tags[100].sha.as_deref(), Some("lasttagsha"));
    }

    #[test]
    fn latest_semver_tag_refuses_an_incomplete_list() {
        let mut server = Server::new();
        let page: Vec<String> =
            (0..100).map(|index| format!(r#"{{"name":"other-{index}"}}"#)).collect();
        let pages = server
            .mock("GET", mockito::Matcher::Regex(r"^/repos/acme/demo/tags\?".into()))
            .expect(100)
            .with_status(200)
            .with_body(format!("[{}]", page.join(",")))
            .create();

        let error = GitHubClient::new(server.url(), None)
            .expect("github client")
            .latest_semver_tag("acme", "demo", "v")
            .expect_err("the release tag may be on a later page");

        assert!(error.to_string().contains("latest release tag is unknown"), "{error}");
        pages.assert();
    }

    #[test]
    fn compare_commits_paginates_and_flags_merge_commits() {
        let mut server = Server::new();
        let first_page: Vec<String> = (0..100)
            .map(|index| {
                format!(
                    r#"{{"sha":"{index:040}","commit":{{"message":"feat: change {index}"}},"parents":[{{}}]}}"#
                )
            })
            .collect();
        let _first = server
            .mock("GET", "/repos/acme/demo/compare/v0.1.0...headsha?per_page=100&page=1")
            .expect(1)
            .with_status(200)
            .with_body(format!(r#"{{"total_commits":101,"commits":[{}]}}"#, first_page.join(",")))
            .create();
        let _second = server
            .mock("GET", "/repos/acme/demo/compare/v0.1.0...headsha?per_page=100&page=2")
            .expect(1)
            .with_status(200)
            .with_body(
                r#"{"total_commits":101,"commits":[{"sha":"mergesha","commit":{"message":"Merge pull request #1"},"parents":[{},{}]}]}"#,
            )
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let range = client
            .compare_commits("acme", "demo", "v0.1.0", "headsha", 5)
            .expect("compare commits");

        assert_eq!(range.commits.len(), 101);
        assert!(!range.truncated);
        assert!(!range.commits[0].is_merge);
        assert!(range.commits[100].is_merge);
        assert_eq!(range.commits[100].sha, "mergesha");
    }

    #[test]
    fn compare_commits_marks_truncation_at_the_page_cap() {
        let mut server = Server::new();
        let first_page: Vec<String> = (0..100)
            .map(|index| {
                format!(r#"{{"sha":"{index:040}","commit":{{"message":"fix: {index}"}},"parents":[{{}}]}}"#)
            })
            .collect();
        let _first = server
            .mock("GET", "/repos/acme/demo/compare/v0.1.0...headsha?per_page=100&page=1")
            .expect(1)
            .with_status(200)
            .with_body(format!(r#"{{"total_commits":150,"commits":[{}]}}"#, first_page.join(",")))
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let range = client
            .compare_commits("acme", "demo", "v0.1.0", "headsha", 1)
            .expect("compare commits");

        assert_eq!(range.commits.len(), 100);
        assert!(range.truncated);
    }

    #[test]
    fn compare_commits_stops_when_pages_run_dry() {
        let mut server = Server::new();
        let first_page: Vec<String> = (0..100)
            .map(|index| {
                format!(
                    r#"{{"sha":"{index:040}","commit":{{"message":"fix: {index}"}},"parents":[{{}}]}}"#
                )
            })
            .collect();
        let _first = server
            .mock("GET", "/repos/acme/demo/compare/v0.1.0...headsha?per_page=100&page=1")
            .expect(1)
            .with_status(200)
            .with_body(format!(r#"{{"total_commits":300,"commits":[{}]}}"#, first_page.join(",")))
            .create();
        let _second = server
            .mock("GET", "/repos/acme/demo/compare/v0.1.0...headsha?per_page=100&page=2")
            .expect(1)
            .with_status(200)
            .with_body(r#"{"total_commits":300,"commits":[]}"#)
            .create();
        let _third = server
            .mock("GET", "/repos/acme/demo/compare/v0.1.0...headsha?per_page=100&page=3")
            .expect(0)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let range =
            client.compare_commits("acme", "demo", "v0.1.0", "headsha", 10).expect("compare");

        assert_eq!(range.commits.len(), 100);
        assert!(range.truncated);
    }

    #[test]
    fn list_commits_stops_on_a_short_page() {
        let mut server = Server::new();
        let _first = server
            .mock("GET", "/repos/acme/demo/commits?sha=headsha&per_page=100&page=1")
            .expect(1)
            .with_status(200)
            .with_body(r#"[{"sha":"onlysha","commit":{"message":"feat: initial"},"parents":[]}]"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let range = client.list_commits("acme", "demo", "headsha", 3).expect("list commits");

        assert_eq!(range.commits.len(), 1);
        assert!(!range.truncated);
        assert_eq!(range.commits[0].message, "feat: initial");
    }

    #[test]
    fn create_release_posts_tag_and_returns_url() {
        let mut server = Server::new();
        let _mock = server
            .mock("POST", "/repos/acme/demo/releases")
            .match_body(Matcher::AllOf(vec![
                Matcher::Regex(r#""tag_name":"v1\.2\.3""#.into()),
                Matcher::Regex(r#""target_commitish":"commitsha""#.into()),
                Matcher::Regex(r#""name":"Release v1\.2\.3""#.into()),
            ]))
            .with_status(201)
            .with_body(r#"{"html_url":"https://github.com/acme/demo/releases/tag/v1.2.3"}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let release = client
            .create_release("acme", "demo", "v1.2.3", "Release v1.2.3", "notes", "commitsha")
            .expect("create release");

        assert_eq!(release.url, "https://github.com/acme/demo/releases/tag/v1.2.3");
    }

    #[test]
    fn ensure_token_requires_a_token() {
        let client = GitHubClient::new("https://api.github.com", None).expect("github client");
        let error = client.ensure_token().expect_err("missing token");

        assert!(error.to_string().contains("GitHub token"));
    }

    #[test]
    fn validate_token_scopes_requires_workflow_scope() {
        let mut server = Server::new();
        let _user = server
            .mock("GET", "/user")
            .match_header("authorization", Matcher::Regex("^Bearer\\s+ghp_testtoken$".into()))
            .with_status(200)
            .with_header("x-oauth-scopes", "repo")
            .with_body(r#"{"login":"octocat"}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let error = client.validate_token_scopes().expect_err("missing workflow scope");

        assert!(error.to_string().contains("workflow scope"));
    }

    #[test]
    fn validate_token_scopes_accepts_unauthorized_user_lookup() {
        let mut server = Server::new();
        let user = server
            .mock("GET", "/user")
            .with_status(401)
            .with_body(r#"{"message":"Bad credentials"}"#)
            .create();

        // A token without a recognisable prefix still reaches `/user`; the 401
        // it comes back with must not fail remote PR creation.
        let client = GitHubClient::new(server.url(), Some(String::from("installation-token")))
            .expect("github client");
        client.validate_token_scopes().expect("uninspectable token is accepted");

        user.assert();
    }

    #[test]
    fn validate_token_scopes_accepts_forbidden_user_lookup() {
        let mut server = Server::new();
        let user = server
            .mock("GET", "/user")
            .with_status(403)
            .with_body(r#"{"message":"Resource not accessible by integration"}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("app-token")))
            .expect("github client");
        client.validate_token_scopes().expect("uninspectable token is accepted");

        user.assert();
    }

    #[test]
    fn validate_token_scopes_skips_user_lookup_for_installation_tokens() {
        let mut server = Server::new();
        let user = server.mock("GET", "/user").with_status(401).expect(0).create();

        for token in ["ghs_installationtoken", "github_pat_finegrained"] {
            let client =
                GitHubClient::new(server.url(), Some(String::from(token))).expect("github client");
            client.validate_token_scopes().expect("non-classic token skips scope probing");
        }

        user.assert();
    }

    #[test]
    fn validate_token_scopes_fails_on_unexpected_user_error() {
        let mut server = Server::new();
        let _user = server
            .mock("GET", "/user")
            .with_status(404)
            .with_body(r#"{"message":"Not Found"}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        let error = client.validate_token_scopes().expect_err("unexpected status fails");

        assert!(error.to_string().contains("validate GitHub token scopes"));
    }

    #[test]
    fn validate_token_scopes_accepts_classic_token_with_required_scopes() {
        let mut server = Server::new();
        let _user = server
            .mock("GET", "/user")
            .with_status(200)
            .with_header("x-oauth-scopes", "repo, workflow")
            .with_body(r#"{"login":"octocat"}"#)
            .create();

        let client = GitHubClient::new(server.url(), Some(String::from("ghp_testtoken")))
            .expect("github client");
        client.validate_token_scopes().expect("classic token with scopes");
    }
}
