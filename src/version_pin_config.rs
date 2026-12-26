//! The version pin declarations and their validation.

use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use semver::Version;
use serde::Deserialize;

const CONFIG_SCHEMA: u32 = 1;
pub const VERSION_PLACEHOLDER: &str = "{version}";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub schema: u32,
    #[serde(default, rename = "pin")]
    pub pins: Vec<Pin>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Pin {
    pub name: String,
    pub file: PathBuf,
    /// Name in a `KEY=value` line, with an optional `export`, `ARG` or `ENV`.
    pub key: Option<String>,
    /// Regular expression with a `version` capture group.
    pub pattern: Option<String>,
    pub source: Source,
    #[serde(default)]
    pub track: Track,
    /// Report the pin but never rewrite it.
    #[serde(default)]
    pub report_only: bool,
    pub apt: Option<AptPackage>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Source {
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
pub enum Track {
    /// Stay on the pinned major version.
    #[default]
    Major,
    /// Stay on the pinned major and minor version.
    Minor,
}

impl Track {
    pub const fn allows(self, current: &Version, candidate: &Version) -> bool {
        match self {
            Self::Major => candidate.major == current.major,
            Self::Minor => candidate.major == current.major && candidate.minor == current.minor,
        }
    }
}

/// The apt package a pin installs.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct AptPackage {
    pub repository: String,
    pub suite: String,
    #[serde(default = "default_component")]
    pub component: String,
    pub package: String,
    /// Full package version, with `{version}` for the upstream version.
    #[serde(default = "default_apt_version")]
    pub version: String,
    pub architectures: Vec<String>,
}

fn default_component() -> String {
    String::from("main")
}

fn default_apt_version() -> String {
    String::from(VERSION_PLACEHOLDER)
}

pub fn load_config(path: &Path) -> Result<Config> {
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
        // Published paths turn a backslash into a slash, which can name another file.
        ensure!(
            !pin.file.to_string_lossy().contains('\\'),
            "version pin '{}' has a backslash in its file; separate directories with /",
            pin.name
        );
        ensure!(
            pin.report_only || !pin.file.ends_with("Cargo.toml"),
            "version pin '{}' would edit a Cargo.toml without its lockfile; update dependencies with --cargo, or set report-only",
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
