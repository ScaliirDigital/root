//! The identity and the logo, shared by several templates.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Component, Path, PathBuf, absolute},
};

use crate::core::{
    engine::is_svg,
    files::{Files, FilesError, RESERVED, VirtualPath, collect},
    invoice::Identity,
    template::TEMPLATE,
};

pub const IDENTITY: &str = "identity.json";
pub const LOGO: &str = "logo.svg";

/// How far a brand may lie above the template directory.
///
/// The engine adds one directory per level to the path of every file, and Typst
/// keeps these paths for the life of the worker.
const MAX_LEVELS: usize = 4;

/// Resolves `.` and `..` by name alone, without a file system. A `..` that leads
/// out of `path` is kept.
fn normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();

    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir if normalized.file_name().is_some() => {
                normalized.pop();
            }
            _ => normalized.push(component),
        }
    }

    normalized
}

/// The path to the brand at `brand`, relative to the template in `directory`.
///
/// Neither has to exist yet. Links above them are followed, but not `brand`
/// itself, so a linked brand keeps its place beside the templates.
///
/// # Errors
///
/// [`FilesError::Brand`] if the template cannot name a brand at that place.
pub fn brand_from(directory: &Path, brand: &Path) -> Result<String, FilesError> {
    let real = |path: &Path| {
        path.ancestors().find_map(|existing| {
            let rest = path.strip_prefix(existing).ok()?;
            Some(normalize(&fs::canonicalize(existing).ok()?.join(rest)))
        })
    };

    let relative = || {
        let template = real(&absolute(directory).ok()?)?;
        let brand = absolute(brand).ok()?;
        let name = brand.file_name()?;
        let root = real(brand.parent()?)?;
        let levels = template.strip_prefix(&root).ok()?.components().count();

        if !(1..=MAX_LEVELS).contains(&levels)
            || template.starts_with(root.join(name))
            || name == RESERVED
        {
            return None;
        }

        Some("../".repeat(levels) + name.to_str()?)
    };

    relative().ok_or_else(|| misplaced(&brand.display().to_string()))
}

/// The path of `brand`, as `template.json` beside `entrypoint` names it, relative
/// to the template directory, such as `../../brand`.
///
/// # Errors
///
/// [`FilesError::Brand`] for a path that does not lead one to [`MAX_LEVELS`]
/// levels above the template directory and then into one directory.
pub(super) fn brand_path(entrypoint: &str, brand: &str) -> Result<VirtualPath, FilesError> {
    let path = normalize(&Path::new(entrypoint).with_file_name(brand));
    let levels = path
        .components()
        .filter(|component| *component == Component::ParentDir)
        .count();

    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| {
            *name != RESERVED
                && (1..=MAX_LEVELS).contains(&levels)
                && path.components().count() == levels + 1
        })
        .map(|name| "../".repeat(levels) + name)
        .ok_or_else(|| misplaced(brand))
}

impl Files {
    /// Adds the brand in `brand`, or else the one at `path` from the template in
    /// `directory`. The template reads it from `path`, which is `None` if it names
    /// no brand.
    ///
    /// # Errors
    ///
    /// [`FilesError::Brand`] if the brand is invalid, or if `brand` is given for
    /// a template without a brand.
    pub fn add_brand(
        &mut self,
        directory: &Path,
        path: Option<&str>,
        brand: Option<&Path>,
    ) -> Result<(), FilesError> {
        match (path, brand) {
            (Some(path), _) => {
                let brand = Self::read_brand(brand.unwrap_or(&directory.join(path)))?;
                self.insert_brand(path, &brand);
                Ok(())
            }
            (None, Some(brand)) => Err(invalid(
                brand,
                format!("the template names no brand: add `brand` to `{TEMPLATE}`"),
            )),
            (None, None) => Ok(()),
        }
    }

    /// Adds a brand that has already been checked at `path`.
    pub fn insert_brand(&mut self, path: &str, brand: &Self) {
        for (name, bytes) in &brand.content {
            self.content.insert(format!("{path}/{name}"), bytes.clone());
        }
    }

    /// Reads the brand in `directory` and checks it completely.
    ///
    /// # Errors
    ///
    /// [`FilesError::Brand`] if the brand is invalid, and the errors of
    /// [`Files::read_dir`].
    pub fn read_brand(directory: &Path) -> Result<Self, FilesError> {
        let entries = fs::read_dir(directory)
            .and_then(Iterator::collect::<io::Result<Vec<_>>>)
            .map_err(|error| invalid(directory, error.to_string()))?;

        // `collect` descends into directories and drops empty ones, so an
        // additional entry has to be refused before it runs.
        for entry in entries {
            let name = entry.file_name();
            let hidden = name.as_encoded_bytes().starts_with(b".");

            if !hidden && ((name != IDENTITY && name != LOGO) || entry.path().is_dir()) {
                return Err(additional(&entry.path()));
            }
        }

        let mut content = BTreeMap::new();
        collect(directory, directory, &mut content)?;

        let brand = Self {
            entrypoint: String::new(),
            content,
        };

        brand.check_brand(directory)?;

        if !is_svg(&brand.content[LOGO]) {
            return Err(invalid(
                &directory.join(LOGO),
                "not an SVG image".to_owned(),
            ));
        }

        Ok(brand)
    }

    /// Checks what a server has to rely on. It leaves the logo alone, because
    /// decoding an uploaded image is work a caller could make expensive.
    ///
    /// `directory` only locates the files in an error; an upload has none.
    ///
    /// # Errors
    ///
    /// [`FilesError::Brand`] for a missing or additional file or an invalid
    /// identity.
    pub fn check_brand(&self, directory: &Path) -> Result<(), FilesError> {
        for name in [IDENTITY, LOGO] {
            if !self.content.contains_key(name) {
                return Err(invalid(&directory.join(name), "file is missing".to_owned()));
            }
        }

        if let Some(path) = self
            .content
            .keys()
            .find(|path| *path != IDENTITY && *path != LOGO)
        {
            return Err(additional(&directory.join(path)));
        }

        check_identity(&self.content[IDENTITY])
            .map_err(|problem| invalid(&directory.join(IDENTITY), problem))
    }
}

pub(super) fn invalid(path: &Path, problem: String) -> FilesError {
    FilesError::Brand {
        path: path.display().to_string(),
        problem,
    }
}

fn misplaced(brand: &str) -> FilesError {
    invalid(
        Path::new(brand),
        format!(
            "`brand` in `{TEMPLATE}` must lead 1 to {MAX_LEVELS} levels above the template \
             directory and then into exactly one directory that is not named `{RESERVED}`"
        ),
    )
}

fn additional(path: &Path) -> FilesError {
    invalid(
        path,
        format!("a brand contains only the files `{IDENTITY}` and `{LOGO}`"),
    )
}

fn check_identity(bytes: &[u8]) -> Result<(), String> {
    let identity: Identity = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;

    let mut problems = Vec::new();
    identity.business.check("business", &mut problems);

    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // -----------------------------------------------------------------------
    // Path
    // -----------------------------------------------------------------------

    #[test]
    fn accepts_a_brand_above_the_template() {
        for (entrypoint, brand, path) in [
            ("main.typ", "../brand", "../brand"),
            ("main.typ", "../../brand", "../../brand"),
            ("main.typ", "./.././../brand", "../../brand"),
            ("main.typ", "../sales/../../brand", "../../brand"),
            ("main.typ", "../../brand/", "../../brand"),
            ("main.typ", "../../../../brand", "../../../../brand"),
            ("src/main.typ", "../../brand", "../brand"),
        ] {
            let found = brand_path(entrypoint, brand).expect("the path is valid");

            assert_eq!(found, path, "{brand}");
        }
    }

    #[test]
    fn refuses_a_brand_anywhere_else() {
        for (entrypoint, brand) in [
            ("main.typ", "/brand"),
            ("main.typ", "/../brand"),
            ("main.typ", "../../"),
            ("main.typ", "../../sales/brand"),
            ("main.typ", "../../../../../brand"),
            ("main.typ", "../../__data"),
            ("main.typ", ""),
            ("main.typ", "brand"),
            ("src/main.typ", "../brand"),
        ] {
            let error = brand_path(entrypoint, brand)
                .expect_err("the path is invalid")
                .to_string();

            assert!(
                error.starts_with(&format!(
                    "`{brand}`: `brand` in `template.json` must lead 1 to 4 levels above"
                )),
                "{error}"
            );
        }
    }
}
