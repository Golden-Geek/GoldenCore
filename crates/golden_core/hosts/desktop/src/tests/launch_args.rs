use std::io::ErrorKind;
use std::path::PathBuf;

use crate::parse_launch_args;
use golden_transport_server::ExtensionLaunchOperation;

#[test]
fn registry_export_uses_an_explicit_startup_destination() {
    let parsed = parse_launch_args(["--headless", "--export-extension-registry", "registry.json"]).unwrap();
    assert!(matches!(
        parsed.extension_launch.as_slice(),
        [ExtensionLaunchOperation::ExportRegistry(path)] if path == &PathBuf::from("registry.json")
    ));
    for args in [
        vec!["--export-extension-registry"],
        vec!["--export-extension-registry", ""],
        vec!["--export-extension-registry", "--headless"],
    ] {
        assert_eq!(parse_launch_args(args).unwrap_err().kind(), ErrorKind::InvalidInput);
    }
}

#[test]
fn endpoint_authorization_is_an_explicit_local_launch_flag() {
    let parsed = parse_launch_args(["--headless", "--extension-dev", "studio.levels"]).unwrap();
    assert_eq!(parsed.extension_development.unwrap().to_string(), "studio.levels");
    assert!(
        parse_launch_args(["--headless"])
            .unwrap()
            .extension_development
            .is_none()
    );
    for args in [
        vec!["--extension-dev"],
        vec!["--extension-dev", "studio.levels", "--extension-dev", "studio.palette"],
        vec![
            "--extension-dev",
            "studio.levels",
            "--export-extension-host",
            "sdk.json",
        ],
    ] {
        assert_eq!(parse_launch_args(args).unwrap_err().kind(), ErrorKind::InvalidInput);
    }
}

#[test]
fn install_and_stage_are_distinct_local_launch_operations() {
    let parsed = parse_launch_args([
        "--headless",
        "--install-extension",
        "install.golden-extension",
        "--stage-extension",
        "review.golden-extension",
    ])
    .unwrap();
    assert!(matches!(
        parsed.extension_launch.as_slice(),
        [ExtensionLaunchOperation::Install(install), ExtensionLaunchOperation::Stage(review)]
            if install == &PathBuf::from("install.golden-extension")
                && review == &PathBuf::from("review.golden-extension")
    ));
    for flag in ["--install-extension", "--stage-extension"] {
        assert!(parse_launch_args([flag, "--headless"]).is_err());
    }
}

#[test]
fn extension_update_and_remove_are_explicit_launch_operations() {
    let digest = "03".repeat(32);
    let parsed = parse_launch_args([
        "--headless",
        "--update-extension",
        "studio.levels",
        &digest,
        "--remove-extension",
        "studio.levels",
    ])
    .unwrap();
    let [
        ExtensionLaunchOperation::Update(selection),
        ExtensionLaunchOperation::Remove(removed),
    ] = parsed.extension_launch.as_slice()
    else {
        panic!("expected update followed by removal");
    };
    assert_eq!(&selection.package, removed);
    assert_eq!(selection.digest.to_string(), digest);
    assert_eq!(
        parse_launch_args(["--update-extension", "studio.levels"])
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
    assert_eq!(
        parse_launch_args(["--remove-extension"]).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
}

#[test]
fn native_review_and_approval_are_explicit_local_launch_operations() {
    let archive_digest = "01".repeat(32);
    let executable_digest = "02".repeat(32);
    let parsed = parse_launch_args([
        "--headless",
        "--review-extension-native",
        "studio.pulse",
        &archive_digest,
        "review.json",
        "--approve-extension-native",
        "other-review.json",
        &executable_digest,
    ])
    .unwrap();
    let [
        ExtensionLaunchOperation::ReviewNative { selection, output },
        ExtensionLaunchOperation::ApproveNative { review, executable },
    ] = parsed.extension_launch.as_slice()
    else {
        panic!("expected separate native review and approval");
    };
    assert_eq!(selection.package.as_str(), "studio.pulse");
    assert_eq!(selection.digest.to_string(), archive_digest);
    assert_eq!(output, &PathBuf::from("review.json"));
    assert_eq!(review, &PathBuf::from("other-review.json"));
    assert_eq!(executable.to_string(), executable_digest);

    for args in [
        vec!["--review-extension-native", "studio.pulse", &archive_digest],
        vec![
            "--review-extension-native",
            "studio.pulse",
            &archive_digest,
            "--headless",
        ],
        vec!["--approve-extension-native", "other-review.json"],
        vec!["--approve-extension-native", "", &executable_digest],
        vec!["--approve-extension-native", "other-review.json", "not-a-digest"],
    ] {
        assert!(parse_launch_args(args).is_err());
    }
}

#[test]
fn automation_shutdown_file_is_parsed_with_standard_launch_flags() {
    let parsed = parse_launch_args([
        "--headless",
        "--no-remote",
        "--automation-shutdown-file",
        "target/product-gate/stop",
    ])
    .expect("automation shutdown path should parse");

    assert!(parsed.no_remote);
    assert!(parsed.headless);
    assert_eq!(
        parsed.automation_shutdown_file,
        Some(PathBuf::from("target/product-gate/stop"))
    );
}

#[test]
fn automation_shutdown_file_requires_a_path() {
    let error = parse_launch_args(["--automation-shutdown-file"])
        .expect_err("missing automation shutdown path should be rejected");

    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    assert!(error.to_string().contains("requires a path"));
}

#[test]
fn host_export_requires_one_output_path() {
    let parsed = parse_launch_args(["--export-extension-host", "sdk.json"]).unwrap();
    assert_eq!(parsed.export_extension_host, Some(PathBuf::from("sdk.json")));
    for arguments in [
        vec!["--export-extension-host"],
        vec!["--export-extension-host", ""],
        vec![
            "--export-extension-host",
            "sdk.json",
            "--export-extension-host",
            "other.json",
        ],
    ] {
        assert_eq!(
            parse_launch_args(arguments).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }
}

#[test]
fn sdk_export_requires_one_directory_and_is_exclusive_with_json_export() {
    let args = parse_launch_args(["--export-extension-sdk", "level-sdk"]).unwrap();
    assert_eq!(args.export_extension_sdk, Some(PathBuf::from("level-sdk")));
    for args in [
        vec!["--export-extension-sdk"],
        vec!["--export-extension-sdk", ""],
        vec!["--export-extension-sdk", "a", "--export-extension-sdk", "b"],
        vec!["--export-extension-sdk", "types", "--export-extension-host", "sdk.json"],
    ] {
        assert_eq!(parse_launch_args(args).unwrap_err().kind(), ErrorKind::InvalidInput);
    }
}

#[test]
fn webview_automation_rejects_invalid_ports_and_incomplete_ownership() {
    for arguments in [
        vec!["--automation-webview-debug-port"],
        vec!["--automation-webview-debug-port", "0"],
        vec!["--automation-webview-debug-port", "65536"],
        vec!["--automation-webview-debug-port", "abc"],
        vec!["--automation-webview-debug-port", "9222"],
        vec![
            "--no-remote",
            "--automation-shutdown-file",
            "relative/stop",
            "--automation-webview-debug-port",
            "9222",
        ],
        vec![
            "--headless",
            "--no-remote",
            "--automation-shutdown-file",
            "C:/owned/stop",
            "--automation-webview-debug-port",
            "9222",
        ],
    ] {
        assert_eq!(
            parse_launch_args(arguments).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }
}

#[test]
fn webview_automation_is_available_only_in_debug_windows_desktop_builds() {
    let parsed = parse_launch_args([
        "--no-remote",
        "--automation-shutdown-file",
        "C:/owned/stop",
        "--automation-webview-debug-port",
        "9222",
    ]);
    if cfg!(all(target_os = "windows", debug_assertions)) {
        assert_eq!(parsed.unwrap().automation_webview_debug_port.unwrap().get(), 9222);
    } else {
        assert_eq!(parsed.unwrap_err().kind(), ErrorKind::InvalidInput);
    }
}
