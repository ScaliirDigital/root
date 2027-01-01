//! The issuer's details and logo, shared by several templates.

use std::{collections::BTreeMap, fs, io, path::Path};

use crate::core::{
    engine::is_svg,
    files::{Files, FilesError, collect},
    invoice::Issuer,
};

pub const ISSUER: &str = "issuer.json";
pub const LOGO: &str = "logo.svg";

impl Files {
    /// Adds the brand in `directory` as `brand/issuer.json` and `brand/logo.svg`.
    ///
    /// `root` is the directory these files were read from. It tells the
    /// template's own `brand/` apart from a second brand that would replace it.
    ///
    /// # Errors
    ///
    /// [`FilesError::Brand`] if the brand is invalid or the template already
    /// contains another one, and the errors of [`Files::read_dir`].
    pub fn add_brand(&mut self, root: &Path, directory: &Path) -> Result<(), FilesError> {
        let invalid = |path: &Path, problem: String| FilesError::Brand {
            path: path.display().to_string(),
            problem,
        };

        if self.content.keys().any(|path| path.starts_with("brand/"))
            && fs::canonicalize(root.join("brand")).ok() != fs::canonicalize(directory).ok()
        {
            return Err(invalid(
                directory,
                "the template already contains `brand/`".to_owned(),
            ));
        }

        let entries = fs::read_dir(directory)
            .and_then(Iterator::collect::<io::Result<Vec<_>>>)
            .map_err(|error| invalid(directory, error.to_string()))?;

        // `collect` descends into directories and drops empty ones, so an
        // additional entry has to be refused before it runs.
        for entry in entries {
            let name = entry.file_name();
            let hidden = name.as_encoded_bytes().starts_with(b".");

            if !hidden && ((name != ISSUER && name != LOGO) || entry.path().is_dir()) {
                return Err(invalid(
                    &entry.path(),
                    format!("a brand contains only the files `{ISSUER}` and `{LOGO}`"),
                ));
            }
        }

        let mut content = BTreeMap::new();
        collect(directory, directory, &mut content)?;

        for name in [ISSUER, LOGO] {
            if !content.contains_key(name) {
                return Err(invalid(&directory.join(name), "file is missing".to_owned()));
            }
        }

        check_issuer(&content[ISSUER])
            .map_err(|problem| invalid(&directory.join(ISSUER), problem))?;

        if !is_svg(&content[LOGO]) {
            return Err(invalid(
                &directory.join(LOGO),
                "not an SVG image".to_owned(),
            ));
        }

        for (name, bytes) in content {
            self.content.insert(format!("brand/{name}"), bytes);
        }

        Ok(())
    }
}

fn check_issuer(bytes: &[u8]) -> Result<(), String> {
    let issuer: Issuer = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;

    let mut problems = Vec::new();
    issuer.seller.check("seller", &mut problems);

    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join(", "))
    }
}
