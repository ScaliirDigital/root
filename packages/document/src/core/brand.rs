//! The identity and the logo, shared by several templates, and the settings of a
//! template, which name them and the kind of document it produces.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Component, Path, PathBuf, absolute},
};

use serde::{Deserialize, Deserializer};

use crate::core::{
    engine::is_svg,
    files::{Data, Files, FilesError, RESERVED, VirtualPath, collect, parse_data},
    invoice::Identity,
    profile::Profile,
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

/// What kind of document a template produces.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum DocumentKind {
    Invoice,
}

/// The content of `template.json`.
///
/// Without `deserialize_with`, `null` would mean the same as a missing setting.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default, deserialize_with = "not_null")]
    brand: Option<String>,
    #[serde(default, deserialize_with = "not_null")]
    profile: Option<Profile>,
    /// Without a type, the template produces a plain document.
    #[serde(default, deserialize_with = "not_null", rename = "type")]
    kind: Option<DocumentKind>,
}

impl Settings {
    /// Checks which setting needs which, and reports the first problem.
    fn check(self) -> Result<Self, &'static str> {
        match (self.kind, self.profile, &self.brand) {
            (Some(DocumentKind::Invoice), None, _) => Err("`type` needs `profile`"),
            (Some(DocumentKind::Invoice), _, None) => Err("`type` needs `brand`"),
            (None, Some(_), _) => Err("`profile` needs `type`"),
            _ => Ok(self),
        }
    }
}

fn not_null<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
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
            || name == RESERVED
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
    /// The example data is not part of the files. It is returned beside them, or
    /// else the content of the file `data`, if given. Without either, the data is
    /// empty.
    ///
    /// # Errors
    ///
    /// The errors of [`Files::read_dir`], [`Files::validate`], and
    /// [`Files::brand_path`], and [`FilesError::Brand`] for invalid example data,
    /// even if `data` is given, and for a file `data` that is unreadable or
    /// invalid.
    pub fn read_template(
        directory: &Path,
        entrypoint: &str,
        data: Option<&Path>,
    ) -> Result<(Self, Data), FilesError> {
        let mut files = Self::read_dir(directory, entrypoint)?;
        let path = files.example_path();
        let example = files.content.remove(&path);

        files.validate()?;
        files.brand_path()?;

        let parse =
            |path: &Path, bytes: &[u8]| parse_data(bytes).map_err(|problem| invalid(path, problem));

        let example = match example {
            Some(bytes) => parse(Path::new(&path), &bytes)?,
            None => Data::new(),
        };

        let data = match data {
            Some(path) => {
                let bytes = fs::read(path).map_err(|error| invalid(path, error.to_string()))?;
                parse(path, &bytes)?
            }
            None => example,
        };

        Ok((files, data))
    }

    /// The checked content of `template.json`, or the default without the file.
    fn settings(&self) -> Result<Settings, FilesError> {
        let path = self.beside_entrypoint(TEMPLATE);

        self.content
            .get(&path)
            .map_or(Ok(Settings::default()), |bytes| {
                // A derived struct also accepts an array, so the object is checked first.
                serde_json::from_slice::<serde_json::Map<_, _>>(bytes)
                    .and_then(|_| serde_json::from_slice::<Settings>(bytes))
                    .map_err(|error| error.to_string())
                    .and_then(|settings| settings.check().map_err(ToOwned::to_owned))
                    .map_err(|problem| invalid(Path::new(&path), problem))
            })
    }

    /// The path in `template.json`, as it is written there.
    pub(super) fn declared_brand(&self) -> Result<Option<String>, FilesError> {
        Ok(self.settings()?.brand)
    }

    /// The profile of the invoices the template produces, or `None` if it
    /// produces plain documents. A template with a profile also names a brand.
    ///
    /// # Errors
    ///
    /// [`FilesError::Brand`] for an invalid `template.json`.
    pub fn invoice_profile(&self) -> Result<Option<Profile>, FilesError> {
        Ok(self.settings()?.profile)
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
                *name != RESERVED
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
            r#"{"brand":"../brand","profile":"basic","type":"letter"}"#,
            r#"{"brand":"../brand","profile":"basic","type":null}"#,
            r#"{"brand":"../brand","profile":"extended","type":"invoice"}"#,
            r#"{"brand":"../brand","profile":null,"type":"invoice"}"#,
            r#"{"profile":null}"#,
            r#"{"type":null}"#,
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

    #[test]
    fn refuses_settings_that_miss_another() {
        for (settings, problem) in [
            (r#"{"type":"invoice"}"#, "`type` needs `profile`"),
            (
                r#"{"brand":"../brand","type":"invoice"}"#,
                "`type` needs `profile`",
            ),
            (
                r#"{"profile":"basic","type":"invoice"}"#,
                "`type` needs `brand`",
            ),
            (r#"{"profile":"basic"}"#, "`profile` needs `type`"),
            (
                r#"{"brand":"../brand","profile":"basic"}"#,
                "`profile` needs `type`",
            ),
        ] {
            let error = template("main.typ", settings)
                .invoice_profile()
                .expect_err("a setting is missing")
                .to_string();

            assert_eq!(error, format!("`template.json`: {problem}"), "{settings}");
        }
    }

    #[test]
    fn reads_the_profile_of_an_invoice_template() {
        for (settings, profile) in [
            (
                r#"{"brand":"../brand","profile":"minimum","type":"invoice"}"#,
                Some(Profile::Minimum),
            ),
            (
                r#"{"brand":"../brand","profile":"basic","type":"invoice"}"#,
                Some(Profile::Basic),
            ),
            (
                r#"{"brand":"../brand","profile":"en16931","type":"invoice"}"#,
                Some(Profile::En16931),
            ),
            (r#"{"brand":"../brand"}"#, None),
            ("{}", None),
        ] {
            let found = template("main.typ", settings)
                .invoice_profile()
                .expect("the settings are valid");

            assert_eq!(found, profile, "{settings}");
        }
    }
}
