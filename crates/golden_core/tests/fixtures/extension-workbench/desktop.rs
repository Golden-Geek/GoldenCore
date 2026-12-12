extern crate golden_core as golden_engine;

use std::{env, io, path::PathBuf};

use golden_core::app::{launch_with_ui_assets, parse_launch_args_from_env};

mod application;
mod assets;
mod package;

fn main() -> io::Result<()> {
    let root = env::var_os("GOLDEN_EXTENSION_FIXTURE_ROOT")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .ok_or_else(|| io::Error::other("GOLDEN_EXTENSION_FIXTURE_ROOT must be an absolute path"))?;
    if env::args().nth(1).as_deref() == Some("--pack-fixture") {
        return package::pack_counter_workbench(&root.join("extension-panel"), &root.join("counter.golden-extension"));
    }
    let args = parse_launch_args_from_env()?;
    let mut context = tauri::test::mock_context::<tauri::Wry, _>(tauri::test::noop_assets());
    // The test context provides package metadata; Wry and Golden open the actual native window.
    context.config_mut().identifier = "org.goldengeek.extension-workbench-fixture".into();
    let remote = tauri::utils::acl::ExecutionContext::Remote {
        url: "http://127.0.0.1:*".parse().map_err(io::Error::other)?,
    };
    for command in ["window_is_maximized", "window_toggle_maximize"] {
        context
            .runtime_authority_mut()
            .__allow_command(command.into(), remote.clone());
    }
    launch_with_ui_assets::<application::ToolApp, _>(
        args,
        context,
        assets::workbench_assets(&root.join("extension-workbench"))?,
    )
}
