//! The desktop workbench grants one cancellable invocation. Guests cannot select
//! a destination, retrieve credentials, or initiate subsequent requests.
use std::{future::Future, io::Cursor, pin::Pin, sync::Mutex};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use golden_engine::{
    app::{PREFERENCES_AI_DECL_ID, ProjectLifecycle, preferences_root_from_snapshot},
    application::ProductionRuntime,
    extensions::{
        AiGenerationReply, AiGenerationRequest, Diagnostic, DiagnosticCode, DiagnosticPhase, SchemaDocument,
        ai::{ApprovedRoute, Connection, GenerationSession, Provider, Request},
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

type Completed = (AiGenerationReply, Option<GenerationSession>);
type ResultFuture = Pin<Box<dyn Future<Output = Result<Completed, String>> + Send>>;
type Dispatch =
    dyn Fn(String, AiGenerationRequest, Option<[String; 2]>, Option<ReviewRequest>) -> ResultFuture + Send + Sync;

struct ReviewRequest {
    history: u64,
    previous_routes: Option<Vec<ApprovedRoute>>,
}
pub(crate) struct GenerationHost {
    pub(super) accounts: super::chatgpt::AccountHost,
    run: Box<Dispatch>,
    active: Mutex<Option<(Uuid, oneshot::Sender<()>)>>,
}

impl GenerationHost {
    pub(crate) fn new<T: ProjectLifecycle>(runtime: ProductionRuntime<T>) -> Self {
        let accounts = super::chatgpt::AccountHost::default();
        let changes = accounts.changed.clone();
        Self {
            accounts,
            run: Box::new(move |app, request, expected, history| {
                Box::pin(run(
                    runtime.clone(),
                    app,
                    request,
                    changes.subscribe(),
                    expected,
                    history,
                ))
            }),
            active: Mutex::new(None),
        }
    }

    async fn start(
        &self,
        app: String,
        request: AiGenerationRequest,
        expected: Option<[String; 2]>,
        review: Option<ReviewRequest>,
    ) -> Result<Completed, String> {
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
            result = (self.run)(app,request,expected,review) => result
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
        .start(window.config().identifier.clone(), request, expected, None)
        .await
        .map(|(reply, _)| reply)
}

/// Run a user-initiated desktop generation against a captured project and
/// history state. Uses the same destination checks, image limits and
/// cancellation command as ordinary generation, and requires publisher
/// preflight. The caller's cancellation future also stops the request.
/// Retain the returned session with the prepared edit for Apply.
pub async fn generate_reviewed<R: Runtime>(
    window: &WebviewWindow<R>,
    request: AiGenerationRequest,
    expected: [String; 2],
    history: u64,
    cancelled: impl Future<Output = ()> + Send,
) -> Result<(AiGenerationReply, GenerationSession), String> {
    generate_review(
        window,
        request,
        expected,
        ReviewRequest {
            history,
            previous_routes: None,
        },
        cancelled,
    )
    .await
}

/// Run a repair with its own cancellation and commit guard. Require the exact
/// shortlist from the original review before dispatching to the model.
pub async fn retry_reviewed_generation<R: Runtime>(
    window: &WebviewWindow<R>,
    request: AiGenerationRequest,
    expected: [String; 2],
    history: u64,
    previous_routes: Vec<ApprovedRoute>,
    cancelled: impl Future<Output = ()> + Send,
) -> Result<(AiGenerationReply, GenerationSession), String> {
    generate_review(
        window,
        request,
        expected,
        ReviewRequest {
            history,
            previous_routes: Some(previous_routes),
        },
        cancelled,
    )
    .await
}

async fn generate_review<R: Runtime>(
    window: &WebviewWindow<R>,
    request: AiGenerationRequest,
    expected: [String; 2],
    review: ReviewRequest,
    cancelled: impl Future<Output = ()> + Send,
) -> Result<(AiGenerationReply, GenerationSession), String> {
    authorize(window)?;
    let host = window.state::<GenerationHost>();
    let (reply, review) = tokio::select! {
        biased;
        _ = cancelled => return Err("Generation cancelled.".into()),
        result = host.start(window.config().identifier.clone(), request, Some(expected), Some(review)) => result?,
    };
    Ok((reply, review.ok_or("Generation review unavailable.")?))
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
    review: Option<ReviewRequest>,
) -> Result<Completed, String> {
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
    let mut review = if let Some(review) = review {
        let session = runtime
            .preflight_generation(&lease, &request.service, &input)
            .await
            .map_err(|error| error.message)?;
        let (project, captured_history) = session.origin();
        if project.get() != request.project.get() || captured_history != review.history {
            return Err("The captured project changed. Start generation again.".into());
        }
        if review
            .previous_routes
            .is_some_and(|routes| !session.routes().eq(routes.iter()))
        {
            return Err("The approved provider routes changed. Start generation again.".into());
        }
        Some(session)
    } else {
        None
    };
    let send = |request: Request, images, schema: SchemaDocument| async move {
        match route {
            Route::ChatGpt(app) => {
                let reject = |message| {
                    Box::new(Diagnostic::new(
                        DiagnosticPhase::Invoke,
                        DiagnosticCode::Rejected,
                        message,
                    ))
                };
                tokio::select! {
                    biased;
                    _=changes.changed()=>Err(reject(String::from("ChatGPT account changed. Start generation again."))),
                    result=async {
                        let connection=super::chatgpt::connection(app,prefs.model,prefs.tokens).await.map_err(reject)?;
                        connection.with_chatgpt_reasoning(&prefs.reasoning_effort)?.send(request, images).await
                    }=>result
                }
            }
            Route::Local(local) => local
                .generate(
                    &prefs.model,
                    prefs.tokens,
                    &prefs.local,
                    request.with_local_bounds(&schema)?,
                    images,
                    Some(schema.compile()?),
                )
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
    };
    let reply = match &mut review {
        Some(session) => runtime.generate_approved(session, &images, send).await,
        None => {
            runtime
                .generate_with_schema(&lease, &request.service, &input, &images, send)
                .await
        }
    }
    .map_err(|error| error.message)?;
    Ok((reply, review))
}
