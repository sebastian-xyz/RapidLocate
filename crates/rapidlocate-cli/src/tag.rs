//! `rapidlocate tag`: write positions from tracks into XMP sidecars, once.

use std::process::ExitCode;

use crate::config::{Job, TagArgs};
use crate::job::{self, Prepared};

/// Write positions from tracks into XMP sidecars, next to the photos.
///
/// Photos are not modified unless --embed is given. Photos that already have a position (in
/// the file or its sidecar) are left alone unless --overwrite is given. Options can also come
/// from a TOML file (--config). Prints a JSON report; exits with 1 if any photo, folder or
/// track could not be read or written.
#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(flatten)]
    pub tag: TagArgs,
}

pub fn run(args: &Args) -> ExitCode {
    let result = Job::resolve(&args.tag).and_then(|job| {
        let prepared = Prepared::new(&job)?;
        job::run(&job, &prepared, &job.paths)
    });
    let report = match result {
        Ok(report) => report,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };
    for failure in &report.failures {
        eprintln!(
            "error: {}: {:?}",
            failure.path.display(),
            failure.error.code
        );
    }
    eprintln!("{}", report.describe());
    let failed = report.failed();
    let printed = crate::print_json(&report);
    if failed { ExitCode::FAILURE } else { printed }
}
