use std::{env, ffi::CString, fs, io, os::unix::ffi::OsStrExt, path::PathBuf};

pub(super) fn app_bundle() -> io::Result<PathBuf> {
    let exe = env::current_exe()?;
    let bundle = exe
        .ancestors()
        .nth(3)
        .filter(|path| path.extension().is_some_and(|ext| ext == "app"));
    bundle
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("Run the app from an installed .app bundle."))
}

pub(super) fn install(package: &[u8]) -> io::Result<()> {
    let bundle = app_bundle()?;
    let parent = bundle
        .parent()
        .ok_or_else(|| io::Error::other("Could not locate the app directory."))?;
    let exe = env::current_exe()?;
    let executable = exe
        .file_name()
        .ok_or_else(|| io::Error::other("Could not locate the app executable."))?;
    let stage = tempfile::Builder::new().prefix(".golden-update-").tempdir_in(parent)?;
    tar::Archive::new(flate2::read::GzDecoder::new(package)).unpack(stage.path())?;

    let mut bundles = fs::read_dir(stage.path())?;
    let updated = bundles
        .next()
        .transpose()?
        .ok_or_else(|| io::Error::other("The update archive is empty."))?;
    let path = updated.path();
    if bundles.next().is_some()
        || !updated.file_type()?.is_dir()
        || !path.extension().is_some_and(|ext| ext == "app")
        || !path.join("Contents/Info.plist").is_file()
        || !path.join("Contents/MacOS").join(executable).is_file()
    {
        return Err(io::Error::other(
            "The update archive does not contain the expected app bundle.",
        ));
    }

    // Both bundles are on the same volume. A failed swap leaves the installed app intact.
    let from = CString::new(path.as_os_str().as_bytes())?;
    let to = CString::new(bundle.as_os_str().as_bytes())?;
    // SAFETY: Both arguments remain valid NUL-terminated paths for this call.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
