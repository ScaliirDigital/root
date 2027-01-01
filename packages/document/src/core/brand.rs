//! The identity and the logo, shared by several templates.

use std::{collections::BTreeMap, fs, io, path::Path};

use crate::core::{
    engine::is_svg,
    files::{Files, FilesError, collect},
    invoice::Identity,
};

pub const IDENTITY: &str = "identity.json";
pub const LOGO: &str = "logo.svg";

impl Files {
    /// Adds the brand in `directory` as `brand/identity.json` and `brand/logo.svg`.
    ///
    /// `root` is the directory these files were read from. It tells the
    /// template's own `brand/` apart from a second brand that would replace it.
    ///
    /// # Errors
    ///
    /// [`FilesError::Brand`] if the brand is invalid or the template already
    /// contains another one, and the errors of [`Files::read_dir`].
    pub fn add_brand(&mut self, root: &Path, directory: &Path) -> Result<(), FilesError> {
        let brand = Self::read_brand(directory)?;

        // The template's own brand, which `read_dir` has already read.
        if fs::canonicalize(root.join("brand")).ok() == fs::canonicalize(directory).ok() {
            return Ok(());
        }

        self.insert_brand(&brand, directory)
    }

    /// Adds a brand that has already been checked.
    ///
    /// `source` only names the brand in an error: its directory, or its ID and
    /// version.
    ///
    /// # Errors
    ///
    /// [`FilesError::Brand`] if the template already contains a brand.
    pub fn insert_brand(&mut self, brand: &Self, source: &Path) -> Result<(), FilesError> {
        if self.content.keys().any(|path| path.starts_with("brand/")) {
            return Err(invalid(
                source,
                "the template already contains `brand/`".to_owned(),
            ));
        }

        for (name, bytes) in &brand.content {
            self.content.insert(format!("brand/{name}"), bytes.clone());
        }

        Ok(())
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
