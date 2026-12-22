//! The desktop workbench grants one cancellable invocation. Guests cannot select
//! a destination, retrieve credentials, or initiate subsequent requests.
use std::{future::Future, io::Cursor, pin::Pin, sync::Mutex};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use golden_engine::{
    app::{PREFERENCES_AI_DECL_ID, ProjectLifecycle, preferences_root_from_snapshot},
    application::ProductionRuntime,
    extensions::{
        AiGenerationReply, AiGenerationRequest, Diagnostic, DiagnosticCode, DiagnosticPhase,
        ai::{Connection, Provider},
    },
    parameter::ParamValue,
};
use image::{ImageFormat, ImageReader};
use tauri::{Manager, Runtime, WebviewWindow};
use tokio::sync::oneshot;
use uuid::Uuid;

use super::{authorize, lm_studio::LocalServer};

#[cfg(test)]
#[path = "../tests/generation.rs"]
mod tests;

type ResultFuture = Pin<Box<dyn Future<Output = Result<AiGenerationReply, String>> + Send>>;
pub(crate) struct GenerationHost {
    pub(super) accounts: super::chatgpt::AccountHost,
    run: Box<dyn Fn(String, AiGenerationRequest, Option<[String; 2]>) -> ResultFuture + Send + Sync>,
    active: Mutex<Option<(Uuid, oneshot::Sender<()>)>>,
}

impl GenerationHost {
    pub(crate) fn new<T: ProjectLifecycle>(runtime: ProductionRuntime<T>) -> Self {
        let accounts = super::chatgpt::AccountHost::default();
        let changes = accounts.changed.clone();
        Self {
            accounts,
            run: Box::new(move |app, request, expected| {
                Box::pin(run(runtime.clone(), app, request, changes.subscribe(), expected))
            }),
            active: Mutex::new(None),
        }
    }

    async fn start(
        &self,
        app: String,
        request: AiGenerationRequest,
        expected: Option<[String; 2]>,
    ) -> Result<AiGenerationReply, String> {
        let id = Uuid::parse_str(&request.id).map_err(|_| "Invalid generation identity.")?;
        let (stop, cancelled) = oneshot::channel();
        {
            let mut active = self.active.lock().unwrap();
            if active.is_some() {
                return Err("A generation is already running.".into());
            }
            *active = Some((id, stop));
        }
        struct Release<'a>(&'a GenerationHost);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                self.0.active.lock().unwrap().take();
            }
        }
        let _release = Release(self);
        tokio::select! {
            biased;
            _ = cancelled => Err("Generation cancelled.".into()),
            result = (self.run)(app,request,expected) => result
        }
    }

    fn cancel(&self, id: Uuid) -> bool {
        let mut active = self.active.lock().unwrap();
        if let Some((current, stop)) = active.as_mut()
            && *current == id
        {
            // Retain admission until the pending request has been dropped.
            let (closed, _) = oneshot::channel();
            return std::mem::replace(stop, closed).send(()).is_ok();
        }
        false
    }
}

#[tauri::command]
pub(crate) async fn generate_ai<R: Runtime>(
    window: WebviewWindow<R>,
    request: AiGenerationRequest,
    expected: Option<[String; 2]>,
) -> Result<AiGenerationReply, String> {
    authorize(&window)?;
    window
        .state::<GenerationHost>()
        .start(window.config().identifier.clone(), request, expected)
        .await
}

#[tauri::command]
pub(crate) fn cancel_ai<R: Runtime>(window: WebviewWindow<R>, id: Uuid) -> Result<bool, String> {
    authorize(&window)?;
    Ok(window.state::<GenerationHost>().cancel(id))
}

struct Preferences {
    provider: String,
    model: String,
    tokens: u32,
    port: Option<u16>,
    local: super::lm_studio::Options,
    reasoning_effort: String,
}

fn preferences<T: ProjectLifecycle>(runtime: &ProductionRuntime<T>) -> Result<Preferences, String> {
    runtime
        .capture_app(|engine| {
            let tree = engine.process_tree_snapshot();
            let root = preferences_root_from_snapshot(&tree)?;
            let ai = tree.find_child_by_decl_id(root, PREFERENCES_AI_DECL_ID)?;
            let value = |parent, id: &str| tree.node(tree.find_child_by_decl_id(parent, id)?)?.param_value.as_ref();
            let ParamValue::Enum(provider) = value(ai, "provider")? else {
                return None;
            };
            let ParamValue::Int(tokens) = value(ai, "max_output_tokens")? else {
                return None;
            };
            let connection = tree.find_child_by_decl_id(ai, provider)?;
            let ParamValue::Str(model) = value(connection, "model")? else {
                return None;
            };
            let port = match value(connection, "port") {
                Some(ParamValue::Int(port)) => u16::try_from(*port).ok(),
                _ => None,
            };
            let int = |id| match value(connection, id) {
                Some(ParamValue::Int(n)) => Some(*n),
                _ => None,
            };
            let float = |id| match value(connection, id) {
                Some(ParamValue::Float(n)) => Some(*n),
                _ => None,
            };
            let enabled = |id| matches!(value(connection, id), Some(ParamValue::Bool(true)));
            let sampling = if enabled("custom_sampling") {
                Some(super::lm_studio::Sampling {
                    temperature: float("temperature")?,
                    top_p: float("top_p")?,
                    top_k: int("top_k")?,
                    seed: int("seed")?,
                })
            } else {
                None
            };
            Some(Preferences {
                provider: provider.clone(),
                model: model.trim().to_owned(),
                tokens: u32::try_from(*tokens).ok()?,
                port,
                local: super::lm_studio::Options {
                    skip_reasoning: enabled("skip_reasoning"),
                    retry_invalid: enabled("retry_invalid"),
                    timeout_seconds: int("timeout_seconds").unwrap_or(180),
                    sampling,
                },
                reasoning_effort: match value(connection, "reasoning_effort") {
                    Some(ParamValue::Enum(effort)) => effort.clone(),
                    _ => "default".into(),
                },
            })
        })
        .map_err(|_| "Could not read the AI provider settings.")?
        .ok_or_else(|| "Check AI Providers in Preferences.".into())
}

fn images(encoded: Vec<String>) -> Result<Vec<Vec<u8>>, String> {
    let invalid = "Invalid review images. Supply at most eight JPEGs up to 1024 pixels per side and 512 KiB each.";
    if encoded.len() > 8 {
        return Err(invalid.into());
    }
    encoded
        .into_iter()
        .map(|text| {
            if text.len() > 699052 {
                return Err(invalid.into());
            }
            let image = STANDARD.decode(text).map_err(|_| invalid)?;
            if image.len() > 512 * 1024 {
                return Err(invalid.into());
            }
            let (w, h) = ImageReader::with_format(Cursor::new(&image), ImageFormat::Jpeg)
                .into_dimensions()
                .map_err(|_| invalid)?;
            if w == 0 || h == 0 || w.max(h) > 1024 {
                return Err(invalid.into());
            }
            Ok(image)
        })
        .collect()
}

enum Route {
    Local(LocalServer),
    ChatGpt(String),
    Cloud(Connection),
}

fn route(app: &str, prefs: &Preferences) -> Result<Route, String> {
    if prefs.model.is_empty() {
        return Err("Select a model in AI Providers.".into());
    }
    if prefs.provider == "lm_studio" {
        return LocalServer::new(prefs.port.ok_or("Check the LM Studio port.")?).map(Route::Local);
    }
    if prefs.provider == "chatgpt" {
        return Ok(Route::ChatGpt(app.into()));
    }
    #[cfg(windows)]
    {
        let provider = match prefs.provider.as_str() {
            "anthropic" => Provider::Anthropic,
            "openai" => Provider::OpenAI,
            _ => return Err("Connect a supported provider in Preferences.".into()),
        };
        let key = super::credentials::read(&super::target(app, provider))?.ok_or("Save an API key in AI Providers.")?;
        Connection::new(provider, &prefs.model, &key, prefs.tokens)
            .map(Route::Cloud)
            .map_err(|e| e.message)
    }
    #[cfg(not(windows))]
    {
        let _ = app;
        Err("Cloud credentials are unavailable on this platform.".into())
    }
}

async fn run<T: ProjectLifecycle>(
    runtime: ProductionRuntime<T>,
    app: String,
    request: AiGenerationRequest,
    mut changes: tokio::sync::watch::Receiver<u64>,
    expected: Option<[String; 2]>,
) -> Result<AiGenerationReply, String> {
    let lease = runtime
        .extension_registry()
        .lease(&request.selection.package)
        .filter(|lease| {
            lease.identity().selection == request.selection && lease.identity().generation == request.generation
        })
        .ok_or("The extension changed. Start generation again.")?;
    let capture = runtime.clone();
    let (prefs, route, images, input) = tauri::async_runtime::spawn_blocking(move || -> Result<_, String> {
        let prefs = preferences(&capture)?;
        if expected.is_some_and(|[provider, model]| provider != prefs.provider || model != prefs.model) {
            return Err("The provider or model changed. Review the new selection before generating.".into());
        }
        let route = route(&app, &prefs)?;
        let images = images(request.images)?;
        let input = serde_json::to_vec(&request.input).map_err(|_| "Invalid generation input.")?;
        Ok((prefs, route, images, input))
    })
    .await
    .map_err(|_| "Could not prepare generation.")??;
    if runtime.current_project_generation().get() != request.project.get() {
        return Err("The project changed.".into());
    }
    runtime
        .generate_with_schema(&lease, &request.service, &input, &images, |request, images, schema| async move {
            match route {
                Route::ChatGpt(app)=>{
                    let reject=|message|Box::new(Diagnostic::new(DiagnosticPhase::Invoke,DiagnosticCode::Rejected,message));
                    tokio::select!{
                        biased;
                        _=changes.changed()=>Err(reject(String::from("ChatGPT account changed. Start generation again."))),
                        result=async {
                            let connection=super::chatgpt::connection(app,prefs.model,prefs.tokens).await.map_err(reject)?;
                            connection.with_chatgpt_reasoning(&prefs.reasoning_effort)?.send(request, images).await
                        }=>result
                    }
                }
                Route::Local(local) => local
                    .generate(&prefs.model, prefs.tokens, &prefs.local, request.with_local_bounds(&schema)?, images, Some(schema.compile()?))
                    .await
                    .map_err(|message| {
                        Box::new(Diagnostic::new(
                            DiagnosticPhase::Invoke,
                            DiagnosticCode::Rejected,
                            message,
                        ))
                    }),
                Route::Cloud(connection) => connection.send(request, images).await,
            }
        })
        .await
        .map_err(|e| e.message)
}
