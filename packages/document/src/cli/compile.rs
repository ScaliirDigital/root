use std::{
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

use crate::{
    cli::styles,
    core::{Files, Limits, RenderRequest, render_each},
};

pub fn run(
    input: PathBuf,
    output: Option<PathBuf>,
    brand: Option<&Path>,
    lang: Option<String>,
) -> ExitCode {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");

    runtime.block_on(run_async(input, output, brand, lang))
}

async fn run_async(
    input: PathBuf,
    output: Option<PathBuf>,
    brand: Option<&Path>,
    lang: Option<String>,
) -> ExitCode {
    // The bundle is the entrypoint's directory: the same set the server would
    // receive, so a local compile cannot succeed on files a publish would miss.
    let Some(directory) = input.parent() else {
        eprintln!("error: input has no parent directory");
        return ExitCode::FAILURE;
    };

    let Some(entrypoint) = input.file_name().and_then(|name| name.to_str()) else {
        eprintln!("error: input filename is not valid utf-8");
        return ExitCode::FAILURE;
    };

    // The parent of a bare `main.typ` is empty, which no file system call takes.
    let directory = Path::new(".").join(directory);

    let (files, settings, data) = match Files::read_template(&directory, entrypoint, None) {
        Ok(template) => template,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };

    let languages = match lang {
        Some(_) => settings.language(lang).map(|lang| vec![lang]),
        None => Ok(settings.every_language()),
    };

    let languages = match languages {
        Ok(languages) => languages,
        Err(problem) => {
            eprintln!("error: {problem}");
            return ExitCode::FAILURE;
        }
    };

    let brand = match Files::select_brand(&directory, settings.brand.as_deref(), brand) {
        Ok(brand) => brand,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };

    let request = RenderRequest {
        files,
        settings,
        brand,
        lang: None,
        data,
        archival: false,
        timestamp: None,
    };

    let documents = match render_each(request, languages.clone(), Limits::default()).await {
        Ok(documents) => documents,
        Err(error) => {
            let (errors, _) = error.into_messages();

            for error in &errors {
                eprintln!("error: {error}");
            }

            return ExitCode::FAILURE;
        }
    };

    for (language, document) in languages.iter().zip(documents) {
        for warning in &document.warnings {
            eprintln!("warning: {warning}");
        }

        // By default never beside the entrypoint: the bundle is read from that
        // directory, so an earlier compile would end up published as part of the
        // template.
        let output = match language {
            Some(language) => output
                .as_deref()
                .unwrap_or(Path::new(entrypoint))
                .with_extension(format!("{language}.pdf")),
            None => output.clone().unwrap_or_else(|| {
                PathBuf::from(input.file_stem().unwrap_or_default()).with_extension("pdf")
            }),
        };

        if let Err(error) = fs::write(&output, document.pdf) {
            eprintln!("error: {}: {error}", output.display());
            return ExitCode::FAILURE;
        }

        println!("{} {}", styles::ok("COMPILED"), output.display());
    }

    ExitCode::SUCCESS
}
