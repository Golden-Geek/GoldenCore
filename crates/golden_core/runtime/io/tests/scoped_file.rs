use std::{
    fs,
    io::{self, Read},
};

use golden_io::scoped_file::ScopedDirectory;

#[test]
fn scoped_write_checks_authority_after_staging_and_keeps_original_on_refusal() {
    let temp = tempfile::tempdir().unwrap();
    let original = temp.path().join("output");
    fs::write(&original, b"original").unwrap();
    let root = ScopedDirectory::select(temp.path()).unwrap();
    let target = root.write_target("output").unwrap();
    let fault = target
        .replace(b"cancelled", || {
            assert_eq!(fs::read(&original).unwrap(), b"original");
            Err(io::ErrorKind::Interrupted.into())
        })
        .unwrap_err();
    assert_eq!(fault.kind(), io::ErrorKind::Interrupted);
    assert_eq!(fs::read(&original).unwrap(), b"original");
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    target.replace(b"committed", || Ok(())).unwrap();
    assert_eq!(fs::read(&original).unwrap(), b"committed");
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn scoped_paths_reject_os_aliases_and_links_to_regular_files() {
    let temp = tempfile::tempdir().unwrap();
    let root_path = temp.path().join("scope");
    fs::create_dir(&root_path).unwrap();
    let root = ScopedDirectory::select(&root_path).unwrap();
    let outside = temp.path().join("outside.txt");
    fs::write(&outside, b"outside").unwrap();
    fs::hard_link(&outside, root_path.join("alias")).unwrap();
    for path in [
        "../outside.txt",
        "//host/share",
        "a//b",
        "C:/outside",
        "a\\b",
        "com¹.txt",
        "aux.txt",
        "foo. ",
        "x:stream",
        "./new",
    ] {
        assert_eq!(
            root.open_read(path).unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
            "{path}"
        );
        assert!(root.write_target(path).is_err(), "{path}");
    }
    assert_eq!(
        root.open_read("alias").unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(
        root.write_target("alias")
            .unwrap()
            .replace(b"escaped", || Ok(()))
            .is_err()
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, root_path.join("escaped")).unwrap();
        std::os::unix::fs::symlink(temp.path(), root_path.join("escaped-directory")).unwrap();
        assert!(root.open_read("escaped").is_err());
        assert!(root.write_target("escaped-directory/outside.txt").is_err());
        assert!(
            root.write_target("escaped")
                .unwrap()
                .replace(b"escaped", || Ok(()))
                .is_err()
        );
    }
    fs::write(root_path.join("Café notes.txt"), b"inside").unwrap();
    let mut buffer = String::new();
    root.open_read("Café notes.txt")
        .unwrap()
        .read_to_string(&mut buffer)
        .unwrap();
    assert_eq!(buffer, "inside");
    assert_eq!(fs::read(&outside).unwrap(), b"outside");
}

#[cfg(unix)]
#[test]
fn replacing_the_root_path_does_not_redirect_a_selected_directory() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("chosen");
    fs::create_dir(&path).unwrap();
    fs::write(path.join("data"), b"chosen").unwrap();
    let selected = ScopedDirectory::select(&path).unwrap();
    fs::rename(&path, temp.path().join("moved")).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("data"), b"replacement").unwrap();
    let mut result = Vec::new();
    selected.open_read("data").unwrap().read_to_end(&mut result).unwrap();
    assert_eq!(result, b"chosen");
}
