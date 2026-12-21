//! Public-client authorization in the system browser with a short-lived IPv4 loopback callback.
use super::*;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use reqwest::Url;
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const DYNAMIC: &str = "dynamic_agent_client";
const INVALID: &str = "Invalid ChatGPT sign-in callback. Start again.";
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";

fn random() -> Result<String, String> {
    let mut bytes = [0; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "Could not initialize sign-in.")?;
    Ok(B64.encode(bytes))
}

pub(super) struct Attempt {
    listener: TcpListener,
    redirect: String,
    pub state: String,
    pub nonce: String,
    verifier: String,
    client: Option<String>,
}

pub(super) struct Grant {
    pub client: String,
    pub code: String,
}

impl Attempt {
    pub(super) async fn new(client: Option<String>) -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|_| "Unable to listen for ChatGPT on localhost.")?;
        let addr = listener.local_addr().map_err(|_| INVALID)?;
        Ok(Self {
            listener,
            redirect: format!("http://{addr}/auth/callback"),
            state: random()?,
            nonce: random()?,
            verifier: random()?,
            client,
        })
    }

    pub(super) fn url(&self, host: &str, name: &str, hint: Option<&str>) -> Url {
        let mut url = Url::parse("https://auth.openai.com/api/accounts/authorize").unwrap();
        let challenge = B64.encode(digest::digest(&digest::SHA256, self.verifier.as_bytes()));
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", self.client.as_deref().unwrap_or(DYNAMIC)),
            ("ext_agent_host_id", host),
            ("redirect_uri", self.redirect.as_str()),
            ("state", &self.state),
            ("nonce", &self.nonce),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
            ("scope", SCOPE),
            ("resource", RESOURCE),
        ]);
        if self.client.is_none() {
            url.query_pairs_mut().append_pair("agent_name_hint", name);
        } else if let Some(token) = hint {
            url.query_pairs_mut().append_pair("id_token_hint", token);
        }
        url
    }

    fn parse(&self, headers: &str) -> Option<Result<Grant, String>> {
        let mut lines = headers.split("\r\n");
        let target = lines.next()?.strip_prefix("GET ")?.strip_suffix(" HTTP/1.1")?;
        if !target.starts_with("/auth/callback?") {
            return None;
        }
        let authority = self.listener.local_addr().ok()?.to_string();
        let mut hosts = lines
            .filter_map(|line| line.split_once(':'))
            .filter(|(k, _)| k.eq_ignore_ascii_case("host"));
        if hosts.next()?.1.trim() != authority || hosts.next().is_some() {
            return None;
        }
        let callback = Url::parse(&format!("http://{authority}{target}")).ok()?;
        let mut fields = std::collections::HashMap::new();
        for (k, v) in callback.query_pairs() {
            if fields.insert(k, v).is_some() {
                return None;
            }
        }
        if fields.get("state")?.as_ref() != self.state {
            return None;
        }
        if fields.contains_key("error") {
            return Some(Err("ChatGPT sign-in was declined or interrupted.".into()));
        }
        let client = fields
            .get("client_id")
            .map(|v| v.as_ref())
            .or(self.client.as_deref())
            .unwrap_or_default();
        let code = fields.get("code").map(|v| v.as_ref()).unwrap_or_default();
        if self.client.as_ref().is_some_and(|expected| expected != client)
            || client.is_empty()
            || client == DYNAMIC
            || client.len() > 512
            || !client.bytes().all(|b| b.is_ascii_graphic())
            || code.is_empty()
        {
            return Some(Err(INVALID.into()));
        }
        Some(Ok(Grant {
            client: client.into(),
            code: code.into(),
        }))
    }

    async fn receive(&self, mut socket: TcpStream) -> Option<Result<Grant, String>> {
        let mut buffer = [0; 16384];
        let mut n = 0;
        while n < buffer.len() {
            let count = socket.read(&mut buffer[n..]).await.ok()?;
            if count == 0 {
                return None;
            }
            n += count;
            if buffer[..n].windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let headers = std::str::from_utf8(&buffer[..n]).ok()?.split_once("\r\n\r\n")?.0;
        let result = self.parse(headers);
        let text = if result.is_some() {
            "ChatGPT returned control to the app. You can close this tab and check Preferences."
        } else {
            "Invalid callback."
        };
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{text}"
        );
        let _ = socket.write_all(response.as_bytes()).await;
        result
    }

    pub(super) async fn callback(&self) -> Result<Grant, String> {
        timeout(Duration::from_secs(300), async {
            loop {
                let (socket, _) = self.listener.accept().await.map_err(|_| INVALID)?;
                if let Ok(Some(grant)) = timeout(Duration::from_secs(2), self.receive(socket)).await {
                    return grant;
                }
            }
        })
        .await
        .map_err(|_| "Sign-in timed out. Start again.")?
    }

    pub(super) async fn exchange(&self, http: &Client, grant: &Grant) -> Result<Option<Tokens>, String> {
        tokens(
            http,
            &[
                ("grant_type", "authorization_code"),
                ("code", &grant.code),
                ("client_id", &grant.client),
                ("code_verifier", &self.verifier),
                ("redirect_uri", &self.redirect),
                ("resource", RESOURCE),
            ],
        )
        .await
    }
}

#[derive(Deserialize)]
pub(super) struct Tokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub id_token: Option<String>,
    pub expires_in: u64,
    pub token_type: String,
    pub scope: Option<String>,
}

/// A spent or expired grant cannot be retried. Never include remote error text in diagnostics.
pub(super) async fn tokens(http: &Client, fields: &[(&str, &str)]) -> Result<Option<Tokens>, String> {
    let response = http
        .post("https://auth.openai.com/api/accounts/oauth/token")
        .form(fields)
        .send()
        .await
        .map_err(|_| NETWORK)?;
    if !response.status().is_success() {
        if response.status().as_u16() == 400 {
            let mut bytes = Vec::new();
            let mut response = response;
            while let Some(chunk) = response.chunk().await.map_err(|_| NETWORK)? {
                if bytes.len() + chunk.len() > 16384 {
                    return Err(INVALID.into());
                }
                bytes.extend_from_slice(&chunk);
            }
            if serde_json::from_slice::<serde_json::Value>(&bytes).is_ok_and(|error| error["error"] == "invalid_grant")
            {
                return Ok(None);
            }
        }
        return Err("ChatGPT authorization expired or failed. Sign in again.".into());
    }
    json_body(response).await.map(Some)
}

pub(super) async fn revoke(http: &Client, client: &str, refresh: &str) -> bool {
    for i in 0..2 {
        let result = http
            .post("https://auth.openai.com/api/accounts/oauth/revoke")
            .form(&[
                ("token", refresh),
                ("token_type_hint", "refresh_token"),
                ("client_id", client),
            ])
            .send()
            .await;
        match result {
            Ok(response) if response.status().as_u16() == 200 => return true,
            Ok(response) if !response.status().is_server_error() => return false,
            _ if i == 0 => tokio::time::sleep(Duration::from_millis(500)).await,
            _ => return false,
        }
    }
    false
}
