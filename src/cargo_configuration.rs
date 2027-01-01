//! Finds the packages that the configuration of Cargo names for a checkout and its copy.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Result, bail, ensure};
use toml_edit::{DocumentMut, Item, TableLike};

use crate::resolver::{
    cargo_home, joined, joined_source, named_paths, patch_paths, source_paths, workspace_places,
};

/// A path that a file of the checkout names, and the same one as its copy names it.
pub type Paths = (PathBuf, PathBuf);

/// What the configuration of Cargo says about packages.
#[derive(Debug, Default)]
struct Configured {
    overrides: Vec<Paths>,
    patches: Vec<Paths>,
    /// The directories of package sources, and whether each is a local registry.
    sources: Vec<(Paths, bool)>,
    files: Settings,
}

/// The configurations of Cargo, by the path that it reads.
#[derive(Debug, Default)]
pub struct Settings {
    /// Every place where it looks for one, also if there is none.
    pub all: BTreeSet<PathBuf>,
    /// Those that decide where a package comes from, those that include them, and those that hide
    /// another.
    /// Also the manifests of workspaces that a package in a package source inherits from.
    pub deciding: BTreeSet<PathBuf>,
    /// The manifests in the package sources that Cargo reads from the copy, and those of the
    /// workspaces that they can inherit from.
    packaged: BTreeSet<PathBuf>,
    /// The package sources, as the checkout names them, and whether each is a local registry.
    /// One can be both.
    pub sources: BTreeSet<(PathBuf, bool)>,
}

impl Settings {
    fn add_sources(&mut self, sources: Vec<(Paths, bool)>, roots: Roots<'_>) -> Result<()> {
        for ((named, copied), is_registry) in sources {
            let (manifests, workspaces) = packaged_manifests(&copied);
            let places = packaged_manifests(&named).1;
            roots.ensure_same_workspaces(&places, &workspaces)?;
            self.packaged.extend(manifests.into_iter().chain(workspaces));
            // The packages are compared on their own. Cargo read the workspaces that are there
            for place in places {
                let files = if place.is_file() { &mut self.deciding } else { &mut self.all };
                files.insert(place);
            }
            self.sources.insert((named, is_registry));
        }
        Ok(())
    }

    /// Stop if a package source has one of the `outdated` manifests, which are those in the
    /// checkout that have an updated copy. An absolute path leads there, and so does a home
    /// directory in the checkout.
    pub fn ensure_current(&self, outdated: &BTreeSet<PathBuf>) -> Result<()> {
        let mut packaged = self.packaged.iter().filter_map(|file| file.canonicalize().ok());
        if let Some(file) = packaged.find(|file| outdated.contains(file)) {
            bail!(
                "a package source in the Cargo configuration leads to '{}' and not to its copy with the new versions; name the source with a relative path in `.cargo` of the checkout",
                file.display()
            );
        }
        Ok(())
    }
}

/// A configuration to read, and those that led to it by an include.
struct Included {
    paths: Paths,
    by: Vec<PathBuf>,
}

/// The configuration in a directory of Cargo, where `config` comes before `config.toml`.
fn configuration_in(directory: &Path) -> Option<PathBuf> {
    ["config", "config.toml"]
        .map(|name| directory.join(name))
        .into_iter()
        .find(|file| file.is_file())
}

/// The directories of overrides and patches that Cargo finds from the copy, and the files that
/// it reads for them. It reads the configuration in each directory above a manifest,
/// also outside of the checkout, and the one in its home directory.
pub fn check_configurations(
    repo_root: &Path,
    copy: &Path,
    manifests: &[PathBuf],
) -> Result<(Vec<Paths>, Settings)> {
    let roots = Roots { checkout: repo_root, copy };
    let directories = manifests.iter().flat_map(|manifest| manifest.ancestors().skip(1));
    let directories = directories.collect::<BTreeSet<_>>();
    let names = ["config", "config.toml"];
    let places = directories
        .iter()
        .map(|directory| directory.join(".cargo"))
        .chain(cargo_home())
        .flat_map(|directory| names.map(|name| directory.join(name)));
    let places = places.collect::<Vec<_>>();
    // With both names in a directory, the first one hides patches in the other
    let selected = places.chunks(names.len()).filter(|both| both.iter().all(|file| file.is_file()));
    let selected = selected.map(|both| both[0].clone()).collect::<Vec<_>>();
    let configurations = directories
        .into_iter()
        .filter_map(|directory| configuration_in(&directory.join(".cargo")))
        .map(|file| {
            // One outside of the checkout is the same for the copy, but can name a package in it
            let copied = file.strip_prefix(repo_root).map(|inside| copy.join(inside));
            (file.clone(), copied.unwrap_or(file))
        })
        .collect();
    let Configured { overrides: mut packages, patches, mut sources, mut files } =
        configured_packages(roots, configurations)?;
    packages.extend(patches);
    if let Some(home) = cargo_home() {
        // Cargo does not read the copy of its home directory if that is in the checkout
        let configuration = configuration_in(&home).map(|file| (file.clone(), file));
        let configured = configured_packages(roots, configuration.into_iter().collect())?;
        packages.extend(configured.overrides);
        files.all.extend(configured.files.all);
        files.deciding.extend(configured.files.deciding);
        // If the home directory is the `.cargo` above every manifest, the same patches and
        // sources in the copy come first. Lists of overrides are joined.
        let above = home.parent().filter(|_| home.ends_with(".cargo"));
        let above = above.and_then(|above| above.canonicalize().ok());
        if !above.is_some_and(|above| manifests.iter().all(|file| file.starts_with(&above))) {
            packages.extend(configured.patches);
            sources.extend(configured.sources);
        }
    }
    files.all.extend(places);
    files.deciding.extend(selected);
    files.add_sources(sources, roots)?;
    Ok((packages, files))
}

/// The manifests that Cargo reads in the directory of a package source, and every place of a
/// workspace for those that inherit from one: the named one, or the directories above.
fn packaged_manifests(source: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let entries = fs::read_dir(source).into_iter().flatten().filter_map(Result::ok);
    // Cargo leaves out hidden directories
    let packages = entries.filter(|entry| !entry.file_name().as_encoded_bytes().starts_with(b"."));
    let (mut manifests, mut places) = (Vec::new(), Vec::new());
    for package in packages.map(|package| package.path()) {
        let manifest = package.join("Cargo.toml");
        let Ok(text) = fs::read_to_string(&manifest) else { continue };
        let document = text.parse::<DocumentMut>().unwrap_or_default();
        places.extend(workspace_places(&package, &document));
        manifests.push(manifest);
    }
    (manifests, places)
}

/// Whether a configuration says where a package comes from. Others, such as one with the token
/// of a registry, can be private.
fn is_deciding(document: &DocumentMut) -> bool {
    let registries = document.get("registries").and_then(Item::as_table_like);
    let mut registries = registries.into_iter().flat_map(TableLike::iter);
    ["paths", "patch", "source"].iter().any(|key| document.contains_key(key))
        || registries.any(|(_, registry)| registry.get("index").is_some())
}

/// Whether Cargo gets the same paths from a configuration if it finds that by another name. They
/// start from there, and not from where a link leads. Included files only have to be the same.
pub fn is_same_from(file: &Path, other_name: &Path) -> bool {
    // Nothing is in the directory of a file
    let roots = Roots { checkout: file, copy: file };
    configured_packages(roots, vec![(file.to_path_buf(), other_name.to_path_buf())]).is_ok()
}

/// The directories of the checkout and its copy.
#[derive(Clone, Copy)]
struct Roots<'a> {
    checkout: &'a Path,
    copy: &'a Path,
}

impl Roots<'_> {
    /// Whether two paths, as Cargo names them from the checkout and from its copy, lead to the
    /// same file or directory. Nothing is the same as nothing.
    fn is_same_place(self, paths: [&Path; 2]) -> bool {
        let [named, copied] = paths.map(|path| path.canonicalize().ok());
        let inside = || {
            let copied = copied.as_ref()?.strip_prefix(self.copy.canonicalize().ok()?).ok()?;
            Some(copied == named.as_ref()?.strip_prefix(self.checkout).ok()?)
        };
        named == copied || inside() == Some(true)
    }

    /// Whether they also do so by the same path. Cargo looks for a workspace in each directory
    /// of the path to a package, and a relative path out of the copy can have others.
    fn is_same_path(self, [named, copied]: [&Path; 2]) -> bool {
        self.is_same_place([named, copied])
            && named == self.in_checkout(copied)
            && joined(Path::new(""), named) == self.in_checkout(&joined(Path::new(""), copied))
    }

    /// The path in the checkout for one in the copy. Others stay as they are.
    fn in_checkout(self, path: &Path) -> PathBuf {
        let inside = path.strip_prefix(self.copy).map(|inside| self.checkout.join(inside));
        inside.unwrap_or_else(|_| path.to_path_buf())
    }

    /// Stop if a package in a source could inherit from another workspace in the copy, which are
    /// at these places.
    fn ensure_same_workspaces(self, named: &[PathBuf], copied: &[PathBuf]) -> Result<()> {
        let existing = |places: &[PathBuf]| {
            let places = places.iter().filter(|place| place.is_file());
            let places = places.map(|place| self.in_checkout(&joined(Path::new(""), place)));
            places.collect::<BTreeSet<_>>()
        };
        if let Some(place) = existing(named).symmetric_difference(&existing(copied)).next() {
            bail!(
                "a package of a source in the Cargo configuration can inherit from '{}' in only one of the checkout and its copy",
                place.display()
            );
        }
        Ok(())
    }
}

/// The overrides and the patches of configurations, and of the files that they include. Each
/// comes with the path that Cargo reads from the copy.
/// Stop if the copy does not have a file or directory which the original names, or leads to
/// another one: Cargo says nothing if an optional include or the path of an override is missing,
/// and could then use another source than in the checkout.
fn configured_packages(roots: Roots<'_>, files: Vec<Paths>) -> Result<Configured> {
    let mut configured = Configured::default();
    let mut files =
        files.into_iter().map(|paths| Included { paths, by: Vec::new() }).collect::<Vec<_>>();
    while let Some(Included { paths: (file, copied), mut by }) = files.pop() {
        // Cargo reports a file that it cannot read
        let Some(document) =
            fs::read_to_string(&file).ok().and_then(|text| text.parse::<DocumentMut>().ok())
        else {
            continue;
        };
        // Cargo reports a file that includes itself
        if by.contains(&file) {
            continue;
        }
        configured.files.all.insert(file.clone());
        let pairs_of = |join: fn(&Path, &Path) -> PathBuf, levels: usize, names: Vec<String>| {
            let pair_of = |name: String| {
                // Cargo reads paths in a linked file from where the link is
                let [named, copied] = [&file, &copied].map(|file| {
                    join(file.ancestors().nth(levels).unwrap_or(file), Path::new(&name))
                });
                let paths: [&Path; 2] = [&named, &copied];
                let is_include = levels == 1;
                let is_same =
                    if is_include { roots.is_same_place(paths) } else { roots.is_same_path(paths) };
                ensure!(
                    is_same,
                    "the Cargo configuration '{}' names '{name}', which a copy of the checkout does not have",
                    file.display()
                );
                Ok((named, copied))
            };
            names.into_iter().map(pair_of).collect::<Result<Vec<_>>>()
        };
        // Paths of packages start from the directory above the one of the file
        let includes = pairs_of(joined, 1, named_paths(document.get("include")))?;
        configured.overrides.extend(pairs_of(joined, 2, named_paths(document.get("paths")))?);
        configured.patches.extend(pairs_of(joined, 2, patch_paths(&document))?);
        for (kind, is_registry) in [("directory", false), ("local-registry", true)] {
            let sources = pairs_of(joined_source, 2, source_paths(&document, kind))?;
            configured.sources.extend(sources.into_iter().map(|paths| (paths, is_registry)));
        }
        configured.files.all.extend(includes.iter().map(|(named, _)| named.clone()));
        by.push(file);
        if is_deciding(&document) {
            configured.files.deciding.extend(by.iter().cloned());
        }
        files.extend(includes.into_iter().map(|paths| Included { paths, by: by.clone() }));
    }
    Ok(configured)
}
