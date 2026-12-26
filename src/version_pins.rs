//! Declared version pins: versions written by hand in files that no package
//! manager describes, such as `.env` files, Dockerfile arguments and catalogs.
//!
//! A small TOML file names each pin, where it is written, and which upstream
//! source decides whether it is current. A pin whose lookup fails is reported
//! as a failure and never as current.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    ops::Range,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use regex::Regex;
use semver::Version;
use serde::Deserialize;

use crate::{
    apt::AptClient,
    crates_io::CratesIoClient,
    github::{GitHubClient, parse_version_tag},
    model::{FileUpdate, UpdateChange, UpdateChangeKind},
    update::UpdateMode,
};

const CONFIG_SCHEMA: u32 = 1;
const VERSION_PLACEHOLDER: &str = "{version}";
const MAX_TAG_PAGES: u32 = 10;
/// GitHub lists at most 10,000 releases.
const MAX_RELEASE_PAGES: u32 = 100;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    schema: u32,
    #[serde(default, rename = "pin")]
    pins: Vec<Pin>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct Pin {
    name: String,
    file: PathBuf,
    /// Name in a `KEY=value` line, with an optional `export`, `ARG` or `ENV`.
    key: Option<String>,
    /// Regular expression with a `version` capture group.
    pattern: Option<String>,
    source: Source,
    #[serde(default)]
    track: Track,
    /// Report the pin but never rewrite it.
    #[serde(default)]
    report_only: bool,
    apt: Option<AptPackage>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
enum Source {
    #[serde(rename_all = "kebab-case")]
    GithubReleases {
        repository: String,
        #[serde(default = "default_tag_prefix")]
        tag_prefix: String,
    },
    #[serde(rename_all = "kebab-case")]
    GithubTags {
        repository: String,
        #[serde(default = "default_tag_prefix")]
        tag_prefix: String,
    },
    CratesIo {
        #[serde(rename = "crate")]
        name: String,
    },
}

fn default_tag_prefix() -> String {
    String::from("v")
}

/// How far a pin may move from the version it holds.
#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Track {
    /// Stay on the pinned major version.
    #[default]
    Major,
    /// Stay on the pinned major and minor version.
    Minor,
    /// Follow every stable version.
    Any,
}

impl Track {
    const fn allows(self, current: &Version, candidate: &Version) -> bool {
        match self {
            Self::Any => true,
            Self::Major => candidate.major == current.major,
            Self::Minor => candidate.major == current.major && candidate.minor == current.minor,
        }
    }
}

/// The apt package a pin installs.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct AptPackage {
    repository: String,
    suite: String,
    #[serde(default = "default_component")]
    component: String,
    package: String,
    /// Full package version, with `{version}` for the upstream version.
    #[serde(default = "default_apt_version")]
    version: String,
    architectures: Vec<String>,
}

fn default_component() -> String {
    String::from("main")
}

fn default_apt_version() -> String {
    String::from(VERSION_PLACEHOLDER)
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct VersionPinOptions {
    pub repo_root: PathBuf,
    /// Pin declarations, relative to the repository root.
    pub pins_file: PathBuf,
    pub mode: UpdateMode,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct VersionPinEntry {
    pub name: String,
    pub file: PathBuf,
    pub line_number: usize,
    pub current_version: String,
    /// Newest stable version the pin's `track` allows.
    pub latest_version: String,
    /// Newest stable version outside `track`, when there is one.
    pub newer_line: Option<String>,
    pub update_needed: bool,
    pub report_only: bool,
    /// Architectures whose apt index no longer lists the pinned version.
    pub current_missing_for: Vec<String>,
    /// Architectures whose apt index does not list the latest version yet.
    pub latest_missing_for: Vec<String>,
}

impl VersionPinEntry {
    /// Whether `update` can move this pin.
    #[must_use]
    pub const fn can_update(&self) -> bool {
        self.update_needed && !self.report_only && self.latest_missing_for.is_empty()
    }

    #[must_use]
    pub const fn status_label(&self) -> &'static str {
        if self.update_needed {
            "update-needed"
        } else if self.current_missing_for.is_empty() {
            "current"
        } else {
            "package-missing"
        }
    }

    fn change(&self) -> UpdateChange {
        UpdateChange {
            kind: UpdateChangeKind::VersionPin,
            file: self.file.clone(),
            line_number: Some(self.line_number),
            subject: self.name.clone(),
            from_version: self.current_version.clone(),
            to_version: self.latest_version.clone(),
        }
    }

    fn problem(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.update_needed {
            parts.push(format!("{} is behind {}", self.current_version, self.latest_version));
        }
        if self.report_only && self.update_needed {
            parts.push(String::from("the pin is report-only, so change it by hand"));
        }
        if !self.current_missing_for.is_empty() {
            parts.push(format!(
                "the apt repository no longer lists {} for {}",
                self.current_version,
                self.current_missing_for.join(", ")
            ));
        }
        if !self.latest_missing_for.is_empty() {
            parts.push(format!(
                "the apt repository does not list {} for {} yet",
                self.latest_version,
                self.latest_missing_for.join(", ")
            ));
        }
        (!parts.is_empty()).then(|| format!("{}: {}", self.name, parts.join("; ")))
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct VersionPinFailure {
    pub name: String,
    pub error: String,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct VersionPinReport {
    pub pins_declared: usize,
    pub entries: Vec<VersionPinEntry>,
    /// Pins that could not be checked. They are neither current nor outdated.
    pub failures: Vec<VersionPinFailure>,
    pub changes: Vec<UpdateChange>,
    pub file_updates: Vec<FileUpdate>,
}

impl VersionPinReport {
    /// Everything that keeps the declared pins from being current.
    #[must_use]
    pub fn status_problems(&self) -> Vec<String> {
        self.problems(|_| true)
    }

    /// The problems that remain once the proposed changes are applied.
    #[must_use]
    pub fn unresolved_problems(&self) -> Vec<String> {
        self.problems(|entry| !entry.can_update())
    }

    fn problems(&self, include: impl Fn(&VersionPinEntry) -> bool) -> Vec<String> {
        self.failures
            .iter()
            .map(|failure| format!("{}: lookup failed: {}", failure.name, failure.error))
            .chain(
                self.entries
                    .iter()
                    .filter(|entry| include(entry))
                    .filter_map(VersionPinEntry::problem),
            )
            .collect()
    }
}

/// A stable upstream version and its text without the tag prefix.
type StableVersion = (Version, String);

/// Package versions by repository, suite, component and architecture.
type AptIndexes = BTreeMap<[String; 4], BTreeMap<String, BTreeSet<String>>>;

struct PinnedText {
    version: String,
    line_number: usize,
    /// Every place that holds the version, as byte ranges of the unedited file.
    ranges: Vec<Range<usize>>,
}

#[derive(Debug, Clone)]
pub struct VersionPinUpdater {
    github: GitHubClient,
    crates_io: CratesIoClient,
    apt: AptClient,
}

impl VersionPinUpdater {
    #[must_use]
    pub const fn new(github: GitHubClient, crates_io: CratesIoClient, apt: AptClient) -> Self {
        Self { github, crates_io, apt }
    }

    /// Check every declared pin and, in [`UpdateMode::Apply`], rewrite the ones
    /// that can move.
    ///
    /// One failed lookup does not hide the result of the other pins. It is kept
    /// in [`VersionPinReport::failures`], which callers must treat as an error.
    pub fn update(&self, options: &VersionPinOptions) -> Result<VersionPinReport> {
        let config = load_config(&options.repo_root.join(&options.pins_file))?;
        let mut contents = BTreeMap::<PathBuf, String>::new();
        // Find every pin in the unedited files before anything changes, so one
        // pin's new version is never read as another pin's current version.
        let located = config
            .pins
            .iter()
            .map(|pin| locate(pin, read_once(&mut contents, &options.repo_root.join(&pin.file))?))
            .collect::<Vec<Result<PinnedText>>>();
        ensure_no_overlap(&config.pins, &located)?;

        let mut indexes = AptIndexes::new();
        let mut report = VersionPinReport {
            pins_declared: config.pins.len(),
            entries: Vec::new(),
            failures: Vec::new(),
            changes: Vec::new(),
            file_updates: Vec::new(),
        };
        let mut edits = BTreeMap::<PathBuf, Vec<(Range<usize>, String)>>::new();

        for (pin, located) in config.pins.iter().zip(located) {
            let file = options.repo_root.join(&pin.file);
            let checked = located.and_then(|pinned| {
                let entry = self.check(pin, &file, &pinned, &mut indexes)?;
                Ok((pinned, entry))
            });
            match checked {
                Ok((pinned, entry)) => {
                    if entry.can_update() {
                        edits.entry(file).or_default().extend(
                            pinned
                                .ranges
                                .into_iter()
                                .map(|range| (range, entry.latest_version.clone())),
                        );
                        report.changes.push(entry.change());
                    }
                    report.entries.push(entry);
                }
                Err(error) => report.failures.push(VersionPinFailure {
                    name: pin.name.clone(),
                    error: format!("{error:#}"),
                }),
            }
        }

        for (file, edits) in edits {
            let updated_content = apply_edits(&contents[&file], edits);
            if options.mode == UpdateMode::Apply {
                fs::write(&file, &updated_content)
                    .with_context(|| format!("failed to write {}", file.display()))?;
            }
            report.file_updates.push(FileUpdate { file, updated_content });
        }
        Ok(report)
    }

    fn check(
        &self,
        pin: &Pin,
        file: &Path,
        pinned: &PinnedText,
        indexes: &mut AptIndexes,
    ) -> Result<VersionPinEntry> {
        let stable = self.stable_versions(&pin.source)?;
        let choice = choose(pin.track, &pinned.version, &stable)?;
        let mut entry = VersionPinEntry {
            name: pin.name.clone(),
            file: file.to_path_buf(),
            line_number: pinned.line_number,
            current_version: pinned.version.clone(),
            latest_version: choice.latest,
            newer_line: choice.newer_line,
            update_needed: choice.update_needed,
            report_only: pin.report_only,
            current_missing_for: Vec::new(),
            latest_missing_for: Vec::new(),
        };
        if let Some(package) = &pin.apt {
            entry.current_missing_for =
                self.missing_architectures(package, &entry.current_version, indexes)?;
            if entry.update_needed {
                entry.latest_missing_for =
                    self.missing_architectures(package, &entry.latest_version, indexes)?;
            }
        }
        Ok(entry)
    }

    fn stable_versions(&self, source: &Source) -> Result<Vec<StableVersion>> {
        let (names, prefix, origin) = match source {
            Source::CratesIo { name } => {
                (self.crates_io.published_versions(name)?, "", format!("crate {name}"))
            }
            Source::GithubReleases { repository, tag_prefix } => {
                let (owner, name) = split_repository(repository)?;
                let tags = self.github.published_release_tags(owner, name, MAX_RELEASE_PAGES)?;
                (tags, tag_prefix.as_str(), format!("releases of {repository}"))
            }
            Source::GithubTags { repository, tag_prefix } => {
                let (owner, name) = split_repository(repository)?;
                let tags = self.github.list_tags(owner, name, MAX_TAG_PAGES)?;
                // GitHub does not order tags by version, so a cut-off list may
                // lack the newest one.
                ensure!(
                    tags.len() < MAX_TAG_PAGES as usize * 100,
                    "{repository} has too many tags to compare; use github-releases"
                );
                let tags = tags.into_iter().map(|tag| tag.name).collect();
                (tags, tag_prefix.as_str(), format!("tags of {repository}"))
            }
        };
        let versions = names
            .iter()
            .filter_map(|name| {
                let text = name.strip_prefix(prefix)?;
                Some((parse_version_tag(text)?, text.to_owned()))
            })
            .collect::<Vec<_>>();
        ensure!(!versions.is_empty(), "found no stable version in the {origin}");
        Ok(versions)
    }

    fn missing_architectures(
        &self,
        package: &AptPackage,
        version: &str,
        indexes: &mut AptIndexes,
    ) -> Result<Vec<String>> {
        let expected = package.version.replace(VERSION_PLACEHOLDER, version);
        let mut missing = Vec::new();
        for architecture in &package.architectures {
            let key = [&package.repository, &package.suite, &package.component, architecture]
                .map(Clone::clone);
            if !indexes.contains_key(&key) {
                let index = self.apt.package_index(
                    &package.repository,
                    &package.suite,
                    &package.component,
                    architecture,
                )?;
                indexes.insert(key.clone(), index);
            }
            let listed = indexes[&key]
                .get(&package.package)
                .is_some_and(|versions| versions.contains(&expected));
            if !listed {
                missing.push(architecture.clone());
            }
        }
        Ok(missing)
    }
}

struct Choice {
    latest: String,
    newer_line: Option<String>,
    update_needed: bool,
}

/// Pick the newest version the pin may move to.
fn choose(track: Track, pinned: &str, stable: &[StableVersion]) -> Result<Choice> {
    let current =
        parse_version_tag(pinned).ok_or_else(|| anyhow!("'{pinned}' is not a stable version"))?;
    let (latest, text) = stable
        .iter()
        .filter(|(version, _)| track.allows(&current, version))
        .max_by(|(left, _), (right, _)| left.cmp(right))
        .ok_or_else(|| anyhow!("upstream lists no stable version on the line of {pinned}"))?;
    // An upstream list that ends before the pin is incomplete or belongs to
    // another project, so it cannot show that the pin is current.
    ensure!(
        current <= *latest,
        "pinned version {pinned} is newer than every upstream stable version ({text})"
    );
    let newer_line = stable
        .iter()
        .filter(|(version, _)| version > latest)
        .max_by(|(left, _), (right, _)| left.cmp(right))
        .map(|(_, text)| text.clone());
    let update_needed = current < *latest;
    let latest = if !update_needed {
        pinned.to_owned()
    } else if pinned.starts_with('v') && !text.starts_with('v') {
        format!("v{text}")
    } else {
        text.clone()
    };
    Ok(Choice { latest, newer_line, update_needed })
}

fn load_config(path: &Path) -> Result<Config> {
    let text =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    let config: Config = toml_edit::de::from_str(&text)
        .with_context(|| format!("failed to parse {}", path.display()))?;
    ensure!(
        config.schema == CONFIG_SCHEMA,
        "{} uses schema {}, expected {CONFIG_SCHEMA}",
        path.display(),
        config.schema
    );
    ensure!(!config.pins.is_empty(), "{} declares no pins", path.display());

    let mut names = BTreeSet::new();
    for pin in &config.pins {
        ensure!(names.insert(&pin.name), "version pin '{}' is declared twice", pin.name);
        ensure!(
            pin.file.components().all(|part| matches!(part, Component::Normal(_))),
            "version pin '{}' must name a file inside the repository",
            pin.name
        );
        if let Some(package) = &pin.apt {
            ensure!(
                !package.architectures.is_empty(),
                "version pin '{}' lists no apt architectures",
                pin.name
            );
            ensure!(
                package.version.contains(VERSION_PLACEHOLDER),
                "version pin '{}' needs {VERSION_PLACEHOLDER} in its apt version",
                pin.name
            );
        }
    }
    Ok(config)
}

fn split_repository(repository: &str) -> Result<(&str, &str)> {
    repository
        .split_once('/')
        .filter(|(owner, name)| !owner.is_empty() && !name.is_empty() && !name.contains('/'))
        .ok_or_else(|| anyhow!("'{repository}' is not an owner/name repository"))
}

fn read_once<'a>(contents: &'a mut BTreeMap<PathBuf, String>, file: &Path) -> Result<&'a str> {
    if !contents.contains_key(file) {
        let text = fs::read_to_string(file)
            .with_context(|| format!("failed to read {}", file.display()))?;
        contents.insert(file.to_path_buf(), text);
    }
    Ok(&contents[file])
}

fn pin_matcher(pin: &Pin) -> Result<Regex> {
    let expression = match (&pin.key, &pin.pattern) {
        (Some(key), None) => format!(
            r#"(?m)^[ \t]*(?:(?:export|ARG|ENV)[ \t]+)?{}[ \t]*=[ \t]*["']?(?P<version>[^\s"'#]+)"#,
            regex::escape(key)
        ),
        (None, Some(pattern)) => pattern.clone(),
        _ => bail!("set either 'key' or 'pattern'"),
    };
    let matcher = Regex::new(&expression).context("invalid 'pattern'")?;
    ensure!(
        matcher.capture_names().flatten().any(|name| name == "version"),
        "'pattern' needs a (?P<version>...) group"
    );
    Ok(matcher)
}

/// Find the pinned version. Every place the pin matches must hold the same one.
fn locate(pin: &Pin, text: &str) -> Result<PinnedText> {
    let matcher = pin_matcher(pin)?;
    let mut found: Option<PinnedText> = None;
    for captures in matcher.captures_iter(text) {
        let version = captures.name("version").context("the 'version' group did not match")?;
        if let Some(pinned) = &mut found {
            ensure!(
                pinned.version == version.as_str(),
                "{} holds both {} and {}",
                pin.file.display(),
                pinned.version,
                version.as_str()
            );
            pinned.ranges.push(version.range());
        } else {
            found = Some(PinnedText {
                version: version.as_str().to_owned(),
                line_number: text[..version.start()].matches('\n').count() + 1,
                ranges: vec![version.range()],
            });
        }
    }
    found.with_context(|| format!("no match in {}", pin.file.display()))
}

/// Two pins that cover the same text would overwrite each other's version.
fn ensure_no_overlap(pins: &[Pin], located: &[Result<PinnedText>]) -> Result<()> {
    let mut ranges = pins
        .iter()
        .zip(located)
        .filter_map(|(pin, located)| Some((pin, located.as_ref().ok()?)))
        .flat_map(|(pin, pinned)| {
            pinned.ranges.iter().map(move |range| (&pin.file, range.start, range.end, &pin.name))
        })
        .collect::<Vec<_>>();
    ranges.sort();
    for pair in ranges.windows(2) {
        let ((file, _, end, first), (next_file, start, _, second)) = (pair[0], pair[1]);
        ensure!(
            file != next_file || end <= start,
            "version pins '{first}' and '{second}' cover the same text in {}",
            file.display()
        );
    }
    Ok(())
}

/// Replace ranges of `text`. They must not overlap.
fn apply_edits(text: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_by_key(|(range, _)| range.start);
    let mut updated = text.to_owned();
    for (range, version) in edits.into_iter().rev() {
        updated.replace_range(range, &version);
    }
    updated
}

#[cfg(test)]
#[path = "version_pins_tests.rs"]
mod tests;
