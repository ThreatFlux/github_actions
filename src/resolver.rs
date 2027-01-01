//! Runs `cargo`, and finds the packages that it reads for a workspace.

use std::{
    collections::BTreeSet,
    fmt,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use toml_edit::{DocumentMut, Item, TableLike, Value};

/// Why Cargo cannot refresh anything.
#[derive(Debug)]
pub enum CargoProblem {
    Missing,
    /// It is there and fails, for example because its toolchain is not installed.
    Failed(String),
}

impl std::error::Error for CargoProblem {}

impl fmt::Display for CargoProblem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => formatter.write_str("`cargo` could not be run"),
            Self::Failed(reason) => formatter.write_str(reason),
        }
    }
}

/// The home directory in `CARGO_HOME`. Cargo starts a relative one from the directory where
/// it runs, so this starts it from the one where the user ran this program.
fn configured_home() -> Option<PathBuf> {
    let home = std::env::var_os("CARGO_HOME").filter(|home| !home.is_empty())?;
    std::path::absolute(home).ok()
}

pub fn cargo_home() -> Option<PathBuf> {
    let home = configured_home().or_else(|| Some(std::env::home_dir()?.join(".cargo")));
    home?.canonicalize().ok()
}

fn cargo_in(directory: &Path) -> Command {
    let mut cargo = Command::new("cargo");
    cargo.current_dir(directory);
    if let Some(home) = configured_home() {
        cargo.env("CARGO_HOME", home);
    }
    cargo
}

pub fn check_cargo(directory: &Path) -> Result<(), CargoProblem> {
    let output =
        cargo_in(directory).arg("--version").output().map_err(|error| match error.kind() {
            ErrorKind::NotFound => CargoProblem::Missing,
            _ => CargoProblem::Failed(format!("`cargo` could not be started: {error}")),
        })?;
    if output.status.success() {
        return Ok(());
    }
    // The first line says what is wrong, and the others can be long
    let printed = String::from_utf8_lossy(&output.stderr);
    let line = printed.lines().map(str::trim).find(|line| !line.is_empty());
    let reason = line.map_or_else(|| output.status.to_string(), str::to_owned);
    Err(CargoProblem::Failed(format!("`cargo --version` failed: {reason}")))
}

/// The part of `cargo metadata` that this needs. Without the dependencies of the
/// workspace, Cargo downloads nothing and writes no lockfile.
#[derive(Debug, Deserialize)]
pub struct Workspace {
    #[serde(rename = "workspace_root")]
    pub root: PathBuf,
    packages: Vec<Package>,
}

#[derive(Debug, Deserialize)]
struct Package {
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
}

#[derive(Debug, Deserialize)]
struct Dependency {
    path: Option<PathBuf>,
}

impl Workspace {
    pub fn of(manifest: &Path) -> Result<Self> {
        let printed = run_cargo("metadata", &["--no-deps", "--format-version", "1"], manifest)?;
        serde_json::from_str(&printed).context("failed to read the output of cargo metadata")
    }

    /// Refresh the lockfile. `resolver.lockfile-path` can name one in another place, such as
    /// the checkout, so this sets it to the one of this workspace.
    pub fn update(&self) -> Result<()> {
        let lockfile = self.root.join("Cargo.lock");
        let lockfile = Value::from(lockfile.to_str().context("the path is not UTF-8")?);
        let setting = format!("resolver.lockfile-path = {lockfile}");
        let manifest = self.root.join("Cargo.toml");
        run_cargo("update", &["--workspace", "--config", &setting], &manifest).map(drop)
    }

    /// Stop if Cargo would read one of the `outdated` manifests, which are those in the
    /// checkout that have an updated copy. An absolute path leads there, and so can a package
    /// outside of the checkout. `others` are directories that the configuration names.
    pub fn ensure_current(&self, outdated: &BTreeSet<PathBuf>, others: &[PathBuf]) -> Result<()> {
        let manifest = self.root.join("Cargo.toml");
        let text = std::fs::read_to_string(&manifest)?;
        let patches = text.parse::<DocumentMut>().map(|root| patch_paths(&root))?;
        let mut directories = others.to_vec();
        directories.extend(patches.iter().map(|path| self.root.join(path)));
        directories.extend(self.packages.iter().flat_map(Package::paths));
        let mut seen = self
            .packages
            .iter()
            .filter_map(|package| package.manifest_path.canonicalize().ok())
            .collect::<BTreeSet<_>>();
        while let Some(directory) = directories.pop() {
            // Cargo reports a package that is not there
            let Ok(manifest) = directory.join("Cargo.toml").canonicalize() else {
                continue;
            };
            ensure!(
                !outdated.contains(&manifest),
                "a dependency, patch or override leads to '{}' and not to its copy with the new versions; use a relative path in a manifest or `.cargo` of the checkout",
                manifest.display()
            );
            if seen.insert(manifest.clone())
                && let Ok(workspace) = Self::of(&manifest)
            {
                let is_this = |package: &&Package| {
                    package.manifest_path.canonicalize().is_ok_and(|path| path == manifest)
                };
                let package = workspace.packages.iter().find(is_this);
                directories.extend(package.into_iter().flat_map(Package::paths));
            }
        }
        Ok(())
    }
}

impl Package {
    fn paths(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.dependencies.iter().filter_map(|dependency| dependency.path.clone())
    }
}

/// The paths in a list of strings or of tables with a `path`.
pub fn named_paths(list: Option<&Item>) -> Vec<String> {
    let path_of = |table: &dyn TableLike| table.get("path")?.as_str().map(str::to_owned);
    match list {
        Some(Item::Value(Value::Array(list))) => list
            .iter()
            .filter_map(|value| match value {
                Value::InlineTable(table) => path_of(table),
                value => value.as_str().map(str::to_owned),
            })
            .collect(),
        Some(Item::ArrayOfTables(tables)) => tables.iter().filter_map(|t| path_of(t)).collect(),
        _ => Vec::new(),
    }
}

/// The paths of the packages in `[patch]` and `[replace]`.
pub fn patch_paths(document: &DocumentMut) -> Vec<String> {
    let sources = document.get("patch").and_then(Item::as_table_like);
    let sources = sources.into_iter().flat_map(|patch| patch.iter().map(|(_, source)| source));
    sources
        .chain(document.get("replace"))
        .filter_map(Item::as_table_like)
        .flat_map(|source| source.iter().map(|(_, package)| package))
        .filter_map(|package| package.as_table_like()?.get("path")?.as_str().map(str::to_owned))
        .collect()
}

fn run_cargo(command: &str, args: &[&str], manifest: &Path) -> Result<String> {
    let directory = manifest.parent().context("manifest has no parent directory")?;
    let output = cargo_in(directory)
        .args([command, "--color", "never", "--manifest-path"])
        .arg(manifest)
        .args(args)
        .output()
        .context("failed to run it")?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    String::from_utf8(output.stdout).context("the output of cargo is not UTF-8")
}
