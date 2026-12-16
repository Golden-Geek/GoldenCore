//! Startup uses the same detached-validation boundary as project replacement.

use std::{
    fs::File,
    io::{Error, ErrorKind, Read, Result},
    path::Path,
};

use golden_engine::app::{
    ProjectLifecycle, activate_engine_for_runtime, prepare_engine_candidate_for_runtime,
    validate_engine_project_candidate,
};
use golden_engine::engine::Engine;
use golden_engine::extensions::{ContentDigest, native_helper::NativeHelperTrust};
use serde::{Deserialize, Serialize};

const MAX_REVIEW_BYTES: usize = 1024 * 1024;
const TRUST_WARNING: &str = "An approved native helper runs with your operating-system privileges.";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct NativeReviewFile {
    warning: String,
    reviewed: NativeHelperTrust,
}

pub(super) fn write_native_review(path: &Path, reviewed: NativeHelperTrust) -> Result<()> {
    write_new_json(
        path,
        &NativeReviewFile {
            warning: TRUST_WARNING.into(),
            reviewed,
        },
    )?;
    println!("{TRUST_WARNING} Review written to {}", path.display());
    Ok(())
}

pub(super) fn read_native_review(path: &Path, executable: ContentDigest) -> Result<NativeHelperTrust> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_REVIEW_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_REVIEW_BYTES {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "native trust review exceeds its byte limit",
        ));
    }
    let review: NativeReviewFile = serde_json::from_slice(&bytes)?;
    if review.warning != TRUST_WARNING || review.reviewed.target.executable.sha256 != executable {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "native trust warning or executable digest does not match the review",
        ));
    }
    Ok(review.reviewed)
}

pub(super) fn write_new_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut file, value)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path).map_err(|error| error.error)?;
    Ok(())
}

pub(super) fn prepare_engine_for_host_startup<T: ProjectLifecycle>(engine: &mut Engine<T>) -> Result<()> {
    T::project_opened(engine).map_err(Error::other)?;
    prepare_engine_candidate_for_runtime(engine)?;
    validate_engine_project_candidate(engine).map_err(Error::other)?;
    T::prepare_project_candidate(engine).map_err(Error::other)?;
    // The app hook can enqueue authored edits; settle them before activating resources.
    prepare_engine_candidate_for_runtime(engine)?;
    validate_engine_project_candidate(engine).map_err(Error::other)?;
    activate_engine_for_runtime(engine)
}
