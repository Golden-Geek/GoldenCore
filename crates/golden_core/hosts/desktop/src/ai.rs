//! Desktop authority for user-managed AI connections. Keys never enter the node tree.
use golden_engine::extensions::ai::{Connection, Provider};
use serde::Deserialize;
use tauri::{Manager, Runtime, WebviewWindow};

use crate::extension_manager::ExtensionManagerWindow;

pub(crate) mod chatgpt;
#[cfg(windows)]
mod credentials;
pub(crate) mod generation;
mod lm_studio;
pub(crate) use generation::GenerationHost;
#[cfg(test)]
#[path = "tests/ai.rs"]
mod tests;

#[tauri::command]
pub(super) async fn lm_studio_models<R: Runtime>(
    window: WebviewWindow<R>,
    port: u16,
) -> Result<Vec<lm_studio::Model>, String> {
    authorize(&window)?;
    lm_studio::LocalServer::new(port)?.list().await
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum CredentialAction {
    Status,
    Store { secret: String },
    Forget,
    Test { model: String },
}

fn authorize<R: Runtime>(window: &WebviewWindow<R>) -> Result<(), String> {
    let allowed = window.label() == "main"
        && window
            .try_state::<ExtensionManagerWindow>()
            .is_some_and(|state| window.url().is_ok_and(|url| url.origin() == state.workbench.origin()));
    allowed
        .then_some(())
        .ok_or_else(|| "AI connections are only available in the local workbench.".into())
}

fn target(app: &str, provider: Provider) -> String {
    let name = match provider {
        Provider::OpenAI => "openai",
        Provider::Anthropic => "anthropic",
    };
    format!("Golden/{app}/providers/{name}")
}

// Only a presence flag can cross IPC, including for the connection test.
#[tauri::command]
pub(super) async fn ai_credentials<R: Runtime>(
    window: WebviewWindow<R>,
    provider: Provider,
    request: CredentialAction,
) -> Result<bool, String> {
    authorize(&window)?;
    let target = target(&window.config().identifier, provider);
    #[cfg(windows)]
    {
        let connection = tauri::async_runtime::spawn_blocking(move || -> Result<_, String> {
            match request {
                CredentialAction::Status => Ok((credentials::read(&target)?.is_some(), None)),
                CredentialAction::Store { secret } => {
                    credentials::write(&target, secret.trim())?;
                    Ok((true, None))
                }
                CredentialAction::Forget => {
                    credentials::forget(&target)?;
                    Ok((false, None))
                }
                CredentialAction::Test { model } => {
                    let secret = credentials::read(&target)?.ok_or("Save an API key first.")?;
                    let client = Connection::new(provider, model.trim(), &secret, 1).map_err(|issue| issue.message)?;
                    Ok((true, Some(client)))
                }
            }
        })
        .await
        .map_err(|_| "The credential operation failed.")??;
        if let Some(client) = connection.1 {
            client.test_model().await.map_err(|issue| issue.message)?;
        }
        Ok(connection.0)
    }
    #[cfg(not(windows))]
    {
        let _ = (target, request);
        Err("AI credential storage is unavailable on this platform.".into())
    }
}
