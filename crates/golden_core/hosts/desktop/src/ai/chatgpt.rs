//! Direct plan authorization. The workbench receives display data and opaque account handles only.
use super::authorize;
use golden_engine::extensions::{ChatGptAccount, ChatGptAction, ChatGptModel, ChatGptStatus, ai::Connection};
use reqwest::{Client, Response, redirect, retry};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use storage::{Store, Vault};
use tauri::{Manager, Runtime, WebviewWindow};
use tokio::sync::{Mutex, watch};

mod identity;
mod oauth;
mod storage;

#[cfg(test)]
#[path = "../tests/chatgpt.rs"]
mod tests;

const ISSUER: &str = "https://auth.openai.com";
const RESOURCE: &str = "https://api.openai.com/v1";
const NETWORK: &str = "Could not connect to ChatGPT.";
const INVALID: &str = "Invalid response from ChatGPT.";
const SIGN_IN: &str = "Sign in to ChatGPT in AI Providers.";
const PLAN: &str = "ChatGPT plan use is not enabled. Authorize plan usage or choose another provider.";

#[derive(Serialize, Deserialize)]
struct Session {
    access: String,
    refresh: String,
    id_token: String,
    expires: u64,
    scopes: String,
}

#[derive(Serialize, Deserialize)]
struct Account {
    id: String,
    client: String,
    subject: String,
    email: Option<String>,
    session: Option<Session>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn http() -> Result<Client, String> {
    Client::builder()
        .tls_backend_rustls()
        .https_only(true)
        .redirect(redirect::Policy::none())
        .retry(retry::never())
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(8))
        .build()
        .map_err(|_| NETWORK.into())
}

async fn json_body<T: DeserializeOwned>(mut response: Response) -> Result<T, String> {
    if !response.status().is_success() {
        return Err(NETWORK.into());
    }
    let mut body = Vec::new();
    while let Some(bytes) = response.chunk().await.map_err(|_| NETWORK)? {
        if body.len() + bytes.len() > 2 * 1024 * 1024 {
            return Err(INVALID.into());
        }
        body.extend_from_slice(&bytes);
    }
    serde_json::from_slice(&body).map_err(|_| INVALID.into())
}

async fn identity(http: &Client, token: &str, client: &str, nonce: Option<&str>) -> Result<identity::Identity, String> {
    let keys = json_body(
        http.get("https://auth.openai.com/.well-known/jwks.json")
            .send()
            .await
            .map_err(|_| NETWORK)?,
    )
    .await?;
    identity::verify(token, keys, client, nonce, now())
}

fn plan(scopes: &str) -> bool {
    ["chatgpt.tokens.use.direct", "resource.invoke"]
        .iter()
        .all(|required| scopes.split_ascii_whitespace().any(|scope| scope == *required))
}

impl Session {
    fn from_response(tokens: oauth::Tokens, previous: Option<&Self>) -> Result<Self, String> {
        let prior = |field: fn(&Session) -> &String| previous.map(field).cloned();
        let scopes = tokens.scope.or_else(|| prior(|p| &p.scopes)).ok_or(PLAN)?;
        if !plan(&scopes) {
            return Err(PLAN.into());
        }
        let refresh = tokens.refresh_token.or_else(|| prior(|p| &p.refresh)).ok_or(INVALID)?;
        let id_token = tokens.id_token.or_else(|| prior(|p| &p.id_token)).ok_or(INVALID)?;
        if !tokens.token_type.eq_ignore_ascii_case("bearer")
            || tokens.expires_in == 0
            || id_token.is_empty()
            || [&refresh, &tokens.access_token]
                .iter()
                .any(|s| s.is_empty() || s.len() > 16384 || !s.bytes().all(|b| b.is_ascii_graphic()))
        {
            return Err(INVALID.into());
        }
        Ok(Self {
            access: tokens.access_token,
            refresh,
            id_token,
            scopes,
            expires: now().checked_add(tokens.expires_in).ok_or(INVALID)?,
        })
    }
}

impl Vault {
    fn account(&mut self, handle: &str) -> Result<&mut Account, String> {
        self.accounts
            .iter_mut()
            .find(|a| a.id == handle)
            .ok_or_else(|| SIGN_IN.into())
    }

    fn status(&self) -> ChatGptStatus {
        let accounts = self
            .accounts
            .iter()
            .enumerate()
            .map(|(index, account)| ChatGptAccount {
                id: account.id.clone(),
                label: format!("{} · {}", account.email.as_deref().unwrap_or("ChatGPT"), index + 1),
                connected: account.session.is_some(),
            })
            .collect();
        ChatGptStatus {
            accounts,
            active: self.active.clone(),
            models: vec![],
            welcome: false,
            warning: None,
        }
    }

    fn register(
        &mut self,
        handle: Option<&str>,
        client: String,
        identity: identity::Identity,
        session: Session,
    ) -> Result<(), String> {
        if let Some(id) = handle {
            let account = self.account(id)?;
            if account.client != client || account.subject != identity.subject {
                return Err("Sign in with the original ChatGPT account.".into());
            }
            account.session = Some(session);
            if identity.email.is_some() {
                account.email = identity.email;
            }
            self.active = Some(id.into());
        } else {
            if self.accounts.iter().any(|a| a.client == client) {
                return Err("Choose the existing registration and sign in again.".into());
            }
            let id = uuid::Uuid::new_v4().to_string();
            self.active = Some(id.clone());
            self.accounts.push(Account {
                id,
                client,
                subject: identity.subject,
                email: identity.email,
                session: Some(session),
            });
        }
        Ok(())
    }
}

async fn sign_in(app: String, name: String, handle: Option<String>) -> Result<ChatGptStatus, String> {
    let mut store = Store::open(app.clone()).await?;
    let (client, hint) = if let Some(id) = &handle {
        let account = store.vault.account(id)?;
        (
            Some(account.client.clone()),
            account.session.as_ref().map(|s| s.id_token.clone()),
        )
    } else {
        (None, None)
    };
    store.save()?;
    let host = store.vault.host.clone();
    drop(store);
    let http = http()?;
    let mut registration = client;
    let mut restarted = false;
    let (client, nonce, response) = loop {
        let attempt = oauth::Attempt::new(registration).await?;
        let url = attempt.url(&host, &name, hint.as_deref());
        open::that_detached(url.as_str()).map_err(|_| "Could not open the sign-in page.")?;
        let grant = attempt.callback().await?;
        if let Some(response) = attempt.exchange(&http, &grant).await? {
            break (grant.client, attempt.nonce, response);
        }
        if restarted {
            return Err("Authorization expired. Sign in to ChatGPT again.".into());
        }
        // Start a fresh PKCE exchange with the issued client, never resubmit a spent code.
        registration = Some(grant.client);
        restarted = true;
    };
    let session = Session::from_response(response, None)?;
    let identity = identity(&http, &session.id_token, &client, Some(&nonce)).await?;
    let mut store = Store::open(app).await?;
    if store.vault.host != host {
        return Err("The ChatGPT registration changed. Sign in again.".into());
    }
    store.vault.register(handle.as_deref(), client, identity, session)?;
    let mut status = store.vault.status();
    status.welcome = !store.vault.welcomed;
    store.vault.welcomed = true;
    store.save()?;
    Ok(status)
}

async fn access(app: String) -> Result<String, String> {
    // Finish saving rotated tokens even if the initiating user action is cancelled.
    tauri::async_runtime::spawn(async move {
        let mut store = Store::open(app).await?;
        let active = store.vault.active.clone().ok_or(SIGN_IN)?;
        let account = store.vault.account(&active)?;
        let session = account.session.as_ref().ok_or(SIGN_IN)?;
        if !plan(&session.scopes) {
            return Err(PLAN.into());
        }
        if session.expires > now() + 90 {
            return Ok(session.access.clone());
        }
        let http = http()?;
        let tokens = oauth::tokens(
            &http,
            &[
                ("grant_type", "refresh_token"),
                ("client_id", &account.client),
                ("refresh_token", &session.refresh),
                ("resource", RESOURCE),
            ],
        )
        .await?
        .ok_or("The ChatGPT session expired. Reconnect in Preferences.")?;
        if let Some(id_token) = &tokens.id_token {
            let verified = identity(&http, id_token, &account.client, None).await?;
            if verified.subject != account.subject {
                return Err("ChatGPT account changed. Sign in again.".into());
            }
        }
        let replacement = Session::from_response(tokens, Some(session))?;
        let access = replacement.access.clone();
        account.session = Some(replacement);
        store.save()?;
        Ok(access)
    })
    .await
    .map_err(|_| NETWORK)?
}

pub(super) async fn connection(app: String, model: String, tokens: u32) -> Result<Connection, String> {
    let token = access(app).await?;
    Connection::chatgpt(&model, &token, tokens).map_err(|issue| issue.message)
}

fn catalog(value: &serde_json::Value) -> Result<Vec<ChatGptModel>, String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut models = vec![];
    for row in value["models"]
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .filter(|row| row["visibility"] == "list")
    {
        let slug = row["slug"].as_str().filter(|s| !s.is_empty()).ok_or(INVALID)?;
        if !seen.insert(slug) {
            continue;
        }
        let name = row["display_name"].as_str().filter(|s| !s.is_empty()).unwrap_or(slug);
        models.push(ChatGptModel {
            slug: slug.into(),
            name: name.into(),
        });
    }
    Ok(models)
}

async fn models(app: String) -> Result<Vec<ChatGptModel>, String> {
    let token = access(app).await?;
    let response = http()?
        .get("https://api.openai.com/v1/models")
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| NETWORK)?;
    if matches!(response.status().as_u16(), 401 | 403) {
        return Err("Reconnect ChatGPT or check plan access.".into());
    }
    catalog(&json_body(response).await?)
}

#[derive(Default)]
pub(crate) struct AccountHost {
    operation: Mutex<()>,
    cancelled: watch::Sender<u64>,
    pub(crate) changed: watch::Sender<u64>,
}

#[tauri::command]
pub(crate) async fn chatgpt_account<R: Runtime>(
    window: WebviewWindow<R>,
    request: ChatGptAction,
) -> Result<ChatGptStatus, String> {
    authorize(&window)?;
    let generation = window.state::<super::GenerationHost>();
    let host = &generation.accounts;
    let app = window.config().identifier.clone();
    let name = window
        .config()
        .product_name
        .clone()
        .unwrap_or_else(|| window.package_info().name.clone());
    if matches!(request, ChatGptAction::Cancel) {
        host.cancelled.send_modify(|v| *v = v.wrapping_add(1));
        return Ok(Store::open(app).await?.vault.status());
    }
    if matches!(request, ChatGptAction::Usage) {
        open::that_detached("https://chatgpt.com/settings/usage")
            .map_err(|_| "Could not open ChatGPT usage settings.")?;
        return Ok(Store::open(app).await?.vault.status());
    }
    let _operation = host
        .operation
        .try_lock()
        .map_err(|_| "A ChatGPT account operation is in progress.")?;
    let changed = || host.changed.send_modify(|v| *v = v.wrapping_add(1));
    match request {
        ChatGptAction::Status => Ok(Store::open(app).await?.vault.status()),
        ChatGptAction::Models => {
            let mut status = Store::open(app.clone()).await?.vault.status();
            status.models = models(app).await?;
            Ok(status)
        }
        ChatGptAction::SignIn { account } => {
            let mut cancel = host.cancelled.subscribe();
            let reply = tokio::select! {
                biased;
                _=cancel.changed()=>return Err("ChatGPT sign-in cancelled.".into()),
                result=sign_in(app,name,account)=>result?,
            };
            changed();
            Ok(reply)
        }
        ChatGptAction::Select { account } => {
            let mut store = Store::open(app).await?;
            if store.vault.account(&account)?.session.is_none() {
                return Err(SIGN_IN.into());
            }
            store.vault.active = Some(account);
            store.save()?;
            changed();
            Ok(store.vault.status())
        }
        ChatGptAction::SignOut { account } => {
            let mut store = Store::open(app).await?;
            let entry = store.vault.account(&account)?;
            let session = entry.session.take();
            let client = entry.client.clone();
            if store.vault.active.as_deref() == Some(&account) {
                store.vault.active = None;
            }
            changed();
            let revoked = match (session, http()) {
                (Some(session), Ok(http)) => oauth::revoke(&http, &client, &session.refresh).await,
                (None, _) => true,
                _ => false,
            };
            store.save()?;
            let mut status = store.vault.status();
            if !revoked {
                status.warning = Some(
                    "Signed out locally. Remote revocation was not confirmed. Disconnect the app in ChatGPT settings."
                        .into(),
                );
            }
            Ok(status)
        }
        _ => Err(INVALID.into()),
    }
}
