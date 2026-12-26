//! Read-only lookup of the package versions an apt repository indexes.
//!
//! The lookup answers one question: does a repository still list a version for
//! an architecture? It installs nothing and trusts no package bytes, so it does
//! not verify the repository signature. Installers must still do that.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use flate2::read::MultiGzDecoder;
use reqwest::{
    blocking::{Client, Response},
    header::{HeaderMap, HeaderValue, USER_AGENT},
};

use crate::crates_io::{calculate_backoff, should_retry_response, sleep_for_retry};

/// Upper bound for one decompressed index, well above the largest distribution.
const MAX_INDEX_BYTES: u64 = 512 * 1024 * 1024;

/// Versions of every package in one `Packages` index.
type PackageIndex = BTreeMap<String, BTreeSet<String>>;

#[derive(Debug, Clone)]
pub struct AptClient {
    client: Client,
    max_retries: u32,
    retry_delay: Duration,
    max_retry_delay: Duration,
}

impl AptClient {
    pub fn new() -> Result<Self> {
        Self::with_retries(3, Duration::from_secs(1))
    }

    pub fn with_retries(max_retries: u32, retry_delay: Duration) -> Result<Self> {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static("github-actions-maintainer"));
        let client = Client::builder()
            .default_headers(headers)
            .timeout(Duration::from_mins(2))
            .build()
            .context("failed to build apt repository HTTP client")?;
        Ok(Self { client, max_retries, retry_delay, max_retry_delay: Duration::from_secs(30) })
    }

    /// Fetch `dists/<suite>/<component>/binary-<architecture>/Packages.gz`.
    ///
    /// Any failure is an error, including a missing index: it never means that
    /// a package is absent.
    pub(crate) fn package_index(
        &self,
        repository: &str,
        suite: &str,
        component: &str,
        architecture: &str,
    ) -> Result<PackageIndex> {
        let url = format!(
            "{}/dists/{suite}/{component}/binary-{architecture}/Packages.gz",
            repository.trim_end_matches('/')
        );
        let body = self
            .get(&url)?
            .bytes()
            .with_context(|| format!("failed to read apt package index {url}"))?;
        let mut contents = String::new();
        let read = MultiGzDecoder::new(body.as_ref())
            .take(MAX_INDEX_BYTES)
            .read_to_string(&mut contents)
            .with_context(|| format!("failed to decode apt package index {url}"))?;
        ensure!((read as u64) < MAX_INDEX_BYTES, "apt package index {url} is too large");
        Ok(parse_package_index(&contents))
    }

    fn get(&self, url: &str) -> Result<Response> {
        let mut attempt = 0u32;
        loop {
            match self.client.get(url).send() {
                Ok(response) if response.status().is_success() => return Ok(response),
                Ok(response) if should_retry_response(&response) && attempt < self.max_retries => {
                    sleep_for_retry(
                        response.headers(),
                        attempt,
                        self.retry_delay,
                        self.max_retry_delay,
                    );
                }
                Ok(response) => {
                    bail!("fetch apt package index {url}: server returned {}", response.status())
                }
                Err(error)
                    if (error.is_timeout() || error.is_connect()) && attempt < self.max_retries =>
                {
                    thread::sleep(calculate_backoff(
                        self.retry_delay,
                        self.max_retry_delay,
                        attempt,
                    ));
                }
                Err(error) => {
                    return Err(error).with_context(|| format!("fetch apt package index {url}"));
                }
            }
            attempt += 1;
        }
    }
}

fn parse_package_index(contents: &str) -> PackageIndex {
    let mut index = PackageIndex::new();
    let mut package = None;
    for line in contents.lines() {
        if line.trim().is_empty() {
            package = None;
        } else if let Some(name) = line.strip_prefix("Package:") {
            package = Some(name.trim().to_owned());
        } else if let Some(version) = line.strip_prefix("Version:")
            && let Some(name) = &package
        {
            index.entry(name.clone()).or_default().insert(version.trim().to_owned());
        }
    }
    index
}

#[cfg(test)]
mod tests {
    use super::parse_package_index;

    #[test]
    fn package_index_keeps_every_version_and_ignores_similar_names() {
        let index = parse_package_index(
            "Package: demo\nVersion: 1:1.2.0-1\nDescription: Package: other\n\nPackage: demo-dbg\nVersion: 9\n\nPackage: demo\nVersion: 1:1.3.0-1\n",
        );

        assert_eq!(
            index["demo"].iter().map(String::as_str).collect::<Vec<_>>(),
            ["1:1.2.0-1", "1:1.3.0-1"]
        );
        assert_eq!(index.len(), 2);
    }
}
