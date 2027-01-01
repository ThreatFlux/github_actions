//! Finds the packages that the configuration of Cargo names for a checkout and its copy.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Result, ensure};
use toml_edit::DocumentMut;

use crate::resolver::{cargo_home, joined, named_paths, patch_paths};

/// A path that a file of the checkout names, and the same one as its copy names it.
pub type Paths = (PathBuf, PathBuf);

/// What the configuration of Cargo says about packages.
#[derive(Debug, Default)]
struct Configured {
    overrides: Vec<Paths>,
    patches: Vec<Paths>,
    files: Settings,
}

/// The files of the checkout with settings of Cargo.
#[derive(Debug, Default)]
pub struct Settings {
    pub all: BTreeSet<PathBuf>,
    /// Those with patches or overrides, and those that include them.
    pub deciding: BTreeSet<PathBuf>,
    /// Places where Cargo looks for one and finds none.
    pub absent: BTreeSet<PathBuf>,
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

/// The directories of overrides and patches that Cargo finds from the copy, and the files of
/// the checkout that it reads for them. It reads the configuration in each directory above a manifest,
/// also outside of the checkout, and the one in its home directory.
pub fn check_configurations(
    repo_root: &Path,
    copy: &Path,
    manifests: &[PathBuf],
) -> Result<(Vec<Paths>, Settings)> {
    let directories = manifests.iter().flat_map(|manifest| manifest.ancestors().skip(1));
    let directories = directories.collect::<BTreeSet<_>>();
    let names = ["config", "config.toml"];
    let places = directories
        .iter()
        .flat_map(|directory| names.map(|name| directory.join(".cargo").join(name)));
    let absent = places.filter(|file| !file.exists()).collect::<Vec<_>>();
    let configurations = directories
        .into_iter()
        .filter_map(|directory| configuration_in(&directory.join(".cargo")))
        .map(|file| {
            // One outside of the checkout is the same for the copy, but can name a package in it
            let copied = file.strip_prefix(repo_root).map(|inside| copy.join(inside));
            (file.clone(), copied.unwrap_or(file))
        })
        .collect();
    let Configured { overrides: mut packages, patches, mut files } =
        configured_packages(copy, configurations)?;
    packages.extend(patches);
    if let Some(home) = cargo_home() {
        // Cargo does not read the copy of its home directory if that is in the checkout
        let configuration = configuration_in(&home).map(|file| (file.clone(), file));
        let configured = configured_packages(copy, configuration.into_iter().collect())?;
        packages.extend(configured.overrides);
        files.all.extend(configured.files.all);
        files.deciding.extend(configured.files.deciding);
        files.absent.extend(configured.files.absent);
        // If the home directory is the `.cargo` above every manifest, the same patches in the
        // copy come first. Lists of overrides are joined.
        let above = home.parent().filter(|_| home.ends_with(".cargo"));
        let above = above.and_then(|above| above.canonicalize().ok());
        if !above.is_some_and(|above| manifests.iter().all(|file| file.starts_with(&above))) {
            packages.extend(configured.patches);
        }
    }
    let in_checkout = |files: BTreeSet<PathBuf>| {
        let files = files.into_iter().filter_map(|file| file.canonicalize().ok());
        files.filter(|file| file.starts_with(repo_root)).collect()
    };
    let (all, deciding) = (in_checkout(files.all), in_checkout(files.deciding));
    let absent = files.absent.into_iter().chain(absent);
    let absent = absent.filter(|file| file.starts_with(repo_root)).collect();
    Ok((packages, Settings { all, deciding, absent }))
}

/// The overrides and the patches of configurations, and of the files that they include. Each
/// comes with the path that Cargo reads from the copy. Stop if that does not have a file or
/// directory which the original names, or leads to another one: Cargo says nothing if an
/// optional include or the path of an override is missing, and could then use another source
/// than in the checkout.
fn configured_packages(copy: &Path, files: Vec<Paths>) -> Result<Configured> {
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
        let pairs_of = |levels: usize, names: Vec<String>| {
            let pair_of = |name: String| {
                // Cargo reads paths in a linked file from where the link is
                let [named, copied] = [&file, &copied].map(|file| {
                    joined(file.ancestors().nth(levels).unwrap_or(file), Path::new(&name))
                });
                let is_same = if copied.starts_with(copy) {
                    copied.exists() || !named.exists()
                } else {
                    copied.canonicalize().ok() == named.canonicalize().ok()
                };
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
        let includes = pairs_of(1, named_paths(document.get("include")))?;
        configured.overrides.extend(pairs_of(2, named_paths(document.get("paths")))?);
        configured.patches.extend(pairs_of(2, patch_paths(&document))?);
        let missing = includes.iter().filter(|(named, _)| !named.exists());
        configured.files.absent.extend(missing.map(|(named, _)| named.clone()));
        by.push(file);
        if document.contains_key("paths") || document.contains_key("patch") {
            configured.files.deciding.extend(by.iter().cloned());
        }
        files.extend(includes.into_iter().map(|paths| Included { paths, by: by.clone() }));
    }
    Ok(configured)
}
