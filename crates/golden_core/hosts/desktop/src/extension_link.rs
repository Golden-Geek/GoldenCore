use std::{io, sync::Mutex};

use golden_engine::extensions::{GitRepository, InstallTarget};
use serde::Deserialize;
use tauri::{Emitter, Manager, Runtime, Url, WebviewWindow};
use tauri_plugin_deep_link::DeepLinkExt;

const EVENT: &str = "golden-extension-install-link";

/// Parse an install request without invoking installation or trusting the sender.
/// The plugin additionally limits delivery to this application's registered scheme.
pub(crate) fn parse(text: &str) -> Option<InstallTarget> {
    if text.len() > 2048 {
        return None;
    }
    let url = Url::parse(text).ok()?;
    if matches!(url.scheme(), "http" | "https")
        || url.host_str() != Some("extensions")
        || url.path() != "/install"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let mut repository = None;
    let mut package = None;
    let mut version = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "repository" if repository.is_none() => {
                let source: GitRepository = value.parse().ok()?;
                source.github()?;
                repository = Some(source);
            }
            "package" if package.is_none() => package = Some(value.parse().ok()?),
            "version" if version.is_none() => version = Some(value.parse().ok()?),
            _ => return None,
        }
    }
    match (repository, package) {
        (Some(url), None) => Some(InstallTarget::Git { url, version }),
        (None, Some(package)) => Some(InstallTarget::Official { package, version }),
        _ => None,
    }
}

struct Requests {
    workbench: Url,
    pending: Mutex<Option<InstallTarget>>,
}

#[derive(Deserialize)]
struct Protocol {
    schemes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum DesktopProtocols {
    Single(Protocol),
    Multiple(Vec<Protocol>),
}

#[derive(Deserialize)]
struct DeepLinkConfig {
    desktop: DesktopProtocols,
}

pub(super) fn attach<R: Runtime>(
    builder: tauri::Builder<R>,
    config: &serde_json::Value,
    workbench: Url,
) -> io::Result<tauri::Builder<R>> {
    let config: DeepLinkConfig = serde_json::from_value(config.clone()).map_err(io::Error::other)?;
    let protocols = match config.desktop {
        DesktopProtocols::Single(protocol) => vec![protocol],
        DesktopProtocols::Multiple(protocols) => protocols,
    };
    let schemes: Vec<_> = protocols.into_iter().flat_map(|protocol| protocol.schemes).collect();
    let receive = move |app: &tauri::AppHandle<R>, urls: Vec<Url>| {
        let Some(target) = urls
            .into_iter()
            .filter(|url| schemes.iter().any(|scheme| scheme == url.scheme()))
            .find_map(|url| parse(url.as_str()))
        else {
            return;
        };
        let state = app.state::<Requests>();
        *state.pending.lock().expect("extension link slot poisoned") = Some(target);
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.show();
            let _ = window.unminimize();
            let _ = window.set_focus();
            let _ = window.emit(EVENT, ());
        }
    };
    let listener = tauri::plugin::Builder::<R>::new("extension-install-link")
        .setup(move |app, _| {
            let handle = app.clone();
            let on_open = receive.clone();
            app.deep_link().on_open_url(move |event| on_open(&handle, event.urls()));
            if let Some(urls) = app.deep_link().get_current()? {
                receive(app, urls);
            }
            Ok(())
        })
        .build();
    Ok(builder
        .manage(Requests {
            workbench,
            pending: Mutex::default(),
        })
        .plugin(tauri_plugin_single_instance::init(|_, _, _| {}))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(listener))
}

#[tauri::command]
pub(super) fn take_extension_install_link<R: Runtime>(window: WebviewWindow<R>) -> Option<InstallTarget> {
    let state = window.try_state::<Requests>()?;
    if window.label() != "main" || window.url().ok()?.origin() != state.workbench.origin() {
        return None;
    }
    state.pending.lock().expect("extension link slot poisoned").take()
}

#[cfg(test)]
#[path = "tests/extension_link.rs"]
mod tests;
