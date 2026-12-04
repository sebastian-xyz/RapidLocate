//! `rapidlocate inspect`: what RapidLocate reads from photos.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rapidlocate_core::ErrorPayload;
use rapidlocate_core::media::{self, PhotoMetadata};
use serde::Serialize;

/// Print capture time, camera and stored position of photos as JSON.
/// Exits with 1 if any file could not be read; the others are still listed.
#[derive(Debug, clap::Args)]
pub struct Args {
    #[arg(required = true, value_name = "FILE")]
    files: Vec<PathBuf>,
}

/// One entry of the output: the metadata or the error, never both.
#[derive(Debug, Serialize)]
struct Inspection<'a> {
    path: &'a Path,
    #[serde(flatten)]
    outcome: Outcome,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
enum Outcome {
    Metadata(PhotoMetadata),
    Error(ErrorPayload),
}

pub fn run(args: &Args) -> ExitCode {
    let results: Vec<Inspection> = args
        .files
        .iter()
        .map(|path| Inspection {
            path,
            outcome: match media::read_metadata(path) {
                Ok(metadata) => Outcome::Metadata(metadata),
                Err(err) => {
                    eprintln!("error: {err}");
                    Outcome::Error(err.into())
                }
            },
        })
        .collect();
    let failed = results
        .iter()
        .any(|r| matches!(r.outcome, Outcome::Error(_)));
    let printed = crate::print_json(&results);
    if failed { ExitCode::FAILURE } else { printed }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspection_has_either_metadata_or_error() {
        let ok = Inspection {
            path: Path::new("a.jpg"),
            outcome: Outcome::Metadata(PhotoMetadata::default()),
        };
        let json = serde_json::to_value(&ok).unwrap();
        assert_eq!(json["path"], "a.jpg");
        assert!(json["metadata"].is_object() && json.get("error").is_none());

        let err = media::read_metadata(Path::new("notes.txt")).unwrap_err();
        let failed = Inspection {
            path: Path::new("notes.txt"),
            outcome: Outcome::Error(err.into()),
        };
        let json = serde_json::to_value(&failed).unwrap();
        assert_eq!(json["error"]["code"], "unsupportedFormat");
        assert!(json.get("metadata").is_none());
    }
}
