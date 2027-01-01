//! The identity and the logo, shared by several templates.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Component, Path, PathBuf, absolute},
};

use serde::{Deserialize, Deserializer};

use crate::core::{
    engine::is_svg,
    files::{DATA, Files, FilesError, VirtualPath, collect},
    invoice::Identity,
};

pub const IDENTITY: &str = "identity.json";
pub const LOGO: &str = "logo.svg";

/// The settings of a template. The file lies beside the entrypoint.
pub const TEMPLATE: &str = "template.json";

/// How far a brand may lie above the template directory.
///
/// The engine adds one directory per level to the path of every file, and Typst
/// keeps these paths for the life of the worker.
const MAX_LEVELS: usize = 4;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    /// Without `deserialize_with`, `null` would mean the same as no brand.
    #[serde(default, deserialize_with = "not_null")]
    brand: Option<String>,
}

fn not_null<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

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
            || name == DATA
        {
            return None;
        }

        Some("../".repeat(levels) + name.to_str()?)
    };

    relative().ok_or_else(|| misplaced(&brand.display().to_string()))
}

impl Files {
    /// Reads the template in `directory` and applies the checks of the server, so
    /// a template that passes here can also be published. The brand is not read.
    ///
    /// # Errors
    ///
    /// The errors of [`Files::read_dir`], [`Files::validate`], and
    /// [`Files::brand_path`].
    pub fn read_template(directory: &Path, entrypoint: &str) -> Result<Self, FilesError> {
        let files = Self::read_dir(directory, entrypoint)?;
        files.validate()?;
        files.brand_path()?;

        Ok(files)
    }

    /// The path in `template.json`, as it is written there.
    pub(super) fn declared_brand(&self) -> Result<Option<String>, FilesError> {
        let path = self.beside_entrypoint(TEMPLATE);

        self.content.get(&path).map_or(Ok(None), |bytes| {
            // A derived struct also accepts an array, so the object is checked first.
            serde_json::from_slice::<serde_json::Map<_, _>>(bytes)
                .and_then(|_| serde_json::from_slice::<Settings>(bytes))
                .map(|settings| settings.brand)
                .map_err(|error| invalid(Path::new(&path), error.to_string()))
        })
    }

    /// The path of the brand, relative to the template directory, such as
    /// `../../brand`.
    ///
    /// # Errors
    ///
    /// [`FilesError::Brand`] for an invalid `template.json`, and for a path that
    /// does not lead one to [`MAX_LEVELS`] levels above the template directory and
    /// then into one directory.
    pub fn brand_path(&self) -> Result<Option<VirtualPath>, FilesError> {
        let Some(brand) = self.declared_brand()? else {
            return Ok(None);
        };

        let path = normalize(&Path::new(&self.entrypoint).with_file_name(&brand));
        let levels = path
            .components()
            .filter(|component| *component == Component::ParentDir)
            .count();

        path.file_name()
            .and_then(|name| name.to_str())
            .filter(|name| {
                *name != DATA
                    && (1..=MAX_LEVELS).contains(&levels)
                    && path.components().count() == levels + 1
            })
            .map(|name| Some("../".repeat(levels) + name))
            .ok_or_else(|| misplaced(&brand))
    }

    /// Adds the brand in `brand`, or else the one that the template in
    /// `directory` names, at the path the template reads it from.
    ///
    /// # Errors
    ///
    /// [`FilesError::Brand`] if the brand is invalid, or if `brand` is given for
    /// a template without a brand.
    pub fn add_brand(&mut self, directory: &Path, brand: Option<&Path>) -> Result<(), FilesError> {
        match (self.brand_path()?, brand) {
            (Some(path), _) => {
                let brand = Self::read_brand(brand.unwrap_or(&directory.join(&path)))?;
                self.insert_brand(&path, &brand);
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

fn invalid(path: &Path, problem: String) -> FilesError {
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
             directory and then into exactly one directory that is not named `{DATA}`"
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

    /// A template whose settings contain `settings`.
    fn template(entrypoint: &str, settings: &str) -> Files {
        let mut files = Files {
            entrypoint: entrypoint.to_owned(),
            content: BTreeMap::new(),
        };

        files.content.insert(
            files.beside_entrypoint(TEMPLATE),
            settings.as_bytes().to_vec(),
        );

        files
    }

    fn naming(entrypoint: &str, brand: &str) -> Files {
        template(
            entrypoint,
            &serde_json::json!({ "brand": brand }).to_string(),
        )
    }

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
            let found = naming(entrypoint, brand)
                .brand_path()
                .expect("the path is valid");

            assert_eq!(found.as_deref(), Some(path), "{brand}");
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
            let error = naming(entrypoint, brand)
                .brand_path()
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

    // -----------------------------------------------------------------------
    // `template.json`
    // -----------------------------------------------------------------------

    #[test]
    fn a_template_does_not_have_to_name_a_brand() {
        let path = template("main.typ", "{}")
            .brand_path()
            .expect("the settings are valid");

        assert_eq!(path, None);
    }

    #[test]
    fn refuses_invalid_settings() {
        for settings in [
            r#"{"brands":"../brand"}"#,
            r#"{"brand":null}"#,
            r#"{"brand":1}"#,
            "[]",
            r#"["../brand"]"#,
            "{ nope",
        ] {
            let error = template("main.typ", settings)
                .brand_path()
                .expect_err("the settings are invalid")
                .to_string();

            assert!(error.starts_with("`template.json`: "), "{error}");
        }
    }
}
