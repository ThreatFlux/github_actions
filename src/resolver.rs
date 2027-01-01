//! Runs `cargo`, and finds the packages that it reads for a workspace.

use std::{
    collections::BTreeSet,
    fmt,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};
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

/// The home directory as Cargo knows it. It can be a link, and then paths in its
/// configuration start from where the link is.
pub fn cargo_home() -> Option<PathBuf> {
    configured_home().or_else(|| Some(std::env::home_dir()?.join(".cargo")))
}

/// Join paths like Cargo: `..` removes the name before it, also if that is a link.
pub fn joined(directory: &Path, path: &Path) -> PathBuf {
    let mut whole = PathBuf::new();
    for component in directory.join(path).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                whole.pop();
            }
            component => whole.push(component),
        }
    }
    whole
}

/// Join the path of a package source like Cargo, which leaves it to the system: `..` after a link
/// goes up from where that leads. On Windows, it removes the name before it there too.
pub fn joined_source(directory: &Path, path: &Path) -> PathBuf {
    if cfg!(windows) { joined(directory, path) } else { directory.join(path) }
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
    /// `dev` or `build`, and nothing for the others.
    kind: Option<String>,
}

impl Workspace {
    pub fn of(manifest: &Path) -> Result<Self> {
        Self::read(manifest, manifest.parent().context("manifest has no parent directory")?)
    }

    /// Cargo runs in `directory`, which decides on its toolchain and configuration.
    fn read(manifest: &Path, directory: &Path) -> Result<Self> {
        let args = ["--no-deps", "--format-version", "1"];
        let printed = run_cargo("metadata", &args, manifest, directory)?;
        serde_json::from_str(&printed).context("failed to read the output of cargo metadata")
    }

    /// Refresh the lockfile. `resolver.lockfile-path` can name one in another place, such as
    /// the checkout, so this sets it to the one of this workspace.
    pub fn update(&self) -> Result<()> {
        let lockfile = self.root.join("Cargo.lock");
        let lockfile = Value::from(lockfile.to_str().context("the path is not UTF-8")?);
        let setting = format!("resolver.lockfile-path = {lockfile}");
        let manifest = self.root.join("Cargo.toml");
        let args = ["--workspace", "--config", &setting];
        run_cargo("update", &args, &manifest, &self.root).map(drop)
    }

    /// The manifests that Cargo reads for the lockfile, by the path that it knows. Stop if one of them is `outdated`,
    /// which are those in the checkout that have an updated copy. An absolute path leads there,
    /// and so can a package outside of the checkout. `directories` are the packages that the
    /// configuration names.
    pub fn manifests(
        &self,
        outdated: &BTreeSet<PathBuf>,
        mut directories: Vec<PathBuf>,
    ) -> Result<BTreeSet<PathBuf>> {
        let manifest = self.root.join("Cargo.toml");
        let text = std::fs::read_to_string(&manifest)?;
        let patches = text.parse::<DocumentMut>().map(|root| patch_paths(&root))?;
        directories.extend(patches.iter().map(|path| joined(&self.root, Path::new(path))));
        directories.extend(self.packages.iter().flat_map(|package| package.paths(true)));
        // By the path that Cargo knows: relative ones in a linked package start from the link
        let mut seen = self
            .packages
            .iter()
            .map(|package| package.manifest_path.clone())
            .collect::<BTreeSet<_>>();
        let mut files = seen.clone();
        files.insert(manifest);
        while let Some(directory) = directories.pop() {
            let manifest = directory.join("Cargo.toml");
            // Cargo reports a package that is not there
            if manifest.exists() && seen.insert(manifest.clone()) {
                files.insert(manifest.clone());
                let (workspace, dependencies) = self.dependencies_of(&manifest)?;
                files.extend(workspace);
                directories.extend(dependencies);
            }
        }
        let real = files.iter().filter_map(|file| file.canonicalize().ok());
        if let Some(file) = real.into_iter().find(|file| outdated.contains(file)) {
            bail!(
                "a dependency, patch or override leads to '{}' and not to its copy with the new versions; use a relative path in a manifest or `.cargo` of the checkout",
                file.display()
            );
        }
        Ok(files)
    }

    /// The directories of the path dependencies of a package that is not in this workspace,
    /// and the manifests of the workspace that it can inherit from, and of those above it.
    fn dependencies_of(&self, manifest: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
        let error = match Self::read(manifest, &self.root) {
            Ok(workspace) => {
                let file = manifest.canonicalize()?;
                let is_this = |package: &&Package| {
                    package.manifest_path.canonicalize().is_ok_and(|path| path == file)
                };
                let package = workspace.packages.iter().find(is_this);
                let paths = package.into_iter().flat_map(|package| package.paths(false)).collect();
                return Ok((vec![workspace.root.join("Cargo.toml")], paths));
            }
            Err(error) => error,
        };
        // Cargo can use a package for the lockfile and still refuse it on its own, for example
        // if the workspace above does not list it
        let directory = manifest.parent().unwrap_or(manifest);
        let document = std::fs::read_to_string(manifest)?.parse::<DocumentMut>().ok();
        let known = document.and_then(|document| {
            Some((path_dependencies(&document)?, workspace_places(directory, &document)))
        });
        let (paths, mut workspaces) = known.ok_or(error).with_context(|| {
            format!("failed to find the dependencies of '{}'", manifest.display())
        })?;
        workspaces.retain(|manifest| manifest.is_file());
        Ok((workspaces, paths.iter().map(|path| joined(directory, Path::new(path))).collect()))
    }
}

impl Package {
    /// The directories of its path dependencies. Cargo uses those for tests only if the
    /// package is in the workspace.
    fn paths(&self, is_in_workspace: bool) -> impl Iterator<Item = PathBuf> + '_ {
        self.dependencies
            .iter()
            .filter(move |dependency| is_in_workspace || dependency.kind.as_deref() != Some("dev"))
            .filter_map(|dependency| dependency.path.clone())
    }
}

/// The names and versions of the packages in a lockfile that have no source, which are those in
/// directories.
pub fn local_packages(lockfile: &str) -> BTreeSet<String> {
    let document = lockfile.parse::<DocumentMut>().unwrap_or_default();
    let packages = document.get("package").and_then(Item::as_array_of_tables);
    packages
        .into_iter()
        .flatten()
        .filter(|package| !package.contains_key("source"))
        .filter_map(|package| {
            let [name, version] = ["name", "version"].map(|key| package.get(key)?.as_str());
            Some(format!("{} {}", name?, version?))
        })
        .collect()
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

/// The directories of the package sources in a configuration that are of this kind, which is
/// `directory` or `local-registry`.
pub fn source_paths(document: &DocumentMut, kind: &str) -> Vec<String> {
    let sources = document.get("source").and_then(Item::as_table_like);
    let sources = sources.into_iter().flat_map(|sources| sources.iter().map(|(_, source)| source));
    sources
        .filter_map(Item::as_table_like)
        .filter_map(|source| source.get(kind)?.as_str().map(str::to_owned))
        .collect()
}

/// The paths of the dependencies in a manifest, without those for tests. Nothing if one is
/// inherited from a workspace.
fn path_dependencies(manifest: &DocumentMut) -> Option<Vec<String>> {
    let targets = manifest.get("target").and_then(Item::as_table_like);
    let targets =
        targets.into_iter().flat_map(|all| all.iter().filter_map(|(_, one)| one.as_table_like()));
    let mut paths = Vec::new();
    for table in std::iter::once(manifest.as_table() as &dyn TableLike).chain(targets) {
        for kind in ["dependencies", "build-dependencies", "build_dependencies"] {
            let dependencies = table.get(kind).and_then(Item::as_table_like);
            for (_, dependency) in dependencies.into_iter().flat_map(TableLike::iter) {
                let Some(dependency) = dependency.as_table_like() else { continue };
                if dependency.contains_key("workspace") {
                    return None;
                }
                paths.extend(dependency.get("path").and_then(Item::as_str).map(str::to_owned));
            }
        }
    }
    Some(paths)
}

/// Where Cargo looks for the manifest of the workspace that a package inherits from: where the
/// package says, or in each directory above up to the first workspace or the first package that
/// names one. Nowhere if it inherits nothing, or only its lints, which do not matter for a
/// lockfile.
pub fn workspace_places(package: &Path, document: &DocumentMut) -> Vec<PathBuf> {
    let mut tables = document.iter().filter(|(name, _)| *name != "lints");
    if !tables.any(|(_, item)| item.as_table_like().is_some_and(inherits)) {
        return Vec::new();
    }
    if let Some(root) = named_workspace(package, document) {
        return vec![root];
    }
    let mut places = Vec::new();
    for directory in package.ancestors().skip(1) {
        let manifest = directory.join("Cargo.toml");
        let text = std::fs::read_to_string(&manifest).unwrap_or_default();
        places.push(manifest);
        let document = text.parse::<DocumentMut>().unwrap_or_default();
        // Cargo goes to the workspace that a package above names, also for this package
        if let Some(root) = named_workspace(directory, &document) {
            places.push(root);
            break;
        }
        let workspace = document.get("workspace").and_then(Item::as_table_like);
        // One with exclusions can leave this package out, and then Cargo looks further
        if workspace.is_some_and(|workspace| !workspace.contains_key("exclude")) {
            break;
        }
    }
    places
}

/// The manifest of the workspace that the package in a directory names.
fn named_workspace(package: &Path, document: &DocumentMut) -> Option<PathBuf> {
    // Older manifests can have the other name
    let details = document.get("package").or_else(|| document.get("project"))?;
    let named = details.get("workspace")?.as_str()?;
    Some(joined(package, Path::new(named)).join("Cargo.toml"))
}

/// Whether something in a table of a manifest comes from a workspace.
fn inherits(table: &dyn TableLike) -> bool {
    table.iter().any(|(name, item)| {
        name == "workspace" && item.as_bool() == Some(true)
            || item.as_table_like().is_some_and(inherits)
    })
}

fn run_cargo(command: &str, args: &[&str], manifest: &Path, directory: &Path) -> Result<String> {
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
