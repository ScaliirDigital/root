//! The settings of a template: the brand it reads, the languages it offers, and
//! the kind of document it produces.

use std::{fs, path::Path};

use serde::{Deserialize, Deserializer};

use crate::core::{
    brand::{brand_path, invalid},
    files::{Data, Files, FilesError, VirtualPath, parse_data},
    profile::Profile,
};

/// The settings of a template. The file lies beside the entrypoint.
pub const TEMPLATE: &str = "template.json";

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
struct Content {
    #[serde(default, deserialize_with = "not_null")]
    brand: Option<String>,
    #[serde(default, deserialize_with = "not_null")]
    languages: Option<Vec<String>>,
    #[serde(default, deserialize_with = "not_null")]
    profile: Option<Profile>,
    /// Without a type, the template produces a plain document.
    #[serde(default, deserialize_with = "not_null", rename = "type")]
    kind: Option<DocumentKind>,
}

impl Content {
    /// Checks the languages and which setting needs which, and reports the first
    /// problem.
    fn check(self) -> Result<Self, &'static str> {
        if !self.languages.as_deref().is_none_or(are_languages) {
            return Err(
                "`languages` must list one or more distinct languages, each 2 lowercase ASCII \
                 letters",
            );
        }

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

fn are_languages(languages: &[String]) -> bool {
    !languages.is_empty()
        && languages.iter().enumerate().all(|(index, language)| {
            language.len() == 2
                && language.bytes().all(|byte| byte.is_ascii_lowercase())
                && !languages[..index].contains(language)
        })
}

/// The checked settings of a template.
#[derive(Debug)]
pub struct Settings {
    /// The path of the brand, relative to the template directory, such as
    /// `../../brand`.
    pub brand: Option<VirtualPath>,
    /// The first one is the default. Empty if the template states none.
    languages: Vec<String>,
    /// The profile of the invoices the template produces, or `None` if it
    /// produces plain documents. A template with a profile also names a brand.
    pub profile: Option<Profile>,
}

impl Settings {
    /// The language of one render: `lang`, or else the default. `None` if the
    /// template states no languages.
    ///
    /// # Errors
    ///
    /// A description of the problem if the template does not offer `lang`.
    pub fn language(&self, lang: Option<String>) -> Result<Option<String>, String> {
        let Some(lang) = lang else {
            return Ok(self.languages.first().cloned());
        };

        if self.languages.contains(&lang) {
            return Ok(Some(lang));
        }

        if self.languages.is_empty() {
            return Err(format!(
                "the template does not offer `{lang}`: it states no `languages` in `{TEMPLATE}`"
            ));
        }

        Err(format!(
            "the template does not offer `{lang}`, only `{}`",
            self.languages.join("`, `")
        ))
    }

    /// The language of each render that covers the whole template: every stated
    /// one, or a single `None` if the template states none.
    #[must_use]
    pub fn every_language(&self) -> Vec<Option<String>> {
        if self.languages.is_empty() {
            vec![None]
        } else {
            self.languages.iter().cloned().map(Some).collect()
        }
    }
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
    /// [`Files::settings`], and [`FilesError::Brand`] for invalid example data,
    /// even if `data` is given, and for a file `data` that is unreadable or
    /// invalid.
    pub fn read_template(
        directory: &Path,
        entrypoint: &str,
        data: Option<&Path>,
    ) -> Result<(Self, Settings, Data), FilesError> {
        let mut files = Self::read_dir(directory, entrypoint)?;
        let path = files.example_path();
        let example = files.content.remove(&path);

        files.validate()?;
        let settings = files.settings()?;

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

        Ok((files, settings, data))
    }

    /// The settings in `template.json`, or the default without the file.
    ///
    /// # Errors
    ///
    /// [`FilesError::Brand`] for an invalid `template.json`, and for a brand at a
    /// place that [`brand_path`] refuses.
    pub fn settings(&self) -> Result<Settings, FilesError> {
        let content = self.parse_settings()?;

        Ok(Settings {
            brand: content
                .brand
                .map(|brand| brand_path(&self.entrypoint, &brand))
                .transpose()?,
            languages: content.languages.unwrap_or_default(),
            profile: content.profile,
        })
    }

    /// Whether `template.json` names a brand, at whatever place.
    ///
    /// # Errors
    ///
    /// [`FilesError::Brand`] for an invalid `template.json`.
    pub(super) fn names_brand(&self) -> Result<bool, FilesError> {
        Ok(self.parse_settings()?.brand.is_some())
    }

    fn parse_settings(&self) -> Result<Content, FilesError> {
        let path = self.beside_entrypoint(TEMPLATE);

        self.content
            .get(&path)
            .map_or(Ok(Content::default()), |bytes| {
                // A derived struct also accepts an array, so that is refused first.
                let content = if bytes.trim_ascii_start().starts_with(b"[") {
                    Err("invalid type: sequence, expected an object".to_owned())
                } else {
                    serde_json::from_slice::<Content>(bytes).map_err(|error| error.to_string())
                };

                content
                    .and_then(|content| content.check().map_err(ToOwned::to_owned))
                    .map_err(|problem| invalid(Path::new(&path), problem))
            })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// The settings of a template whose `template.json` contains `content`.
    fn settings(content: &str) -> Result<Settings, FilesError> {
        Files {
            entrypoint: "main.typ".to_owned(),
            content: BTreeMap::from([(TEMPLATE.to_owned(), content.as_bytes().to_vec())]),
        }
        .settings()
    }

    // -----------------------------------------------------------------------
    // `template.json`
    // -----------------------------------------------------------------------

    #[test]
    fn a_template_does_not_have_to_name_a_brand() {
        let settings = settings("{}").expect("the settings are valid");

        assert_eq!(settings.brand, None);
    }

    #[test]
    fn refuses_invalid_settings() {
        for content in [
            r#"{"brands":"../brand"}"#,
            r#"{"brand":null}"#,
            r#"{"brand":1}"#,
            r#"{"brand":"../brand","profile":"basic","type":"letter"}"#,
            r#"{"brand":"../brand","profile":"basic","type":null}"#,
            r#"{"brand":"../brand","profile":"extended","type":"invoice"}"#,
            r#"{"brand":"../brand","profile":null,"type":"invoice"}"#,
            r#"{"languages":"de"}"#,
            r#"{"languages":null}"#,
            r#"{"languages":["de",1]}"#,
            r#"{"profile":null}"#,
            r#"{"type":null}"#,
            "[]",
            r#"["../brand"]"#,
            "\n [\"../brand\"]",
            "1",
            "",
            "{ nope",
        ] {
            let error = settings(content)
                .expect_err("the settings are invalid")
                .to_string();

            assert!(error.starts_with("`template.json`: "), "{error}");
        }
    }

    #[test]
    fn refuses_invalid_languages() {
        for languages in [
            "[]",
            r#"["de","en","de"]"#,
            r#"["DE"]"#,
            r#"["deu"]"#,
            r#"["de",""]"#,
            r#"["ä"]"#,
        ] {
            let error = settings(&format!(r#"{{"languages":{languages}}}"#))
                .expect_err("the languages are invalid")
                .to_string();

            assert_eq!(
                error,
                "`template.json`: `languages` must list one or more distinct languages, each 2 \
                 lowercase ASCII letters",
                "{languages}"
            );
        }
    }

    #[test]
    fn refuses_settings_that_miss_another() {
        for (content, problem) in [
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
            let error = settings(content)
                .expect_err("a setting is missing")
                .to_string();

            assert_eq!(error, format!("`template.json`: {problem}"), "{content}");
        }
    }

    #[test]
    fn reads_the_profile_of_an_invoice_template() {
        for (content, profile) in [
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
            let found = settings(content).expect("the settings are valid").profile;

            assert_eq!(found, profile, "{content}");
        }
    }

    // -----------------------------------------------------------------------
    // Language
    // -----------------------------------------------------------------------

    #[test]
    fn chooses_the_default_or_a_stated_language() {
        let stated = settings(r#"{"languages":["de","en"]}"#).expect("the settings are valid");
        let none = settings("{}").expect("the settings are valid");

        for (settings, lang, expected) in [
            (&stated, None, Ok(Some("de"))),
            (&stated, Some("de"), Ok(Some("de"))),
            (&stated, Some("en"), Ok(Some("en"))),
            (
                &stated,
                Some("fr"),
                Err("the template does not offer `fr`, only `de`, `en`"),
            ),
            (&none, None, Ok(None)),
            (
                &none,
                Some("de"),
                Err(
                    "the template does not offer `de`: it states no `languages` in \
                     `template.json`",
                ),
            ),
        ] {
            assert_eq!(
                settings.language(lang.map(ToOwned::to_owned)),
                expected
                    .map(|lang| lang.map(ToOwned::to_owned))
                    .map_err(ToOwned::to_owned),
                "{lang:?}"
            );
        }
    }

    #[test]
    fn lists_every_language() {
        let stated = settings(r#"{"languages":["en","de"]}"#).expect("the settings are valid");
        let none = settings("{}").expect("the settings are valid");

        assert_eq!(
            stated.every_language(),
            [Some("en".to_owned()), Some("de".to_owned())]
        );
        assert_eq!(none.every_language(), [None]);
    }
}
