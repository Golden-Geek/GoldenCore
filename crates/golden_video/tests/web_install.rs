#![cfg(feature = "web-install")]

use std::cell::Cell;
use std::io::Cursor;

use flate2::{Compression, write::GzEncoder};
use golden_video::web::{
    PROTOCOL_VERSION,
    install::{Package, Progress},
};
use sha2::{Digest, Sha256};

fn archive(members: &[(&str, &[u8])]) -> Vec<u8> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (name, data) in members {
        let mut header = tar::Header::new_ustar();
        header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
        header.set_mode(0o755);
        header.set_size(data.len() as u64);
        header.set_cksum();
        tar.append(&header, *data).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

fn pin(packed: &[u8]) -> Package {
    Package {
        protocol: PROTOCOL_VERSION,
        bytes: packed.len() as u64,
        sha256: format!("{:x}", Sha256::digest(packed)),
        executable: "bin/browser.exe".into(),
    }
}

#[cfg(any(
    all(target_os = "linux", feature = "web-linux"),
    all(target_os = "macos", feature = "web-macos"),
))]
#[test]
#[ignore = "requires a packaged browser helper for the host and a desktop session"]
fn installed_archive_starts_through_the_standard_launcher() {
    use std::time::{Duration, Instant};

    use golden_video::web::{Connection, Event};

    #[cfg(target_os = "linux")]
    let target = format!("{}-unknown-linux-gnu", std::env::consts::ARCH);
    #[cfg(target_os = "macos")]
    let target = format!("{}-apple-darwin", std::env::consts::ARCH);
    let install = tempfile::tempdir().unwrap();
    let executable = install_from_pin(install.path(), &target);
    let profiles = tempfile::tempdir().unwrap();
    let connection = Connection::launch(&executable, profiles.path(), &[] as &[&str], None).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(event) = connection.events().next() {
            assert!(matches!(
                event.unwrap(),
                Event::Ready {
                    version: PROTOCOL_VERSION,
                    ..
                }
            ));
            break;
        }
        assert!(Instant::now() < deadline, "Installed CEF helper did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
fn install_from_pin(cache: &std::path::Path, target: &str) -> std::path::PathBuf {
    use std::fs::File;

    let archive = std::env::var_os("GOLDEN_WEB_PACKAGE_ARCHIVE").expect("packaged browser helper");
    let pin_file = std::env::var_os("GOLDEN_WEB_PACKAGE_PINS").expect("generated runtime package pin");
    let pins: serde_json::Value = serde_json::from_reader(File::open(pin_file).unwrap()).unwrap();
    let package: Package = serde_json::from_value(pins[target]["package"].clone()).unwrap();
    let executable = package.ensure(cache, || File::open(&archive), |_| Ok(())).unwrap();
    assert_eq!(
        package
            .ensure::<File>(cache, || panic!("cache must work offline"), |_| Ok(()))
            .unwrap(),
        executable,
    );
    executable
}

#[cfg(unix)]
#[test]
#[ignore = "requires a staged macOS archive and its generated pin"]
fn installed_macos_archive_contains_the_framework_and_sandboxed_helpers() {
    use std::os::unix::fs::PermissionsExt;

    let target = std::env::var("GOLDEN_WEB_PACKAGE_TARGET").expect("staged macOS archive target triple");
    assert!(matches!(
        target.as_str(),
        "aarch64-apple-darwin" | "x86_64-apple-darwin"
    ));
    let install = tempfile::tempdir().unwrap();
    let executable = install_from_pin(install.path(), &target);
    let app = "Golden Web Runtime";
    assert_eq!(executable.file_name().unwrap(), app);
    let contents = executable.parent().unwrap().parent().unwrap();
    assert!(contents.join("Info.plist").is_file());
    let frameworks = contents.join("Frameworks");
    let cef = frameworks.join("Chromium Embedded Framework.framework");
    for file in [
        "Chromium Embedded Framework",
        "Libraries/libcef_sandbox.dylib",
        "Resources/icudtl.dat",
    ] {
        assert!(cef.join(file).is_file(), "missing {file}");
    }
    for suffix in ["", " (Alerts)", " (GPU)", " (Plugin)", " (Renderer)"] {
        let name = format!("{app} Helper{suffix}");
        let helper = frameworks.join(format!("{name}.app/Contents"));
        let binary = helper.join("MacOS").join(name);
        assert!(helper.join("Info.plist").is_file());
        assert_ne!(binary.metadata().unwrap().permissions().mode() & 0o100, 0);
    }
}

#[cfg(unix)]
#[test]
fn installs_versioned_framework_symlinks_and_keeps_their_destinations_inside() {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let executable = "Golden Web Runtime.app/Contents/MacOS/Golden Web Runtime";
    let framework = "Golden Web Runtime.app/Contents/Frameworks/Test.framework";
    let binary = format!("{framework}/Versions/A/Test");
    let mut append_file = |path: &str, contents: &[u8]| {
        let mut header = tar::Header::new_ustar();
        header.set_mode(0o755);
        header.set_size(contents.len() as u64);
        tar.append_data(&mut header, path, contents).unwrap();
    };
    append_file(executable, b"launcher");
    append_file(&binary, b"signed framework binary");
    for (path, destination) in [
        (format!("{framework}/Versions/Current"), "A"),
        (format!("{framework}/Test"), "Versions/Current/Test"),
    ] {
        let mut header = tar::Header::new_ustar();
        header.set_mode(0o777);
        header.set_size(0);
        header.set_entry_type(tar::EntryType::Symlink);
        tar.append_link(&mut header, path, destination).unwrap();
    }
    let bytes = tar.into_inner().unwrap().finish().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let package = Package {
        executable: executable.into(),
        ..pin(&bytes)
    };
    let installed = package
        .ensure(cache.path(), || Ok(Cursor::new(&bytes)), |_| Ok(()))
        .unwrap();
    let root = cache.path().join(&package.sha256);
    assert_eq!(installed, root.join(executable));
    let path = root.join(framework).join("Test");
    assert_eq!(
        std::fs::read_link(&path).unwrap(),
        std::path::Path::new("Versions/Current/Test")
    );
    assert_eq!(std::fs::read(path).unwrap(), b"signed framework binary");
}

#[cfg(unix)]
#[test]
fn rejects_links_that_escape_or_conflict_with_extracted_directories() {
    for target in ["../outside", "bin"] {
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        let mut header = tar::Header::new_ustar();
        header.set_mode(0o755);
        header.set_size(1);
        tar.append_data(&mut header, "bin/browser.exe", &[1][..]).unwrap();
        let mut link = tar::Header::new_ustar();
        link.set_mode(0o777);
        link.set_size(0);
        link.set_entry_type(tar::EntryType::Symlink);
        tar.append_link(&mut link, "bin", target).unwrap();
        let bytes = tar.into_inner().unwrap().finish().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let package = pin(&bytes);
        assert!(
            package
                .ensure(cache.path(), || Ok(Cursor::new(&bytes)), |_| Ok(()))
                .is_err()
        );
        assert!(!cache.path().join(package.sha256).exists());
    }
}

#[test]
fn interrupted_or_corrupt_download_cannot_replace_the_verified_cache() {
    let cache = tempfile::tempdir().unwrap();
    let packed = archive(&[("bin/browser.exe", b"launcher"), ("bin/cef.bin", b"runtime")]);
    let package = pin(&packed);
    let location = cache.path().join(&package.sha256);
    let mut corrupt = packed.clone();
    corrupt[0] ^= 1;
    for bytes in [&packed[..packed.len() / 2], corrupt.as_slice()] {
        let installing = Cell::new(false);
        assert!(
            package
                .ensure(
                    cache.path(),
                    || Ok(Cursor::new(bytes)),
                    |progress| {
                        installing.set(installing.get() || progress == Progress::Installing);
                        Ok(())
                    }
                )
                .is_err()
        );
        assert!(!installing.get());
        assert!(!location.exists());
    }
    let executable = package
        .ensure(cache.path(), || Ok(Cursor::new(&packed)), |_| Ok(()))
        .unwrap();
    assert_eq!(std::fs::read(&executable).unwrap(), b"launcher");
    assert_eq!(std::fs::read(executable.with_file_name("cef.bin")).unwrap(), b"runtime");
    assert_eq!(
        package
            .ensure::<Cursor<Vec<u8>>>(cache.path(), || panic!("cached"), |_| panic!("cached"))
            .unwrap(),
        executable
    );

    std::fs::remove_file(&executable).unwrap();
    assert_eq!(
        package
            .ensure(cache.path(), || Ok(Cursor::new(&packed)), |_| Ok(()))
            .unwrap(),
        executable
    );
    assert_eq!(std::fs::read(executable).unwrap(), b"launcher");
}

#[test]
fn rejects_traversal_device_names_and_duplicate_archive_entries() {
    let cache = tempfile::tempdir().unwrap();
    for name in [
        "../escape",
        "/escape",
        "dir/../../escape",
        "bin\\escape",
        "bin/NUL.txt",
        "bin/browser.exe",
    ] {
        let packed = archive(&[("bin/browser.exe", b"launcher"), (name, b"unexpected")]);
        let package = pin(&packed);
        assert!(
            package
                .ensure(cache.path(), || Ok(Cursor::new(packed)), |_| Ok(()))
                .is_err(),
            "{name}"
        );
        assert!(!cache.path().join(package.sha256).exists());
    }
}

#[test]
fn concurrent_first_use_downloads_only_once() {
    use std::sync::{
        Barrier,
        atomic::{AtomicUsize, Ordering},
    };

    let cache = tempfile::tempdir().unwrap();
    let packed = archive(&[("bin/browser.exe", b"launcher")]);
    let package = pin(&packed);
    let downloads = AtomicUsize::new(0);
    let start = Barrier::new(4);
    std::thread::scope(|scope| {
        let results: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    package
                        .ensure(
                            cache.path(),
                            || {
                                downloads.fetch_add(1, Ordering::Relaxed);
                                Ok(Cursor::new(&packed))
                            },
                            |_| Ok(()),
                        )
                        .unwrap()
                })
            })
            .collect();
        for result in results {
            assert!(result.join().unwrap().is_file());
        }
    });
    assert_eq!(downloads.load(Ordering::Relaxed), 1);
}
